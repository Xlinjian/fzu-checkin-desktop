//! 智汇福大 SSO（sso.fzu.edu.cn）自动登录，对应 `fzu-auto-checkin-main/src/login.py`。
//! 支持密码加密提交、302 链路 token 提取、短信二次验证（发码/校验/换票）。

use std::collections::HashSet;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::{engine::general_purpose::STANDARD as B64, Engine};
use md5::{Digest, Md5};
use rand::Rng;
use regex::Regex;
use reqwest::blocking::Client;
use reqwest::cookie::Jar;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, LOCATION, SET_COOKIE};
use reqwest::redirect::Policy;
use serde_json::{json, Value as JsonValue};
use url::Url;

use crate::checkin::encrypt_ecb;

pub const SSO_BASE: &str = "https://sso.fzu.edu.cn/login";
pub const SERVICE: &str = "https://yzsxg.fzu.edu.cn/livecloud/project/fzu/attn/oauth2/callback.action";
pub const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36";
pub const SMS_BUSINESS_NO: &str = "0008";
pub const DEFAULT_SEND_INTERVAL: i64 = 120;
pub const DEFAULT_CODE_EXPIRE: i64 = 300;
pub const CSRF_ALPHABET: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

#[derive(Debug)]
pub enum LoginError {
    Message(String),
    SecondAuthRequired(Box<PendingSecondAuth>),
    SmsCodeRejected(String),
    SmsRateLimited(String),
    SmsPhoneUnbound(String),
    SmsSessionExpired(String),
}

impl fmt::Display for LoginError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoginError::Message(m)
            | LoginError::SmsCodeRejected(m)
            | LoginError::SmsRateLimited(m)
            | LoginError::SmsPhoneUnbound(m)
            | LoginError::SmsSessionExpired(m) => write!(f, "{m}"),
            LoginError::SecondAuthRequired(pending) => {
                let mut message = "学校要求短信二次验证".to_string();
                if !pending.phone.is_empty() {
                    message.push_str(&format!("（手机 {}）", mask_phone(&pending.phone)));
                }
                if !pending.tip.is_empty() {
                    message.push_str(&format!("：{}", pending.tip));
                }
                message.push_str("；请在桌面端「自动获取 Token」时填写验证码。");
                message.push_str("（若已连接校园网仍出现此提示，请关闭系统代理/VPN 后重试。）");
                write!(f, "{message}")
            }
        }
    }
}

impl std::error::Error for LoginError {}

impl LoginError {
    pub fn message(&self) -> String {
        match self {
            LoginError::Message(m)
            | LoginError::SmsCodeRejected(m)
            | LoginError::SmsRateLimited(m)
            | LoginError::SmsPhoneUnbound(m)
            | LoginError::SmsSessionExpired(m) => m.clone(),
            LoginError::SecondAuthRequired(p) => p.message(),
        }
    }
    pub fn is_second_auth(&self) -> bool {
        matches!(self, LoginError::SecondAuthRequired(_))
    }
}

pub fn mask_phone(phone: &str) -> String {
    let text = phone.trim();
    if text.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = text.chars().collect();
    if chars.len() < 7 {
        return "****".to_string();
    }
    let head: String = chars[..3].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}****{tail}")
}

/// 校验并规范化短信接收手机号：仅允许 11 位大陆手机号数字。
pub fn validate_phone(phone: &str) -> Result<String, String> {
    let text: String = phone.chars().filter(|c| !c.is_whitespace() && *c != '-').collect();
    if text.is_empty() {
        return Err("请填写接收短信的手机号".into());
    }
    if !text.chars().all(|c| c.is_ascii_digit()) {
        return Err("手机号只能包含数字".into());
    }
    if text.len() != 11 || !text.starts_with('1') {
        return Err(format!("手机号应为 11 位数字（当前 {} 位）", text.chars().count()));
    }
    Ok(text)
}

// ============ 小型 HTML / 数字工具 ============

fn field_text(page: &str, elem_id: &str) -> String {
    let escaped = regex::escape(elem_id);
    let pattern = format!(
        r#"(?is)<[^>]+\bid=["']{escaped}["'][^>]*>(.*?)</[^>]+>"#
    );
    let Ok(re) = Regex::new(&pattern) else {
        return String::new();
    };
    let Some(caps) = re.captures(page) else {
        return String::new();
    };
    let inner = &caps[1];
    let no_tags = Regex::new(r"(?s)<[^>]*>").unwrap().replace_all(inner, "");
    let text = html_escape::decode_html_entities(&no_tags);
    Regex::new(r"\s+")
        .unwrap()
        .replace_all(text.trim(), " ")
        .trim()
        .to_string()
}

fn parse_field(page: &str, elem_id: &str) -> Result<String, LoginError> {
    let escaped = regex::escape(elem_id);
    let pattern = format!(
        r#"(?is)<[^>]+\bid=["']{escaped}["'][^>]*>(.*?)</[^>]+>"#
    );
    let re = Regex::new(&pattern).map_err(|e| LoginError::Message(e.to_string()))?;
    let Some(caps) = re.captures(page) else {
        return Err(LoginError::Message(format!(
            "登录页缺少元素 #{elem_id}，页面结构可能已变化"
        )));
    };
    let no_tags = Regex::new(r"(?s)<[^>]*>")
        .unwrap()
        .replace_all(&caps[1], "");
    let text = html_escape::decode_html_entities(&no_tags);
    Ok(text.trim().to_string())
}

#[derive(Debug, Clone, Default)]
pub struct SecondAuthInfo {
    pub tip: String,
    pub phone: String,
    pub user_id: String,
}

fn second_auth_info(page: &str) -> Option<SecondAuthInfo> {
    let flag = field_text(page, "sso-second").to_lowercase();
    let tip = field_text(page, "second-auth-tip");
    if flag != "true" && tip.is_empty() {
        return None;
    }
    Some(SecondAuthInfo {
        tip,
        phone: field_text(page, "phone-number"),
        user_id: field_text(page, "second-auth-user-id"),
    })
}

fn login_error(page: &str, status_code: u16, final_url: &str) -> String {
    for elem_id in ["login-error-msg", "riskMessage", "caLoginFailTip"] {
        let message = field_text(page, elem_id);
        if !message.is_empty() && !message.contains('\u{fffd}') {
            return message;
        }
    }
    let code = field_text(page, "login-error-code");
    let hint = match code.as_str() {
        "1030027" | "1030031" => Some("账号或密码不正确"),
        "1030028" => Some("账号已锁定"),
        "1320007" => Some("验证码已失效，请重新输入"),
        "1320010" => Some("验证码错误"),
        "1330001" => Some("账号触发风控，需要人工验证"),
        _ => None,
    };
    if let Some(h) = hint {
        return h.to_string();
    }
    if !field_text(page, "captchaId").is_empty() || !field_text(page, "netEaseCaptchaId").is_empty() {
        return "学校要求图片验证码，无法自动完成；请稍后重试或改用免登 token".into();
    }
    if status_code == 401 {
        return "账号或密码不正确（服务器返回 401）".into();
    }
    let host = Url::parse(final_url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_string()))
        .unwrap_or_default();
    if page.contains("normalLoginForm") || host == "sso.fzu.edu.cn" {
        return "服务器返回了登录页但未提供错误详情，可能需要验证码或风控验证；请在浏览器中完成一次登录，或配置有效的免登 token".into();
    }
    "登录流程未返回 token，登录协议可能已变化".into()
}

fn extract_token(url: &str) -> Option<String> {
    let re = Regex::new(r"[?&]token=([A-Za-z0-9]{20,})").unwrap();
    re.captures(url).map(|c| c[1].to_string())
}

fn first_token(response: &HttpResponse) -> Option<String> {
    response.urls.iter().find_map(|url| extract_token(url))
}

fn sibling_origin(login_url: &str) -> String {
    match Url::parse(login_url) {
        Ok(url) => {
            let host = url.host_str().unwrap_or("");
            match url.port() {
                Some(port) => format!("{}://{}:{}", url.scheme(), host, port),
                None => format!("{}://{}", url.scheme(), host),
            }
        }
        Err(_) => login_url.to_string(),
    }
}

fn csrf_headers() -> Vec<(&'static str, String)> {
    let mut rng = rand::thread_rng();
    let key: String = (0..32)
        .map(|_| {
            let idx = rng.gen_range(0..CSRF_ALPHABET.len());
            CSRF_ALPHABET.as_bytes()[idx] as char
        })
        .collect();
    let encoded = B64.encode(key.as_bytes());
    let half = encoded.len() / 2;
    let combined = format!("{}{}{}", &encoded[..half], encoded, &encoded[half..]);
    let digest = hex::encode(Md5::digest(combined.as_bytes()));
    vec![("Csrf-Key", key), ("Csrf-Value", digest)]
}

fn raw_code(value: Option<&JsonValue>) -> i64 {
    match value {
        Some(JsonValue::Number(n)) => n.as_i64().unwrap_or(0),
        Some(JsonValue::String(s)) => s
            .trim()
            .trim_matches('"')
            .parse::<i64>()
            .unwrap_or(0),
        _ => 0,
    }
}

fn error_code(payload: &JsonValue) -> i64 {
    if let Some(data) = payload.get("data").and_then(JsonValue::as_object) {
        let code = raw_code(data.get("errorCode"));
        if code != 0 {
            return code;
        }
    }
    payload
        .get("message")
        .and_then(|v| match v {
            JsonValue::String(s) => s.trim().parse::<i64>().ok(),
            JsonValue::Number(n) => n.as_i64(),
            _ => None,
        })
        .unwrap_or(0)
}

fn remaining_seconds(payload: &JsonValue) -> i64 {
    let Some(data) = payload.get("data").and_then(JsonValue::as_object) else {
        return 0;
    };
    let Some(text) = data.get("errorMessage").map(|v| match v {
        JsonValue::String(s) => s.clone(),
        other => other.to_string(),
    }) else {
        return 0;
    };
    let Ok(inner) = serde_json::from_str::<JsonValue>(&text) else {
        return 0;
    };
    inner
        .get("remaining")
        .and_then(|v| match v {
            JsonValue::Number(n) => n.as_i64(),
            JsonValue::String(s) => s.trim().parse::<i64>().ok(),
            _ => None,
        })
        .unwrap_or(0)
}

// ============ 可信设备（deviceID）持久化 ============

const DEVICE_FILE_NAME: &str = "login-device.json";

/// 设备标识保存位置：项目目录内的 `data/login-device.json`，不写到项目目录之外。
fn device_store_path() -> PathBuf {
    if let Ok(root) = std::env::var("FZU_PROJECT_ROOT") {
        let root = root.trim();
        if !root.is_empty() {
            return PathBuf::from(root).join("data").join(DEVICE_FILE_NAME);
        }
    }
    let config_path = crate::config::default_config_path();
    let root = config_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    root.join("data").join(DEVICE_FILE_NAME)
}

fn valid_device_id(value: &str) -> bool {
    let value = value.trim();
    !value.is_empty()
        && value.len() <= 256
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn read_device_id(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    let data: JsonValue = serde_json::from_str(&text).ok()?;
    let value = data.get("device_id")?.as_str()?.trim().to_string();
    valid_device_id(&value).then_some(value)
}

fn generate_device_id() -> String {
    let mut rng = rand::thread_rng();
    const HEX: &[u8; 16] = b"0123456789abcdef";
    (0..32)
        .map(|_| HEX[rng.gen_range(0..HEX.len())] as char)
        .collect()
}

fn persist_device_id(path: &Path, device_id: &str) {
    if let Some(parent) = path.parent() {
        if fs::create_dir_all(parent).is_err() {
            return;
        }
    }
    let payload = json!({
        "device_id": device_id,
        "updated_at": chrono::Local::now().to_rfc3339(),
    });
    let temporary = path.with_extension("json.tmp");
    if fs::write(&temporary, payload.to_string()).is_err() {
        return;
    }
    if fs::rename(&temporary, path).is_err() {
        let _ = fs::remove_file(path);
        let _ = fs::rename(&temporary, path);
    }
    let _ = fs::remove_file(&temporary);
}

fn load_or_create_device(path: &Path) -> String {
    if let Some(existing) = read_device_id(path) {
        return existing;
    }
    let created = generate_device_id();
    persist_device_id(path, &created);
    created
}

fn cookie_origin(login_url: &str) -> Option<Url> {
    let mut url = Url::parse(login_url).ok()?;
    url.set_path("/");
    url.set_query(None);
    url.set_fragment(None);
    Some(url)
}

// ============ HTTP 会话（手动重定向以保留 token 历史） ============

#[derive(Debug)]
pub struct HttpResponse {
    pub status: u16,
    pub url: String,
    pub urls: Vec<String>,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct HttpSession {
    client: Client,
    ua: String,
    device_id: Arc<Mutex<String>>,
    device_file: Option<PathBuf>,
}

#[allow(dead_code)]
fn build_headers(pairs: &[(&str, &str)]) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for (k, v) in pairs {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(v),
        ) {
            headers.insert(name, value);
        }
    }
    headers
}

impl HttpSession {
    pub fn new(ua: &str) -> Result<Self, LoginError> {
        Self::new_with_base(ua, None)
    }

    fn new_with_base(ua: &str, login_url: Option<&str>) -> Result<Self, LoginError> {
        let path = device_store_path();
        let device_id = load_or_create_device(&path);
        Self::with_device(ua, &device_id, Some(path), login_url)
    }

    fn with_device(
        ua: &str,
        device_id: &str,
        device_file: Option<PathBuf>,
        login_url: Option<&str>,
    ) -> Result<Self, LoginError> {
        // 统一认证与短信接口必须直连：不走系统/环境变量里的代理（Clash、加速器、
        // 内网代理等），否则校园网用户会被代理成校外出口 IP，被学校判定为「非校内 IP」
        // 而强制弹出短信二次验证。校园网直连 sso.fzu.edu.cn 才是校内出口。
        let jar = Arc::new(Jar::default());
        let cookie = format!("deviceID={device_id}; Path=/");
        if let Some(origin) = Url::parse("https://sso.fzu.edu.cn/").ok() {
            jar.add_cookie_str(&cookie, &origin);
        }
        if let Some(origin) = login_url.and_then(cookie_origin) {
            if origin.host_str() != Some("sso.fzu.edu.cn") {
                jar.add_cookie_str(&cookie, &origin);
            }
        }
        let client = Client::builder()
            .redirect(Policy::none())
            .cookie_provider(jar)
            .no_proxy()
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| LoginError::Message(format!("HTTP 会话初始化失败：{e}")))?;
        Ok(HttpSession {
            client,
            ua: ua.to_string(),
            device_id: Arc::new(Mutex::new(device_id.to_string())),
            device_file,
        })
    }

    fn current_device_id(&self) -> String {
        self.device_id
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    fn capture_device_cookie(&self, response: &reqwest::blocking::Response) {
        for value in response.headers().get_all(SET_COOKIE) {
            let Ok(text) = value.to_str() else {
                continue;
            };
            for part in text.split(';') {
                let part = part.trim();
                let Some((name, val)) = part.split_once('=') else {
                    continue;
                };
                if !name.trim().eq_ignore_ascii_case("deviceID") {
                    continue;
                }
                let val = val.trim().trim_matches('"');
                if !valid_device_id(val) || val == self.current_device_id() {
                    continue;
                }
                if let Ok(mut guard) = self.device_id.lock() {
                    *guard = val.to_string();
                }
                if let Some(path) = &self.device_file {
                    persist_device_id(path, val);
                }
            }
        }
    }

    fn request_follow(
        &self,
        method: &str,
        url: &str,
        params: &[(&str, &str)],
        form: Option<&[(&str, &str)]>,
        json_body: Option<&JsonValue>,
        headers: &[(&str, &str)],
        timeout_secs: u64,
    ) -> Result<HttpResponse, LoginError> {
        let mut current_url = match Url::parse(url) {
            Ok(mut u) => {
                if !params.is_empty() {
                    let mut pairs = u.query_pairs_mut();
                    for (k, v) in params {
                        pairs.append_pair(k, v);
                    }
                }
                u
            }
            Err(e) => return Err(LoginError::Message(format!("无效 URL：{e}"))),
        };
        let mut current_method = method.to_string();
        let mut urls = Vec::new();
        for _ in 0..10 {
            let mut req = self
                .client
                .request(
                    reqwest::Method::from_bytes(current_method.as_bytes()).unwrap(),
                    current_url.clone(),
                )
                .timeout(Duration::from_secs(timeout_secs))
                .header("User-Agent", &self.ua);
            let device_id = self.current_device_id();
            let mut all_headers = headers.to_vec();
            all_headers.push(("Referer", current_url.as_str()));
            if !device_id.is_empty() {
                all_headers.push(("Device-Id", device_id.as_str()));
            }
            for (k, v) in &all_headers {
                req = req.header(*k, *v);
            }
            if current_method == "POST" {
                if let Some(form_data) = form {
                    req = req.form(form_data);
                } else if let Some(body) = json_body {
                    req = req
                        .header("Content-Type", "application/json")
                        .body(body.to_string());
                }
            }
            let response = req.send().map_err(|e| {
                LoginError::Message(format!("请求 {current_url} 失败：{e}"))
            })?;
            self.capture_device_cookie(&response);
            let status = response.status().as_u16();
            let location = response.headers().get(LOCATION).cloned();
            let final_url = response.url().to_string();
            urls.push(final_url.clone());
            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                if let Some(loc) = location {
                    let loc_str = loc.to_str().unwrap_or("").to_string();
                    let next_url = current_url
                        .join(&loc_str)
                        .map_err(|e| LoginError::Message(format!("重定向地址无效：{e}")))?;
                    if status == 303 || ((status == 301 || status == 302) && current_method == "POST") {
                        current_method = "GET".to_string();
                    }
                    current_url = next_url;
                    continue;
                }
            }
            let text = response
                .text()
                .map_err(|e| LoginError::Message(format!("读取响应失败：{e}")))?;
            return Ok(HttpResponse {
                status,
                url: final_url,
                urls,
                text,
            });
        }
        Err(LoginError::Message("重定向次数过多".into()))
    }

    pub fn get(
        &self,
        url: &str,
        params: &[(&str, &str)],
        headers: &[(&str, &str)],
        timeout_secs: u64,
    ) -> Result<HttpResponse, LoginError> {
        self.request_follow("GET", url, params, None, None, headers, timeout_secs)
    }

    pub fn post_form(
        &self,
        url: &str,
        params: &[(&str, &str)],
        form: &[(&str, &str)],
        headers: &[(&str, &str)],
        timeout_secs: u64,
    ) -> Result<HttpResponse, LoginError> {
        self.request_follow("POST", url, params, Some(form), None, headers, timeout_secs)
    }

    pub fn post_json(
        &self,
        url: &str,
        payload: &JsonValue,
        headers: &[(&str, &str)],
        timeout_secs: u64,
    ) -> Result<HttpResponse, LoginError> {
        self.request_follow("POST", url, &[], None, Some(payload), headers, timeout_secs)
    }
}

// ============ 短信二次验证会话 ============

#[derive(Debug, Clone)]
pub struct PendingSecondAuth {
    pub session: HttpSession,
    pub login_url: String,
    pub service: String,
    pub phone: String,
    pub user_id: String,
    pub tip: String,
    pub flowkey: String,
    pub sent_interval: i64,
    pub code_expire: i64,
    pub trust_device: bool,
}

impl PendingSecondAuth {
    pub fn message(&self) -> String {
        let mut message = "学校要求短信二次验证".to_string();
        if !self.phone.is_empty() {
            message.push_str(&format!("（手机 {}）", mask_phone(&self.phone)));
        }
        if !self.tip.is_empty() {
            message.push_str(&format!("：{}", self.tip));
        }
        message.push_str("；请在桌面端「自动获取 Token」时填写验证码。");
        message.push_str("（若已连接校园网仍出现此提示，请关闭系统代理/VPN 后重试。）");
        message
    }

    /// 修改接收短信的手机号（仅更新当前会话后续发码/校验使用的号码）。
    pub fn update_phone(&mut self, phone: &str) -> Result<(), LoginError> {
        let normalized = validate_phone(phone).map_err(LoginError::Message)?;
        self.phone = normalized;
        Ok(())
    }

    pub fn masked_phone(&self) -> String {
        mask_phone(&self.phone)
    }

    pub fn adopt_page(&mut self, page: &str, info: Option<&SecondAuthInfo>) {
        let info = info.cloned().unwrap_or_else(|| {
            second_auth_info(page).unwrap_or_default()
        });
        let page_phone = info.phone.trim().to_string();
        if self.phone.is_empty() && !page_phone.is_empty() && !page_phone.contains('*') {
            self.phone = page_phone;
        }
        if !info.user_id.trim().is_empty() {
            self.user_id = info.user_id.trim().to_string();
        }
        let tip = info.tip.trim().to_string();
        if !tip.is_empty() {
            self.tip = tip;
        }
        let flow = field_text(page, "login-page-flowkey");
        if !flow.is_empty() {
            self.flowkey = flow;
        }
    }

    fn api_post(&self, path: &str, payload: &JsonValue) -> Result<JsonValue, LoginError> {
        if self.phone.is_empty() {
            return Err(LoginError::SmsPhoneUnbound(
                "未配置手机号，无法接收短信验证码".into(),
            ));
        }
        let csrf = csrf_headers();
        let mut headers: Vec<(&str, &str)> = vec![
            ("Content-Type", "application/json"),
            ("Referer", self.login_url.as_str()),
        ];
        for (k, v) in &csrf {
            headers.push((k, v.as_str()));
        }
        let url = format!("{}{}", sibling_origin(&self.login_url), path);
        let response = self
            .session
            .post_json(&url, payload, &headers, 20)
            .map_err(|e| LoginError::Message(format!("短信接口请求失败：{}", e.message())))?;
        if response.status == 401 || response.text.contains(r#""message":"Unauthorized""#) {
            return Err(LoginError::Message(
                "短信接口鉴权失败，请稍后重试".into(),
            ));
        }
        match serde_json::from_str::<JsonValue>(&response.text) {
            Ok(v) if v.is_object() => Ok(v),
            Ok(_) => Ok(json!({})),
            Err(_) => Err(LoginError::Message(
                "短信接口返回的不是 JSON，学校接口可能已变化".into(),
            )),
        }
    }

    /// 请求学校发送短信验证码，返回 (重发冷却秒数, 有效期秒数)。
    pub fn send_code(&mut self) -> Result<(i64, i64), LoginError> {
        let data = self.api_post(
            "/api/protected/sms/publicNoToken/sendSmsCode",
            &json!({"phone": self.phone, "businessNo": SMS_BUSINESS_NO}),
        )?;
        let code = raw_code(data.get("code"));
        let body = data
            .get("data")
            .and_then(JsonValue::as_object)
            .cloned()
            .unwrap_or_default();
        let result_truthy = body
            .get("result")
            .map(|v| match v {
                JsonValue::Bool(b) => *b,
                JsonValue::Number(n) => n.as_i64().unwrap_or(0) != 0,
                JsonValue::String(s) => !s.is_empty() && s != "false" && s != "0",
                _ => false,
            })
            .unwrap_or(false);
        if code == 200 && result_truthy {
            if let Some(interval) = body.get("sendInterval").and_then(JsonValue::as_i64) {
                if interval > 0 {
                    self.sent_interval = interval;
                }
            }
            if let Some(expire) = body.get("expireTime").and_then(JsonValue::as_i64) {
                if expire > 0 {
                    self.code_expire = expire;
                }
            }
            return Ok((self.sent_interval, self.code_expire));
        }
        let error = error_code(&data);
        if error == 8000068 || error == 60008 {
            let remaining = remaining_seconds(&data);
            if remaining > 0 {
                return Err(LoginError::SmsRateLimited(format!(
                    "验证码发送太频繁，还要等 {remaining} 秒才能重发"
                )));
            }
            return Err(LoginError::SmsRateLimited(
                "验证码发送太频繁，请稍后再试".into(),
            ));
        }
        if [60008, 13001016, 10000001].contains(&error) {
            return Err(LoginError::SmsRateLimited(
                "学校的短信通道拒绝了这次发送，通常是当天发送次数到顶或同一号码太频繁；过一会儿或明天再试".into(),
            ));
        }
        if error == 1320010 {
            return Err(LoginError::SmsPhoneUnbound(
                "该账号没有绑定手机号，短信验证走不通".into(),
            ));
        }
        if error == 1320012 {
            return Err(LoginError::Message(
                "学校的短信发送服务暂时有问题（1320012），稍后再试".into(),
            ));
        }
        if code == 412 {
            return Err(LoginError::SmsRateLimited(
                "学校拒绝了这次发码（多半是同一号码或账号今天发得太多），过一会儿或明天再试".into(),
            ));
        }
        Err(LoginError::Message(
            data.get("message")
                .and_then(JsonValue::as_str)
                .map(ToString::to_string)
                .unwrap_or_else(|| format!("发送验证码失败（code={code}）")),
        ))
    }

    fn ticket_via_login_page(&self) -> (Option<String>, String) {
        match self
            .session
            .get(&self.login_url, &[("service", &self.service)], &[], 20)
        {
            Ok(resp) => (first_token(&resp), resp.text),
            Err(_) => (None, String::new()),
        }
    }

    fn submit_sms_form(&mut self, username: &str, code: &str) -> (Option<String>, u16, bool) {
        if self.flowkey.is_empty() {
            return (None, 0, true);
        }
        let trust_flag = if self.trust_device { "true" } else { "false" };
        let form = [
            ("type", "smsLogin"),
            ("_eventId", "submit"),
            ("geolocation", ""),
            ("execution", self.flowkey.as_str()),
            ("username", username),
            ("password", code),
            ("trustDevice", trust_flag),
        ];
        let referer = self.login_url.clone();
        let headers = [("Referer", referer.as_str())];
        let response = match self.session.post_form(
            &self.login_url,
            &[("service", self.service.as_str())],
            &form,
            &headers,
            20,
        ) {
            Ok(r) => r,
            Err(_) => return (None, 0, false),
        };
        let token = first_token(&response);
        let mut still_second = false;
        if let Some(info) = second_auth_info(&response.text) {
            still_second = true;
            if !info.tip.is_empty() {
                self.tip = info.tip.clone();
            }
            self.adopt_page(&response.text, Some(&info));
        }
        (token, response.status, still_second)
    }

    /// 提交短信验证码，成功返回晚点名免登 token。
    /// `trust_device=true` 时提交 `trustDevice=true`，让学校把本机记为可信设备。
    pub fn verify_with(&mut self, code: &str, trust_device: bool) -> Result<String, LoginError> {
        self.trust_device = trust_device;
        self.verify(code)
    }

    /// 提交短信验证码，成功返回晚点名免登 token。
    pub fn verify(&mut self, code: &str) -> Result<String, LoginError> {
        let code = code.trim();
        if code.is_empty() {
            return Err(LoginError::SmsCodeRejected("验证码为空".into()));
        }
        if self.phone.trim().is_empty() {
            return Err(LoginError::SmsPhoneUnbound(
                "未配置手机号，无法校验短信验证码".into(),
            ));
        }
        let data = self.api_post(
            "/api/protected/sms/checkTokenResult",
            &json!({"phone": self.phone, "token": code, "delete": false}),
        )?;
        let error = error_code(&data);
        if error == 1320009 {
            return Err(LoginError::SmsCodeRejected(
                "验证码不对或已过期，请核对短信后重新输入".into(),
            ));
        }
        if error == 1320010 {
            return Err(LoginError::SmsPhoneUnbound(
                "该账号没有绑定手机号，短信验证走不通".into(),
            ));
        }
        if raw_code(data.get("code")) != 200 {
            let message = data
                .get("message")
                .and_then(|v| match v {
                    JsonValue::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
                    JsonValue::Number(n) => Some(n.to_string()),
                    _ => None,
                })
                .or_else(|| {
                    data.get("data")
                        .and_then(|d| d.get("errorMessage"))
                        .and_then(JsonValue::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .map(|s| s.trim().to_string())
                });
            let detail = match message {
                Some(m) => format!("校验验证码失败（{}）：{}", raw_code(data.get("code")), m),
                None => format!("校验验证码失败（HTTP code={}，错误码 {error}）", raw_code(data.get("code"))),
            };
            return Err(LoginError::Message(detail));
        }

        let mut diagnostics: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let submit_form = |this: &mut Self,
                           code: &str,
                           diagnostics: &mut Vec<String>,
                           seen: &mut HashSet<String>|
         -> Option<String> {
            for username in [this.phone.clone(), this.user_id.clone()] {
                let username = username.trim().to_string();
                if username.is_empty() || !seen.insert(username.clone()) {
                    continue;
                }
                let (token, status, still_second) = this.submit_sms_form(&username, code);
                if let Some(token) = token {
                    return Some(token);
                }
                diagnostics.push(format!(
                    "username={} 的表单提交 HTTP {status}，仍返回二次认证页={still_second}",
                    mask_phone(&username)
                ));
            }
            None
        };

        // 勾选「信任此设备」时先提交带 trustDevice=true 的登录表单，
        // 与学校前端一致：只有这次表单提交才会把 deviceID 记为可信设备。
        if self.trust_device {
            if let Some(token) = submit_form(self, code, &mut diagnostics, &mut seen) {
                return Ok(token);
            }
        }

        let (token, page) = self.ticket_via_login_page();
        if let Some(token) = token {
            return Ok(token);
        }
        if let Some(info) = second_auth_info(&page) {
            self.adopt_page(&page, Some(&info));
        }

        if !self.trust_device {
            if let Some(token) = submit_form(self, code, &mut diagnostics, &mut seen) {
                return Ok(token);
            }
        }
        Err(LoginError::SmsSessionExpired(format!(
            "验证码校验已通过，但换票没有成功{}。请重新获取 Token。",
            if diagnostics.is_empty() {
                String::new()
            } else {
                format!("：{}", diagnostics.join("；"))
            }
        )))
    }
}

// ============ 登录状态机 ============

pub struct LoginFlow {
    pub username: String,
    pub password: String,
    pub sso_base: String,
    pub service: String,
    pub phone: String,
    pub session: HttpSession,
    pub pending: Option<PendingSecondAuth>,
}

impl LoginFlow {
    pub fn new(
        username: &str,
        password: &str,
        sso_base: Option<&str>,
        service: Option<&str>,
        phone: Option<&str>,
    ) -> Result<Self, LoginError> {
        let sso_base = sso_base
            .filter(|s| !s.is_empty())
            .unwrap_or(SSO_BASE)
            .to_string();
        let session = HttpSession::new_with_base(UA, Some(&sso_base))?;
        Ok(LoginFlow {
            username: username.trim().to_string(),
            password: password.to_string(),
            sso_base,
            service: service
                .filter(|s| !s.is_empty())
                .unwrap_or(SERVICE)
                .to_string(),
            phone: phone.unwrap_or("").trim().to_string(),
            session,
            pending: None,
        })
    }

    /// 返回 token；若需要短信验证则填充 `pending` 并返回 Ok(None)。
    pub fn start(&mut self) -> Result<Option<String>, LoginError> {
        if self.username.is_empty() || self.password.is_empty() {
            return Err(LoginError::Message("SSO 登录需要学号和密码".into()));
        }
        let response = self
            .session
            .get(
                &self.sso_base,
                &[("service", self.service.as_str())],
                &[],
                15,
            )
            .map_err(|e| LoginError::Message(e.message()))?;
        if let Some(token) = first_token(&response) {
            // 会话已认证（例如刚完成短信验证后再次登录）：CAS 直接 302 带出 token。
            return Ok(Some(token));
        }
        if response.status >= 400 {
            return Err(LoginError::Message(format!(
                "SSO 登录页返回 HTTP {}",
                response.status
            )));
        }
        let page = response.text.clone();
        if let Some(info) = second_auth_info(&page) {
            self.adopt(&info, &page)?;
            return Ok(None);
        }
        let croypto = parse_field(&page, "login-croypto")?;
        let execution = parse_field(&page, "login-page-flowkey")?;
        let encrypted_password =
            encrypt_ecb(&croypto, &self.password).map_err(LoginError::Message)?;
        let captcha_payload = encrypt_ecb(&croypto, "{}").map_err(LoginError::Message)?;
        let form = [
            ("type", "UsernamePassword".to_string()),
            ("_eventId", "submit".to_string()),
            ("geolocation", String::new()),
            ("execution", execution),
            ("captcha_code", String::new()),
            ("croypto", croypto),
            ("username", self.username.clone()),
            ("password", encrypted_password),
            ("captcha_payload", captcha_payload),
        ];
        let form_refs: Vec<(&str, &str)> = form
            .iter()
            .map(|(k, v)| (*k, v.as_str()))
            .collect();
        let origin = sibling_origin(&response.url);
        let referer = response.url.clone();
        let headers = [("Referer", referer.as_str()), ("Origin", origin.as_str())];
        let response = self
            .session
            .post_form(
                &self.sso_base,
                &[("service", self.service.as_str())],
                &form_refs,
                &headers,
                20,
            )
            .map_err(|e| LoginError::Message(e.message()))?;
        if let Some(token) = first_token(&response) {
            return Ok(Some(token));
        }
        if let Some(info) = second_auth_info(&response.text) {
            self.adopt(&info, &response.text)?;
            return Ok(None);
        }
        let hint = login_error(&response.text, response.status, &response.url);
        Err(LoginError::Message(format!("SSO 登录失败: {hint}")))
    }

    fn adopt(&mut self, info: &SecondAuthInfo, page: &str) -> Result<(), LoginError> {
        let flowkey = field_text(page, "login-page-flowkey");
        let mut pending = PendingSecondAuth {
            session: self.session.clone(),
            login_url: self.sso_base.clone(),
            service: self.service.clone(),
            phone: self.phone.clone(),
            user_id: info.user_id.clone(),
            tip: info.tip.clone(),
            flowkey,
            sent_interval: DEFAULT_SEND_INTERVAL,
            code_expire: DEFAULT_CODE_EXPIRE,
            trust_device: true,
        };
        pending.adopt_page(page, Some(info));
        if pending.flowkey.is_empty() {
            return Err(LoginError::Message(
                "二次认证页缺少 #login-page-flowkey，暂时无法提交验证码".into(),
            ));
        }
        self.pending = Some(pending);
        Ok(())
    }
}

/// 学号密码登录 SSO，返回晚点名免登 token；需要短信验证时返回错误携带会话。
pub fn login(
    username: &str,
    password: &str,
    sso_base: Option<&str>,
    service: Option<&str>,
    phone: Option<&str>,
) -> Result<String, LoginError> {
    let mut flow = LoginFlow::new(username, password, sso_base, service, phone)?;
    match flow.start()? {
        Some(token) => Ok(token),
        None => match flow.pending.take() {
            Some(pending) => Err(LoginError::SecondAuthRequired(Box::new(pending))),
            None => Err(LoginError::Message(
                "登录流程结束但既没有 Token，也没有进入短信验证".into(),
            )),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_phone() {
        assert_eq!(mask_phone("13800138000"), "138****8000");
        assert_eq!(mask_phone("123"), "****");
        assert_eq!(mask_phone(""), "");
    }

    #[test]
    fn parses_hidden_fields() {
        let page = r#"<input id="login-croypto" value="x"><div id="login-error-msg"> 账号或密码不正确 </div><span id="sso-second">false</span>"#;
        assert_eq!(field_text(page, "login-error-msg"), "账号或密码不正确");
        assert_eq!(parse_field(page, "missing").unwrap_err().message(), "登录页缺少元素 #missing，页面结构可能已变化");
        assert!(second_auth_info(page).is_none());
    }

    #[test]
    fn extracts_token_from_redirect_urls() {
        let resp = HttpResponse {
            status: 200,
            url: "https://example/index.action?token=ABCDEFGHIJKLMNOPQRSTUVWX".into(),
            urls: vec![
                "https://sso.fzu.edu.cn/login".into(),
                "https://example/callback.action?ticket=ST-1".into(),
                "https://example/index.action?token=ABCDEFGHIJKLMNOPQRSTUVWX".into(),
            ],
            text: String::new(),
        };
        assert_eq!(first_token(&resp).as_deref(), Some("ABCDEFGHIJKLMNOPQRSTUVWX"));
    }

    #[test]
    fn error_code_reads_both_shapes() {
        let a = json!({"data": {"errorCode": "8000068"}, "message": "ok"});
        assert_eq!(error_code(&a), 8000068);
        let b = json!({"message": "1320009"});
        assert_eq!(error_code(&b), 1320009);
    }

    #[test]
    fn validate_phone_requires_11_digits() {
        assert_eq!(validate_phone(" 138-0013-8000 ").unwrap(), "13800138000");
        assert!(validate_phone("").is_err());
        assert!(validate_phone("1380013800").is_err());
        assert!(validate_phone("23800138000").is_err());
        assert!(validate_phone("1380013800a").is_err());
    }

    #[test]
    fn pending_second_auth_updates_phone() {
        let session = HttpSession::with_device(UA, "testdevice", None, None).unwrap();
        let mut pending = PendingSecondAuth {
            session,
            login_url: "https://sso.fzu.edu.cn/login".into(),
            service: SERVICE.into(),
            phone: "13900139000".into(),
            user_id: "20230001".into(),
            tip: String::new(),
            flowkey: "flow".into(),
            sent_interval: DEFAULT_SEND_INTERVAL,
            code_expire: DEFAULT_CODE_EXPIRE,
            trust_device: true,
        };
        assert_eq!(pending.masked_phone(), "139****9000");
        pending.update_phone("13800138000").unwrap();
        assert_eq!(pending.phone, "13800138000");
        assert!(pending.update_phone("123").is_err());
        assert_eq!(pending.phone, "13800138000");
    }

    #[test]
    fn device_id_is_persisted_and_reused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data").join(DEVICE_FILE_NAME);
        let first = load_or_create_device(&path);
        assert_eq!(first.len(), 32);
        assert!(first.chars().all(|c| c.is_ascii_hexdigit()));
        assert!(path.is_file());
        let second = load_or_create_device(&path);
        assert_eq!(first, second);
        // 文件损坏时重新生成有效标识
        fs::write(&path, "not json").unwrap();
        let third = load_or_create_device(&path);
        assert_eq!(third.len(), 32);
        assert_ne!(third, "not json");
    }

    #[test]
    fn sibling_origin_strips_path() {
        assert_eq!(
            sibling_origin("https://sso.fzu.edu.cn/login"),
            "https://sso.fzu.edu.cn"
        );
    }
}
