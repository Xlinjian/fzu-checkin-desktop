//! 配置读取、脱敏、校验与安全保存，对应 `desktop/config_store.py`。

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use chrono::NaiveDate;
use regex::Regex;
use serde_yaml::{Mapping, Value};

use super::local_source::ENGINE_DIR_NAME;
use crate::value::{get_path, set_path, yaml_get, yaml_to_text};

pub const MASK: &str = "••••";
pub const SENSITIVE_KEYS: [&str; 8] = [
    "token",
    "password",
    "cookie",
    "phone",
    "serverchan_key",
    "pushplus_token",
    "bark_url",
    "wecom_webhook",
];

/// 首次缺少 config.yaml 或新增空白配置时使用的初始内容。
/// 只包含具体 YAML 配置项，不包含注释、说明或模板标记。
pub const DEFAULT_CONFIG_YAML: &str = r#"fmaa:
  mode: disabled
  login: quick
  instance: "1"
  auto_detect: true
  address: ""
  adb_path: ""
  mumu_path: ""
  launch_on_failure: true
  restart_adb_server: true
  restart_adb_process: false
  minimize_emulator: false
  shutdown_after: false
user:
  token: ""
  cookie: ""
  phone: ""
  username: ""
  password: ""
checkin:
  longitude: ""
  latitude: ""
  actual_location: ""
  locations: []
  jitter_radius_m: 200
  location_jitter_m: ""
  schedule:
    window_start: "21:00"
    window_end: "23:59"
    times: ["21:35", "21:50"]
    time_jitter_minutes: 0
    max_wait_minutes: 12
    tolerance_minutes: 5
vacation:
  enabled: false
  notify: false
  skip_ranges: []
notify:
  enabled: false
  type: "none"
  serverchan_key: ""
  pushplus_token: ""
  bark_url: ""
  wecom_webhook: ""
"#;

#[derive(Debug, Clone)]
pub struct ConfigError(pub String);

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}
impl std::error::Error for ConfigError {}

pub fn project_root() -> PathBuf {
    if let Ok(root) = std::env::var("FZU_PROJECT_ROOT") {
        if !root.trim().is_empty() {
            return PathBuf::from(root);
        }
    }
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(dir) = &exe_dir {
        candidates.push(dir.clone());
        let mut cursor = dir.as_path();
        for _ in 0..4 {
            if let Some(parent) = cursor.parent() {
                candidates.push(parent.to_path_buf());
                cursor = parent;
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd);
    }
    for candidate in &candidates {
        if candidate.join("desktop").is_dir()
            || (candidate.join("config.yaml").is_file() && candidate.join("bin").is_dir())
        {
            return candidate.clone();
        }
    }
    if let Some(dir) = exe_dir {
        return dir;
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

pub fn default_config_path(root: Option<&Path>) -> PathBuf {
    root.map(Path::to_path_buf)
        .unwrap_or_else(project_root)
        .join("config.yaml")
}

pub fn seed_config_if_missing(path: &Path, _bundle_dir: Option<&Path>) -> bool {
    if path.exists() {
        return false;
    }
    let result = (|| -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let temporary = path.with_file_name(format!(
            "{}.seed",
            path.file_name().and_then(|n| n.to_str()).unwrap_or("config.yaml")
        ));
        fs::write(&temporary, DEFAULT_CONFIG_YAML)?;
        fs::rename(&temporary, path)?;
        Ok(())
    })();
    match result {
        Ok(_) => true,
        Err(_) => {
            let temporary = path.with_file_name(format!(
                "{}.seed",
                path.file_name().and_then(|n| n.to_str()).unwrap_or("config.yaml")
            ));
            let _ = fs::remove_file(temporary);
            false
        }
    }
}

pub fn read_config(path: &Path) -> Result<(Value, String), ConfigError> {
    let text = fs::read_to_string(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            ConfigError(format!("找不到配置文件：{}", path.display()))
        } else {
            ConfigError(format!("无法读取配置文件：{e}"))
        }
    })?;
    let mut value: Value = serde_yaml::from_str(&text)
        .map_err(|e| ConfigError(format!("YAML 格式有误：\n{e}")))?;
    if value.is_null() {
        value = Value::Mapping(Mapping::new());
    }
    if !value.is_mapping() {
        return Err(ConfigError("config.yaml 顶层必须是键值映射。".into()));
    }
    decrypt_phone_in_place(&mut value);
    Ok((value, text))
}

fn decrypt_phone_in_place(value: &mut Value) {
    crate::config::decrypt_phone_value(value);
}

fn section<'a>(cfg: &'a Value, key: &str) -> Option<&'a Mapping> {
    yaml_get(cfg, key).and_then(Value::as_mapping)
}

fn as_text(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::Bool(b)) => {
            if *b {
                "True".into()
            } else {
                "False".into()
            }
        }
        Some(Value::String(s)) => s.trim().to_string(),
        Some(other) => yaml_to_text(other).trim().to_string(),
    }
}

fn coord(value: Option<&Value>) -> Option<f64> {
    let value = value?;
    if value.is_bool() {
        return None;
    }
    let number = match value {
        Value::Number(n) => n.as_f64()?,
        Value::String(s) => s.trim().parse::<f64>().ok()?,
        _ => return None,
    };
    if !(-180.0..=180.0).contains(&number) {
        return None;
    }
    Some(number)
}

fn valid_address(value: &str) -> bool {
    let re = Regex::new(r"^[A-Za-z0-9._-]+:(\d{1,5})$").unwrap();
    match re.captures(value) {
        Some(caps) => caps[1]
            .parse::<i64>()
            .map(|port| port > 0 && port < 65536)
            .unwrap_or(false),
        None => false,
    }
}

fn parse_float_loose(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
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

/// 返回 (errors, warnings)。错误阻止保存，警告不阻止。
pub fn validate_config(cfg: &Value) -> (Vec<String>, Vec<String>) {
    let mut errors: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();

    let fmaa = section(cfg, "fmaa");
    let empty = Mapping::new();
    let fmaa_ref = fmaa.unwrap_or(&empty);
    let mode = match fmaa_ref.get(Value::String("mode".into())) {
        None | Some(Value::Null) => "disabled".to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => yaml_to_text(other),
    };
    let fmaa_is_dict = yaml_get(cfg, "fmaa").map(|v| v.is_mapping()).unwrap_or(true);
    if !fmaa_is_dict || !["disabled", "fallback", "fallback_skip_sms", "takeover"].contains(&mode.as_str()) {
        errors.push("FMAA：请选择关闭、失败时兜底、失败时兜底且跳过验证或完全接管。".into());
    }
    let login = match fmaa_ref.get(Value::String("login".into())) {
        None | Some(Value::Null) => "quick".to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => yaml_to_text(other),
    };
    if !["quick", "password"].contains(&login.as_str()) {
        errors.push("FMAA：请选择登录方式。".into());
    }
    let instance_value = match fmaa_ref.get(Value::String("instance".into())) {
        None | Some(Value::Null) => "1".to_string(),
        Some(v) => as_text(Some(v)),
    };
    if !Regex::new(r"^[0-9]{1,4}$")
        .unwrap()
        .is_match(instance_value.trim())
    {
        errors.push("FMAA：实例编号应为 0 到 9999 之间的整数。".into());
    }
    let address = as_text(fmaa_ref.get(Value::String("address".into())));
    if !address.is_empty() && !valid_address(&address) {
        errors.push("FMAA：连接地址应写成 主机:端口，例如 127.0.0.1:16416。".into());
    } else if address.is_empty()
        && matches!(
            fmaa_ref.get(Value::String("auto_detect".into())),
            Some(Value::Bool(false))
        )
    {
        errors.push("FMAA：关闭自动检测后必须填写连接地址。".into());
    }
    for (key, label) in [("adb_path", "ADB 路径"), ("mumu_path", "MuMu 安装路径")] {
        let value = as_text(fmaa_ref.get(Value::String(key.into())));
        if !value.is_empty() && !Path::new(&value).exists() {
            warnings.push(format!("FMAA：{label}不存在，保存后请重新选择。"));
        }
    }

    let user = section(cfg, "user");
    let user_ref = user.unwrap_or(&empty);
    let token = as_text(user_ref.get(Value::String("token".into())));
    let username = as_text(user_ref.get(Value::String("username".into())));
    let password = as_text(user_ref.get(Value::String("password".into())));
    if mode != "disabled" && login == "password" && (username.is_empty() || password.is_empty()) {
        errors.push("FMAA：密码登录需要在配置页填写学号和密码。".into());
    } else if mode != "takeover" && token.is_empty() && (username.is_empty() || password.is_empty()) {
        errors.push("账号：请填写免登 token，或同时填写学号和密码。".into());
    }
    if !as_text(user_ref.get(Value::String("cookie".into()))).is_empty() {
        warnings.push("浏览器 Cookie 只有 Go 面板会使用；桌面程序运行 Python 引擎时不读取它。".into());
    }
    let url_re = Regex::new(r"^https?://[^\s]+$").unwrap();
    for (key, label) in [
        ("login_url", "SSO 登录地址"),
        ("service_url", "登录回调地址"),
        ("attn_url", "晚点名页面"),
    ] {
        let value = as_text(user_ref.get(Value::String(key.into())));
        if !value.is_empty() && !url_re.is_match(&value) {
            errors.push(format!("账号：{label}应为完整的 http:// 或 https:// 地址。"));
        }
    }

    let checkin = section(cfg, "checkin");
    let checkin_ref = checkin.unwrap_or(&empty);
    let locations = checkin_ref.get(Value::String("locations".into()));
    let mut valid_pool = false;
    if mode != "takeover" {
        if let Some(Value::Sequence(items)) = locations {
            for (index, item) in items.iter().enumerate() {
                let index = index + 1;
                let Some(item_map) = item.as_mapping() else {
                    errors.push(format!("位置池第 {index} 项必须是坐标映射。"));
                    continue;
                };
                let lon = coord(item_map.get(Value::String("longitude".into())));
                let lat = coord(item_map.get(Value::String("latitude".into())));
                if lon.is_none() || lat.is_none() || !(-90.0..=90.0).contains(&lat.unwrap()) {
                    errors.push(format!("位置池第 {index} 项缺少有效经纬度。"));
                } else {
                    valid_pool = true;
                }
                if let Some(weight) = item_map.get(Value::String("weight".into())) {
                    let skip = weight.is_null()
                        || matches!(weight, Value::String(s) if s.is_empty());
                    if !skip {
                        let valid_weight = match weight {
                            Value::Number(n) => n.as_f64().map(|w| w > 0.0).unwrap_or(false),
                            Value::String(s) => s.trim().parse::<f64>().map(|w| w > 0.0).unwrap_or(false),
                            _ => false,
                        };
                        if !valid_weight {
                            warnings.push(format!(
                                "位置池第 {index} 项权重无效，签到时会按 1 处理。"
                            ));
                        }
                    }
                }
            }
        }
    }
    if !valid_pool && mode != "takeover" {
        let lon = coord(checkin_ref.get(Value::String("longitude".into())));
        let lat = coord(checkin_ref.get(Value::String("latitude".into())));
        if lon.is_none() || lat.is_none() || !(-90.0..=90.0).contains(&lat.unwrap()) {
            errors.push("位置：请填写有效的高德 GCJ-02 经纬度，或配置位置池。".into());
        }
    }

    let schedule = checkin_ref
        .get(Value::String("schedule".into()))
        .and_then(Value::as_mapping);
    let schedule_ref = schedule.unwrap_or(&empty);
    let start = match schedule_ref.get(Value::String("window_start".into())) {
        None => "21:00".to_string(),
        Some(v) => as_text(Some(v)),
    };
    let end = match schedule_ref.get(Value::String("window_end".into())) {
        None => "23:59".to_string(),
        Some(v) => as_text(Some(v)),
    };
    let time_re = Regex::new(r"^(?:[01]\d|2[0-3]):[0-5]\d(?::[0-5]\d)?$").unwrap();
    if !time_re.is_match(&start) {
        errors.push("调度：窗口开始时间应为 HH:MM 或 HH:MM:SS。".into());
    }
    if !time_re.is_match(&end) {
        errors.push("调度：窗口结束时间应为 HH:MM 或 HH:MM:SS。".into());
    }
    if time_re.is_match(&start) && time_re.is_match(&end) {
        let to_seconds = |text: &str| -> i64 {
            let parts: Vec<i64> = text.split(':').filter_map(|p| p.parse().ok()).collect();
            let factors = [3600, 60, 1];
            parts
                .iter()
                .zip(factors.iter())
                .map(|(v, f)| v * f)
                .sum()
        };
        if to_seconds(&end) <= to_seconds(&start) {
            errors.push("调度：结束时间必须晚于开始时间，暂不支持跨午夜窗口。".into());
        }
    }
    let raw_times = schedule_ref.get(Value::String("times".into()));
    let times: Vec<Value> = match raw_times {
        None => vec![Value::String("21:35".into())],
        Some(Value::String(s)) => vec![Value::String(s.clone())],
        Some(Value::Sequence(seq)) => seq.clone(),
        Some(_) => {
            errors.push("调度：times 应为时刻列表，例如 [\"21:35\", \"22:10\"]。".into());
            Vec::new()
        }
    };
    if times.is_empty() && raw_times.map(|v| matches!(v, Value::Sequence(_))).unwrap_or(true) {
        errors.push("调度：至少需要一个签到时刻。".into());
    }
    for value in &times {
        let text = as_text(Some(value));
        if !time_re.is_match(&text) {
            let shown = match value {
                Value::String(s) => format!("{s:?}"),
                other => format!("{other:?}"),
            };
            errors.push(format!("调度：签到时刻 {shown} 不是有效的 HH:MM。"));
        }
    }
    for key in ["time_jitter_minutes", "max_wait_minutes", "tolerance_minutes"] {
        let value = schedule_ref
            .get(Value::String(key.into()))
            .cloned()
            .unwrap_or(Value::Number(0.into()));
        match parse_float_loose(Some(&value)) {
            None => errors.push(format!("调度：{key} 必须是数字。")),
            Some(number) => {
                if number < 0.0 {
                    errors.push(format!("调度：{key} 不能为负数。"));
                }
            }
        }
    }

    let vacation = section(cfg, "vacation");
    let vacation_ref = vacation.unwrap_or(&empty);
    let ranges: Vec<Value> = if matches!(
        vacation_ref.get(Value::String("enabled".into())),
        Some(Value::Bool(false))
    ) {
        Vec::new()
    } else {
        match vacation_ref.get(Value::String("skip_ranges".into())) {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Sequence(seq)) => seq.clone(),
            Some(_) => {
                errors.push("假期：skip_ranges 应为列表。".into());
                Vec::new()
            }
        }
    };
    let date_re = Regex::new(r"^\d{4}-\d{2}-\d{2}$").unwrap();
    for (index, item) in ranges.iter().enumerate() {
        let index = index + 1;
        let Some(item_map) = item.as_mapping() else {
            errors.push(format!("假期第 {index} 项必须是映射。"));
            continue;
        };
        let start_date = as_text(item_map.get(Value::String("start".into())));
        let end_date = as_text(item_map.get(Value::String("end".into())));
        if !date_re.is_match(&start_date) || !date_re.is_match(&end_date) {
            errors.push(format!("假期第 {index} 项日期应为 YYYY-MM-DD。"));
            continue;
        }
        match (
            NaiveDate::parse_from_str(&start_date, "%Y-%m-%d"),
            NaiveDate::parse_from_str(&end_date, "%Y-%m-%d"),
        ) {
            (Ok(start), Ok(end)) => {
                if end < start {
                    errors.push(format!("假期第 {index} 项结束日期早于开始日期。"));
                }
            }
            _ => errors.push(format!("假期第 {index} 项日期不存在。")),
        }
    }

    let notify = section(cfg, "notify");
    let notify_ref = notify.unwrap_or(&empty);
    let mut notify_type = match notify_ref.get(Value::String("type".into())) {
        None => "none".to_string(),
        Some(v) => as_text(Some(v)),
    };
    if notify_type.is_empty() {
        notify_type = "none".into();
    }
    if !["serverchan", "windows", "pushplus", "bark", "wecom", "none"].contains(&notify_type.as_str()) {
        errors.push("推送：type 只能是 serverchan、windows 或 none。".into());
    }
    let required_notify_key = [
        ("serverchan", "serverchan_key"),
        ("pushplus", "pushplus_token"),
        ("bark", "bark_url"),
        ("wecom", "wecom_webhook"),
    ];
    let notify_enabled = !matches!(
        notify_ref.get(Value::String("enabled".into())),
        Some(Value::Bool(false))
    );
    if notify_enabled {
        if let Some((_, key)) = required_notify_key
            .iter()
            .find(|(t, _)| *t == notify_type.as_str())
        {
            let value = as_text(notify_ref.get(Value::String((*key).into())));
            if value.is_empty() {
                errors.push(format!("推送：已选择 {notify_type}，但 {key} 为空。"));
            }
        }
    }

    (errors, warnings)
}

/// 把常见敏感键的值替换为 MASK，供高级编辑器安全展示。
pub fn mask_secrets_text(text: &str) -> String {
    let pattern = Regex::new(r"^(\s*)([A-Za-z_][\w-]*)(\s*:\s*)(.*)$").unwrap();
    let mut output = String::new();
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
        if !SENSITIVE_KEYS.contains(&&caps[2]) {
            output.push_str(line);
            continue;
        }
        let prefix = format!("{}{}{}", &caps[1], &caps[2], &caps[3]);
        let value = &caps[4];
        let trimmed = value.trim();
        if trimmed.is_empty() || trimmed.trim_matches(|c| c == '\'' || c == '"') == MASK {
            output.push_str(line);
            continue;
        }
        let mut comment = String::new();
        let mut quote: Option<char> = None;
        let mut prev: Option<char> = None;
        for (index, ch) in value.char_indices() {
            if ch == '\'' || ch == '"' {
                match quote {
                    None => quote = Some(ch),
                    Some(q) if q == ch => quote = None,
                    _ => {}
                }
            } else if ch == '#'
                && quote.is_none()
                && (index == 0 || prev.map(|p| p.is_whitespace()).unwrap_or(false))
            {
                comment = format!("  {}", value[index..].trim_end());
                break;
            }
            prev = Some(ch);
        }
        output.push_str(&format!("{prefix}\"{MASK}\"{comment}{ending}"));
    }
    output
}

pub fn restore_masked_values(original: &Value, edited: &Value) -> Value {
    let mut result = edited.clone();
    for dotted in [
        "user.token",
        "user.password",
        "user.cookie",
        "user.phone",
        "notify.serverchan_key",
        "notify.pushplus_token",
        "notify.bark_url",
        "notify.wecom_webhook",
    ] {
        if get_path(&result, dotted).and_then(Value::as_str) == Some(MASK) {
            if let Some(old) = get_path(original, dotted) {
                set_path(&mut result, dotted, old.clone());
            }
        }
    }
    result
}

/// serde_yaml 会把 `"21:35"` 输出成未加引号的 `21:35`，而 PyYAML（YAML 1.1）
/// 会把它解析成 60 进制整数并触发 [config] 警告；保存时统一给 HH:MM 标量补上引号。
fn quote_yaml_time_scalars(text: &str) -> String {
    let re_key = Regex::new(r"^(\s*[A-Za-z_][A-Za-z0-9_]*:\s*)(\d{1,2}:\d{2})(\s*)$").unwrap();
    let re_item = Regex::new(r"^(\s*-\s*)(\d{1,2}:\d{2})(\s*)$").unwrap();
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let (body, ending) = match line.strip_suffix('\n') {
            Some(b) => (b, "\n"),
            None => (line, ""),
        };
        let body = body.strip_suffix('\r').unwrap_or(body);
        let quoted = if let Some(caps) = re_key.captures(body) {
            format!("{}\"{}\"{}", &caps[1], &caps[2], &caps[3])
        } else if let Some(caps) = re_item.captures(body) {
            format!("{}\"{}\"{}", &caps[1], &caps[2], &caps[3])
        } else {
            body.to_string()
        };
        out.push_str(&quoted);
        out.push_str(ending);
    }
    out
}

pub fn dump_config(cfg: &Value) -> String {
    let mut text = serde_yaml::to_string(cfg).unwrap_or_else(|_| "{}\n".into());
    text = quote_yaml_time_scalars(&text);
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text
}

pub const CONFIG_BACKUP_NAME: &str = "config.previous.yaml";

pub fn config_backup_path(path: &Path) -> PathBuf {
    path.parent()
        .unwrap_or_else(|| Path::new("."))
        .join("backups")
        .join(CONFIG_BACKUP_NAME)
}

fn prune_config_backups(path: &Path, keep: &Path) {
    let backup_dir = path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("backups");
    if !backup_dir.is_dir() {
        return;
    }
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("config.yaml");
    let prefix = format!("{name}.");
    let Ok(entries) = fs::read_dir(&backup_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let candidate = entry.path();
        let file_name = entry.file_name().to_string_lossy().to_string();
        if file_name.starts_with(&prefix) && file_name.ends_with(".bak") && candidate != keep {
            let _ = fs::remove_file(candidate);
        }
    }
}

pub fn save_config(
    path: &Path,
    cfg: &Value,
    original_text: Option<&str>,
) -> Result<PathBuf, ConfigError> {
    let (errors, _) = validate_config(cfg);
    if !errors.is_empty() {
        return Err(ConfigError(errors.join("\n")));
    }
    let payload = dump_config(cfg);
    let unchanged = path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("backups")
        .join("unchanged");
    if let Some(original) = original_text {
        if payload == original {
            return Ok(unchanged);
        }
    }
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|e| ConfigError(format!("写入文件失败：{e}")))?;
    let backup = config_backup_path(path);
    if let Some(bdir) = backup.parent() {
        fs::create_dir_all(bdir).map_err(|e| ConfigError(format!("写入文件失败：{e}")))?;
    }
    if path.exists() {
        fs::copy(path, &backup).map_err(|e| ConfigError(format!("写入文件失败：{e}")))?;
    }
    let temporary = path.with_file_name(format!(
        "{}.tmp",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("config.yaml")
    ));
    let result = (|| -> std::io::Result<()> {
        let mut handle = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(&temporary)?;
        handle.write_all(payload.as_bytes())?;
        handle.flush()?;
        handle.sync_all()?;
        drop(handle);
        fs::rename(&temporary, path)?;
        prune_config_backups(path, &backup);
        Ok(())
    })();
    let _ = fs::remove_file(&temporary);
    result.map_err(|e| ConfigError(format!("写入文件失败：{e}")))?;
    Ok(backup)
}

pub fn restore_config_backup(path: &Path, backup: Option<&Path>) -> Result<(), ConfigError> {
    let source = backup
        .map(Path::to_path_buf)
        .unwrap_or_else(|| config_backup_path(path));
    if !source.is_file() {
        return Err(ConfigError("没有可回退的配置备份。".into()));
    }
    let (cfg, _) = read_config(&source)
        .map_err(|e| ConfigError(format!("备份无法读取，未执行回退：{e}")))?;
    let (errors, _) = validate_config(&cfg);
    if !errors.is_empty() {
        return Err(ConfigError(format!(
            "备份未通过校验，未执行回退：\n{}",
            errors.join("\n")
        )));
    }
    let temporary = path.with_file_name(format!(
        "{}.restore",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("config.yaml")
    ));
    let result = (|| -> std::io::Result<()> {
        fs::copy(&source, &temporary)?;
        fs::rename(&temporary, path)?;
        Ok(())
    })();
    let _ = fs::remove_file(&temporary);
    result.map_err(|e| ConfigError(format!("写入文件失败：{e}")))
}

/// 只返回不含凭据的摘要，供概览页显示。
pub fn safe_summary(cfg: &Value) -> BTreeMap<String, String> {
    let empty = Mapping::new();
    let user = section(cfg, "user").unwrap_or(&empty);
    let checkin = section(cfg, "checkin").unwrap_or(&empty);
    let schedule = checkin
        .get(Value::String("schedule".into()))
        .and_then(Value::as_mapping)
        .unwrap_or(&empty);
    let notify = section(cfg, "notify").unwrap_or(&empty);

    let mut auth = if !as_text(user.get(Value::String("token".into()))).is_empty() {
        "免登 token".to_string()
    } else if !as_text(user.get(Value::String("username".into()))).is_empty() {
        "待获取 token".to_string()
    } else {
        "未配置".to_string()
    };
    let times_text = match schedule.get(Value::String("times".into())) {
        None | Some(Value::Null) => "21:35".to_string(),
        Some(Value::Sequence(items)) => items
            .iter()
            .map(|x| as_text(Some(x)))
            .collect::<Vec<_>>()
            .join("、"),
        Some(other) => as_text(Some(other)),
    };
    let mut notify_type = match notify.get(Value::String("type".into())) {
        None => "none".to_string(),
        Some(v) => as_text(Some(v)),
    };
    if notify_type.is_empty() {
        notify_type = "none".into();
    }
    if matches!(
        notify.get(Value::String("enabled".into())),
        Some(Value::Bool(false))
    ) {
        notify_type = "已关闭".into();
    }
    let mut location = match checkin.get(Value::String("locations".into())) {
        Some(Value::Sequence(pool)) if !pool.is_empty() => format!("位置池 {} 个点", pool.len()),
        _ => {
            let text = as_text(checkin.get(Value::String("actual_location".into())));
            if text.is_empty() {
                "未填写上报地点".into()
            } else {
                text
            }
        }
    };
    let mode = section(cfg, "fmaa")
        .and_then(|f| f.get(Value::String("mode".into())))
        .map(|v| as_text(Some(v)))
        .unwrap_or_default();
    if mode == "takeover" {
        auth = "FMAA 接管".into();
        location = "MuMu 中的应用定位".into();
    } else if mode == "fallback" {
        auth.push_str(" · FMAA 兜底");
    } else if mode == "fallback_skip_sms" {
        auth.push_str(" · FMAA 兜底（跳过验证）");
    }
    let text_or = |value: Option<&Value>, default: &str| {
        let text = as_text(value);
        if text.is_empty() {
            default.to_string()
        } else {
            text
        }
    };
    let mut summary = BTreeMap::new();
    summary.insert("auth".into(), auth);
    summary.insert(
        "window".into(),
        format!(
            "{}–{}",
            text_or(schedule.get(Value::String("window_start".into())), "21:00"),
            text_or(schedule.get(Value::String("window_end".into())), "23:59")
        ),
    );
    summary.insert(
        "times".into(),
        if times_text.is_empty() {
            "21:35".into()
        } else {
            times_text
        },
    );
    summary.insert("location".into(), location);
    summary.insert("notify".into(), notify_type);
    summary
}

#[allow(dead_code)]
fn _keep_engine_constant() -> &'static str {
    ENGINE_DIR_NAME
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg_from(yaml: &str) -> Value {
        serde_yaml::from_str(yaml).unwrap()
    }

    #[test]
    fn validate_accepts_complete_config() {
        let cfg = cfg_from(
            r#"
user:
  token: "abc"
checkin:
  longitude: "119.2"
  latitude: "26.0"
  schedule:
    window_start: "21:00"
    window_end: "23:59"
    times: ["21:35", "21:50"]
notify:
  type: none
"#,
        );
        let (errors, warnings) = validate_config(&cfg);
        assert!(errors.is_empty(), "{errors:?}");
        assert!(warnings.is_empty());
    }

    #[test]
    fn validate_reports_missing_token_and_coord() {
        let cfg = cfg_from("user: {}\ncheckin: {}\n");
        let (errors, _) = validate_config(&cfg);
        assert!(errors.iter().any(|e| e.contains("账号")));
        assert!(errors.iter().any(|e| e.contains("位置")));
    }

    #[test]
    fn mask_and_restore_secrets() {
        let text = "user:\n  token: \"secret\" # comment\n  password: 'pw'\n  username: me\n";
        let masked = mask_secrets_text(text);
        assert!(masked.contains("token: \"••••\"  # comment"));
        assert!(masked.contains("password: \"••••\""));
        assert!(masked.contains("username: me"));
        let original = cfg_from("user:\n  token: secret\n  password: pw\n");
        let edited = cfg_from("user:\n  token: \"••••\"\n  password: new\n");
        let merged = restore_masked_values(&original, &edited);
        let map = merged.as_mapping().unwrap();
        let user = map.get(Value::String("user".into())).unwrap().as_mapping().unwrap();
        assert_eq!(user.get(Value::String("token".into())).unwrap().as_str(), Some("secret"));
        assert_eq!(user.get(Value::String("password".into())).unwrap().as_str(), Some("new"));
    }

    #[test]
    fn save_backup_and_restore() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.yaml");
        let original = "user:\n  token: old\ncheckin:\n  longitude: '119.2'\n  latitude: '26.0'\n";
        fs::write(&path, original).unwrap();
        let mut cfg = cfg_from(original);
        set_path(&mut cfg, "user.token", Value::String("new".into()));
        let backup = save_config(&path, &cfg, Some(original)).unwrap();
        assert!(backup.is_file());
        assert!(fs::read_to_string(&path).unwrap().contains("new"));
        restore_config_backup(&path, None).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
    }

    #[test]
    fn dump_config_quotes_time_scalars() {
        let cfg = cfg_from(
            "checkin:\n  schedule:\n    window_start: \"21:00\"\n    window_end: \"23:59\"\n    times:\n      - \"21:35\"\n      - \"21:50\"\n",
        );
        let text = dump_config(&cfg);
        assert!(text.contains("window_start: \"21:00\""), "{text}");
        assert!(text.contains("window_end: \"23:59\""), "{text}");
        assert!(text.contains("- \"21:35\""), "{text}");
        assert!(text.contains("- \"21:50\""), "{text}");
        assert!(!text.contains("window_start: 21:00"), "{text}");
    }
}
