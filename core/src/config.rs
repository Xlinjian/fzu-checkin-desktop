//! 引擎配置加载与结构规范化，对应 `fzu-auto-checkin-main/src/config.py`。

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use regex::Regex;
use serde_yaml::{Mapping, Value};

use crate::value::{yaml_get, yaml_get_mut, yaml_str, yaml_to_text_trim};

pub const AMAP_PICKER: &str = "https://lbs.amap.com/tools/picker";
/// config.yaml 中加密手机号的存储前缀；解密后兼容旧的明文手机号。
pub const PHONE_ENC_PREFIX: &str = "enc:v1:";

/// 加密手机号：空值或已带前缀的值保持不变；明文手机号用与签到参数相同的
/// AES-128-CBC（PKCS7）+Base64 存盘，避免配置文件里出现明文手机号。
pub fn encrypt_phone(plain: &str) -> String {
    let text = plain.trim();
    if text.is_empty() || text.starts_with(PHONE_ENC_PREFIX) {
        return text.to_string();
    }
    format!("{PHONE_ENC_PREFIX}{}", crate::checkin::encrypt_text(text))
}

/// 解密 `enc:v1:` 前缀的手机号；明文或解密失败时原样返回。
pub fn decrypt_phone(value: &str) -> String {
    let text = value.trim();
    if let Some(rest) = text.strip_prefix(PHONE_ENC_PREFIX) {
        if let Ok(plain) = crate::checkin::decrypt(rest) {
            return plain;
        }
    }
    text.to_string()
}

fn phone_value_mut(cfg: &mut Value) -> Option<&mut Value> {
    yaml_get_mut(cfg, "user").and_then(|user| yaml_get_mut(user, "phone"))
}

/// 保存前把配置对象里的明文 `user.phone` 加密。
pub fn encrypt_phone_value(cfg: &mut Value) {
    if let Some(phone) = phone_value_mut(cfg) {
        if let Some(text) = phone.as_str() {
            let enc = encrypt_phone(text);
            if enc != text {
                *phone = Value::String(enc);
            }
        }
    }
}

/// 加载后把配置对象里的加密 `user.phone` 解密为内存明文（不写回文件）。
pub fn decrypt_phone_value(cfg: &mut Value) {
    if let Some(phone) = phone_value_mut(cfg) {
        if let Some(text) = phone.as_str() {
            let plain = decrypt_phone(text);
            if plain != text {
                *phone = Value::String(plain);
            }
        }
    }
}

/// 把 YAML 文本中加密的 `phone` 行还原为明文，仅用于界面里“显示原值”。
pub fn decrypt_phone_text(text: &str) -> String {
    let pattern = Regex::new(r#"^(\s*phone\s*:\s*)(['"]?)(enc:v1:[^'"\s#]+)(['"]?)(.*)$"#).unwrap();
    let mut output = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let (body, ending) = if let Some(stripped) = line.strip_suffix("\r\n") {
            (stripped, "\r\n")
        } else if let Some(stripped) = line.strip_suffix('\n') {
            (stripped, "\n")
        } else {
            (line, "")
        };
        let Some(caps) = pattern.captures(body) else {
            output.push_str(line);
            continue;
        };
        let plain = decrypt_phone(&caps[3]);
        if plain == caps[3] {
            output.push_str(line);
            continue;
        }
        output.push_str(&format!(
            "{}{}{}{}{}{}",
            &caps[1], &caps[2], plain, &caps[4], &caps[5], ending
        ));
    }
    output
}
const SCHEDULE_NUMERIC_KEYS: [&str; 3] = [
    "time_jitter_minutes",
    "max_wait_minutes",
    "tolerance_minutes",
];

fn warn(msg: &str) {
    println!("[config] 警告：{msg}");
}

fn type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) => {
            if n.is_i64() || n.is_u64() {
                "int"
            } else {
                "float"
            }
        }
        Value::String(_) => "str",
        Value::Sequence(_) => "list",
        Value::Mapping(_) => "dict",
        Value::Tagged(_) => "tagged",
    }
}

pub fn default_config_path() -> PathBuf {
    if let Ok(path) = std::env::var("FZU_CONFIG_PATH") {
        if !path.trim().is_empty() {
            return PathBuf::from(path);
        }
    }
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."));
    if exe_dir.join("config.yaml").is_file() || exe_dir.join("runtime").is_dir() {
        return exe_dir.join("config.yaml");
    }
    if let Ok(cwd) = std::env::current_dir() {
        if cwd.join("config.yaml").is_file() {
            return cwd.join("config.yaml");
        }
    }
    exe_dir.join("config.yaml")
}

fn coord(value: Option<&Value>) -> Option<f64> {
    let value = value?;
    match value {
        Value::Bool(_) => None,
        Value::Number(n) => n.as_f64(),
        Value::String(s) => {
            let text = s.trim();
            if text.is_empty() {
                None
            } else {
                text.parse::<f64>().ok()
            }
        }
        _ => None,
    }
}

fn hhmm_from_number(value: i64) -> Option<String> {
    if (0..=23 * 60 + 59).contains(&value) {
        return Some(format!("{:02}:{:02}", value / 60, value % 60));
    }
    if (0..=23 * 3600 + 59 * 60 + 59).contains(&value) {
        return Some(format!(
            "{:02}:{:02}",
            value / 3600,
            (value % 3600) / 60
        ));
    }
    None
}

fn normalize_locations(checkin: &Value) -> Vec<Value> {
    let Some(raw) = yaml_get(checkin, "locations") else {
        return Vec::new();
    };
    if raw.is_null() {
        return Vec::new();
    }
    let Some(items) = raw.as_sequence() else {
        warn(&format!(
            "checkin.locations 应该是列表（每项一个坐标点），当前写成了 {}，本次忽略该段，改用 checkin.longitude / latitude。正确写法：\n        locations:\n          - longitude: \"119.20463\"\n            latitude: \"26.04920\"\n            actual_location: \"旗山校区 福建省福州市闽侯县乌龙江北大道2号靠近福州大学旗山校区生活区X号楼\"",
            type_name(raw)
        ));
        return Vec::new();
    };
    let mut good = Vec::new();
    let mut dropped = Vec::new();
    for (idx, item) in items.iter().enumerate() {
        let valid = item.is_mapping()
            && coord(yaml_get(item, "longitude")).is_some()
            && coord(yaml_get(item, "latitude")).is_some();
        if valid {
            good.push(item.clone());
        } else {
            dropped.push((idx + 1).to_string());
        }
    }
    if !dropped.is_empty() {
        warn(&format!(
            "checkin.locations 第 {} 项没有可用经纬度（每项都要有 longitude / latitude，且是纯数字），已忽略这些项。坐标来源：{}",
            dropped.join("、"),
            AMAP_PICKER
        ));
    }
    good
}

fn normalize_schedule(raw: Option<&Value>) -> Mapping {
    let Some(raw) = raw else {
        return Mapping::new();
    };
    if raw.is_null() {
        return Mapping::new();
    }
    if !raw.is_mapping() {
        warn(&format!(
            "checkin.schedule 应该是一个映射（key: value），当前写成了 {}，本次忽略该段，按默认时刻 [\"21:35\"] 签到。",
            type_name(raw)
        ));
        return Mapping::new();
    }
    let mut sched = raw.as_mapping().unwrap().clone();

    if sched.contains_key(Value::String("times".into())) {
        let times = sched.get(Value::String("times".into())).cloned().unwrap();
        match &times {
            Value::String(text) => {
                warn(&format!(
                    "checkin.schedule.times 应该是列表，例如 times: [\"21:35\", \"22:10\"]，当前是字符串 {:?}，本次忽略该项，按默认时刻 [\"21:35\"] 签到。",
                    text
                ));
                sched.remove(Value::String("times".into()));
            }
            Value::Number(n) if n.is_i64() || n.is_u64() => {
                let number = n.as_i64().unwrap_or(0);
                if let Some(fixed) = hhmm_from_number(number) {
                    warn(&format!(
                        "checkin.schedule.times 写成了未加引号的 {fixed}，被 YAML 当成数字 {number}；已按 [\"{fixed}\"] 修复，建议写成 times: [\"{fixed}\"]（务必加引号）。"
                    ));
                    sched.insert(
                        Value::String("times".into()),
                        Value::Sequence(vec![Value::String(fixed)]),
                    );
                } else {
                    warn(&format!(
                        "checkin.schedule.times 的值 {number} 无法还原成时刻，本次忽略该项，按默认时刻 [\"21:35\"] 签到。"
                    ));
                    sched.remove(Value::String("times".into()));
                }
            }
            Value::Sequence(seq) => {
                let mut items = Vec::new();
                let mut dropped = Vec::new();
                for item in seq {
                    if item.is_string() {
                        items.push(item.clone());
                    } else if let Some(number) = item.as_i64().filter(|_| !item.is_bool()) {
                        if let Some(fixed) = hhmm_from_number(number) {
                            warn(&format!(
                                "checkin.schedule.times 里的 {number} 是未加引号的时刻（YAML 60 进制整数），已还原成 \"{fixed}\"；建议写成 [\"21:35\", \"22:10\"] 这样带引号的形式。"
                            ));
                            items.push(Value::String(fixed));
                        } else {
                            dropped.push(format!("{item:?}"));
                        }
                    } else {
                        dropped.push(format!("{item:?}"));
                    }
                }
                if !dropped.is_empty() {
                    warn(&format!(
                        "checkin.schedule.times 里这些值不是 HH:MM 字符串，已忽略：{}。正确写法：times: [\"21:35\", \"22:10\"]",
                        dropped.join("、")
                    ));
                }
                sched.insert(Value::String("times".into()), Value::Sequence(items));
            }
            _ => {
                warn(&format!(
                    "checkin.schedule.times 类型不对（{}），本次忽略该项，按默认时刻 [\"21:35\"] 签到。",
                    type_name(&times)
                ));
                sched.remove(Value::String("times".into()));
            }
        }
    }

    for key in ["window_start", "window_end"] {
        if let Some(value) = sched.get(Value::String(key.into())).cloned() {
            if let Some(number) = value.as_i64().filter(|_| !value.is_bool()) {
                if let Some(fixed) = hhmm_from_number(number) {
                    warn(&format!(
                        "checkin.schedule.{key} 写成了未加引号的 {fixed}（YAML 解析成 {number}），已还原；建议写成 {key}: \"{fixed}\"。"
                    ));
                    sched.insert(Value::String(key.into()), Value::String(fixed));
                } else {
                    warn(&format!(
                        "checkin.schedule.{key} 的值 {number} 不像时刻，本次忽略该项，使用默认窗口。"
                    ));
                    sched.remove(Value::String(key.into()));
                }
            }
        }
    }

    for key in SCHEDULE_NUMERIC_KEYS {
        let Some(value) = sched.get(Value::String(key.into())).cloned() else {
            continue;
        };
        let ok = match &value {
            Value::Bool(_) => false,
            Value::Number(_) => true,
            Value::String(s) => s.trim().parse::<f64>().is_ok(),
            _ => false,
        };
        if !ok {
            warn(&format!(
                "checkin.schedule.{key} 应该是数字，当前是 {}，已忽略该项，使用默认值。",
                match &value {
                    Value::String(s) => format!("{s:?}"),
                    other => format!("{other:?}"),
                }
            ));
            sched.remove(Value::String(key.into()));
        }
    }
    sched
}

fn normalize_checkin(cfg: &mut Value) -> Result<(), String> {
    let raw = yaml_get(cfg, "checkin").cloned();
    let checkin_ok = raw.as_ref().map(|v| v.is_mapping()).unwrap_or(false);
    if !checkin_ok {
        if let Some(v) = raw.as_ref().filter(|v| !v.is_null()) {
            warn(&format!(
                "checkin 段应该是一个映射（key: value），当前写成了 {}，已按空段处理。",
                type_name(v)
            ));
        }
        if let Some(map) = cfg.as_mapping_mut() {
            map.insert(Value::String("checkin".into()), Value::Mapping(Mapping::new()));
        }
    }
    let checkin = yaml_get(cfg, "checkin").unwrap();
    let locations_normalized = yaml_get(checkin, "locations").map(|_| normalize_locations(checkin));
    let schedule_normalized = yaml_get(checkin, "schedule").map(|v| normalize_schedule(Some(v)));

    if let Some(normalized) = locations_normalized {
        if let Some(slot) = yaml_get_mut(cfg, "checkin").and_then(|c| yaml_get_mut(c, "locations")) {
            *slot = Value::Sequence(normalized);
        }
    }
    if let Some(normalized) = schedule_normalized {
        if let Some(slot) = yaml_get_mut(cfg, "checkin").and_then(|c| yaml_get_mut(c, "schedule")) {
            *slot = Value::Mapping(normalized);
        }
    }

    let checkin = yaml_get(cfg, "checkin").unwrap();
    let locations_non_empty = yaml_get(checkin, "locations")
        .and_then(Value::as_sequence)
        .map(|s| !s.is_empty())
        .unwrap_or(false);
    let single_ok = coord(yaml_get(checkin, "longitude")).is_some()
        && coord(yaml_get(checkin, "latitude")).is_some();
    let takeover = yaml_get(cfg, "fmaa")
        .map(|f| yaml_str(f, "mode") == "takeover")
        .unwrap_or(false);
    if locations_non_empty || single_ok || takeover {
        return Ok(());
    }

    let mut message = String::from(
        "签到位置没配好：checkin 段里既没有可用的 longitude / latitude，也没有非空的 locations 列表，无法打卡。\n",
    );
    message.push_str(&format!(
        "  坐标来源：高德坐标拾取器 {AMAP_PICKER}\n  搜\"福州大学旗山校区\"或直接点选你的宿舍楼 → 复制\"经度,纬度\"\n"
    ));
    message.push_str(
        "写法一 · 单点（旧配置，最小可用）：\n  checkin:\n    longitude: \"119.20463\"\n    latitude: \"26.04920\"\n    actual_location: \"旗山校区 福建省福州市闽侯县乌龙江北大道2号靠近福州大学旗山校区生活区X号楼\"\n写法二 · 位置池（多个位置随机挑一个，需要每项都有坐标）：\n  checkin:\n    locations:\n      - longitude: \"119.20463\"\n        latitude: \"26.04920\"\n        actual_location: \"旗山校区 福建省福州市闽侯县乌龙江北大道2号靠近福州大学旗山校区生活区X号楼\"\n        weight: 1\n      - longitude: \"119.20510\"\n        latitude: \"26.04880\"\n        actual_location: \"旗山校区 福建省福州市闽侯县乌龙江北大道2号靠近福州大学旗山校区教学楼\"",
    );
    for key in ["longitude", "latitude"] {
        if let Some(value) = yaml_get(checkin, key) {
            let text = yaml_to_text_trim(value);
            if !text.is_empty() && coord(Some(value)).is_none() {
                message.push_str(&format!(
                    "\n  × 当前 {key} = {} 不是数字（坐标要纯数字，用引号包起来更稳妥）",
                    format!("{value:?}")
                ));
            }
        }
    }
    Err(message)
}

fn harden_config_file(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let Ok(meta) = fs::metadata(path) else {
            return;
        };
        let mode = meta.permissions().mode() & 0o777;
        if mode & 0o077 == 0 {
            return;
        }
        match fs::set_permissions(path, fs::Permissions::from_mode(0o600)) {
            Ok(_) => {
                println!(
                    "[config] 已把 {} 的权限从 {:o} 收紧到 600",
                    path.file_name().and_then(|n| n.to_str()).unwrap_or("config.yaml"),
                    mode
                );
            }
            Err(e) => {
                println!(
                    "[config] 警告：{} 当前权限 {:o}，同机其他账号可以读到里面的明文密码；自动收紧失败（{}），请手动执行 chmod 600 {}",
                    path.display(),
                    mode,
                    e,
                    path.display()
                );
            }
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

pub fn load_config(path: Option<&Path>) -> Result<Value, String> {
    let path = path.map(Path::to_path_buf).unwrap_or_else(default_config_path);
    if !path.exists() {
        return Err("缺少 config.yaml：请先 `cp config.example.yaml config.yaml` 并填写真实值。".to_string());
    }
    harden_config_file(&path);
    let text = fs::read_to_string(&path)
        .map_err(|e| format!("无法读取配置文件：{e}"))?;
    let mut cfg: Value = serde_yaml::from_str(&text).map_err(|e| {
        format!("config.yaml 不是合法的 YAML，请按报错的位置修一下缩进/引号：\n{e}")
    })?;
    if !cfg.is_mapping() {
        return Err(
            "config.yaml 内容为空或顶层结构不对：顶层应该是 user / checkin / vacation / notify 这些配置段，请对照 config.example.yaml 检查缩进。".to_string(),
        );
    }

    if !yaml_get(&cfg, "user").map(|v| v.is_mapping()).unwrap_or(false) {
        yaml_get_mut(&mut cfg, "user").map(|u| *u = Value::Mapping(Mapping::new()));
        if yaml_get(&cfg, "user").is_none() {
            if let Some(map) = cfg.as_mapping_mut() {
                map.insert(Value::String("user".into()), Value::Mapping(Mapping::new()));
            }
        }
    }
    decrypt_phone_value(&mut cfg);
    let fmaa_ok = yaml_get(&cfg, "fmaa")
        .map(|f| f.is_mapping())
        .unwrap_or(true);
    let fmaa_mode = yaml_get(&cfg, "fmaa")
        .and_then(|f| {
            if f.is_mapping() {
                Some(yaml_str(f, "mode"))
            } else {
                None
            }
        })
        .unwrap_or_else(|| "disabled".to_string());
    let fmaa_mode = if fmaa_mode.is_empty() {
        "disabled".to_string()
    } else {
        fmaa_mode
    };
    if !fmaa_ok || !["disabled", "fallback", "fallback_skip_sms", "takeover"].contains(&fmaa_mode.as_str()) {
        return Err("FMAA 模式配置错误，请在桌面端重新选择。".to_string());
    }
    let login = yaml_get(&cfg, "fmaa")
        .and_then(|f| f.as_mapping())
        .map(|m| {
            m.get(Value::String("login".into()))
                .map(|v| {
                    if v.as_str().map(|s| s.trim().is_empty()).unwrap_or(true) && v.is_null()
                        || v.as_str().map(|s| s.trim().is_empty()).unwrap_or(false)
                    {
                        "quick".to_string()
                    } else {
                        match v {
                            Value::String(s) => s.clone(),
                            _ => "quick".to_string(),
                        }
                    }
                })
                .unwrap_or_else(|| "quick".to_string())
        })
        .unwrap_or_else(|| "quick".to_string());
    if !["quick", "password"].contains(&login.as_str()) {
        return Err("FMAA 登录方式配置错误。".to_string());
    }

    let preview = std::env::var("FZU_FMAA_PREVIEW").unwrap_or_default() == "1";
    if !preview && fmaa_mode != "takeover" {
        let user = yaml_get(&cfg, "user").unwrap();
        let token = yaml_str(user, "token");
        let username = yaml_str(user, "username");
        let password = yaml_str(user, "password");
        if !( !token.trim().is_empty()
            || (!username.trim().is_empty() && !password.is_empty()) )
        {
            return Err(
                "config.yaml 认证信息不全：请至少配置 user.token，或同时配置 user.username / user.password（智汇福大 App 登录账号）。".to_string(),
            );
        }
    }

    if !preview {
        normalize_checkin(&mut cfg)?;
    }

    if let Some(map) = cfg.as_mapping_mut() {
        map.insert(
            Value::String("_config_path".into()),
            Value::String(path.to_string_lossy().to_string()),
        );
    }
    Ok(cfg)
}

/// 把新 token 写回 config.yaml；保留引号格式与行尾注释，写前备份。
pub fn save_token(cfg: &Value, token: &str) -> bool {
    let Some(path) = yaml_get(cfg, "_config_path").and_then(Value::as_str) else {
        return false;
    };
    let path = PathBuf::from(path);
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) => {
            println!("token 回写失败（不影响本次运行）: {e}");
            return false;
        }
    };
    let pattern = Regex::new(r#"(?m)^(\s*token\s*:\s*)(?:"[^"]*"|'[^']*'|[^#\r\n]*)(.*)$"#).unwrap();
    let quoted = serde_json::to_string(token).unwrap_or_else(|_| format!("\"{token}\""));
    if !pattern.is_match(&text) {
        println!("token 回写失败：config.yaml 中未找到 token 字段");
        return false;
    }
    let replaced = pattern.replacen(&text, 1, |caps: &regex::Captures| {
        format!("{}{}{}", &caps[1], quoted, &caps[2])
    });
    let backup = path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("backups")
        .join("config.previous.yaml");
    if let Some(parent) = backup.parent() {
        if let Err(e) = fs::create_dir_all(parent) {
            println!("token 回写失败（不影响本次运行）: {e}");
            return false;
        }
    }
    if let Err(e) = fs::copy(&path, &backup) {
        println!("token 回写失败（不影响本次运行）: {e}");
        return false;
    }
    let temporary = path.with_file_name(format!(
        "{}.token.tmp",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("config.yaml")
    ));
    let result = (|| -> std::io::Result<()> {
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(&temporary)?;
        file.write_all(replaced.as_bytes())?;
        file.flush()?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, &path)
    })();
    let _ = fs::remove_file(&temporary);
    match result {
        Ok(_) => {
            println!("新 token 已回写 config.yaml");
            true
        }
        Err(e) => {
            println!("token 回写失败（不影响本次运行）: {e}");
            false
        }
    }
}

/// 把任意路径的配置写回（供配置保存/更新状态使用）。
pub fn write_config_atomic(path: &Path, content: &str) -> std::io::Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let temporary = path.with_file_name(format!(
        "{}.tmp",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("config.yaml")
    ));
    let mut file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&temporary)?;
    file.write_all(content.as_bytes())?;
    file.flush()?;
    file.sync_all()?;
    drop(file);
    let result = fs::rename(&temporary, path);
    let _ = fs::remove_file(&temporary);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hhmm_from_number_roundtrip() {
        assert_eq!(hhmm_from_number(1295).as_deref(), Some("21:35"));
        assert_eq!(hhmm_from_number(1260).as_deref(), Some("21:00"));
        assert_eq!(hhmm_from_number(999999), None);
    }

    #[test]
    fn unquoted_time_gets_fixed() {
        let yaml = "checkin:\n  longitude: '119.2'\n  latitude: '26.0'\n  schedule:\n    times: 1295\n";
        let cfg: Value = serde_yaml::from_str(yaml).unwrap();
        let sched = normalize_schedule(yaml_get(&cfg, "checkin").unwrap().get("schedule"));
        let times = sched.get("times").unwrap().as_sequence().unwrap();
        assert_eq!(times[0].as_str(), Some("21:35"));
    }

    #[test]
    fn token_write_preserves_comment() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.yaml");
        fs::write(
            &path,
            "user:\n  token: \"old\" # keep me\n  username: '1'\n  password: p\ncheckin:\n  longitude: '119'\n  latitude: '26'\n",
        )
        .unwrap();
        let cfg: Value = serde_yaml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        let mut cfg = cfg;
        if let Some(map) = cfg.as_mapping_mut() {
            map.insert(
                Value::String("_config_path".into()),
                Value::String(path.to_string_lossy().to_string()),
            );
        }
        assert!(save_token(&cfg, "newtoken"));
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("token: \"newtoken\" # keep me"));
        assert!(dir.path().join("backups/config.previous.yaml").is_file());
    }
    #[test]
    fn phone_encrypt_roundtrip_and_text() {
        let enc = encrypt_phone("13800138000");
        assert!(enc.starts_with(PHONE_ENC_PREFIX));
        assert!(!enc.contains("13800138000"));
        assert_eq!(decrypt_phone(&enc), "13800138000");
        assert_eq!(decrypt_phone("13800138000"), "13800138000");
        assert_eq!(encrypt_phone(""), "");
        assert_eq!(encrypt_phone(&enc), enc);
        let text = format!("user:\n  phone: '{enc}' # note\n  username: '1'\n");
        let plain = decrypt_phone_text(&text);
        assert!(plain.contains("phone: '13800138000' # note"));
        assert!(!plain.contains(PHONE_ENC_PREFIX));
        let mut cfg: Value =
            serde_yaml::from_str(&format!("user:\n  phone: {enc}\n")).unwrap();
        decrypt_phone_value(&mut cfg);
        assert_eq!(
            yaml_get(&cfg, "user").unwrap().get("phone").and_then(Value::as_str),
            Some("13800138000")
        );
        encrypt_phone_value(&mut cfg);
        let phone = yaml_get(&cfg, "user")
            .unwrap()
            .get("phone")
            .and_then(Value::as_str)
            .unwrap()
            .to_string();
        assert!(phone.starts_with(PHONE_ENC_PREFIX));
        assert_eq!(decrypt_phone(&phone), "13800138000");
    }

}
