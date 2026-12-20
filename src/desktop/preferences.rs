//! 桌面程序本地偏好（.fzu-desktop-settings.json），对应 `desktop/preferences.py`。

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

pub const SETTINGS_FILENAME: &str = ".fzu-desktop-settings.json";
pub const CHECKIN_STATUSES: [&str; 4] = ["success", "vacation", "failed", "stopped"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CheckinRecord {
    pub date: String,
    pub time: String,
    pub status: String,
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
    #[serde(default = "default_true")]
    pub autostart_time_limit: bool,
    #[serde(default)]
    pub auto_done: Vec<String>,
    #[serde(default)]
    pub scheduled_tasks: Vec<String>,
    #[serde(default)]
    pub last_checkin: Option<CheckinRecord>,
    #[serde(default)]
    pub shutdown_after_checkin: bool,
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
            autostart_time_limit: true,
            auto_done: Vec::new(),
            scheduled_tasks: Vec::new(),
            last_checkin: None,
            shutdown_after_checkin: false,
        }
    }
}

impl Settings {
    pub fn to_json(&self) -> Value {
        let last = match &self.last_checkin {
            Some(record) => json!({"date": record.date, "time": record.time, "status": record.status}),
            None => json!({}),
        };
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
            "auto_done": self.auto_done,
            "scheduled_tasks": self.scheduled_tasks,
            "last_checkin": last,
            "shutdown_after_checkin": self.shutdown_after_checkin,
        })
    }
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
    result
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
        s.scheduled_tasks = vec!["21:35".into()];
        save_settings(dir.path(), &s).unwrap();
        let loaded = load_settings(dir.path());
        assert_eq!(loaded.theme, "dark");
        assert_eq!(loaded.scheduled_tasks, vec!["21:35"]);
    }
}
