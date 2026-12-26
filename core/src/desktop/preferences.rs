//! 桌面程序本地偏好（.fzu-desktop-settings.json），对应 `desktop/preferences.py`。

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

pub const SETTINGS_FILENAME: &str = ".fzu-desktop-settings.json";
pub const CHECKIN_STATUSES: [&str; 4] = ["success", "vacation", "failed", "stopped"];
pub const DEFAULT_PROFILE_ID: &str = "default";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CheckinRecord {
    pub date: String,
    pub time: String,
    pub status: String,
}

/// 单个配置档案的可变状态（每日一次保护、自动调度记录、已安装计划任务）。
/// 配置本身的 YAML 放在各自的 `config.yaml`；显示名与顺序保存在 `.fzu-desktop-settings.json`。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProfileEntry {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub last_checkin: Option<CheckinRecord>,
    #[serde(default)]
    pub auto_done: Vec<String>,
    #[serde(default)]
    pub scheduled_tasks: Vec<String>,
    #[serde(default)]
    pub shutdown_after_checkin: bool,
}

impl Default for ProfileEntry {
    fn default() -> Self {
        Self {
            id: DEFAULT_PROFILE_ID.into(),
            name: "默认配置".into(),
            last_checkin: None,
            auto_done: Vec::new(),
            scheduled_tasks: Vec::new(),
            shutdown_after_checkin: false,
        }
    }
}

pub fn valid_profile_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 32
        && id.chars().next().map(|c| c.is_ascii_alphanumeric()).unwrap_or(false)
        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Settings {
    #[serde(default = "default_true")]
    pub silent_start: bool,
    #[serde(default)]
    pub autostart: bool,
    #[serde(default = "default_true")]
    pub minimize_to_tray: bool,
    #[serde(default = "default_theme")]
    pub theme: String,
    #[serde(default = "default_startup_page")]
    pub startup_page: String,
    #[serde(default)]
    pub check_updates_on_start: bool,
    #[serde(default)]
    pub always_on_top: bool,
    #[serde(default = "default_opacity")]
    pub window_opacity: f64,
    #[serde(default = "default_true")]
    pub confirm_exit: bool,
    #[serde(default = "default_true")]
    pub tray_notifications: bool,
    #[serde(default = "default_quit_after")]
    pub quit_after_checkin: String,
    #[serde(default)]
    pub autostart_time_limit: bool,
    #[serde(default)]
    pub auto_done: Vec<String>,
    #[serde(default)]
    pub scheduled_tasks: Vec<String>,
    #[serde(default)]
    pub last_checkin: Option<CheckinRecord>,
    #[serde(default)]
    pub shutdown_after_checkin: bool,
    /// 有序配置档案列表；第一个档案拥有 FMAA 使用权。
    #[serde(default)]
    pub profiles: Vec<ProfileEntry>,
    /// 最近一次在桌面端选中的配置 id（仅界面状态；命令行不带 --profile 时仍按默认配置处理）。
    #[serde(default)]
    pub active_profile: String,
}

fn default_true() -> bool {
    true
}
fn default_theme() -> String {
    "light".into()
}
fn default_startup_page() -> String {
    "overview".into()
}
fn default_opacity() -> f64 {
    1.0
}
fn default_quit_after() -> String {
    "auto".into()
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            silent_start: true,
            autostart: false,
            minimize_to_tray: true,
            theme: "light".into(),
            startup_page: "overview".into(),
            check_updates_on_start: false,
            always_on_top: false,
            window_opacity: 1.0,
            confirm_exit: true,
            tray_notifications: true,
            quit_after_checkin: "auto".into(),
            autostart_time_limit: false,
            auto_done: Vec::new(),
            scheduled_tasks: Vec::new(),
            last_checkin: None,
            shutdown_after_checkin: false,
            profiles: vec![ProfileEntry::default()],
            active_profile: DEFAULT_PROFILE_ID.into(),
        }
    }
}

impl Settings {
    pub fn profile(&self, id: &str) -> Option<&ProfileEntry> {
        self.profiles.iter().find(|p| p.id == id)
    }

    pub fn profile_mut(&mut self, id: &str) -> Option<&mut ProfileEntry> {
        self.profiles.iter_mut().find(|p| p.id == id)
    }

    pub fn default_profile(&self) -> &ProfileEntry {
        self.profiles
            .iter()
            .find(|p| p.id == DEFAULT_PROFILE_ID)
            .or_else(|| self.profiles.first())
            .expect("settings profiles must be normalized")
    }

    pub fn first_profile_id(&self) -> String {
        self.profiles
            .first()
            .map(|p| p.id.clone())
            .unwrap_or_else(|| DEFAULT_PROFILE_ID.to_string())
    }

    pub fn is_first_profile(&self, id: &str) -> bool {
        self.profiles.first().map(|p| p.id == id).unwrap_or(false)
    }

    /// 保证档案表合法：必有默认档案、id 合法且不重复、名称非空、活动档案存在；
    /// 然后把旧的顶层状态字段同步为默认档案的镜像，兼容旧版本/旧任务与测试。
    pub fn normalize(&mut self) {
        let mut seen: Vec<String> = Vec::new();
        self.profiles.retain(|p| valid_profile_id(&p.id) && !seen.contains(&p.id) && {
            seen.push(p.id.clone());
            true
        });
        for (index, profile) in self.profiles.iter_mut().enumerate() {
            let trimmed = profile.name.trim();
            profile.name = if trimmed.is_empty() {
                if profile.id == DEFAULT_PROFILE_ID { "默认配置".into() } else { format!("配置 {}", index + 1) }
            } else {
                trimmed.chars().take(30).collect()
            };
        }
        if !self.profiles.iter().any(|p| p.id == DEFAULT_PROFILE_ID) {
            let default = ProfileEntry {
                id: DEFAULT_PROFILE_ID.into(),
                name: "默认配置".into(),
                last_checkin: self.last_checkin.clone(),
                auto_done: self.auto_done.clone(),
                scheduled_tasks: self.scheduled_tasks.clone(),
                shutdown_after_checkin: self.shutdown_after_checkin,
            };
            self.profiles.insert(0, default);
        }
        if !self.profiles.iter().any(|p| p.id == self.active_profile) {
            self.active_profile = self.profiles[0].id.clone();
        }
        if let Some(default) = self.profiles.iter().find(|p| p.id == DEFAULT_PROFILE_ID) {
            self.last_checkin = default.last_checkin.clone();
            self.auto_done = default.auto_done.clone();
            self.scheduled_tasks = default.scheduled_tasks.clone();
            self.shutdown_after_checkin = default.shutdown_after_checkin;
        }
    }

    pub fn to_json(&self) -> Value {
        let default = self
            .profiles
            .iter()
            .find(|p| p.id == DEFAULT_PROFILE_ID)
            .or_else(|| self.profiles.first());
        let last_checkin = default.map(|p| &p.last_checkin).unwrap_or(&self.last_checkin);
        let auto_done = default.map(|p| &p.auto_done).unwrap_or(&self.auto_done);
        let scheduled_tasks = default.map(|p| &p.scheduled_tasks).unwrap_or(&self.scheduled_tasks);
        let shutdown_after_checkin = default.map(|p| p.shutdown_after_checkin).unwrap_or(self.shutdown_after_checkin);
        let last = record_to_json(last_checkin);
        let profiles: Vec<Value> = self.profiles.iter().map(profile_to_json).collect();
        json!({
            "silent_start": self.silent_start,
            "autostart": self.autostart,
            "minimize_to_tray": self.minimize_to_tray,
            "theme": self.theme,
            "startup_page": self.startup_page,
            "check_updates_on_start": self.check_updates_on_start,
            "always_on_top": self.always_on_top,
            "window_opacity": self.window_opacity,
            "confirm_exit": self.confirm_exit,
            "tray_notifications": self.tray_notifications,
            "quit_after_checkin": self.quit_after_checkin,
            "autostart_time_limit": self.autostart_time_limit,
            "auto_done": auto_done,
            "scheduled_tasks": scheduled_tasks,
            "last_checkin": last,
            "shutdown_after_checkin": shutdown_after_checkin,
            "profiles": profiles,
            "active_profile": self.active_profile,
        })
    }
}

fn record_to_json(record: &Option<CheckinRecord>) -> Value {
    match record {
        Some(record) => json!({"date": record.date, "time": record.time, "status": record.status}),
        None => json!({}),
    }
}

fn profile_to_json(profile: &ProfileEntry) -> Value {
    json!({
        "id": profile.id,
        "name": profile.name,
        "last_checkin": record_to_json(&profile.last_checkin),
        "auto_done": profile.auto_done,
        "scheduled_tasks": profile.scheduled_tasks,
        "shutdown_after_checkin": profile.shutdown_after_checkin,
    })
}

/// 各档案的落盘路径。默认档案沿用项目根目录（完全兼容旧版本），
/// 新增档案使用独立的 `configs\<id>\` 目录，配置/备份/日志/数据互不干扰。
pub fn profile_dir(root: &Path, id: &str) -> PathBuf {
    if id == DEFAULT_PROFILE_ID {
        root.to_path_buf()
    } else {
        root.join("configs").join(id)
    }
}

pub fn profile_config_path(root: &Path, id: &str) -> PathBuf {
    profile_dir(root, id).join("config.yaml")
}

pub fn profile_backups_dir(root: &Path, id: &str) -> PathBuf {
    profile_dir(root, id).join("backups")
}

pub fn profile_logs_dir(root: &Path, id: &str) -> PathBuf {
    profile_dir(root, id).join("logs")
}

pub fn profile_data_dir(root: &Path, id: &str) -> PathBuf {
    profile_dir(root, id).join("data")
}

pub fn settings_path(root: &Path) -> PathBuf {
    root.join(SETTINGS_FILENAME)
}

pub fn load_settings(root: &Path) -> Settings {
    let Ok(text) = fs::read_to_string(settings_path(root)) else {
        return Settings::default();
    };
    let Ok(Value::Object(data)) = serde_json::from_str::<Value>(&text) else {
        return Settings::default();
    };
    parse_settings_object(&data)
}

fn parse_settings_object(data: &Map<String, Value>) -> Settings {
    let mut result = Settings::default();
    let bool_keys = [
        "silent_start",
        "autostart",
        "minimize_to_tray",
        "check_updates_on_start",
        "always_on_top",
        "confirm_exit",
        "tray_notifications",
        "autostart_time_limit",
        "shutdown_after_checkin",
    ];
    for key in bool_keys {
        if let Some(Value::Bool(b)) = data.get(key) {
            match key {
                "silent_start" => result.silent_start = *b,
                "autostart" => result.autostart = *b,
                "minimize_to_tray" => result.minimize_to_tray = *b,
                "check_updates_on_start" => result.check_updates_on_start = *b,
                "always_on_top" => result.always_on_top = *b,
                "confirm_exit" => result.confirm_exit = *b,
                "tray_notifications" => result.tray_notifications = *b,
                "autostart_time_limit" => result.autostart_time_limit = *b,
                "shutdown_after_checkin" => result.shutdown_after_checkin = *b,
                _ => {}
            }
        }
    }
    if let Some(Value::String(page)) = data.get("startup_page") {
        if ["overview", "config", "fmaa", "logs", "about"].contains(&page.as_str()) {
            result.startup_page = page.clone();
        }
    }
    if let Some(opacity) = data.get("window_opacity") {
        if let Some(v) = opacity.as_f64() {
            if !opacity.is_boolean() {
                result.window_opacity = v.clamp(0.75, 1.0);
            }
        }
    }
    if let Some(Value::String(theme)) = data.get("theme") {
        if theme == "light" || theme == "dark" {
            result.theme = theme.clone();
        }
    }
    if let Some(Value::String(mode)) = data.get("quit_after_checkin") {
        if ["never", "auto", "always"].contains(&mode.as_str()) {
            result.quit_after_checkin = mode.clone();
        }
    }
    if let Some(Value::Array(slots)) = data.get("auto_done") {
        let re = Regex::new(r"^\d{4}-\d{2}-\d{2}\|\d{2}:\d{2}$").unwrap();
        let mut cleaned: Vec<String> = slots
            .iter()
            .filter_map(|item| item.as_str())
            .filter(|item| re.is_match(item))
            .map(ToString::to_string)
            .collect();
        if cleaned.len() > 30 {
            cleaned = cleaned[cleaned.len() - 30..].to_vec();
        }
        result.auto_done = cleaned;
    }
    if let Some(Value::Array(tasks)) = data.get("scheduled_tasks") {
        let re = Regex::new(r"^(?:[01]\d|2[0-3]):[0-5]\d$").unwrap();
        let mut cleaned: Vec<String> = tasks
            .iter()
            .filter_map(|item| item.as_str())
            .filter(|item| re.is_match(item))
            .map(ToString::to_string)
            .collect();
        cleaned.sort();
        cleaned.dedup();
        result.scheduled_tasks = cleaned;
    }
    if let Some(Value::Object(record)) = data.get("last_checkin") {
        let date_re = Regex::new(r"^\d{4}-\d{2}-\d{2}$").unwrap();
        let hhmm_re = Regex::new(r"^(?:[01]\d|2[0-3]):[0-5]\d$").unwrap();
        let date = record.get("date").and_then(Value::as_str);
        let clock = record.get("time").and_then(Value::as_str);
        let status = record.get("status").and_then(Value::as_str);
        if let (Some(date), Some(clock), Some(status)) = (date, clock, status) {
            if date_re.is_match(date)
                && hhmm_re.is_match(clock)
                && CHECKIN_STATUSES.contains(&status)
            {
                result.last_checkin = Some(CheckinRecord {
                    date: date.to_string(),
                    time: clock.to_string(),
                    status: status.to_string(),
                });
            }
        }
    }
    if let Some(Value::String(active)) = data.get("active_profile") {
        result.active_profile = active.clone();
    }
    // Settings::default() 带有一个占位默认档案；磁盘上的档案表才是唯一来源。
    // 先清空，文件没有 profiles 字段时由 normalize() 用旧顶层字段合成默认档案。
    result.profiles.clear();
    if let Some(Value::Array(items)) = data.get("profiles") {
        for item in items {
            if let Some(obj) = item.as_object() {
                if let Some(entry) = parse_profile_entry(obj) {
                    result.profiles.push(entry);
                }
            }
        }
    }
    result.normalize();
    result
}

fn clean_auto_done(items: &[Value]) -> Vec<String> {
    let re = Regex::new(r"^\d{4}-\d{2}-\d{2}\|\d{2}:\d{2}$").unwrap();
    let mut cleaned: Vec<String> = items
        .iter()
        .filter_map(|item| item.as_str())
        .filter(|item| re.is_match(item))
        .map(ToString::to_string)
        .collect();
    if cleaned.len() > 30 {
        cleaned = cleaned[cleaned.len() - 30..].to_vec();
    }
    cleaned
}

fn clean_scheduled_tasks(items: &[Value]) -> Vec<String> {
    let re = Regex::new(r"^(?:[01]\d|2[0-3]):[0-5]\d$").unwrap();
    let mut cleaned: Vec<String> = items
        .iter()
        .filter_map(|item| item.as_str())
        .filter(|item| re.is_match(item))
        .map(ToString::to_string)
        .collect();
    cleaned.sort();
    cleaned.dedup();
    cleaned
}

fn parse_checkin_record(record: &Map<String, Value>) -> Option<CheckinRecord> {
    let date_re = Regex::new(r"^\d{4}-\d{2}-\d{2}$").unwrap();
    let hhmm_re = Regex::new(r"^(?:[01]\d|2[0-3]):[0-5]\d$").unwrap();
    let date = record.get("date").and_then(Value::as_str)?;
    let clock = record.get("time").and_then(Value::as_str)?;
    let status = record.get("status").and_then(Value::as_str)?;
    if date_re.is_match(date) && hhmm_re.is_match(clock) && CHECKIN_STATUSES.contains(&status) {
        Some(CheckinRecord {
            date: date.to_string(),
            time: clock.to_string(),
            status: status.to_string(),
        })
    } else {
        None
    }
}

fn parse_profile_entry(obj: &Map<String, Value>) -> Option<ProfileEntry> {
    let id = obj.get("id")?.as_str()?.trim().to_string();
    if !valid_profile_id(&id) {
        return None;
    }
    let name = obj.get("name").and_then(Value::as_str).unwrap_or("").trim().to_string();
    let mut entry = ProfileEntry {
        id,
        name,
        ..Default::default()
    };
    if let Some(Value::Array(items)) = obj.get("auto_done") {
        entry.auto_done = clean_auto_done(items);
    }
    if let Some(Value::Array(items)) = obj.get("scheduled_tasks") {
        entry.scheduled_tasks = clean_scheduled_tasks(items);
    }
    if let Some(Value::Object(record)) = obj.get("last_checkin") {
        entry.last_checkin = parse_checkin_record(record);
    }
    entry.shutdown_after_checkin = obj
        .get("shutdown_after_checkin")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Some(entry)
}

pub fn save_settings(root: &Path, values: &Settings) -> std::io::Result<()> {
    let path = settings_path(root);
    let payload = values.to_json();
    let mut text = serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".into());
    text.push('\n');
    let temporary = path.with_file_name(format!("{SETTINGS_FILENAME}.tmp"));
    let result = (|| -> std::io::Result<()> {
        let mut handle = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(&temporary)?;
        handle.write_all(text.as_bytes())?;
        handle.flush()?;
        handle.sync_all()?;
        drop(handle);
        fs::rename(&temporary, &path)
    })();
    let _ = fs::remove_file(&temporary);
    result
}

pub fn parse_settings_value(data: &Value) -> Settings {
    match data {
        Value::Object(map) => parse_settings_object(map),
        _ => Settings::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_cleans_invalid_fields() {
        let dir = tempfile::tempdir().unwrap();
        let raw = json!({
            "silent_start": "yes",
            "theme": "dark",
            "window_opacity": 0.1,
            "startup_page": "bad",
            "quit_after_checkin": "always",
            "auto_done": ["2026-12-14|21:35", "bad", 1],
            "scheduled_tasks": ["21:50", "21:35", "bad", "21:50"],
            "last_checkin": {"date": "2026-12-14", "time": "21:50", "status": "success"}
        });
        fs::write(settings_path(dir.path()), raw.to_string()).unwrap();
        let s = load_settings(dir.path());
        assert!(s.silent_start);
        assert_eq!(s.theme, "dark");
        assert_eq!(s.window_opacity, 0.75);
        assert_eq!(s.startup_page, "overview");
        assert_eq!(s.quit_after_checkin, "always");
        assert_eq!(s.auto_done, vec!["2026-12-14|21:35"]);
        assert_eq!(s.scheduled_tasks, vec!["21:35", "21:50"]);
        assert_eq!(s.last_checkin.unwrap().status, "success");
    }

    #[test]
    fn save_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Settings::default();
        s.theme = "dark".into();
        s.profile_mut(DEFAULT_PROFILE_ID).unwrap().scheduled_tasks = vec!["21:35".into()];
        save_settings(dir.path(), &s).unwrap();
        let loaded = load_settings(dir.path());
        assert_eq!(loaded.theme, "dark");
        assert_eq!(loaded.scheduled_tasks, vec!["21:35"]);
        assert_eq!(
            loaded.profile(DEFAULT_PROFILE_ID).unwrap().scheduled_tasks,
            vec!["21:35"]
        );
    }

    #[test]
    fn legacy_settings_migrate_to_default_profile() {
        let dir = tempfile::tempdir().unwrap();
        let raw = json!({
            "theme": "dark",
            "scheduled_tasks": ["21:35", "21:50"],
            "auto_done": ["2026-12-24|21:35"],
            "last_checkin": {"date": "2026-12-24", "time": "21:35", "status": "success"},
            "shutdown_after_checkin": true
        });
        fs::write(settings_path(dir.path()), raw.to_string()).unwrap();
        let loaded = load_settings(dir.path());
        assert_eq!(loaded.profiles.len(), 1);
        let default = loaded.profile(DEFAULT_PROFILE_ID).unwrap();
        assert_eq!(default.name, "默认配置");
        assert_eq!(default.scheduled_tasks, vec!["21:35", "21:50"]);
        assert_eq!(default.auto_done, vec!["2026-12-24|21:35"]);
        assert_eq!(default.last_checkin.as_ref().unwrap().time, "21:35");
        assert!(default.shutdown_after_checkin);
        assert!(loaded.is_first_profile(DEFAULT_PROFILE_ID));
        assert_eq!(loaded.active_profile, DEFAULT_PROFILE_ID);
    }

    #[test]
    fn profiles_keep_order_names_and_independent_state() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = Settings::default();
        let mut extra = ProfileEntry {
            id: "p2".into(),
            name: "第二个配置".into(),
            ..Default::default()
        };
        extra.last_checkin = Some(CheckinRecord {
            date: "2026-12-25".into(),
            time: "21:35".into(),
            status: "success".into(),
        });
        extra.scheduled_tasks = vec!["21:35".into()];
        extra.shutdown_after_checkin = true;
        // 把新增配置放到第一位：排序第一的配置拥有 FMAA 使用权。
        settings.profiles.insert(0, extra);
        settings.active_profile = "p2".into();
        save_settings(dir.path(), &settings).unwrap();
        let loaded = load_settings(dir.path());
        assert_eq!(loaded.profiles[0].id, "p2");
        assert_eq!(loaded.profiles[0].name, "第二个配置");
        assert!(loaded.is_first_profile("p2"));
        assert!(!loaded.is_first_profile(DEFAULT_PROFILE_ID));
        assert!(loaded.profile(DEFAULT_PROFILE_ID).unwrap().last_checkin.is_none());
        assert_eq!(loaded.active_profile, "p2");
        // 顶层字段镜像的是默认配置，不是当前活动配置。
        assert!(loaded.last_checkin.is_none());
        assert!(!loaded.shutdown_after_checkin);
    }

    #[test]
    fn profile_directories_are_isolated_and_default_is_legacy_compatible() {
        let root = Path::new(r"C:\project\fzu-checkin");
        assert_eq!(profile_dir(root, DEFAULT_PROFILE_ID), root);
        assert_eq!(profile_config_path(root, DEFAULT_PROFILE_ID), root.join("config.yaml"));
        assert_eq!(profile_logs_dir(root, DEFAULT_PROFILE_ID), root.join("logs"));
        assert_eq!(profile_backups_dir(root, DEFAULT_PROFILE_ID), root.join("backups"));
        let extra = profile_dir(root, "p2");
        assert_eq!(extra, root.join("configs").join("p2"));
        assert_eq!(profile_config_path(root, "p2"), extra.join("config.yaml"));
        assert_eq!(profile_logs_dir(root, "p2"), extra.join("logs"));
        assert_eq!(profile_backups_dir(root, "p2"), extra.join("backups"));
        assert_eq!(profile_data_dir(root, "p2"), extra.join("data"));
    }
}
