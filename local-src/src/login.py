"""智汇福大 SSO（sso.fzu.edu.cn）自动登录，换取晚点名免登 token。

协议逆向自 cas-login-new 前端（Angular）与项目自带的 Go 服务实现：
1. GET /login?service=<晚点名callback> → 解析页面内嵌的
   `#login-croypto`（16 字节一次性密钥，Base64）与 `#login-page-flowkey`（execution）
2. password 字段 = AES-128-ECB-PKCS7(key=croypto, data=明文密码) 的 Base64
   ——前端用用户密码本身加密页面下发的挑战值，服务端解密比对
3. 表单 POST /login（带 service query），字段：
   type=UsernamePassword, _eventId=submit, geolocation=, execution=, captcha_code=,
   croypto=, username=, password=, captcha_payload=
   其中 captcha_payload = AES(croypto, JSON.stringify({}))，当前前端即使未启用验证码也会提交。
4. 成功后 302 链 → yzsxg callback.action?ticket=ST-xxx → authorize.action?token=xxx
   从重定向链 URL 中提取 token。

校外 IP 会停在「短信二次验证」页（#sso-second=true）。此时密码已经通过，只差
手机验证码：本模块保留同一条 Session 与 flowkey，可发送并校验短信验证码，再换票。
"""
from __future__ import annotations

import base64
import hashlib
import html
import json
import os
import re
import secrets
import time
from pathlib import Path
from urllib.parse import urlsplit

import requests
from Crypto.Cipher import AES
from Crypto.Util.Padding import pad

SSO_BASE = "https://sso.fzu.edu.cn/login"
SERVICE = (
    "https://yzsxg.fzu.edu.cn/livecloud/project/fzu/attn/oauth2/callback.action"
)

UA = (
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 "
    "(KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36"
)

SMS_BUSINESS_NO = "0008"
DEFAULT_SEND_INTERVAL = 120
DEFAULT_CODE_EXPIRE = 300
CSRF_ALPHABET = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789"

DEVICE_FILE_NAME = "login-device.json"


def _device_store_path() -> Path:
    """设备标识保存位置：项目目录内的 data/login-device.json。"""
    data_dir = os.environ.get("FZU_DATA_DIR", "").strip()
    if data_dir:
        # 多配置：每个配置独立的设备数据目录，由桌面端 / CLI 传入。
        return Path(data_dir) / DEVICE_FILE_NAME
    root = os.environ.get("FZU_PROJECT_ROOT", "").strip()
    if not root:
        cfg = os.environ.get("FZU_CONFIG_PATH", "").strip()
        if cfg:
            root = str(Path(cfg).resolve().parent)
    if not root:
        root = str(Path(__file__).resolve().parents[2])
    return Path(root) / "data" / DEVICE_FILE_NAME


def _valid_device_id(value) -> bool:
    text = str(value or "").strip()
    return (
        bool(text)
        and len(text) <= 256
        and all(ch.isascii() and (ch.isalnum() or ch in "-_") for ch in text)
    )


def _persist_device_id(path: Path, value: str) -> None:
    temporary = None
    try:
        path.parent.mkdir(parents=True, exist_ok=True)
        payload = json.dumps(
            {
                "device_id": value,
                "updated_at": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
            },
            ensure_ascii=False,
        )
        temporary = path.with_name(path.name + ".tmp")
        temporary.write_text(payload, encoding="utf-8")
        os.replace(temporary, path)
    except Exception:
        if temporary is not None:
            try:
                temporary.unlink(missing_ok=True)
            except Exception:
                pass


def _load_or_create_device_id() -> str:
    path = _device_store_path()
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
        value = data.get("device_id") if isinstance(data, dict) else None
        if _valid_device_id(value):
            return str(value).strip()
    except Exception:
        pass
    value = secrets.token_hex(16)
    _persist_device_id(path, value)
    return value


def _sync_device_cookie(session: requests.Session) -> str:
    """如果学校在响应里下发了新的 deviceID，同步到后续请求头并持久化。"""
    current = str(session.headers.get("Device-Id") or "").strip()
    value = ""
    try:
        for cookie in session.cookies:
            if cookie.name == "deviceID" and _valid_device_id(cookie.value):
                value = str(cookie.value).strip()
    except Exception:
        value = ""
    if value and value != current:
        session.headers["Device-Id"] = value
        _persist_device_id(_device_store_path(), value)
        return value
    return current or value


class SecondAuthRequired(RuntimeError):
    """学校要求短信二次验证；本异常携带仍可继续使用的有状态会话。"""

    def __init__(self, pending: "PendingSecondAuth") -> None:
        self.pending = pending
        message = "学校要求短信二次验证"
        if pending.phone:
            message += f"（手机 {mask_phone(pending.phone)}）"
        if pending.tip:
            message += f"：{pending.tip}"
        message += "；请在桌面端「自动获取 Token」时填写验证码。"
        super().__init__(message)


class SMSCodeRejected(RuntimeError):
    """验证码不对或已过期。"""


class SMSRateLimited(RuntimeError):
    """验证码发送太频繁 / 学校当天额度用尽。"""


class SMSPhoneUnbound(RuntimeError):
    """账号没有绑定手机号，或未配置手机号。"""


class SMSSessionExpired(RuntimeError):
    """二次认证会话已过期。"""


def mask_phone(phone: str) -> str:
    text = str(phone or "").strip()
    if not text:
        return ""
    if len(text) < 7:
        return "****"
    return text[:3] + "****" + text[-4:]


def _field_text(page: str, elem_id: str) -> str:
    """尽力提取页面元素文本；节点不存在或内容为空时返回空串。"""
    m = re.search(
        rf'<[^>]+\bid=["\']{re.escape(elem_id)}["\'][^>]*>(.*?)</[^>]+>',
        page,
        re.S | re.I,
    )
    if not m:
        return ""
    text = html.unescape(re.sub(r"<[^>]+>", "", m.group(1)))
    return re.sub(r"\s+", " ", text).strip()


def _parse_field(page: str, elem_id: str) -> str:
    """读取登录页隐藏字段，兼容单双引号和额外 HTML 属性。"""
    m = re.search(
        rf'<[^>]+\bid=["\']{re.escape(elem_id)}["\'][^>]*>(.*?)</[^>]+>',
        page,
        re.S | re.I,
    )
    if not m:
        raise RuntimeError(f"登录页缺少元素 #{elem_id}，页面结构可能已变化")
    return html.unescape(re.sub(r"<[^>]+>", "", m.group(1))).strip()


def _second_auth_info(page: str) -> dict[str, str] | None:
    """识别「校外 IP 短信二次验证」页。

    只认服务端渲染的两个信号（#sso-second=true 或 #second-auth-tip 非空），
    不按页面里是否出现「手机验证」字样判断——普通登录页的帮助文案也有这几个字。
    """
    flag = _field_text(page, "sso-second").lower()
    tip = _field_text(page, "second-auth-tip")
    if flag != "true" and not tip:
        return None
    return {
        "tip": tip,
        "phone": _field_text(page, "phone-number"),
        "user_id": _field_text(page, "second-auth-user-id"),
    }


def _login_error(page: str, status_code: int, final_url: str) -> str:
    """把服务端错误、验证码/风控拦截和协议变化区分开。"""
    for elem_id in ("login-error-msg", "riskMessage", "caLoginFailTip"):
        message = _field_text(page, elem_id)
        # 部分失败页会把中文错误码损坏成 U+FFFD，不能把乱码当作用户可读提示。
        if message and "\ufffd" not in message:
            return message

    code = _field_text(page, "login-error-code")
    code_hints = {
        "1030027": "账号或密码不正确",
        "1030028": "账号已锁定",
        "1030031": "账号或密码不正确",
        "1320007": "验证码已失效，请重新输入",
        "1320010": "验证码错误",
        "1330001": "账号触发风控，需要人工验证",
    }
    if code in code_hints:
        return code_hints[code]

    if _field_text(page, "captchaId") or _field_text(page, "netEaseCaptchaId"):
        return "学校要求图片验证码，无法自动完成；请稍后重试或改用免登 token"

    if status_code == 401:
        return "账号或密码不正确（服务器返回 401）"
    if "normalLoginForm" in page or urlsplit(final_url).hostname == "sso.fzu.edu.cn":
        return (
            "服务器返回了登录页但未提供错误详情，可能需要验证码或风控验证；"
            "请在浏览器中完成一次登录，或配置有效的免登 token"
        )
    return "登录流程未返回 token，登录协议可能已变化"


def _encrypt_password(croypto: str, password: str) -> str:
    cipher = AES.new(base64.b64decode(croypto), AES.MODE_ECB)
    return base64.b64encode(
        cipher.encrypt(pad(password.encode(), AES.block_size))
    ).decode()


def _extract_token(url: str):
    m = re.search(r"[?&]token=([A-Za-z0-9]{20,})", url)
    return m.group(1) if m else None


def _first_token(response: requests.Response) -> str:
    for hop in list(response.history) + [response]:
        token = _extract_token(hop.url)
        if token:
            return token
    return ""


def _sibling_origin(login_url: str) -> str:
    parts = urlsplit(login_url)
    return f"{parts.scheme}://{parts.netloc}"


def _csrf_headers() -> dict[str, str]:
    """复刻前端给 *protected* 接口加的双提交头。"""
    key = "".join(secrets.choice(CSRF_ALPHABET) for _ in range(32))
    encoded = base64.b64encode(key.encode()).decode()
    half = len(encoded) // 2
    digest = hashlib.md5((encoded[:half] + encoded + encoded[half:]).encode()).hexdigest()
    return {"Csrf-Key": key, "Csrf-Value": digest}


def _raw_code(value) -> int:
    try:
        return int(str(value).strip().strip('"'))
    except (TypeError, ValueError):
        return 0


def _error_code(payload: dict) -> int:
    """兼容错误码在 data.errorCode 与 message 两种真实响应形状。"""
    data = payload.get("data")
    if isinstance(data, dict):
        try:
            code = int(data.get("errorCode") or 0)
        except (TypeError, ValueError):
            code = 0
        if code:
            return code
    try:
        return int(str(payload.get("message") or "").strip())
    except (TypeError, ValueError):
        return 0


def _remaining_seconds(payload: dict) -> int:
    data = payload.get("data")
    if not isinstance(data, dict):
        return 0
    text = str(data.get("errorMessage") or "")
    try:
        inner = json.loads(text)
    except ValueError:
        return 0
    try:
        return int(inner.get("remaining") or 0)
    except (TypeError, ValueError, AttributeError):
        return 0


class PendingSecondAuth:
    """密码已通过、只等短信验证码的登录会话。

    必须复用创建它的 ``requests.Session`` 与 flowkey：CAS 把「密码已验证」记在
    服务端会话里，换一个会话再提交验证码等于换了个陌生人。
    """

    def __init__(
        self,
        session: requests.Session,
        login_url: str,
        service: str,
        *,
        phone: str = "",
        user_id: str = "",
        tip: str = "",
        flowkey: str = "",
    ) -> None:
        self.session = session
        self.login_url = login_url
        self.service = service
        self.phone = str(phone or "").strip()
        self.user_id = str(user_id or "").strip()
        self.tip = str(tip or "").strip()
        self.flowkey = str(flowkey or "").strip()
        self.sent_interval = DEFAULT_SEND_INTERVAL
        self.code_expire = DEFAULT_CODE_EXPIRE
        self.trust_device = True

    @property
    def masked_phone(self) -> str:
        return mask_phone(self.phone)

    def adopt_page(self, page: str, info: dict[str, str] | None = None) -> None:
        info = info or _second_auth_info(page) or {}
        # 页面上的手机号可能已打码；优先保留配置/首次取到的真实号码。
        page_phone = str(info.get("phone") or "").strip()
        if not self.phone and page_phone and "*" not in page_phone:
            self.phone = page_phone
        self.user_id = str(info.get("user_id") or self.user_id).strip()
        tip = str(info.get("tip") or "").strip()
        if tip:
            self.tip = tip
        self.flowkey = _field_text(page, "login-page-flowkey") or self.flowkey

    def _api_post(self, path: str, payload: dict) -> dict:
        if not self.phone:
            raise SMSPhoneUnbound("未配置手机号，无法接收短信验证码")
        headers = {"Content-Type": "application/json", "Referer": self.login_url}
        headers.update(_csrf_headers())
        try:
            response = self.session.post(
                _sibling_origin(self.login_url) + path,
                data=json.dumps(payload),
                headers=headers,
                timeout=20,
            )
        except requests.RequestException as exc:
            raise RuntimeError(f"短信接口请求失败：{exc}") from exc
        if response.status_code == 401 or '"message":"Unauthorized"' in response.text:
            raise RuntimeError("短信接口鉴权失败，请稍后重试")
        try:
            data = response.json()
        except ValueError as exc:
            raise RuntimeError("短信接口返回的不是 JSON，学校接口可能已变化") from exc
        return data if isinstance(data, dict) else {}

    def send_code(self) -> tuple[int, int]:
        """请求学校发送短信验证码，返回 (重发冷却秒数, 有效期秒数)。"""
        data = self._api_post(
            "/api/protected/sms/publicNoToken/sendSmsCode",
            {"phone": self.phone, "businessNo": SMS_BUSINESS_NO},
        )
        code = _raw_code(data.get("code"))
        body = data.get("data") if isinstance(data.get("data"), dict) else {}
        if code == 200 and body.get("result"):
            interval = body.get("sendInterval")
            expire = body.get("expireTime")
            if isinstance(interval, int) and interval > 0:
                self.sent_interval = interval
            if isinstance(expire, int) and expire > 0:
                self.code_expire = expire
            return self.sent_interval, self.code_expire

        error = _error_code(data)
        if error == 8000068 or 60008 == error:
            remaining = _remaining_seconds(data)
            if remaining:
                raise SMSRateLimited(f"验证码发送太频繁，还要等 {remaining} 秒才能重发")
            raise SMSRateLimited("验证码发送太频繁，请稍后再试")
        if error in {60008, 13001016, 10000001}:
            raise SMSRateLimited(
                "学校的短信通道拒绝了这次发送，通常是当天发送次数到顶或同一号码太频繁；"
                "过一会儿或明天再试"
            )
        if error == 1320010:
            raise SMSPhoneUnbound("该账号没有绑定手机号，短信验证走不通")
        if error == 1320012:
            raise RuntimeError("学校的短信发送服务暂时有问题（1320012），稍后再试")
        if code == 412:
            raise SMSRateLimited(
                "学校拒绝了这次发码（多半是同一号码或账号今天发得太多），"
                "过一会儿或明天再试"
            )
        raise RuntimeError(str(data.get("message") or f"发送验证码失败（code={code}）"))

    def _ticket_via_login_page(self) -> tuple[str, str]:
        try:
            response = self.session.get(
                self.login_url, params={"service": self.service}, timeout=20,
                allow_redirects=True,
            )
        except requests.RequestException:
            return "", ""
        _sync_device_cookie(self.session)
        return _first_token(response), response.text

    def _submit_sms_form(self, username: str, code: str) -> tuple[str, int, bool]:
        if not self.flowkey:
            return "", 0, True
        data = {
            "type": "smsLogin",
            "_eventId": "submit",
            "geolocation": "",
            "execution": self.flowkey,
            "username": username,
            "password": code,
            "trustDevice": "true" if self.trust_device else "false",
        }
        try:
            response = self.session.post(
                self.login_url,
                params={"service": self.service},
                data=data,
                headers={"Referer": self.login_url},
                timeout=20,
                allow_redirects=True,
            )
        except requests.RequestException:
            return "", 0, False
        _sync_device_cookie(self.session)
        token = _first_token(response)
        still_second = False
        info = _second_auth_info(response.text)
        if info:
            still_second = True
            if info.get("tip"):
                self.tip = info["tip"]
            self.adopt_page(response.text, info)
        return token, response.status_code, still_second

    def verify(self, code: str, trust_device: bool = True) -> str:
        """提交短信验证码，成功返回晚点名免登 token。

        ``trust_device=True`` 时在登录表单提交 ``trustDevice=true``，让学校把当前
        ``deviceID`` 记为可信设备，后续登录通常不再要求短信验证码。
        """
        self.trust_device = bool(trust_device)
        code = str(code or "").strip()
        if not code:
            raise SMSCodeRejected("验证码为空")
        data = self._api_post(
            "/api/protected/sms/checkTokenResult",
            {"phone": self.phone, "token": code, "delete": False},
        )
        error = _error_code(data)
        if error == 1320009:
            raise SMSCodeRejected("验证码不对或已过期，请重新输入")
        if error == 1320010:
            raise SMSPhoneUnbound("该账号没有绑定手机号，短信验证走不通")
        if _raw_code(data.get("code")) != 200:
            raise RuntimeError(str(data.get("message") or "校验验证码失败"))

        diagnostics: list[str] = []
        seen: set[str] = set()

        def submit_form() -> str:
            # 提交 smsLogin 表单，username 先手机号再退学号。
            for username in (self.phone, self.user_id):
                username = str(username or "").strip()
                if not username or username in seen:
                    continue
                seen.add(username)
                token, status, still_second = self._submit_sms_form(username, code)
                if token:
                    return token
                diagnostics.append(
                    f"username={mask_phone(username)} 的表单提交 HTTP {status}，"
                    f"仍返回二次认证页={still_second}"
                )
            return ""

        # 勾选「信任此设备」时先提交带 trustDevice=true 的登录表单，
        # 与学校前端一致：只有这次表单提交才会把 deviceID 记为可信设备。
        if self.trust_device:
            token = submit_form()
            if token:
                return token

        # 收尾一：已经认证的会话直接换票；顺手刷新 flowkey。
        token, page = self._ticket_via_login_page()
        if token:
            return token
        info = _second_auth_info(page)
        if info:
            self.adopt_page(page, info)

        # 收尾二：未勾选信任此设备时沿用旧顺序（换票失败后再提交表单）。
        if not self.trust_device:
            token = submit_form()
            if token:
                return token
        raise SMSSessionExpired(
            "验证码校验已通过，但换票没有成功"
            + (f"：{'；'.join(diagnostics)}" if diagnostics else "")
            + "。请重新获取 Token。"
        )


class LoginFlow:
    """一次登录尝试的状态机：密码 → （可选）短信 → token。"""

    def __init__(
        self,
        username: str,
        password: str,
        *,
        sso_base: str = SSO_BASE,
        service: str = SERVICE,
        phone: str = "",
    ) -> None:
        self.username = str(username or "").strip()
        self.password = password
        self.sso_base = sso_base or SSO_BASE
        self.service = service or SERVICE
        self.phone = str(phone or "").strip()
        self.device_id = _load_or_create_device_id()
        self.session = requests.Session()
        self.session.headers.update({"User-Agent": UA, "Device-Id": self.device_id})
        host = urlsplit(self.sso_base).hostname or "sso.fzu.edu.cn"
        self.session.cookies.set("deviceID", self.device_id, domain=host, path="/")
        if host != "sso.fzu.edu.cn":
            self.session.cookies.set(
                "deviceID", self.device_id, domain="sso.fzu.edu.cn", path="/"
            )
        self.pending: PendingSecondAuth | None = None

    def start(self) -> str | None:
        """返回 token；若需要短信验证则填充 ``pending`` 并返回 None。"""
        if not self.username or not self.password:
            raise RuntimeError("SSO 登录需要学号和密码")

        response = self.session.get(
            self.sso_base, params={"service": self.service}, timeout=15,
        )
        response.raise_for_status()
        self.device_id = _sync_device_cookie(self.session) or self.device_id
        page = response.text

        info = _second_auth_info(page)
        if info:
            self._adopt(info, page)
            return None

        croypto = _parse_field(page, "login-croypto")
        execution = _parse_field(page, "login-page-flowkey")
        data = {
            "type": "UsernamePassword",
            "_eventId": "submit",
            "geolocation": "",
            "execution": execution,
            "captcha_code": "",
            "croypto": croypto,
            "username": self.username,
            "password": _encrypt_password(croypto, self.password),
            "captcha_payload": _encrypt_password(croypto, "{}"),
        }
        origin = _sibling_origin(response.url)
        response = self.session.post(
            self.sso_base,
            params={"service": self.service},
            data=data,
            headers={"Referer": response.url, "Origin": origin},
            timeout=20,
            allow_redirects=True,
        )

        self.device_id = _sync_device_cookie(self.session) or self.device_id
        token = _first_token(response)
        if token:
            return token

        info = _second_auth_info(response.text)
        if info:
            self._adopt(info, response.text)
            return None

        hint = _login_error(response.text, response.status_code, response.url)
        raise RuntimeError(f"SSO 登录失败: {hint}")

    def _adopt(self, info: dict[str, str], page: str) -> None:
        self.pending = PendingSecondAuth(
            self.session,
            self.sso_base,
            self.service,
            phone=self.phone,
            user_id=info.get("user_id", ""),
            tip=info.get("tip", ""),
            flowkey=_field_text(page, "login-page-flowkey"),
        )
        self.pending.adopt_page(page, info)
        if not self.pending.flowkey:
            raise RuntimeError("二次认证页缺少 #login-page-flowkey，暂时无法提交验证码")


def login(
    username: str,
    password: str,
    *,
    sso_base: str = SSO_BASE,
    service: str = SERVICE,
    phone: str = "",
) -> str:
    """学号密码登录 SSO，返回晚点名免登 token。

    若学校要求短信验证，抛出 ``SecondAuthRequired``；桌面端应改用 ``LoginFlow``
    （见 desktop_app.py）以完成发码与验证码提交。
    """
    flow = LoginFlow(
        username, password, sso_base=sso_base, service=service, phone=phone,
    )
    token = flow.start()
    if token:
        return token
    assert flow.pending is not None
    raise SecondAuthRequired(flow.pending)
