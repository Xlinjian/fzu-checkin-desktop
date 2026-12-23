//! 结果推送：Server酱 Turbo / Windows 系统通知 / PushPlus / Bark / 企业微信机器人（旧配置兼容）。
//! 对应 `fzu-auto-checkin-main/src/notify.py`。

use std::process::Command;
use std::time::Duration;

use base64::{engine::general_purpose::STANDARD as B64, Engine};
use serde_json::{json, Value as JsonValue};
use serde_yaml::Value;

use crate::value::{yaml_get, yaml_str};

const WINDOWS_TOAST_SCRIPT: &str = r#"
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
"#;

fn client() -> reqwest::blocking::Client {
    reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap_or_else(|_| reqwest::blocking::Client::new())
}

pub fn notify(cfg: &Value, title: &str, content: &str) -> bool {
    let Some(n) = yaml_get(cfg, "notify") else {
        return false;
    };
    if let Some(Value::Bool(false)) = yaml_get(n, "enabled") {
        return false;
    }
    let ntype = {
        let t = yaml_str(n, "type");
        if t.trim().is_empty() {
            "none".to_string()
        } else {
            t.trim().to_string()
        }
    };
    let result = match ntype.as_str() {
        "serverchan" => serverchan(&yaml_str(n, "serverchan_key"), title, content),
        "windows" => windows_notify(title, content),
        "pushplus" => pushplus(&yaml_str(n, "pushplus_token"), title, content),
        "bark" => bark(&yaml_str(n, "bark_url"), title, content),
        "wecom" => wecom(&yaml_str(n, "wecom_webhook"), title, content),
        _ => Ok(false),
    };
    match result {
        Ok(ok) => ok,
        Err(e) => {
            println!("[notify] 推送异常：{e}");
            false
        }
    }
}

fn serverchan(key: &str, title: &str, content: &str) -> Result<bool, String> {
    let key = key.trim();
    if key.is_empty() {
        return Ok(false);
    }
    let response = client()
        .post(format!("https://sctapi.ftqq.com/{key}.send"))
        .form(&[("title", title), ("desp", content)])
        .send()
        .map_err(|e| e.to_string())?;
    let status = response.status().as_u16();
    let body: JsonValue = response.json().unwrap_or(JsonValue::Null);
    let ok = status == 200 && body.get("code").and_then(JsonValue::as_i64) == Some(0);
    println!("[notify] serverchan -> {ok}");
    Ok(ok)
}

fn run_powershell_encoded(encoded: &str, title: &str, content: &str) -> Result<(i32, String), String> {
    let mut command = Command::new("powershell");
    command.args([
        "-NoProfile",
        "-NonInteractive",
        "-WindowStyle",
        "Hidden",
        "-EncodedCommand",
        encoded,
    ]);
    command.env("FZU_TOAST_APPID", "福大晚点名");
    command.env("FZU_TOAST_TITLE", title.chars().take(60).collect::<String>());
    command.env("FZU_TOAST_BODY", content.chars().take(240).collect::<String>());
    command.stdout(std::process::Stdio::piped());
    command.stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = command.spawn().map_err(|e| e.to_string())?;
    let started = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if started.elapsed() > Duration::from_secs(30) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("Windows 通知命令超时".into());
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    Ok((
        output.status.code().unwrap_or(1),
        String::from_utf8_lossy(&output.stderr).to_string(),
    ))
}

fn windows_notify(title: &str, content: &str) -> Result<bool, String> {
    #[cfg(not(windows))]
    {
        let _ = (title, content);
        return Ok(false);
    }
    #[cfg(windows)]
    {
        let utf16: Vec<u8> = WINDOWS_TOAST_SCRIPT
            .encode_utf16()
            .flat_map(|u| u.to_le_bytes())
            .collect();
        let encoded = B64.encode(utf16);
        let (code, stderr) = run_powershell_encoded(&encoded, title, content)?;
        let ok = code == 0;
        println!("[notify] windows -> {ok}");
        if !ok && !stderr.trim().is_empty() {
            println!(
                "[notify] windows 错误：{}",
                stderr.trim().chars().take(300).collect::<String>()
            );
        }
        Ok(ok)
    }
}

fn pushplus(token: &str, title: &str, content: &str) -> Result<bool, String> {
    let token = token.trim();
    if token.is_empty() {
        return Ok(false);
    }
    let response = client()
        .post("https://www.pushplus.plus/send")
        .json(&json!({"token": token, "title": title, "content": content}))
        .send()
        .map_err(|e| e.to_string())?;
    let status = response.status().as_u16();
    let body: JsonValue = response.json().unwrap_or(JsonValue::Null);
    let ok = status == 200 && body.get("code").and_then(JsonValue::as_i64) == Some(200);
    println!("[notify] pushplus -> {ok}");
    Ok(ok)
}

fn bark(url: &str, title: &str, content: &str) -> Result<bool, String> {
    let url = url.trim();
    if url.is_empty() {
        return Ok(false);
    }
    let response = client()
        .post(url)
        .json(&json!({"title": title, "body": content}))
        .send()
        .map_err(|e| e.to_string())?;
    let status = response.status().as_u16();
    println!("[notify] bark -> {status}");
    Ok(status == 200)
}

fn wecom(webhook: &str, title: &str, content: &str) -> Result<bool, String> {
    let webhook = webhook.trim();
    if webhook.is_empty() {
        return Ok(false);
    }
    let response = client()
        .post(webhook)
        .json(&json!({"msgtype": "text", "text": {"content": format!("{title}\n{content}")}}))
        .send()
        .map_err(|e| e.to_string())?;
    let status = response.status().as_u16();
    let body: JsonValue = response.json().unwrap_or(JsonValue::Null);
    let ok = status == 200 && body.get("errcode").and_then(JsonValue::as_i64) == Some(0);
    println!("[notify] wecom -> {ok}");
    Ok(ok)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_returns_false() {
        let cfg: Value =
            serde_yaml::from_str("notify:\n  enabled: false\n  type: serverchan\n").unwrap();
        assert!(!notify(&cfg, "t", "c"));
    }

    #[test]
    fn none_type_returns_false() {
        let cfg: Value = serde_yaml::from_str("notify:\n  type: none\n").unwrap();
        assert!(!notify(&cfg, "t", "c"));
    }
}
