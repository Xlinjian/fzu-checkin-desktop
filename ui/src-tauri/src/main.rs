#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! 福大晚点名 · 路线 B 新界面原型（Tauri 2 + WebView2）
//!
//! 本原型只读取真实配置/偏好/日志，并提供只读的安全 CLI 调用（--version / --validate-config）。
//! 不写回 config.yaml，不执行真实签到，不替换旧 福大晚点名.exe。

use serde::Serialize;
use serde_json::{json, Value};
use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::UNIX_EPOCH;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};

const MASK: &str = "••••";
/// 托盘图标必须用内嵌的 RGBA 数据显式设置：rcedit 写入的图标资源 ID 与
/// Tauri 期望的 32512 不一致，`default_window_icon()` 会返回 None，托盘会变成空白。
const TRAY_ICON: tauri::image::Image<'static> = tauri::include_image!("icons/tray.png");
const APP_ICON: tauri::image::Image<'static> = tauri::include_image!("icons/icon.png");
/// WebView2 轻量化参数。设置 additional_browser_args 会覆盖 wry 默认值，需保留默认禁用的三项。
const WEBVIEW_BROWSER_ARGS: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,Translate,OptimizationHints --disable-background-networking --disable-component-update --disable-sync --disable-default-apps --disable-extensions --disable-breakpad --disable-domain-reliability --no-first-run --js-flags=--max-old-space-size=64";
const SENSITIVE_PATHS: [&str; 8] = [
    "user.token",
    "user.password",
    "user.cookie",
    "user.phone",
    "notify.serverchan_key",
    "notify.pushplus_token",
    "notify.bark_url",
    "notify.wecom_webhook",
];

#[derive(Clone, Serialize)]
struct LogLine {
    time: String,
    text: String,
}

struct RunManager {
    running: bool,
    state: String,
    mode: String,
    profile_id: String,
    last_exit: Option<i32>,
    lines: Vec<LogLine>,
    rev: u64,
    child: Option<Child>,
    readers: Vec<JoinHandle<()>>,
}

fn run_manager() -> &'static Mutex<RunManager> {
    static RUN: OnceLock<Mutex<RunManager>> = OnceLock::new();
    RUN.get_or_init(|| {
        Mutex::new(RunManager {
            running: false,
            state: "任务空闲".into(),
            mode: String::new(),
            profile_id: String::new(),
            last_exit: None,
            lines: Vec::new(),
            rev: 0,
            child: None,
            readers: Vec::new(),
        })
    })
}

fn now_hms() -> String {
    chrono::Local::now().format("%H:%M:%S").to_string()
}

static EXITING: AtomicBool = AtomicBool::new(false);

fn pref_value(root: &Path, key: &str) -> Option<Value> {
    fs::read_to_string(root.join(".fzu-desktop-settings.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.get(key).cloned())
}

fn pref_bool(root: &Path, key: &str, default: bool) -> bool {
    pref_value(root, key).and_then(|v| v.as_bool()).unwrap_or(default)
}

fn pref_f64(root: &Path, key: &str, default: f64) -> f64 {
    pref_value(root, key).and_then(|v| v.as_f64()).unwrap_or(default)
}

#[cfg(windows)]
fn confirm_exit_dialog() -> bool {
    #[link(name = "user32")]
    extern "system" {
        fn MessageBoxW(hwnd: *mut core::ffi::c_void, text: *const u16, caption: *const u16, utype: u32) -> i32;
    }
    let text: Vec<u16> = "确定退出福大晚点名吗？\r\n后台计划任务仍会按计划时间执行。\0".encode_utf16().collect();
    let caption: Vec<u16> = "退出确认\0".encode_utf16().collect();
    let result = unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), caption.as_ptr(), 0x0000_0004 | 0x0000_0020) };
    result == 6
}

#[cfg(not(windows))]
fn confirm_exit_dialog() -> bool { true }

/// 主窗口按需创建：静默启动/仅托盘待机时不创建 WebView2 进程，内存占用只有本进程。
fn create_main_window(app: &tauri::AppHandle) -> tauri::Result<tauri::WebviewWindow> {
    WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
        .title("福大晚点名 · 桌面管理")
        .inner_size(820.0, 590.0)
        .min_inner_size(740.0, 540.0)
        .decorations(false)
        .shadow(false)
        .resizable(true)
        .center()
        .visible(false)
        .additional_browser_args(WEBVIEW_BROWSER_ARGS)
        .icon(APP_ICON)?
        .build()
}

fn show_main_window(app: &tauri::AppHandle) {
    let win = match app.get_webview_window("main") {
        Some(win) => win,
        None => match create_main_window(app) {
            Ok(win) => {
                let root = find_project_root();
                let opacity = pref_f64(&root, "window_opacity", 1.0);
                if opacity < 0.999 {
                    apply_window_opacity(app, opacity);
                }
                win
            }
            Err(e) => {
                eprintln!("创建主窗口失败：{e}");
                return;
            }
        },
    };
    let _ = win.show();
    let _ = win.unminimize();
    let _ = win.set_focus();
    if let Some(tray) = app.tray_by_id("fzu-tray") {
        let _ = tray.set_tooltip(Some("福大晚点名"));
    }
}

fn request_app_exit(app: &tauri::AppHandle) {
    let root = find_project_root();
    if pref_bool(&root, "confirm_exit", false) && !confirm_exit_dialog() {
        return;
    }
    EXITING.store(true, Ordering::SeqCst);
    app.exit(0);
}

#[cfg(windows)]
fn apply_window_opacity(app: &tauri::AppHandle, opacity: f64) -> bool {
    #[link(name = "user32")]
    extern "system" {
        fn GetWindowLongPtrW(hwnd: *mut core::ffi::c_void, index: i32) -> isize;
        fn SetWindowLongPtrW(hwnd: *mut core::ffi::c_void, index: i32, value: isize) -> isize;
        fn SetLayeredWindowAttributes(hwnd: *mut core::ffi::c_void, key: u32, alpha: u8, flags: u32) -> i32;
    }
    let Some(win) = app.get_webview_window("main") else { return false };
    let Ok(hwnd) = win.hwnd() else { return false };
    let h = hwnd.0 as *mut core::ffi::c_void;
    let alpha = (opacity.clamp(0.75, 1.0) * 255.0).round() as u8;
    unsafe {
        let ex = GetWindowLongPtrW(h, -20);
        SetWindowLongPtrW(h, -20, ex | 0x0008_0000); // WS_EX_LAYERED
        SetLayeredWindowAttributes(h, 0, alpha, 0x0000_0002) != 0 // LWA_ALPHA
    }
}

#[cfg(not(windows))]
fn apply_window_opacity(_app: &tauri::AppHandle, _opacity: f64) -> bool { false }

/// 隐藏到托盘后回收本进程与 WebView2 子进程的工作集，降低驻留内存。
#[cfg(windows)]
fn trim_working_sets() {
    #[repr(C)]
    struct ProcessEntry32W {
        dw_size: u32,
        cnt_usage: u32,
        th32_process_id: u32,
        th32_default_heap_id: usize,
        th32_module_id: u32,
        cnt_threads: u32,
        th32_parent_process_id: u32,
        pc_pri_class_base: i32,
        dw_flags: u32,
        sz_exe_file: [u16; 260],
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut core::ffi::c_void;
        fn GetCurrentProcessId() -> u32;
        fn SetProcessWorkingSetSize(h_process: *mut core::ffi::c_void, min: usize, max: usize) -> i32;
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> *mut core::ffi::c_void;
        fn Process32FirstW(snapshot: *mut core::ffi::c_void, entry: *mut ProcessEntry32W) -> i32;
        fn Process32NextW(snapshot: *mut core::ffi::c_void, entry: *mut ProcessEntry32W) -> i32;
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut core::ffi::c_void;
        fn CloseHandle(object: *mut core::ffi::c_void) -> i32;
    }
    unsafe {
        SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
        let snapshot = CreateToolhelp32Snapshot(0x0000_0002, 0);
        if snapshot.is_null() || snapshot as isize == -1 {
            return;
        }
        let mut entries: Vec<(u32, u32, String)> = Vec::new();
        let mut entry: ProcessEntry32W = std::mem::zeroed();
        entry.dw_size = std::mem::size_of::<ProcessEntry32W>() as u32;
        if Process32FirstW(snapshot, &mut entry) != 0 {
            loop {
                let end = entry.sz_exe_file.iter().position(|&c| c == 0).unwrap_or(260);
                let name = String::from_utf16_lossy(&entry.sz_exe_file[..end]).to_ascii_lowercase();
                entries.push((entry.th32_process_id, entry.th32_parent_process_id, name));
                if Process32NextW(snapshot, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snapshot);
        // 收集本进程的所有后代进程（WebView2 的浏览器/渲染/GPU/工具进程）。
        let own_pid = GetCurrentProcessId();
        let mut tree = vec![own_pid];
        let mut i = 0;
        while i < tree.len() {
            let parent = tree[i];
            for (pid, ppid, _) in &entries {
                if *ppid == parent && !tree.contains(pid) {
                    tree.push(*pid);
                }
            }
            i += 1;
        }
        for (pid, _, name) in &entries {
            if name == "msedgewebview2.exe" && tree.contains(pid) {
                let handle = OpenProcess(0x0500, 0, *pid); // PROCESS_SET_QUOTA | PROCESS_QUERY_INFORMATION
                if !handle.is_null() {
                    SetProcessWorkingSetSize(handle, usize::MAX, usize::MAX);
                    CloseHandle(handle);
                }
            }
        }
    }
}

#[cfg(not(windows))]
fn trim_working_sets() {}

fn trim_after_hide() {
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_millis(700));
        trim_working_sets();
    });
}

fn append_run_line(text: String) {
    if text.trim().is_empty() {
        return;
    }
    let mut mgr = run_manager().lock().unwrap();
    mgr.lines.push(LogLine { time: now_hms(), text });
    if mgr.lines.len() > 1500 {
        let remove = mgr.lines.len() - 1500;
        mgr.lines.drain(0..remove);
    }
    mgr.rev = mgr.rev.wrapping_add(1);
}

fn spawn_reader<R: Read + Send + 'static>(stream: R) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let reader = BufReader::new(stream);
        for line in reader.lines() {
            match line {
                Ok(text) => append_run_line(text),
                Err(_) => break,
            }
        }
    })
}

struct TokenManager {
    running: bool,
    waiting_code: bool,
    done: bool,
    success: bool,
    message: String,
    lines: Vec<String>,
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    readers: Vec<JoinHandle<()>>,
}

fn token_manager() -> &'static Mutex<TokenManager> {
    static TOKEN: OnceLock<Mutex<TokenManager>> = OnceLock::new();
    TOKEN.get_or_init(|| {
        Mutex::new(TokenManager {
            running: false,
            waiting_code: false,
            done: false,
            success: false,
            message: String::new(),
            lines: Vec::new(),
            child: None,
            stdin: None,
            readers: Vec::new(),
        })
    })
}

fn spawn_token_reader<R: Read + Send + 'static>(stream: R) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let reader = BufReader::new(stream);
        for line in reader.lines() {
            match line {
                Ok(text) => {
                    let trimmed = text.trim().to_string();
                    if trimmed.is_empty() { continue; }
                    let mut mgr = token_manager().lock().unwrap();
                    mgr.lines.push(format!("{}  {}", now_hms(), trimmed));
                    mgr.message = trimmed.clone();
                    if trimmed.contains("请输入短信验证码") {
                        mgr.waiting_code = true;
                    }
                    if trimmed.contains("登录成功") || trimmed.contains("验证成功") || trimmed.contains("Token 已写回") {
                        mgr.success = true;
                    }
                }
                Err(_) => break,
            }
        }
    })
}

fn cli_path(root: &Path) -> PathBuf {
    let bin = root.join("bin").join("fzu-checkin.exe");
    if bin.is_file() { bin } else { root.join("fzu-checkin.exe") }
}

fn is_project_root(p: &Path) -> bool {
    p.join("config.yaml").is_file() && cli_path(p).is_file()
}

fn find_project_root() -> PathBuf {
    if let Ok(raw) = env::var("FZU_PROJECT_ROOT") {
        let p = PathBuf::from(raw);
        if p.is_dir() {
            return p;
        }
    }
    if let Ok(cwd) = env::current_dir() {
        for anc in cwd.ancestors() {
            if is_project_root(anc) {
                return anc.to_path_buf();
            }
        }
    }
    if let Ok(exe) = env::current_exe() {
        for anc in exe.ancestors() {
            if is_project_root(anc) {
                return anc.to_path_buf();
            }
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

/// 首次启动且缺少 config.yaml 时写入内置的无注释默认配置，不再依赖模板文件。
fn ensure_default_config(root: &Path) {
    let path = root.join("config.yaml");
    if !path.exists() && cli_path(root).is_file() {
        let _ = fs::write(path, DEFAULT_PROFILE_CONFIG_YAML);
    }
}

// ───────────────────────── 多配置档案（v2.7.0） ─────────────────────────
// 配置列表与每配置状态保存在 .fzu-desktop-settings.json：
//   profiles: [{id,name,last_checkin,auto_done,scheduled_tasks,shutdown_after_checkin}, ...]
//   active_profile: 当前在界面选中的配置 id
// 顶层同名字段始终镜像默认配置（兼容旧版本与旧任务）。默认配置仍用根目录 config.yaml；
// 新增配置使用独立目录 configs\<id>\（config.yaml、backups、logs、data）。

const DEFAULT_PROFILE_ID: &str = "default";

// 新配置的初始内容：只有具体 YAML 配置项，不含注释、说明或模板标记。
const DEFAULT_PROFILE_CONFIG_YAML: &str = r#"fmaa:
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

fn settings_file(root: &Path) -> PathBuf {
    root.join(".fzu-desktop-settings.json")
}

fn read_settings_json(root: &Path) -> Value {
    fs::read_to_string(settings_file(root))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .unwrap_or_else(|| json!({}))
}

fn write_settings_json(root: &Path, settings: &Value) -> Result<(), String> {
    let text = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?;
    fs::write(settings_file(root), format!("{text}\n")).map_err(|e| e.to_string())
}

fn valid_profile_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 32
        && id.chars().next().map(|c| c.is_ascii_alphanumeric()).unwrap_or(false)
        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn default_profile_from_legacy(settings: &Value) -> Value {
    json!({
        "id": DEFAULT_PROFILE_ID,
        "name": "默认配置",
        "last_checkin": settings.get("last_checkin").cloned().unwrap_or_else(|| json!({})),
        "auto_done": settings.get("auto_done").cloned().unwrap_or_else(|| json!([])),
        "scheduled_tasks": settings.get("scheduled_tasks").cloned().unwrap_or_else(|| json!([])),
        "shutdown_after_checkin": settings.get("shutdown_after_checkin").and_then(Value::as_bool).unwrap_or(false),
    })
}

fn normalize_settings_json(settings: &mut Value) {
    if !settings.is_object() {
        *settings = json!({});
    }
    let mut profiles: Vec<Value> = settings
        .get("profiles")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let obj = item.as_object()?;
                    let id = obj.get("id")?.as_str()?.trim().to_string();
                    if !valid_profile_id(&id) {
                        return None;
                    }
                    let mut name: String = obj
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .chars()
                        .take(30)
                        .collect();
                    if name.is_empty() {
                        name = if id == DEFAULT_PROFILE_ID { "默认配置".into() } else { "配置".into() };
                    }
                    Some(json!({
                        "id": id,
                        "name": name,
                        "last_checkin": obj.get("last_checkin").cloned().unwrap_or_else(|| json!({})),
                        "auto_done": obj.get("auto_done").cloned().unwrap_or_else(|| json!([])),
                        "scheduled_tasks": obj.get("scheduled_tasks").cloned().unwrap_or_else(|| json!([])),
                        "shutdown_after_checkin": obj.get("shutdown_after_checkin").and_then(Value::as_bool).unwrap_or(false),
                    }))
                })
                .collect()
        })
        .unwrap_or_default();
    let mut seen: Vec<String> = Vec::new();
    profiles.retain(|profile| {
        let id = profile.get("id").and_then(Value::as_str).unwrap_or("").to_string();
        if seen.contains(&id) { false } else { seen.push(id); true }
    });
    if !profiles.iter().any(|p| p.get("id").and_then(Value::as_str) == Some(DEFAULT_PROFILE_ID)) {
        profiles.insert(0, default_profile_from_legacy(settings));
    }
    if let Some(default) = profiles.iter().find(|p| p.get("id").and_then(Value::as_str) == Some(DEFAULT_PROFILE_ID)) {
        for key in ["last_checkin", "auto_done", "scheduled_tasks", "shutdown_after_checkin"] {
            if let Some(v) = default.get(key) {
                settings[key] = v.clone();
            }
        }
    }
    let requested = settings.get("active_profile").and_then(Value::as_str).unwrap_or("").to_string();
    let active_ok = profiles.iter().any(|p| p.get("id").and_then(Value::as_str) == Some(requested.as_str()));
    let fallback = profiles.first().and_then(|p| p.get("id")).and_then(Value::as_str).unwrap_or(DEFAULT_PROFILE_ID).to_string();
    settings["profiles"] = Value::Array(profiles);
    settings["active_profile"] = json!(if active_ok { requested } else { fallback });
}

fn active_profile_id(settings: &Value) -> String {
    settings.get("active_profile").and_then(Value::as_str).unwrap_or(DEFAULT_PROFILE_ID).to_string()
}

fn is_first_profile(settings: &Value, id: &str) -> bool {
    settings
        .get("profiles")
        .and_then(Value::as_array)
        .and_then(|items| items.first())
        .and_then(|p| p.get("id"))
        .and_then(Value::as_str)
        == Some(id)
}

fn profile_briefs(settings: &Value) -> Vec<Value> {
    settings
        .get("profiles")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|p| {
                    Some(json!({
                        "id": p.get("id")?.as_str()?,
                        "name": p.get("name")?.as_str()?,
                    }))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn profile_dir(root: &Path, id: &str) -> PathBuf {
    if id == DEFAULT_PROFILE_ID {
        root.to_path_buf()
    } else {
        root.join("configs").join(id)
    }
}

fn profile_config_path(root: &Path, id: &str) -> PathBuf {
    profile_dir(root, id).join("config.yaml")
}

fn profile_logs_dir(root: &Path, id: &str) -> PathBuf {
    profile_dir(root, id).join("logs")
}

fn profile_backups_dir(root: &Path, id: &str) -> PathBuf {
    profile_dir(root, id).join("backups")
}

/// 把当前选中配置的状态覆盖到顶层字段，供旧前端字段（settings.last_checkin 等）读取。
fn settings_view(raw: &Value) -> Value {
    let mut view = raw.clone();
    let active = active_profile_id(raw);
    if let Some(entry) = raw
        .get("profiles")
        .and_then(Value::as_array)
        .and_then(|items| items.iter().find(|p| p.get("id").and_then(Value::as_str) == Some(active.as_str())))
    {
        for key in ["last_checkin", "auto_done", "scheduled_tasks", "shutdown_after_checkin"] {
            if let Some(value) = entry.get(key) {
                view[key] = value.clone();
            }
        }
    }
    view
}

fn profile_response(settings: &Value) -> Value {
    let active = active_profile_id(settings);
    json!({
        "ok": true,
        "profiles": profile_briefs(settings),
        "active_profile": active,
        "fmaa_allowed": is_first_profile(settings, &active),
        "settings": settings_view(settings),
    })
}

fn active_profile_from_disk(root: &Path) -> (String, bool) {
    let mut settings = read_settings_json(root);
    normalize_settings_json(&mut settings);
    let active = active_profile_id(&settings);
    (active.clone(), is_first_profile(&settings, &active))
}

fn modified_secs(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn list_logs(dir: &Path) -> Vec<Value> {
    let mut out: Vec<(u64, String, u64)> = Vec::new();
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) != Some("log") {
                continue;
            }
            if let Ok(meta) = entry.metadata() {
                if !meta.is_file() {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().to_string();
                out.push((modified_secs(&meta), name, meta.len()));
            }
        }
    }
    out.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    out.into_iter()
        .map(|(modified, name, size)| json!({"name": name, "size": size, "modified": modified}))
        .collect()
}

fn run_hidden(exe: &Path, args: &[&str], cwd: &Path) -> Result<(i32, String), String> {
    let mut cmd = Command::new(exe);
    cmd.args(args).current_dir(cwd);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let output = cmd.output().map_err(|e| e.to_string())?;
    let mut text = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !stderr.trim().is_empty() {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&stderr);
    }
    Ok((output.status.code().unwrap_or(-1), text))
}

fn read_desktop_version(root: &Path) -> String {
    for candidate in [root.join("core").join("Cargo.toml"), root.join("Cargo.toml")] {
        if let Ok(text) = fs::read_to_string(candidate) {
            for line in text.lines() {
                let l = line.trim();
                if let Some(rest) = l.strip_prefix("version = \"") {
                    if let Some(v) = rest.split('"').next() {
                        return v.to_string();
                    }
                }
            }
        }
    }
    String::new()
}

fn read_project_version(root: &Path) -> String {
    for rel in [
        "fzu-auto-checkin-main/server/internal/server/server.go",
        "server/internal/server/server.go",
    ] {
        if let Ok(text) = fs::read_to_string(root.join(rel)) {
            if let Some(pos) = text.find("const Version = \"") {
                let rest = &text[pos + "const Version = \"".len()..];
                if let Some(end) = rest.find('"') {
                    return rest[..end].trim().to_string();
                }
            }
        }
    }
    "1.6.7".to_string()
}

/// `--version` 子进程只在 CLI 文件变化时运行一次；避免每次 get_state 都启动进程。
fn cached_cli_version(cli: &Path, root: &Path) -> String {
    static CACHE: OnceLock<Mutex<Option<(PathBuf, u64, String)>>> = OnceLock::new();
    let stamp = fs::metadata(cli).map(|m| modified_secs(&m)).unwrap_or(0);
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock() {
        if let Some((path, cached_stamp, version)) = guard.as_ref() {
            if path == cli && *cached_stamp == stamp {
                return version.clone();
            }
        }
    }
    let version = run_hidden(cli, &["--version"], root)
        .map(|(_, out)| out.trim().to_string())
        .unwrap_or_default();
    if !version.is_empty() {
        if let Ok(mut guard) = cache.lock() {
            *guard = Some((cli.to_path_buf(), stamp, version.clone()));
        }
    }
    version
}

fn get_path<'a>(value: &'a Value, dotted: &str) -> Option<&'a Value> {
    let mut cur = value;
    for key in dotted.split('.') {
        cur = cur.get(key)?;
    }
    Some(cur)
}

fn set_path(value: &mut Value, dotted: &str, new_value: Value) {
    let keys: Vec<&str> = dotted.split('.').collect();
    let mut cur = value;
    for (i, key) in keys.iter().enumerate() {
        if !cur.is_object() {
            *cur = json!({});
        }
        if i + 1 == keys.len() {
            if let Some(obj) = cur.as_object_mut() {
                obj.insert((*key).to_string(), new_value);
            }
            return;
        }
        if !cur.get(*key).map(|v| v.is_object()).unwrap_or(false) {
            if let Some(obj) = cur.as_object_mut() {
                obj.insert((*key).to_string(), json!({}));
            }
        }
        cur = cur.get_mut(*key).unwrap();
    }
}

fn restore_masked_values(original: &Value, edited: &mut Value) {
    for dotted in SENSITIVE_PATHS {
        if get_path(edited, dotted).and_then(Value::as_str) == Some(MASK) {
            if let Some(old) = get_path(original, dotted).cloned() {
                set_path(edited, dotted, old);
            }
        }
    }
}

fn quote_yaml_time_scalars(text: &str) -> String {
    let re_key = regex::Regex::new(r"^(\s*[A-Za-z_][A-Za-z0-9_]*:\s*)(\d{1,2}:\d{2})(\s*)$").unwrap();
    let re_item = regex::Regex::new(r"^(\s*-\s*)(\d{1,2}:\d{2})(\s*)$").unwrap();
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

fn dump_config(cfg: &Value) -> String {
    let text = serde_yaml::to_string(cfg).unwrap_or_else(|_| "{}\n".into());
    quote_yaml_time_scalars(&text)
}

#[derive(Clone)]
struct BackupInfo {
    path: PathBuf,
    bytes: Vec<u8>,
    existed: bool,
}

fn write_with_backup(root: &Path, profile_id: &str, payload: &str) -> Result<BackupInfo, String> {
    let path = profile_config_path(root, profile_id);
    let original_bytes = fs::read(&path).map_err(|e| format!("读取旧配置失败：{e}"))?;
    let backup_path = profile_backups_dir(root, profile_id).join("config.previous.yaml");
    if let Some(parent) = backup_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建备份目录失败：{e}"))?;
    }
    let existed = backup_path.is_file();
    let backup_bytes = fs::read(&backup_path).unwrap_or_default();
    fs::copy(&path, &backup_path).map_err(|e| format!("写入配置备份失败：{e}"))?;
    let temp = path.with_file_name("config.yaml.tmp");
    let result = (|| -> std::io::Result<()> {
        use std::io::Write;
        let mut f = fs::OpenOptions::new().create(true).truncate(true).write(true).open(&temp)?;
        f.write_all(payload.as_bytes())?;
        f.flush()?;
        f.sync_all()?;
        drop(f);
        fs::rename(&temp, &path)?;
        Ok(())
    })();
    let _ = fs::remove_file(&temp);
    if let Err(e) = result {
        let _ = fs::write(&path, &original_bytes);
        return Err(format!("写入配置失败：{e}"));
    }
    Ok(BackupInfo { path: backup_path, bytes: backup_bytes, existed })
}

fn rollback(_root: &Path, backup: &BackupInfo) {
    if backup.existed {
        let _ = fs::write(&backup.path, &backup.bytes);
    } else {
        let _ = fs::remove_file(&backup.path);
    }
}

#[tauri::command(async)]
fn get_state() -> Value {
    let root = find_project_root();
    ensure_default_config(&root);
    let mut settings_raw = read_settings_json(&root);
    normalize_settings_json(&mut settings_raw);
    let active_id = active_profile_id(&settings_raw);
    let fmaa_allowed = is_first_profile(&settings_raw, &active_id);
    let settings = settings_view(&settings_raw);
    let cfg_path = profile_config_path(&root, &active_id);
    let mut config = json!({});
    let mut config_error = String::new();
    let mut config_yaml = String::new();
    match fs::read_to_string(&cfg_path) {
        Ok(text) => {
            config_yaml = text.clone();
            match serde_yaml::from_str::<Value>(&text) {
                Ok(v) => config = v,
                Err(e) => config_error = format!("config.yaml 解析失败：{e}"),
            }
        }
        Err(e) => config_error = format!("无法读取 config.yaml：{e}"),
    }

    let cli = cli_path(&root);
    let cli_version = if cli.is_file() {
        cached_cli_version(&cli, &root)
    } else {
        String::new()
    };

    json!({
        "project_root": root.to_string_lossy(),
        "config_path": cfg_path.to_string_lossy(),
        "config": config,
        "config_yaml": config_yaml,
        "config_error": config_error,
        "settings": settings,
        "profiles": profile_briefs(&settings_raw),
        "active_profile": active_id,
        "profile_id": active_id,
        "fmaa_allowed": fmaa_allowed,
        "desktop_version": read_desktop_version(&root),
        "project_version": read_project_version(&root),
        "cli_version": cli_version,
        "cli_present": cli.is_file(),
        "engine_present": root.join("fzu-auto-checkin-main").join("src").is_dir(),
        "local_src_present": root.join("local-src").join("main.py").is_file(),
        "log_files": list_logs(&profile_logs_dir(&root, &active_id)),
    })
}

fn persist_edited_config(root: &Path, profile_id: &str, original_text: &str, edited: &Value) -> Value {
    let cfg_path = profile_config_path(root, profile_id);
    let payload = dump_config(edited);
    if payload == original_text {
        return json!({"ok": true, "saved": false, "message": "配置未变化", "config_yaml": payload});
    }
    let backup = match write_with_backup(&root, profile_id, &payload) {
        Ok(b) => b,
        Err(e) => return json!({"ok": false, "message": e}),
    };
    let cli = cli_path(&root);
    if cli.is_file() {
        if let Ok((code, output)) = run_hidden(&cli, &["--profile", profile_id, "--validate-config"], &root) {
            if code != 0 {
                let _ = fs::write(&cfg_path, &original_text);
                rollback(&root, &backup);
                return json!({"ok": false, "message": format!("配置校验未通过，已还原：\n{output}")});
            }
        }
    }
    json!({"ok": true, "saved": true, "message": "配置已保存并生成备份", "backup": "backups/config.previous.yaml", "config_yaml": payload})
}

#[tauri::command(async)]
fn save_config_yaml(raw_text: String, masked: bool) -> Value {
    let root = find_project_root();
    let (profile_id, _) = active_profile_from_disk(&root);
    let cfg_path = profile_config_path(&root, &profile_id);
    let original_text = match fs::read_to_string(&cfg_path) {
        Ok(t) => t,
        Err(e) => return json!({"ok": false, "message": format!("读取旧配置失败：{e}")}),
    };
    let original: Value = match serde_yaml::from_str(&original_text) {
        Ok(v) => v,
        Err(e) => return json!({"ok": false, "message": format!("旧配置解析失败：{e}")}),
    };
    let mut edited: Value = match serde_yaml::from_str(&raw_text) {
        Ok(v) => v,
        Err(e) => return json!({"ok": false, "message": format!("YAML 格式有误：\n{e}")}),
    };
    if !edited.is_object() {
        return json!({"ok": false, "message": "YAML 顶层必须是键值映射。"});
    }
    if masked {
        restore_masked_values(&original, &mut edited);
    }
    persist_edited_config(&root, &profile_id, &original_text, &edited)
}

#[tauri::command(async)]
fn save_fmaa(draft: Value) -> Value {
    let root = find_project_root();
    let (profile_id, fmaa_allowed) = active_profile_from_disk(&root);
    if !fmaa_allowed {
        return json!({"ok": false, "message": "仅排序第一的配置可以使用 FMAA；本配置的 FMAA 设置已保留但处于禁用状态。"});
    }
    let cfg_path = profile_config_path(&root, &profile_id);
    let original_text = match fs::read_to_string(&cfg_path) {
        Ok(t) => t,
        Err(e) => return json!({"ok": false, "message": format!("读取旧配置失败：{e}")}),
    };
    let mut edited: Value = match serde_yaml::from_str(&original_text) {
        Ok(v) => v,
        Err(e) => return json!({"ok": false, "message": format!("旧配置解析失败：{e}")}),
    };
    for key in ["mode", "login", "instance", "address", "adb_path", "mumu_path"] {
        if let Some(v) = draft.get(key).and_then(Value::as_str) {
            set_path(&mut edited, &format!("fmaa.{key}"), Value::String(v.to_string()));
        }
    }
    for key in ["auto_detect", "launch_on_failure", "restart_adb_server", "restart_adb_process", "minimize_emulator", "shutdown_after"] {
        if let Some(v) = draft.get(key).and_then(Value::as_bool) {
            set_path(&mut edited, &format!("fmaa.{key}"), Value::Bool(v));
        }
    }
    persist_edited_config(&root, &profile_id, &original_text, &edited)
}

#[tauri::command(async)]
fn save_preferences(app: tauri::AppHandle, patch: Value) -> Value {
    let root = find_project_root();
    let mut settings = read_settings_json(&root);
    normalize_settings_json(&mut settings);
    let allowed = [
        "silent_start", "minimize_to_tray", "confirm_exit", "tray_notifications", "autostart",
        "autostart_time_limit", "check_updates_on_start", "startup_page", "quit_after_checkin",
        "window_opacity", "theme",
    ];
    if let Some(obj) = patch.as_object() {
        for (k, v) in obj {
            if allowed.contains(&k.as_str()) {
                settings[k] = v.clone();
            }
        }
    }
    // 签到成功后关机是每配置设置：写入当前选中的配置，而不是全局。
    if let Some(enabled) = patch.get("shutdown_after_checkin").and_then(Value::as_bool) {
        let active = active_profile_id(&settings);
        if let Some(items) = settings.get_mut("profiles").and_then(Value::as_array_mut) {
            if let Some(entry) = items
                .iter_mut()
                .find(|p| p.get("id").and_then(Value::as_str) == Some(active.as_str()))
            {
                entry["shutdown_after_checkin"] = json!(enabled);
            }
        }
    }
    // 前置设置未开启时，从项必须保持关闭（前端禁用点击，后端再兜底一次）。
    if !settings.get("autostart").and_then(Value::as_bool).unwrap_or(false) {
        settings["autostart_time_limit"] = json!(false);
    }
    if !settings.get("minimize_to_tray").and_then(Value::as_bool).unwrap_or(false) {
        settings["tray_notifications"] = json!(false);
    }
    if let Some(enabled) = patch.get("autostart").and_then(Value::as_bool) {
        let flag = if enabled { "--autostart-on" } else { "--autostart-off" };
        let res = run_cli_command(&[flag]);
        if !res.get("ok").and_then(Value::as_bool).unwrap_or(false) {
            return json!({
                "ok": false,
                "message": format!("更新开机自启失败：{}", res.get("output").and_then(Value::as_str).unwrap_or(""))
            });
        }
    }
    normalize_settings_json(&mut settings);
    if let Err(e) = write_settings_json(&root, &settings) {
        return json!({"ok": false, "message": format!("保存偏好失败：{e}")});
    }
    if let Some(opacity) = patch.get("window_opacity").and_then(Value::as_f64) {
        apply_window_opacity(&app, opacity);
    }
    json!({"ok": true, "settings": settings_view(&settings)})
}

#[tauri::command(async)]
fn start_token_login() -> Value {
    let root = find_project_root();
    let cli = cli_path(&root);
    if !cli.is_file() {
        return json!({"ok": false, "message": "未找到 fzu-checkin.exe"});
    }
    let mut mgr = token_manager().lock().unwrap();
    if mgr.running {
        return json!({"ok": false, "message": "正在登录中，请稍候或先取消。"});
    }
    mgr.running = true;
    mgr.waiting_code = false;
    mgr.done = false;
    mgr.success = false;
    mgr.message = "正在登录…".into();
    mgr.lines.clear();
    let mut cmd = Command::new(&cli);
    let (profile_id, _) = active_profile_from_disk(&root);
    cmd.arg("--profile").arg(&profile_id).arg("--sms-login").current_dir(&root).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    match cmd.spawn() {
        Ok(mut child) => {
            let stdin = child.stdin.take();
            let mut readers = Vec::new();
            if let Some(out) = child.stdout.take() { readers.push(spawn_token_reader(out)); }
            if let Some(err) = child.stderr.take() { readers.push(spawn_token_reader(err)); }
            mgr.child = Some(child);
            mgr.stdin = stdin;
            mgr.readers = readers;
            json!({"ok": true})
        }
        Err(e) => {
            mgr.running = false;
            mgr.done = true;
            mgr.message = format!("启动登录失败：{e}");
            json!({"ok": false, "message": mgr.message.clone()})
        }
    }
}

#[tauri::command(async)]
fn get_token_state() -> Value {
    let mut finished: Vec<JoinHandle<()>> = Vec::new();
    let mut payload = json!({});
    {
        let mut mgr = token_manager().lock().unwrap();
        if mgr.running {
            let status = match mgr.child.as_mut() {
                Some(child) => match child.try_wait() {
                    Ok(Some(status)) => Some(status),
                    _ => None,
                },
                None => None,
            };
            if let Some(status) = status {
                mgr.running = false;
                mgr.waiting_code = false;
                mgr.done = true;
                mgr.child = None;
                mgr.stdin = None;
                if !mgr.success && status.code() != Some(0) && mgr.message.trim().is_empty() {
                    mgr.message = format!("登录未完成（退出码 {}）", status.code().unwrap_or(-1));
                }
                finished = std::mem::take(&mut mgr.readers);
            }
        }
        if finished.is_empty() {
            payload = json!({
                "running": mgr.running,
                "waiting_code": mgr.waiting_code,
                "done": mgr.done,
                "success": mgr.success,
                "message": mgr.message,
                "lines": mgr.lines,
            });
        }
    }
    if !finished.is_empty() {
        for h in finished { let _ = h.join(); }
        let mgr = token_manager().lock().unwrap();
        return json!({
            "running": mgr.running,
            "waiting_code": mgr.waiting_code,
            "done": mgr.done,
            "success": mgr.success,
            "message": mgr.message,
            "lines": mgr.lines,
        });
    }
    payload
}

#[tauri::command(async)]
fn submit_token_code(code: String) -> Value {
    let mut mgr = token_manager().lock().unwrap();
    let Some(stdin) = mgr.stdin.as_mut() else {
        return json!({"ok": false, "message": "当前没有等待验证码的登录流程"});
    };
    if writeln!(stdin, "{}", code.trim()).is_err() || stdin.flush().is_err() {
        return json!({"ok": false, "message": "提交验证码失败"});
    }
    mgr.waiting_code = false;
    mgr.message = "正在验证验证码…".into();
    json!({"ok": true})
}

#[tauri::command(async)]
fn cancel_token_login() -> Value {
    let mut mgr = token_manager().lock().unwrap();
    if let Some(mut child) = mgr.child.take() {
        let _ = child.kill();
        let _ = child.wait();
    }
    mgr.stdin = None;
    mgr.running = false;
    mgr.waiting_code = false;
    mgr.done = false;
    mgr.message = "已取消登录".into();
    json!({"ok": true})
}

#[tauri::command(async)]
fn fetch_calendar() -> Value {
    run_cli_command(&["--fetch-calendar"])
}

#[tauri::command(async)]
fn apply_calendar_ranges(ranges: Value) -> Value {
    let root = find_project_root();
    let (profile_id, _) = active_profile_from_disk(&root);
    let cfg_path = profile_config_path(&root, &profile_id);
    let original_text = match fs::read_to_string(&cfg_path) {
        Ok(t) => t,
        Err(e) => return json!({"ok": false, "message": format!("读取旧配置失败：{e}")}),
    };
    let mut edited: Value = match serde_yaml::from_str(&original_text) {
        Ok(v) => v,
        Err(e) => return json!({"ok": false, "message": format!("旧配置解析失败：{e}")}),
    };
    let current = get_path(&edited, "vacation.skip_ranges").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut merged = current;
    if let Some(items) = ranges.as_array() {
        for item in items {
            let name = item.get("name").and_then(Value::as_str).unwrap_or("").trim();
            let start = item.get("start").and_then(Value::as_str).unwrap_or("").trim();
            let end = item.get("end").and_then(Value::as_str).unwrap_or("").trim();
            if name.is_empty() || start.is_empty() || end.is_empty() { continue; }
            let duplicate = merged.iter().any(|r| {
                r.get("name").and_then(Value::as_str) == Some(name)
                    && r.get("start").and_then(Value::as_str) == Some(start)
                    && r.get("end").and_then(Value::as_str) == Some(end)
            });
            if !duplicate {
                merged.push(json!({"name": name, "start": start, "end": end}));
            }
        }
    }
    if merged.is_empty() {
        return json!({"ok": false, "message": "没有可添加的校历假期"});
    }
    set_path(&mut edited, "vacation.skip_ranges", Value::Array(merged));
    persist_edited_config(&root, &profile_id, &original_text, &edited)
}

#[tauri::command(async)]
fn fmaa_test() -> Value {
    let root = find_project_root();
    let (profile_id, fmaa_allowed) = active_profile_from_disk(&root);
    if !fmaa_allowed {
        return json!({"ok": false, "code": -1, "output": "仅排序第一的配置可以使用 FMAA。"});
    }
    run_cli_profile(&root, &profile_id, &["--fmaa-probe"])
}

#[tauri::command(async)]
fn apply_updates() -> Value {
    run_cli_command(&["--update"])
}

#[tauri::command(async)]
fn start_checkin(mode: String) -> Value {
    let root = find_project_root();
    let cli = cli_path(&root);
    if !cli.is_file() {
        return json!({"ok": false, "message": "未找到 fzu-checkin.exe"});
    }
    let mut mgr = run_manager().lock().unwrap();
    if mgr.running {
        return json!({"ok": false, "message": "已有一个签到任务正在运行，请等待完成或先停止。"});
    }
    let (profile_id, _) = active_profile_from_disk(&root);
    let (label, force, preview) = match mode.as_str() {
        "now" => ("正在签到", true, false),
        "preview" => ("正在预演", false, true),
        _ => ("按计划运行中", false, false),
    };
    mgr.running = true;
    mgr.state = label.to_string();
    mgr.mode = mode.clone();
    mgr.profile_id = profile_id.clone();
    mgr.last_exit = None;
    mgr.lines.clear();
    mgr.rev = mgr.rev.wrapping_add(1);
    let mut cmd = Command::new(&cli);
    cmd.arg("--profile").arg(&profile_id)
        .arg("--engine-main").arg(profile_config_path(&root, &profile_id))
        .current_dir(&root)
        .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    if force { cmd.env("CHECKIN_FORCE", "1"); } else { cmd.env_remove("CHECKIN_FORCE"); }
    cmd.env_remove("CHECKIN_AUTO");
    if preview { cmd.env("FZU_FMAA_PREVIEW", "1"); } else { cmd.env_remove("FZU_FMAA_PREVIEW"); }
    cmd.env_remove("FZU_FMAA_DIRECT");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    match cmd.spawn() {
        Ok(mut child) => {
            let mut readers = Vec::new();
            if let Some(out) = child.stdout.take() { readers.push(spawn_reader(out)); }
            if let Some(err) = child.stderr.take() { readers.push(spawn_reader(err)); }
            mgr.child = Some(child);
            mgr.readers = readers;
            json!({"ok": true, "state": mgr.state})
        }
        Err(e) => {
            mgr.running = false;
            mgr.state = "任务空闲".into();
            json!({"ok": false, "message": format!("启动签到失败：{e}")})
        }
    }
}

#[tauri::command(async)]
fn stop_checkin() -> Value {
    let pid = {
        let mgr = run_manager().lock().unwrap();
        if !mgr.running {
            return json!({"ok": false, "message": "当前没有正在运行的任务"});
        }
        mgr.child.as_ref().map(|c| c.id())
    };
    if let Some(pid) = pid {
        let args = ["/PID", &pid.to_string(), "/T", "/F"].map(|s| s.to_string());
        let mut cmd = Command::new("taskkill.exe");
        cmd.args(&args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let _ = cmd.status();
    }
    append_run_line("已请求停止任务".into());
    json!({"ok": true})
}

fn checkin_output_indicates_success(lines: &[LogLine]) -> bool {
    lines.iter().any(|line| {
        let text = &line.text;
        text.contains("签到成功")
            || text.contains("已签到 / 无需操作")
            || text.contains("已签到/无需操作")
    })
}

/// 桌面端「立即签到 / 按计划运行」成功后，把今日成功记录写回本机偏好。
/// 这样当天后续的 Windows 计划任务与 `--silent` 调度会看到「今日已成功」而直接跳过，
/// 不会在第一次签到成功之后又于下一个计划时刻重复签到。预演签到不记录。
fn record_gui_checkin_success(profile_id: &str, mode: &str, exit_code: Option<i32>, lines: &[LogLine]) {
    if mode == "preview" || exit_code != Some(0) || !checkin_output_indicates_success(lines) {
        return;
    }
    let root = find_project_root();
    let mut value = read_settings_json(&root);
    normalize_settings_json(&mut value);
    let now = chrono::Local::now();
    let record = json!({
        "date": now.format("%Y-%m-%d").to_string(),
        "time": now.format("%H:%M").to_string(),
        "status": "success",
    });
    if let Some(items) = value.get_mut("profiles").and_then(Value::as_array_mut) {
        if let Some(entry) = items.iter_mut().find(|p| p.get("id").and_then(Value::as_str) == Some(profile_id)) {
            entry["last_checkin"] = record;
        }
    }
    normalize_settings_json(&mut value);
    let _ = write_settings_json(&root, &value);
}

#[tauri::command(async)]
fn get_run_state(since_rev: Option<u64>) -> Value {
    let mut finished: Vec<JoinHandle<()>> = Vec::new();
    let mut finished_run: Option<(String, String, Option<i32>)> = None;
    {
        let mut mgr = run_manager().lock().unwrap();
        if mgr.running {
            let status = match mgr.child.as_mut() {
                Some(child) => match child.try_wait() {
                    Ok(Some(status)) => Some(status),
                    _ => None,
                },
                None => None,
            };
            if let Some(status) = status {
                mgr.running = false;
                mgr.child = None;
                mgr.state = "任务空闲".into();
                mgr.last_exit = status.code();
                mgr.lines.push(LogLine {
                    time: now_hms(),
                    text: format!("退出码 {}", status.code().unwrap_or(-1)),
                });
                mgr.rev = mgr.rev.wrapping_add(1);
                finished = std::mem::take(&mut mgr.readers);
                finished_run = Some((mgr.profile_id.clone(), mgr.mode.clone(), mgr.last_exit));
            }
        }
    }
    if !finished.is_empty() {
        for h in finished { let _ = h.join(); }
    }
    if let Some((profile_id, mode, code)) = finished_run.as_ref() {
        // 读取线程可能稍后才把最后几行（含「签到成功」）放入日志，必须 join 之后再判定。
        let lines = run_manager().lock().unwrap().lines.clone();
        record_gui_checkin_success(profile_id, mode, *code, &lines);
    }
    let mgr = run_manager().lock().unwrap();
    let mut payload = json!({
        "running": mgr.running,
        "state": mgr.state,
        "mode": mgr.mode,
        "profile_id": mgr.profile_id,
        "last_exit": mgr.last_exit,
        "rev": mgr.rev,
    });
    // 日志未变化时不再把最多 1500 行文本经 IPC 重复传给前端。
    if since_rev != Some(mgr.rev) {
        payload["lines"] = json!(mgr.lines);
    }
    payload
}

fn run_cli_command(args: &[&str]) -> Value {
    let root = find_project_root();
    let cli = cli_path(&root);
    if !cli.is_file() {
        return json!({"ok": false, "code": -1, "output": "未找到 fzu-checkin.exe"});
    }
    match run_hidden(&cli, args, &root) {
        Ok((code, output)) => json!({"ok": code == 0, "code": code, "output": output}),
        Err(e) => json!({"ok": false, "code": -1, "output": format!("启动 CLI 失败：{e}")}),
    }
}

fn run_cli_profile(root: &Path, profile_id: &str, args: &[&str]) -> Value {
    let cli = cli_path(root);
    if !cli.is_file() {
        return json!({"ok": false, "code": -1, "output": "未找到 fzu-checkin.exe"});
    }
    let mut full: Vec<String> = vec!["--profile".into(), profile_id.into()];
    full.extend(args.iter().map(|s| s.to_string()));
    let refs: Vec<&str> = full.iter().map(String::as_str).collect();
    match run_hidden(&cli, &refs, root) {
        Ok((code, output)) => json!({"ok": code == 0, "code": code, "output": output}),
        Err(e) => json!({"ok": false, "code": -1, "output": format!("启动 CLI 失败：{e}")}),
    }
}

#[tauri::command(async)]
fn install_tasks() -> Value {
    let root = find_project_root();
    let (profile_id, _) = active_profile_from_disk(&root);
    run_cli_profile(&root, &profile_id, &["--install-tasks"])
}

#[tauri::command(async)]
fn remove_tasks() -> Value {
    let root = find_project_root();
    let (profile_id, _) = active_profile_from_disk(&root);
    run_cli_profile(&root, &profile_id, &["--remove-tasks"])
}

#[tauri::command(async)]
fn check_updates() -> Value { run_cli_command(&["--check-updates"]) }

#[tauri::command(async)]
fn open_project() -> Value {
    let mut cmd = Command::new("rundll32.exe");
    cmd.args(["url.dll,FileProtocolHandler", "https://github.com/Mahiroa/fzu-auto-checkin"]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    match cmd.spawn() {
        Ok(_) => json!({"ok": true}),
        Err(e) => json!({"ok": false, "message": e.to_string()}),
    }
}

#[tauri::command(async)]
fn open_url(url: String) -> Value {
    let trimmed = url.trim();
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
        return json!({"ok": false, "message": "无效的网址"});
    }
    let mut cmd = Command::new("rundll32.exe");
    cmd.args(["url.dll,FileProtocolHandler", trimmed]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    match cmd.spawn() {
        Ok(_) => json!({"ok": true}),
        Err(e) => json!({"ok": false, "message": e.to_string()}),
    }
}

#[tauri::command]
fn quit_app_now(app: tauri::AppHandle) -> Value {
    EXITING.store(true, Ordering::SeqCst);
    app.exit(0);
    json!({"ok": true})
}

fn json_number(v: &Value) -> Option<Value> {
    match v {
        Value::Number(n) => Some(Value::Number(n.clone())),
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() { return None; }
            if let Ok(i) = t.parse::<i64>() { return Some(json!(i)); }
            if let Ok(f) = t.parse::<f64>() { return Some(json!(f)); }
            None
        }
        _ => None,
    }
}

#[tauri::command(async)]
fn save_config_form(form: Value) -> Value {
    let root = find_project_root();
    let (profile_id, _) = active_profile_from_disk(&root);
    let cfg_path = profile_config_path(&root, &profile_id);
    let original_text = match fs::read_to_string(&cfg_path) {
        Ok(t) => t,
        Err(e) => return json!({"ok": false, "message": format!("读取旧配置失败：{e}")}),
    };
    let original: Value = match serde_yaml::from_str(&original_text) {
        Ok(v) => v,
        Err(e) => return json!({"ok": false, "message": format!("旧配置解析失败：{e}")}),
    };
    let mut edited = original.clone();
    for (section, keys) in [
        ("user", vec!["token", "username", "password", "phone"]),
        ("checkin", vec!["longitude", "latitude", "actual_location"]),
        ("notify", vec!["type", "serverchan_key"]),
    ] {
        if let Some(obj) = form.get(section) {
            for key in keys {
                let Some(v) = obj.get(key).and_then(Value::as_str) else { continue };
                if matches!((section, key), ("user", "token") | ("user", "password") | ("user", "phone") | ("notify", "serverchan_key"))
                    && v == MASK
                {
                    continue;
                }
                set_path(&mut edited, &format!("{section}.{key}"), Value::String(v.to_string()));
            }
        }
    }
    if let Some(v) = form.get("checkin").and_then(|c| c.get("location_jitter_m")) {
        if let Some(n) = json_number(v) { set_path(&mut edited, "checkin.location_jitter_m", n); }
    }
    if let Some(sched) = form.get("checkin").and_then(|c| c.get("schedule")) {
        for key in ["window_start", "window_end"] {
            if let Some(v) = sched.get(key).and_then(Value::as_str) {
                set_path(&mut edited, &format!("checkin.schedule.{key}"), Value::String(v.to_string()));
            }
        }
        if let Some(arr) = sched.get("times").and_then(Value::as_array) {
            let times: Vec<Value> = arr.iter().filter_map(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(|s| Value::String(s.to_string())).collect();
            set_path(&mut edited, "checkin.schedule.times", Value::Array(times));
        }
        for key in ["time_jitter_minutes", "max_wait_minutes", "tolerance_minutes"] {
            if let Some(v) = sched.get(key) {
                if let Some(n) = json_number(v) { set_path(&mut edited, &format!("checkin.schedule.{key}"), n); }
            }
        }
    }
    if let Some(arr) = form.get("checkin").and_then(|c| c.get("locations")).and_then(Value::as_array) {
        let mut locations = Vec::new();
        for item in arr {
            let lon = item.get("longitude").and_then(Value::as_str).unwrap_or("").trim();
            let lat = item.get("latitude").and_then(Value::as_str).unwrap_or("").trim();
            let place = item.get("actual_location").and_then(Value::as_str).unwrap_or("").trim();
            if lon.is_empty() && lat.is_empty() && place.is_empty() { continue; }
            let weight = item.get("weight").and_then(json_number).unwrap_or_else(|| json!(1));
            locations.push(json!({"longitude": lon, "latitude": lat, "actual_location": place, "weight": weight}));
        }
        set_path(&mut edited, "checkin.locations", Value::Array(locations));
    }
    if let Some(vac) = form.get("vacation") {
        for key in ["enabled", "notify"] {
            if let Some(b) = vac.get(key).and_then(Value::as_bool) {
                set_path(&mut edited, &format!("vacation.{key}"), Value::Bool(b));
            }
        }
        if let Some(arr) = vac.get("skip_ranges").and_then(Value::as_array) {
            let mut ranges = Vec::new();
            for item in arr {
                let name = item.get("name").and_then(Value::as_str).unwrap_or("").trim();
                let start = item.get("start").and_then(Value::as_str).unwrap_or("").trim();
                let end = item.get("end").and_then(Value::as_str).unwrap_or("").trim();
                if name.is_empty() && start.is_empty() && end.is_empty() { continue; }
                ranges.push(json!({"name": name, "start": start, "end": end}));
            }
            set_path(&mut edited, "vacation.skip_ranges", Value::Array(ranges));
        }
    }
    if let Some(b) = form.get("notify").and_then(|n| n.get("enabled")).and_then(Value::as_bool) {
        set_path(&mut edited, "notify.enabled", Value::Bool(b));
    }
    persist_edited_config(&root, &profile_id, &original_text, &edited)
}

#[tauri::command(async)]
fn restore_config_backup() -> Value {
    let root = find_project_root();
    let (profile_id, _) = active_profile_from_disk(&root);
    let path = profile_config_path(&root, &profile_id);
    let backup = profile_backups_dir(&root, &profile_id).join("config.previous.yaml");
    if !backup.is_file() {
        return json!({"ok": false, "message": "没有可回退的配置备份。"});
    }
    let temp = path.with_file_name("config.yaml.restore");
    match fs::copy(&backup, &temp).and_then(|_| fs::rename(&temp, &path)) {
        Ok(_) => json!({"ok": true, "message": "已恢复上一份配置备份"}),
        Err(e) => {
            let _ = fs::remove_file(&temp);
            json!({"ok": false, "message": format!("恢复备份失败：{e}")})
        }
    }
}

#[tauri::command(async)]
fn clear_logs() -> Value {
    let root = find_project_root();
    let (profile_id, _) = active_profile_from_disk(&root);
    let dir = profile_logs_dir(&root, &profile_id);
    let mut removed = 0usize;
    let mut errors: Vec<String> = Vec::new();
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("log") {
                continue;
            }
            match fs::remove_file(&path) {
                Ok(_) => removed += 1,
                Err(e) => errors.push(format!("{}: {e}", path.display())),
            }
        }
    }
    if let Ok(mut mgr) = run_manager().lock() {
        mgr.lines.clear();
        mgr.rev = mgr.rev.wrapping_add(1);
        if !mgr.running {
            mgr.state = "任务空闲".into();
        }
    }
    json!({"ok": errors.is_empty(), "removed": removed, "errors": errors})
}

#[tauri::command(async)]
fn read_log(name: String) -> Value {
    let root = find_project_root();
    let (profile_id, _) = active_profile_from_disk(&root);
    let safe_name = Path::new(&name)
        .file_name()
        .and_then(|n| n.to_str())
        .map(|n| n == name)
        .unwrap_or(false);
    if !safe_name {
        return json!({"ok": false, "error": "非法日志文件名"});
    }
    let path = profile_logs_dir(&root, &profile_id).join(&name);
    match fs::read_to_string(&path) {
        Ok(content) => json!({"ok": true, "name": name, "content": content}),
        Err(e) => json!({"ok": false, "error": format!("读取日志失败：{e}")}),
    }
}

#[tauri::command(async)]
fn run_validate() -> Value {
    let root = find_project_root();
    let (profile_id, _) = active_profile_from_disk(&root);
    run_cli_profile(&root, &profile_id, &["--validate-config"])
}

// ───────────────────────── 配置档案管理命令 ─────────────────────────

fn profile_id_exists(settings: &Value, id: &str) -> bool {
    settings
        .get("profiles")
        .and_then(Value::as_array)
        .map(|items| items.iter().any(|p| p.get("id").and_then(Value::as_str) == Some(id)))
        .unwrap_or(false)
}

fn next_profile_id(settings: &Value) -> String {
    for n in 2..10_000u32 {
        let candidate = format!("p{n}");
        if !profile_id_exists(settings, &candidate) {
            return candidate;
        }
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("p{nanos}")
}

fn profile_names(settings: &Value) -> Vec<String> {
    settings
        .get("profiles")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|p| p.get("name").and_then(Value::as_str).map(ToString::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn next_profile_name(settings: &Value) -> String {
    let names = profile_names(settings);
    for n in 2..10_000u32 {
        let candidate = format!("配置 {n}");
        if !names.iter().any(|name| name == &candidate) {
            return candidate;
        }
    }
    "新配置".into()
}

fn unique_profile_name(settings: &Value, base: &str) -> String {
    let names = profile_names(settings);
    let base: String = base.trim().chars().take(25).collect();
    for n in 1..10_000u32 {
        let candidate = if n == 1 { base.clone() } else { format!("{base} {n}") };
        if !names.iter().any(|name| name == &candidate) {
            return candidate;
        }
    }
    base
}

fn load_normalized_settings(root: &Path) -> Value {
    let mut settings = read_settings_json(root);
    normalize_settings_json(&mut settings);
    settings
}

#[tauri::command(async)]
fn profile_switch(profile_id: String) -> Value {
    let root = find_project_root();
    let mut settings = load_normalized_settings(&root);
    if !profile_id_exists(&settings, &profile_id) {
        return json!({"ok": false, "message": "找不到该配置"});
    }
    if run_manager().lock().map(|m| m.running).unwrap_or(false) {
        return json!({"ok": false, "message": "签到任务正在运行，完成或停止后才能切换配置。"});
    }
    settings["active_profile"] = json!(profile_id);
    normalize_settings_json(&mut settings);
    if let Err(e) = write_settings_json(&root, &settings) {
        return json!({"ok": false, "message": format!("切换配置失败：{e}")});
    }
    profile_response(&settings)
}

#[tauri::command(async)]
fn profile_create() -> Value {
    let root = find_project_root();
    let mut settings = load_normalized_settings(&root);
    let new_id = next_profile_id(&settings);
    let dir = profile_dir(&root, &new_id);
    if let Err(e) = fs::create_dir_all(&dir) {
        return json!({"ok": false, "message": format!("创建配置目录失败：{e}")});
    }
    if let Err(e) = fs::write(dir.join("config.yaml"), DEFAULT_PROFILE_CONFIG_YAML) {
        let _ = fs::remove_dir_all(&dir);
        return json!({"ok": false, "message": format!("写入新配置失败：{e}")});
    }
    let name = next_profile_name(&settings);
    if let Some(items) = settings.get_mut("profiles").and_then(Value::as_array_mut) {
        items.push(json!({
            "id": new_id, "name": name,
            "last_checkin": {}, "auto_done": [], "scheduled_tasks": [], "shutdown_after_checkin": false,
        }));
    }
    settings["active_profile"] = json!(new_id);
    normalize_settings_json(&mut settings);
    if let Err(e) = write_settings_json(&root, &settings) {
        return json!({"ok": false, "message": format!("保存配置列表失败：{e}")});
    }
    let mut resp = profile_response(&settings);
    resp["created"] = json!(new_id);
    resp
}

#[tauri::command(async)]
fn profile_duplicate(profile_id: String) -> Value {
    let root = find_project_root();
    let settings = load_normalized_settings(&root);
    let source_name = settings
        .get("profiles")
        .and_then(Value::as_array)
        .and_then(|items| items.iter().find(|p| p.get("id").and_then(Value::as_str) == Some(profile_id.as_str())))
        .and_then(|p| p.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("配置")
        .to_string();
    let source_config = match fs::read(profile_config_path(&root, &profile_id)) {
        Ok(bytes) => bytes,
        Err(e) => return json!({"ok": false, "message": format!("读取原配置失败：{e}")}),
    };
    let new_id = next_profile_id(&settings);
    let dir = profile_dir(&root, &new_id);
    if let Err(e) = fs::create_dir_all(&dir) {
        return json!({"ok": false, "message": format!("创建配置目录失败：{e}")});
    }
    if let Err(e) = fs::write(dir.join("config.yaml"), &source_config) {
        let _ = fs::remove_dir_all(&dir);
        return json!({"ok": false, "message": format!("写入副本配置失败：{e}")});
    }
    let base = format!("{} 副本", source_name.trim());
    let name = unique_profile_name(&settings, &base);
    let mut settings = settings;
    if let Some(items) = settings.get_mut("profiles").and_then(Value::as_array_mut) {
        items.push(json!({
            "id": new_id, "name": name,
            "last_checkin": {}, "auto_done": [], "scheduled_tasks": [], "shutdown_after_checkin": false,
        }));
    }
    settings["active_profile"] = json!(new_id);
    normalize_settings_json(&mut settings);
    if let Err(e) = write_settings_json(&root, &settings) {
        return json!({"ok": false, "message": format!("保存配置列表失败：{e}")});
    }
    let mut resp = profile_response(&settings);
    resp["created"] = json!(new_id);
    resp
}

#[tauri::command(async)]
fn profile_rename(profile_id: String, name: String) -> Value {
    let root = find_project_root();
    let mut settings = load_normalized_settings(&root);
    let trimmed: String = name.trim().chars().take(30).collect();
    if trimmed.is_empty() {
        return json!({"ok": false, "message": "配置名称不能为空"});
    }
    let duplicate = settings
        .get("profiles")
        .and_then(Value::as_array)
        .map(|items| items.iter().any(|p| p.get("id").and_then(Value::as_str) != Some(profile_id.as_str()) && p.get("name").and_then(Value::as_str) == Some(trimmed.as_str())))
        .unwrap_or(false);
    if duplicate {
        return json!({"ok": false, "message": "已存在同名配置，请换一个名称"});
    }
    let mut found = false;
    if let Some(items) = settings.get_mut("profiles").and_then(Value::as_array_mut) {
        if let Some(entry) = items.iter_mut().find(|p| p.get("id").and_then(Value::as_str) == Some(profile_id.as_str())) {
            entry["name"] = json!(trimmed);
            found = true;
        }
    }
    if !found {
        return json!({"ok": false, "message": "找不到该配置"});
    }
    normalize_settings_json(&mut settings);
    if let Err(e) = write_settings_json(&root, &settings) {
        return json!({"ok": false, "message": format!("重命名失败：{e}")});
    }
    profile_response(&settings)
}

#[tauri::command(async)]
fn profile_delete(profile_id: String) -> Value {
    if profile_id == DEFAULT_PROFILE_ID {
        return json!({"ok": false, "message": "默认配置不能删除（可重命名或新建配置）。"});
    }
    let root = find_project_root();
    let settings = load_normalized_settings(&root);
    if !profile_id_exists(&settings, &profile_id) {
        return json!({"ok": false, "message": "找不到该配置"});
    }
    if run_manager().lock().map(|m| m.running).unwrap_or(false) {
        return json!({"ok": false, "message": "签到任务正在运行，完成或停止后才能删除配置。"});
    }
    // 1) 先移除该配置自己的 Windows 计划任务（失败则中止，避免遗留任务）。
    let removed = run_cli_profile(&root, &profile_id, &["--remove-tasks"]);
    if !removed.get("ok").and_then(Value::as_bool).unwrap_or(false) {
        return json!({"ok": false, "message": format!("清理该配置的计划任务失败：{}", removed.get("output").and_then(Value::as_str).unwrap_or(""))});
    }
    // 2) 删除该配置独立目录（config.yaml / backups / logs / data 一并清理）。
    let dir = profile_dir(&root, &profile_id);
    if dir.exists() {
        if let Err(e) = fs::remove_dir_all(&dir) {
            return json!({"ok": false, "message": format!("删除配置目录失败：{e}")});
        }
    }
    // 3) 从配置列表移除记录，必要时切换活动配置。
    let mut settings = load_normalized_settings(&root);
    if let Some(items) = settings.get_mut("profiles").and_then(Value::as_array_mut) {
        items.retain(|p| p.get("id").and_then(Value::as_str) != Some(profile_id.as_str()));
    }
    if settings.get("active_profile").and_then(Value::as_str) == Some(profile_id.as_str()) {
        let fallback = settings.get("profiles").and_then(Value::as_array).and_then(|a| a.first()).and_then(|p| p.get("id")).and_then(Value::as_str).unwrap_or(DEFAULT_PROFILE_ID).to_string();
        settings["active_profile"] = json!(fallback);
    }
    normalize_settings_json(&mut settings);
    if let Err(e) = write_settings_json(&root, &settings) {
        return json!({"ok": false, "message": format!("保存配置列表失败：{e}")});
    }
    let mut resp = profile_response(&settings);
    resp["deleted"] = json!(profile_id);
    resp
}

#[tauri::command(async)]
fn profile_reorder(order: Vec<String>) -> Value {
    let root = find_project_root();
    let mut settings = load_normalized_settings(&root);
    let existing: Vec<Value> = settings
        .get("profiles")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut ids: Vec<String> = existing
        .iter()
        .filter_map(|p| p.get("id").and_then(Value::as_str).map(ToString::to_string))
        .collect();
    let mut wanted = order.clone();
    ids.sort();
    wanted.sort();
    if ids != wanted {
        return json!({"ok": false, "message": "排序列表与现有配置不一致"});
    }
    let mut next_profiles: Vec<Value> = Vec::new();
    for id in &order {
        if let Some(entry) = existing.iter().find(|p| p.get("id").and_then(Value::as_str) == Some(id.as_str())) {
            next_profiles.push(entry.clone());
        }
    }
    settings["profiles"] = Value::Array(next_profiles);
    normalize_settings_json(&mut settings);
    if let Err(e) = write_settings_json(&root, &settings) {
        return json!({"ok": false, "message": format!("保存排序失败：{e}")});
    }
    profile_response(&settings)
}

fn main() {
    tauri::Builder::default()
        .setup(|app| {
            let root = find_project_root();
            let show_item = MenuItem::with_id(app, "show", "打开主界面", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "退出", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show_item, &quit_item])?;
            let tray_builder = TrayIconBuilder::with_id("fzu-tray")
                .tooltip("福大晚点名")
                .icon(TRAY_ICON)
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "show" => show_main_window(app),
                    "quit" => request_app_exit(app),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        show_main_window(tray.app_handle());
                    }
                });
            let _tray = tray_builder.build(app)?;

            if pref_bool(&root, "silent_start", false) {
                // 静默启动：不创建 WebView2 窗口，仅留托盘与轻量本进程。
                trim_after_hide();
            } else {
                show_main_window(app.handle());
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if EXITING.load(Ordering::SeqCst) {
                    return;
                }
                let root = find_project_root();
                if pref_bool(&root, "minimize_to_tray", false) {
                    api.prevent_close();
                    let _ = window.hide();
                    if pref_bool(&root, "tray_notifications", false) {
                        if let Some(tray) = window.app_handle().tray_by_id("fzu-tray") {
                            let _ = tray.set_tooltip(Some("福大晚点名 · 已最小化到托盘"));
                        }
                    }
                    trim_after_hide();
                } else if pref_bool(&root, "confirm_exit", false) {
                    api.prevent_close();
                    if confirm_exit_dialog() {
                        EXITING.store(true, Ordering::SeqCst);
                        window.app_handle().exit(0);
                    }
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_state,
            read_log,
            run_validate,
            save_config_yaml,
            restore_config_backup,
            clear_logs,
            save_fmaa,
            save_preferences,
            start_checkin,
            stop_checkin,
            get_run_state,
            install_tasks,
            remove_tasks,
            check_updates,
            open_project,
            start_token_login,
            get_token_state,
            submit_token_code,
            cancel_token_login,
            fetch_calendar,
            apply_calendar_ranges,
            fmaa_test,
            apply_updates,
            save_config_form,
            profile_switch,
            profile_create,
            profile_duplicate,
            profile_rename,
            profile_delete,
            profile_reorder,
            open_url,
            quit_app_now
        ])
        .run(tauri::generate_context!())
        .expect("error while running FZU Checkin Next prototype");
}
