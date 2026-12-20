"""结果推送：Server酱 Turbo / Windows 系统通知 / PushPlus / Bark / 企业微信机器人（旧配置兼容）。"""
import base64
import os
import subprocess

import requests


def notify(cfg: dict, title: str, content: str) -> bool:
    n = cfg.get("notify") or {}
    if n.get("enabled", True) is False:
        return False
    ntype = n.get("type", "none")

    try:
        if ntype == "serverchan":
            return _serverchan(n.get("serverchan_key", ""), title, content)
        if ntype == "windows":
            return _windows(title, content)
        if ntype == "pushplus":
            return _pushplus(n.get("pushplus_token", ""), title, content)
        if ntype == "bark":
            return _bark(n.get("bark_url", ""), title, content)
        if ntype == "wecom":
            return _wecom(n.get("wecom_webhook", ""), title, content)
    except Exception as e:  # 推送失败不影响签到主流程
        print(f"[notify] 推送异常：{e}")
    return False


def _serverchan(key: str, title: str, content: str) -> bool:
    if not key:
        return False
    r = requests.post(
        f"https://sctapi.ftqq.com/{key}.send",
        data={"title": title, "desp": content},
        timeout=15,
    )
    ok = r.status_code == 200 and r.json().get("code") == 0
    print(f"[notify] serverchan -> {ok}")
    return ok


_WINDOWS_TOAST_SCRIPT = r"""
$ErrorActionPreference = 'Stop'
try {
  # 托盘气泡由 Shell_NotifyIcon 投递，Win10/11 会转成系统通知，未注册应用也能显示。
  Add-Type -AssemblyName System.Windows.Forms
  Add-Type -AssemblyName System.Drawing
  $icon = New-Object System.Windows.Forms.NotifyIcon
  $icon.Icon = [System.Drawing.SystemIcons]::Information
  $icon.BalloonTipTitle = $env:FZU_TOAST_TITLE
  $icon.BalloonTipText = $env:FZU_TOAST_BODY
  $icon.Visible = $true
  $icon.ShowBalloonTip(10000)
  Start-Sleep -Seconds 6
  $icon.Dispose()
} catch {
  # 托盘不可用时再试 WinRT Toast。
  [Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] | Out-Null
  $xml = [Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02)
  $texts = $xml.GetElementsByTagName('text')
  $texts.Item(0).AppendChild($xml.CreateTextNode($env:FZU_TOAST_TITLE)) | Out-Null
  $texts.Item(1).AppendChild($xml.CreateTextNode($env:FZU_TOAST_BODY)) | Out-Null
  $toast = [Windows.UI.Notifications.ToastNotification]::new($xml)
  [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier($env:FZU_TOAST_APPID).Show($toast)
}
"""


def _windows(title: str, content: str) -> bool:
    """调用 Windows 通知中心；计划任务（无窗口）运行时同样可用。"""
    if os.name != "nt":
        return False
    encoded = base64.b64encode(_WINDOWS_TOAST_SCRIPT.encode("utf-16-le")).decode("ascii")
    env = dict(os.environ)
    env.update({
        "FZU_TOAST_APPID": "福大晚点名",
        "FZU_TOAST_TITLE": title[:60],
        "FZU_TOAST_BODY": content[:240],
    })
    flags = getattr(subprocess, "CREATE_NO_WINDOW", 0)
    result = subprocess.run(
        ["powershell", "-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden",
         "-EncodedCommand", encoded],
        env=env, capture_output=True, text=True, encoding="mbcs", errors="replace",
        timeout=30, creationflags=flags,
    )
    ok = result.returncode == 0
    print(f"[notify] windows -> {ok}")
    if not ok and result.stderr:
        print(f"[notify] windows 错误：{result.stderr.strip()[:300]}")
    return ok


def _pushplus(token: str, title: str, content: str) -> bool:
    if not token:
        return False
    r = requests.post(
        "https://www.pushplus.plus/send",
        json={"token": token, "title": title, "content": content},
        timeout=15,
    )
    ok = r.status_code == 200 and r.json().get("code") == 200
    print(f"[notify] pushplus -> {ok}")
    return ok


def _bark(url: str, title: str, content: str) -> bool:
    if not url:
        return False
    r = requests.post(url, json={"title": title, "body": content}, timeout=15)
    print(f"[notify] bark -> {r.status_code}")
    return r.status_code == 200


def _wecom(webhook: str, title: str, content: str) -> bool:
    if not webhook:
        return False
    r = requests.post(
        webhook,
        json={"msgtype": "text", "text": {"content": f"{title}\n{content}"}},
        timeout=15,
    )
    ok = r.status_code == 200 and r.json().get("errcode") == 0
    print(f"[notify] wecom -> {ok}")
    return ok
