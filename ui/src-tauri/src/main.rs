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

fn modified_secs(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn list_logs(root: &Path) -> Vec<Value> {
    let dir = root.join("logs");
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

fn write_with_backup(root: &Path, payload: &str) -> Result<BackupInfo, String> {
    let path = root.join("config.yaml");
    let original_bytes = fs::read(&path).map_err(|e| format!("读取旧配置失败：{e}"))?;
    let backup_path = root.join("backups").join("config.previous.yaml");
    if let Some(parent) = backup_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建备份目录失败：{e}"))?;
    }
    let existed = backup_path.is_file();
    let backup_bytes = fs::read(&backup_path).unwrap_or_default();
    fs::copy(&path, &backup_path).map_err(|e| format!("写入配置备份失败：{e}"))?;
    let temp = root.join("config.yaml.tmp");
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
    let cfg_path = root.join("config.yaml");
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

    let settings = fs::read_to_string(root.join(".fzu-desktop-settings.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .unwrap_or_else(|| json!({}));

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
        "desktop_version": read_desktop_version(&root),
        "project_version": read_project_version(&root),
        "cli_version": cli_version,
        "cli_present": cli.is_file(),
        "engine_present": root.join("fzu-auto-checkin-main").join("src").is_dir(),
        "local_src_present": root.join("local-src").join("main.py").is_file(),
        "log_files": list_logs(&root),
    })
}

fn persist_edited_config(root: &Path, original_text: &str, edited: &Value) -> Value {
    let cfg_path = root.join("config.yaml");
    let payload = dump_config(edited);
    if payload == original_text {
        return json!({"ok": true, "saved": false, "message": "配置未变化"});
    }
    let backup = match write_with_backup(&root, &payload) {
        Ok(b) => b,
        Err(e) => return json!({"ok": false, "message": e}),
    };
        let cli = cli_path(&root);
    if cli.is_file() {
        if let Ok((code, output)) = run_hidden(&cli, &["--validate-config"], &root) {
            if code != 0 {
                let _ = fs::write(&cfg_path, &original_text);
                rollback(&root, &backup);
                return json!({"ok": false, "message": format!("配置校验未通过，已还原：\n{output}")});
            }
        }
    }
    json!({"ok": true, "saved": true, "message": "配置已保存并生成备份", "backup": "backups/config.previous.yaml"})
}

#[tauri::command(async)]
fn save_config_yaml(raw_text: String, masked: bool) -> Value {
    let root = find_project_root();
    let cfg_path = root.join("config.yaml");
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
    persist_edited_config(&root, &original_text, &edited)
}

#[tauri::command(async)]
fn save_fmaa(draft: Value) -> Value {
    let root = find_project_root();
    let cfg_path = root.join("config.yaml");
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
    persist_edited_config(&root, &original_text, &edited)
}

#[tauri::command(async)]
fn save_preferences(app: tauri::AppHandle, patch: Value) -> Value {
    let root = find_project_root();
    let path = root.join(".fzu-desktop-settings.json");
    let mut settings = fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .unwrap_or_else(|| json!({}));
    let allowed = [
        "silent_start", "minimize_to_tray", "confirm_exit", "tray_notifications", "autostart",
        "autostart_time_limit", "check_updates_on_start", "startup_page", "quit_after_checkin",
        "shutdown_after_checkin", "window_opacity", "theme",
    ];
    if let Some(obj) = patch.as_object() {
        for (k, v) in obj {
            if allowed.contains(&k.as_str()) {
                settings[k] = v.clone();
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
    let text = serde_json::to_string_pretty(&settings).unwrap_or_else(|_| "{}".into());
    if let Err(e) = fs::write(&path, format!("{text}\n")) {
        return json!({"ok": false, "message": format!("保存偏好失败：{e}")});
    }
    if let Some(opacity) = patch.get("window_opacity").and_then(Value::as_f64) {
        apply_window_opacity(&app, opacity);
    }
    json!({"ok": true, "settings": settings})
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
    cmd.arg("--sms-login").current_dir(&root).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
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
    let cfg_path = root.join("config.yaml");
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
    persist_edited_config(&root, &original_text, &edited)
}

#[tauri::command(async)]
fn fmaa_test() -> Value {
    run_cli_command(&["--fmaa-probe"])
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
    let (label, force, preview) = match mode.as_str() {
        "now" => ("正在签到", true, false),
        "preview" => ("正在预演", false, true),
        _ => ("按计划运行中", false, false),
    };
    mgr.running = true;
    mgr.state = label.to_string();
    mgr.mode = mode.clone();
    mgr.last_exit = None;
    mgr.lines.clear();
    mgr.rev = mgr.rev.wrapping_add(1);
    let mut cmd = Command::new(&cli);
    cmd.arg("--engine-main").arg(root.join("config.yaml")).current_dir(&root)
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
fn record_gui_checkin_success(mode: &str, exit_code: Option<i32>, lines: &[LogLine]) {
    if mode == "preview" || exit_code != Some(0) || !checkin_output_indicates_success(lines) {
        return;
    }
    let root = find_project_root();
    let path = root.join(".fzu-desktop-settings.json");
    let Ok(raw) = fs::read_to_string(&path) else { return; };
    let Ok(mut value) = serde_json::from_str::<Value>(&raw) else { return; };
    let now = chrono::Local::now();
    value["last_checkin"] = json!({
        "date": now.format("%Y-%m-%d").to_string(),
        "time": now.format("%H:%M").to_string(),
        "status": "success",
    });
    if let Ok(text) = serde_json::to_string_pretty(&value) {
        let _ = fs::write(&path, format!("{text}\n"));
    }
}

#[tauri::command(async)]
fn get_run_state(since_rev: Option<u64>) -> Value {
    let mut finished: Vec<JoinHandle<()>> = Vec::new();
    let mut finished_run: Option<(String, Option<i32>)> = None;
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
                finished_run = Some((mgr.mode.clone(), mgr.last_exit));
            }
        }
    }
    if !finished.is_empty() {
        for h in finished { let _ = h.join(); }
    }
    if let Some((mode, code)) = finished_run.as_ref() {
        // 读取线程可能稍后才把最后几行（含「签到成功」）放入日志，必须 join 之后再判定。
        let lines = run_manager().lock().unwrap().lines.clone();
        record_gui_checkin_success(mode, *code, &lines);
    }
    let mgr = run_manager().lock().unwrap();
    let mut payload = json!({
        "running": mgr.running,
        "state": mgr.state,
        "mode": mgr.mode,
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

#[tauri::command(async)]
fn install_tasks() -> Value { run_cli_command(&["--install-tasks"]) }

#[tauri::command(async)]
fn remove_tasks() -> Value { run_cli_command(&["--remove-tasks"]) }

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
    let cfg_path = root.join("config.yaml");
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
    persist_edited_config(&root, &original_text, &edited)
}

#[tauri::command(async)]
fn restore_config_backup() -> Value {
    let root = find_project_root();
    let path = root.join("config.yaml");
    let backup = root.join("backups").join("config.previous.yaml");
    if !backup.is_file() {
        return json!({"ok": false, "message": "没有可回退的配置备份。"});
    }
    let temp = root.join("config.yaml.restore");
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
    let dir = root.join("logs");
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
    let safe_name = Path::new(&name)
        .file_name()
        .and_then(|n| n.to_str())
        .map(|n| n == name)
        .unwrap_or(false);
    if !safe_name {
        return json!({"ok": false, "error": "非法日志文件名"});
    }
    let path = root.join("logs").join(&name);
    match fs::read_to_string(&path) {
        Ok(content) => json!({"ok": true, "name": name, "content": content}),
        Err(e) => json!({"ok": false, "error": format!("读取日志失败：{e}")}),
    }
}

#[tauri::command(async)]
fn run_validate() -> Value {
    let root = find_project_root();
    let cli = cli_path(&root);
    if !cli.is_file() {
        return json!({"ok": false, "code": -1, "output": "未找到 fzu-checkin.exe"});
    }
    match run_hidden(&cli, &["--validate-config"], &root) {
        Ok((code, output)) => json!({"ok": code == 0, "code": code, "output": output}),
        Err(e) => json!({"ok": false, "code": -1, "output": format!("启动 CLI 失败：{e}")}),
    }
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
            open_url,
            quit_app_now
        ])
        .run(tauri::generate_context!())
        .expect("error while running FZU Checkin Next prototype");
}
