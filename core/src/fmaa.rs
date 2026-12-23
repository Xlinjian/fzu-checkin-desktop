//! MuMu 12 上的智汇福大任务，对应 `fzu-auto-checkin-main/src/fmaa.py`。
//! ADB 命令、控件树解析、登录与进入晚点名页流程、预演/探测均以进程/XML 方式迁移。

use std::collections::BTreeMap;
use std::fmt;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use regex::Regex;
use serde_json::Value as JsonValue;
use serde_yaml::Value;

use crate::schedule::now_cn;
use crate::value::{yaml_get, yaml_str, yaml_to_text_trim};

pub const PACKAGE: &str = "cn.edu.fzu.fdxypa";
pub const ACTIVITY: &str = "cn.edu.fzu.fdxypa/cn.edu.fzu.fdxy_app.MainActivity";
pub const MUMU_FOLDER: &str = "MuMu Player 12";
pub const BOOT_TIMEOUT: u64 = 120;

#[derive(Debug, Clone)]
pub struct FmaaError(pub String);

impl fmt::Display for FmaaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}
impl std::error::Error for FmaaError {}

fn log(message: &str) {
    println!("[FMAA] {message}");
}

pub fn clean_path(value: &str) -> String {
    value.trim().trim_matches('"').to_string()
}

pub fn valid_address(value: &str) -> bool {
    let re = Regex::new(r"^[A-Za-z0-9._-]+:\d{1,5}$").unwrap();
    if !re.is_match(value.trim()) {
        return false;
    }
    match value.trim().rsplit(':').next().and_then(|p| p.parse::<i64>().ok()) {
        Some(port) => port > 0 && port < 65536,
        None => false,
    }
}

pub fn address_of(info: &JsonValue) -> Option<String> {
    let port = info.get("adb_port")?;
    let port = match port {
        JsonValue::Bool(_) => return None,
        JsonValue::Number(n) => n.as_i64()?,
        JsonValue::String(s) => s.trim().parse::<i64>().ok()?,
        _ => return None,
    };
    if !(1..65536).contains(&port) {
        return None;
    }
    let host = info
        .get("adb_host_ip")
        .and_then(JsonValue::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("127.0.0.1");
    Some(format!("{host}:{port}"))
}

/// 从 MuMu 实例目录 `vms/<实例>/configs/vm_config.json` 读取 ADB 转发端口。
/// 目录名形如 `MuMuPlayer-15.0-1`，末尾数字为实例编号（1 起），`host_port` 即本机 ADB 端口。
fn instance_ports_from_config(mumu_dir: &Path) -> BTreeMap<String, String> {
    let mut ports = BTreeMap::new();
    let Ok(entries) = std::fs::read_dir(mumu_dir.join("vms")) else {
        return ports;
    };
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let Some(index) = name.rsplit('-').next().map(str::trim) else {
            continue;
        };
        if index.is_empty() || !index.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let config = dir.join("configs").join("vm_config.json");
        let Ok(text) = std::fs::read_to_string(&config) else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<JsonValue>(&text) else {
            continue;
        };
        let port = value
            .pointer("/vm/nat/port_forward/adb/host_port")
            .and_then(|v| match v {
                JsonValue::String(s) => s.trim().parse::<u16>().ok(),
                JsonValue::Number(n) => n.as_u64().and_then(|x| u16::try_from(x).ok()),
                _ => None,
            });
        if let Some(port) = port.filter(|p| *p > 0) {
            ports
                .entry(index.to_string())
                .or_insert_with(|| format!("127.0.0.1:{port}"));
        }
    }
    ports
}

fn instances_from_ports(ports: &BTreeMap<String, String>) -> Vec<(String, JsonValue)> {
    let mut found: Vec<(String, JsonValue)> = ports
        .iter()
        .filter_map(|(index, addr)| {
            let port = addr.rsplit(':').next()?.parse::<u16>().ok()?;
            Some((
                index.clone(),
                serde_json::json!({
                    "index": index,
                    "adb_port": port,
                    "adb_host_ip": "127.0.0.1"
                }),
            ))
        })
        .collect();
    found.sort_by_key(|(k, _)| (k.parse::<i64>().unwrap_or(0), k.clone()));
    found
}

#[cfg(windows)]
fn registry_mumu_dirs() -> Vec<String> {
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    use winreg::RegKey;

    let mut found = Vec::new();
    let subkeys = [
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
        r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
    ];
    for hive in [RegKey::predef(HKEY_LOCAL_MACHINE), RegKey::predef(HKEY_CURRENT_USER)] {
        for subkey in subkeys {
            let Ok(key) = hive.open_subkey(subkey) else {
                continue;
            };
            for name in key.enum_keys().flatten() {
                let Ok(item) = key.open_subkey(&name) else {
                    continue;
                };
                let display: String = item.get_value("DisplayName").unwrap_or_default();
                if display.to_lowercase().contains("mumu") {
                    if let Ok(location) = item.get_value::<String, _>("InstallLocation") {
                        found.push(location);
                    }
                }
            }
        }
    }
    found
}

#[cfg(not(windows))]
fn registry_mumu_dirs() -> Vec<String> {
    Vec::new()
}

pub fn find_mumu_dir(configured: &str) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    let configured = clean_path(configured);
    if !configured.is_empty() {
        candidates.push(PathBuf::from(configured));
    }
    for dir in registry_mumu_dirs() {
        if !dir.trim().is_empty() {
            candidates.push(PathBuf::from(dir));
        }
    }
    // MuMu 启动器会把当前安装目录写到 %APPDATA%\Netease\MuMuPlayer\install_config.json，
    // 安装到非默认盘符且缺少卸载项时仍可据此找到 MuMu（与 MAA 的检测思路一致）。
    if let Some(appdata) = std::env::var_os("APPDATA") {
        let install_config = PathBuf::from(appdata)
            .join("Netease")
            .join("MuMuPlayer")
            .join("install_config.json");
        if let Ok(text) = std::fs::read_to_string(&install_config) {
            if let Ok(value) = serde_json::from_str::<JsonValue>(&text) {
                if let Some(dir) = value
                    .pointer("/product/install_dir")
                    .and_then(JsonValue::as_str)
                {
                    if !dir.trim().is_empty() {
                        candidates.push(PathBuf::from(dir));
                    }
                }
            }
        }
    }
    for base in [
        std::env::var("ProgramFiles").ok(),
        std::env::var("ProgramFiles(x86)").ok(),
    ]
    .into_iter()
    .flatten()
    {
        candidates.push(Path::new(&base).join("Netease").join(MUMU_FOLDER));
    }
    for drive in ["C", "D", "E", "F", "G"] {
        candidates.push(PathBuf::from(format!(
            r"{drive}:\Program Files\Netease\{MUMU_FOLDER}"
        )));
    }
    candidates
        .into_iter()
        .find(|candidate| candidate.join("nx_main").join("MuMuManager.exe").is_file())
}

pub fn resolve_adb(mumu_dir: Option<&Path>, configured: &str) -> Option<PathBuf> {
    let configured = clean_path(configured);
    if !configured.is_empty() {
        return Some(PathBuf::from(configured));
    }
    if let Some(dir) = mumu_dir {
        let bundled = dir.join("nx_main").join("adb.exe");
        if bundled.is_file() {
            return Some(bundled);
        }
    }
    find_in_path("adb")
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&paths) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
        #[cfg(windows)]
        {
            let exe = dir.join(format!("{name}.exe"));
            if exe.is_file() {
                return Some(exe);
            }
        }
    }
    None
}

fn run_bytes(
    program: &Path,
    args: &[String],
    stdin: Option<Vec<u8>>,
    timeout: Duration,
) -> Result<(i32, Vec<u8>, Vec<u8>), FmaaError> {
    let mut command = Command::new(program);
    command.args(args);
    command.stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() });
    command.stdout(Stdio::piped());
    command.stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let name = program
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("adb");
    let mut child = command.spawn().map_err(|_| {
        FmaaError(format!(
            "{name} 无法启动或响应超时，请检查 MuMu 和 ADB 设置。"
        ))
    })?;
    if let Some(input) = stdin {
        if let Some(mut pipe) = child.stdin.take() {
            let _ = pipe.write_all(&input);
        }
    }
    let mut stdout_pipe = child.stdout.take().unwrap();
    let mut stderr_pipe = child.stderr.take().unwrap();
    let stdout_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout_pipe.read_to_end(&mut buf);
        buf
    });
    let stderr_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stderr_pipe.read_to_end(&mut buf);
        buf
    });
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if started.elapsed() > timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_thread.join();
                    let _ = stderr_thread.join();
                    return Err(FmaaError(format!(
                        "{name} 无法启动或响应超时，请检查 MuMu 和 ADB 设置。"
                    )));
                }
                std::thread::sleep(Duration::from_millis(40));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(FmaaError(format!("{name} 无法启动或响应超时，请检查 MuMu 和 ADB 设置。")));
            }
        }
    };
    let stdout = stdout_thread.join().unwrap_or_default();
    let stderr = stderr_thread.join().unwrap_or_default();
    Ok((status.code().unwrap_or(1), stdout, stderr))
}

fn command(program: &Path, args: &[String], stdin: Option<&[u8]>, timeout_secs: u64) -> Result<String, FmaaError> {
    let name = program
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("adb")
        .to_string();
    let (code, stdout, stderr) = run_bytes(
        program,
        args,
        stdin.map(|s| s.to_vec()),
        Duration::from_secs(timeout_secs),
    )?;
    if code != 0 {
        let first = first_nonempty_line(&stderr)
            .or_else(|| first_nonempty_line(&stdout))
            .unwrap_or_else(|| "未知错误".into());
        return Err(FmaaError(format!("{name} 执行失败：{first}")));
    }
    Ok(String::from_utf8_lossy(&stdout).trim().to_string())
}

fn first_nonempty_line(bytes: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(bytes);
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(|line| line.chars().take(120).collect())
}

// ============ 实例互斥量 ============

pub struct InstanceLock {
    #[cfg(windows)]
    handle: windows_sys::Win32::Foundation::HANDLE,
}

impl Drop for InstanceLock {
    fn drop(&mut self) {
        #[cfg(windows)]
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.handle);
        }
    }
}

pub fn instance_lock(index: &str, wait_secs: f64) -> Result<InstanceLock, FmaaError> {
    #[cfg(not(windows))]
    {
        let _ = (index, wait_secs);
        return Ok(InstanceLock {});
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
        use windows_sys::Win32::System::Threading::CreateMutexW;

        let num: i64 = index.parse().unwrap_or(1);
        let name: Vec<u16> = format!("Local\\FZU.FMAA.MuMu.{num}")
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let deadline = Instant::now() + Duration::from_secs_f64(wait_secs.max(0.0));
        loop {
            let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
            if handle.is_null() {
                return Err(FmaaError("无法锁定 MuMu 实例。".into()));
            }
            let already = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
            if !already {
                return Ok(InstanceLock { handle });
            }
            unsafe {
                windows_sys::Win32::Foundation::CloseHandle(handle);
            }
            if Instant::now() >= deadline {
                return Err(FmaaError("该模拟器已有 FMAA 任务正在运行。".into()));
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }
}

// ============ 设备 ============

pub struct Device {
    pub settings: Value,
    pub index: String,
    pub auto_detect: bool,
    pub address: String,
    pub mumu_dir: Option<PathBuf>,
    pub manager: Option<PathBuf>,
    pub adb: Option<PathBuf>,
    pub serial: Option<String>,
}

fn setting_bool(settings: &Value, key: &str, default: bool) -> bool {
    match yaml_get(settings, key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::Null) | None => default,
        Some(Value::Number(n)) => n.as_f64().map(|v| v != 0.0).unwrap_or(default),
        Some(Value::String(s)) => !s.is_empty() && s != "false" && s != "0",
        _ => default,
    }
}

impl Device {
    pub fn new(settings: &Value) -> Result<Self, FmaaError> {
        let index = match yaml_get(settings, "instance") {
            None | Some(Value::Null) => "1".to_string(),
            Some(v) => yaml_to_text_trim(v),
        };
        if !Regex::new(r"^[0-9]{1,4}$").unwrap().is_match(&index) {
            return Err(FmaaError("请填写正确的 MuMu 实例编号。".into()));
        }
        let auto_detect = setting_bool(settings, "auto_detect", true);
        let address = yaml_str(settings, "address").trim().to_string();
        if !auto_detect && !valid_address(&address) {
            return Err(FmaaError(
                "请填写正确的连接地址，例如 127.0.0.1:16416。".into(),
            ));
        }
        let configured_mumu = yaml_str(settings, "mumu_path").trim().to_string();
        let mumu_dir = find_mumu_dir(&configured_mumu);
        if !configured_mumu.is_empty() && mumu_dir.is_none() {
            return Err(FmaaError(
                "MuMu 安装路径无效，请选择包含 nx_main 的安装目录。".into(),
            ));
        }
        let manager = mumu_dir
            .as_ref()
            .map(|d| d.join("nx_main").join("MuMuManager.exe"));
        let adb = resolve_adb(mumu_dir.as_deref(), &yaml_str(settings, "adb_path"));
        let serial = if auto_detect {
            None
        } else {
            Some(address.clone())
        };
        Ok(Device {
            settings: settings.clone(),
            index,
            auto_detect,
            address,
            mumu_dir,
            manager,
            adb,
            serial,
        })
    }

    /// 返回 MuMuManager 报告的全部实例，按实例编号排序。
    /// 新版 MuMu（12/15 引擎）在实例未启动时 `info -v all` 不再输出 `adb_port`，
    /// 因此缺失时回退读取 `vms/<实例>/configs/vm_config.json` 的 ADB 转发端口（与 MAA 一致）。
    pub fn instances(&self) -> Vec<(String, JsonValue)> {
        let ports = self
            .mumu_dir
            .as_deref()
            .map(instance_ports_from_config)
            .unwrap_or_default();
        let mut found: Vec<(String, JsonValue)> = self
            .manager
            .as_ref()
            .and_then(|manager| {
                let args: Vec<String> = ["info", "-v", "all"].iter().map(|s| s.to_string()).collect();
                let text = command(manager, &args, None, 12).ok()?;
                let JsonValue::Object(map) = serde_json::from_str::<JsonValue>(&text).ok()? else {
                    return None;
                };
                Some(
                    map.into_iter()
                        .filter(|(_, v)| v.is_object() && v.get("index").is_some())
                        .collect::<Vec<_>>(),
                )
            })
            .unwrap_or_default();
        if found.is_empty() {
            return instances_from_ports(&ports);
        }
        for (index, value) in found.iter_mut() {
            if value.get("adb_port").is_some() {
                continue;
            }
            let Some(addr) = ports.get(index) else { continue };
            let Some(port) = addr
                .rsplit(':')
                .next()
                .and_then(|p| p.parse::<u16>().ok())
            else {
                continue;
            };
            if let Some(obj) = value.as_object_mut() {
                obj.insert("adb_port".into(), JsonValue::from(port));
                obj.insert("adb_host_ip".into(), JsonValue::String("127.0.0.1".into()));
            }
        }
        found.sort_by_key(|(k, _)| (k.parse::<i64>().unwrap_or(0), k.clone()));
        found
    }

    pub fn instance(&self) -> Option<JsonValue> {
        self.instances()
            .into_iter()
            .find(|(k, _)| k == &self.index)
            .map(|(_, v)| v)
    }

    /// 所选实例在本次运行前是否已经打开（用于忽略最小化/关闭设置）。
    pub fn is_open(&self) -> bool {
        let Some(info) = self.instance() else {
            return false;
        };
        let flag = |key: &str| {
            info.get(key)
                .map(|v| v.as_bool().unwrap_or(false) || v.as_i64() == Some(1))
                .unwrap_or(false)
        };
        flag("is_android_started") || flag("is_process_started")
    }

    pub fn detected_addresses(&self) -> Vec<String> {
        self.instances()
            .into_iter()
            .filter_map(|(_, info)| address_of(&info))
            .collect()
    }

    pub fn resolve_address(&mut self) -> Result<Option<String>, FmaaError> {
        if !self.auto_detect {
            return Ok(Some(self.address.clone()));
        }
        if self.manager.is_none() {
            return Err(FmaaError(
                "未找到 MuMu 安装目录，请填写 MuMu 安装路径。".into(),
            ));
        }
        let instances = self.instances();
        let mut running: BTreeMap<String, JsonValue> = BTreeMap::new();
        for (index, info) in instances {
            let started = info
                .get("is_android_started")
                .map(|v| v.as_bool().unwrap_or(false) || v.as_i64() == Some(1))
                .unwrap_or(false);
            if started {
                running.insert(index, info);
            }
        }
        let chosen = running
            .get(&self.index)
            .cloned()
            .or_else(|| {
                if running.len() == 1 {
                    running.values().next().cloned()
                } else {
                    None
                }
            });
        let Some(chosen) = chosen else {
            if !running.is_empty() {
                return Err(FmaaError(
                    "有多个 MuMu 实例正在运行，请在 FMAA 页填写实例编号。".into(),
                ));
            }
            return Ok(None);
        };
        match address_of(&chosen) {
            Some(addr) => Ok(Some(addr)),
            None => Err(FmaaError(
                "MuMu 未开放 ADB 端口，请在模拟器设置中开启本地 ADB 调试。".into(),
            )),
        }
    }

    pub fn ready(&self) -> bool {
        let Some(serial) = &self.serial else {
            return false;
        };
        let Some(adb) = &self.adb else {
            return false;
        };
        let connect = vec!["connect".to_string(), serial.clone()];
        if command(adb, &connect, None, 8).is_err() {
            return false;
        }
        match self.shell(&["getprop", "sys.boot_completed"], None, 8) {
            Ok(text) => text.trim() == "1",
            Err(_) => false,
        }
    }

    pub fn restart_server(&self) -> Result<(), FmaaError> {
        let adb = self
            .adb
            .as_ref()
            .ok_or_else(|| FmaaError("未找到 adb.exe，请填写正确的 ADB 路径。".into()))?;
        let _ = command(adb, &["kill-server".to_string()], None, 15);
        command(adb, &["start-server".to_string()], None, 30)?;
        Ok(())
    }

    pub fn restart_process(&self) -> Result<(), FmaaError> {
        let adb = self
            .adb
            .as_ref()
            .ok_or_else(|| FmaaError("未找到 adb.exe，请填写正确的 ADB 路径。".into()))?;
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let _ = Command::new("taskkill")
                .args(["/F", "/IM", "adb.exe"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(0x0800_0000)
                .status();
        }
        #[cfg(not(windows))]
        {
            let _ = Command::new("pkill")
                .args(["-f", "adb"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        command(adb, &["start-server".to_string()], None, 30)?;
        Ok(())
    }

    fn process_running(image: &str) -> bool {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let filter = format!("IMAGENAME eq {image}");
            if let Ok(output) = Command::new("tasklist")
                .args(["/FI", &filter, "/FO", "CSV", "/NH"])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .creation_flags(0x0800_0000)
                .output()
            {
                let text = String::from_utf8_lossy(&output.stdout).to_lowercase();
                return text.contains(&image.to_lowercase());
            }
        }
        let _ = image;
        false
    }

    /// MuMu 管理器主窗口（标题 MuMu模拟器）当前是否可见。
    fn manager_visible(&self) -> bool {
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::{HWND, LPARAM, BOOL};
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                EnumWindows, GetWindowTextLengthW, GetWindowTextW, IsWindowVisible,
            };
            struct Ctx {
                found: bool,
            }
            unsafe extern "system" fn visit(hwnd: HWND, lparam: LPARAM) -> BOOL {
                let ctx = unsafe { &mut *(lparam as *mut Ctx) };
                if unsafe { IsWindowVisible(hwnd) } != 0 {
                    let len = unsafe { GetWindowTextLengthW(hwnd) };
                    if len > 0 {
                        let mut buffer = vec![0u16; (len + 1) as usize];
                        let copied =
                            unsafe { GetWindowTextW(hwnd, buffer.as_mut_ptr(), len + 1) };
                        let text =
                            String::from_utf16_lossy(&buffer[..copied.max(0) as usize]);
                        if text.trim() == "MuMu模拟器" {
                            ctx.found = true;
                            return 0;
                        }
                    }
                }
                1
            }
            let mut ctx = Ctx { found: false };
            unsafe {
                EnumWindows(Some(visit), &mut ctx as *mut Ctx as isize);
            }
            ctx.found
        }
        #[cfg(not(windows))]
        {
            false
        }
    }

    fn other_instances_running(&self) -> bool {
        self.instances().into_iter().any(|(key, info)| {
            if key == self.index {
                return false;
            }
            info.get("is_process_started")
                .map(|v| v.as_bool().unwrap_or(false) || v.as_i64() == Some(1))
                .unwrap_or(false)
        })
    }

    /// 结束隐藏常驻的 MuMuNxMain（常驻后不会再响应新的启动请求）。
    fn close_resident_main(&self) {
        if !Self::process_running("MuMuNxMain.exe") {
            return;
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let _ = Command::new("taskkill")
                .args(["/F", "/IM", "MuMuNxMain.exe"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(0x0800_0000)
                .status();
            for _ in 0..15 {
                if !Self::process_running("MuMuNxMain.exe") {
                    return;
                }
                std::thread::sleep(Duration::from_millis(300));
            }
        }
    }

    pub fn launch(&mut self) -> Result<bool, FmaaError> {
        let Some(mumu_dir) = self.mumu_dir.clone() else {
            return Err(FmaaError(
                "未找到 MuMu 安装目录，无法启动模拟器。".into(),
            ));
        };
        let Some(info) = self.instance() else {
            return Err(FmaaError(format!("找不到 MuMu 实例 {}。", self.index)));
        };
        let started = info
            .get("is_android_started")
            .map(|v| v.as_bool().unwrap_or(false) || v.as_i64() == Some(1))
            .unwrap_or(false);
        if started && address_of(&info).is_some() {
            return Ok(false);
        }
        let process_started = info
            .get("is_process_started")
            .map(|v| v.as_bool().unwrap_or(false) || v.as_i64() == Some(1))
            .unwrap_or(false);
        if !process_started {
            let nx_main = mumu_dir.join("nx_main").join("MuMuNxMain.exe");
            if (self.manager_visible() || self.other_instances_running())
                && self.manager.is_some()
            {
                log(&format!("启动 MuMu 实例 {}", self.index));
                let manager = self.manager.clone().unwrap();
                let args = vec![
                    "control".to_string(),
                    "-v".to_string(),
                    self.index.clone(),
                    "launch".to_string(),
                ];
                command(&manager, &args, None, 30)?;
            } else if nx_main.is_file() {
                // 与 MAA 一致：直接以 --start-hidden 启动引擎，只显示所选实例窗口，
                // 不弹出管理器主窗口；常驻的隐藏主程序会吞掉新的启动请求，先结束它。
                self.close_resident_main();
                let series = info
                    .get("android_version")
                    .map(|v| match v {
                        JsonValue::String(s) => s.trim().to_string(),
                        other => other.to_string(),
                    })
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "15.0".to_string());
                log(&format!("启动 MuMu 实例 {}", self.index));
                #[cfg(windows)]
                {
                    use std::os::windows::process::CommandExt;
                    Command::new(&nx_main)
                        .arg("-v")
                        .arg(&self.index)
                        .arg(format!("--engine_series={series}"))
                        .arg("--start-hidden")
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .creation_flags(0x0000_0008 | 0x0000_0200)
                        .spawn()
                        .map_err(|_| {
                            FmaaError("无法启动 MuMu 模拟器，请检查 MuMu 安装路径。".into())
                        })?;
                }
                #[cfg(not(windows))]
                {
                    let _ = (nx_main, series);
                    return Err(FmaaError("仅支持在 Windows 上启动 MuMu 模拟器。".into()));
                }
            } else if let Some(manager) = self.manager.clone() {
                log(&format!("启动 MuMu 实例 {}", self.index));
                let args = vec![
                    "control".to_string(),
                    "-v".to_string(),
                    self.index.clone(),
                    "launch".to_string(),
                ];
                command(&manager, &args, None, 30)?;
            } else {
                return Err(FmaaError(
                    "未找到 MuMu 主程序，请检查 MuMu 安装路径。".into(),
                ));
            }
        }
        let deadline = Instant::now() + Duration::from_secs(BOOT_TIMEOUT);
        while Instant::now() < deadline {
            std::thread::sleep(Duration::from_secs(2));
            let info = self.instance().unwrap_or(JsonValue::Null);
            let address = address_of(&info);
            let started = info
                .get("is_android_started")
                .map(|v| v.as_bool().unwrap_or(false) || v.as_i64() == Some(1))
                .unwrap_or(false);
            let Some(address) = address.filter(|_| started) else {
                continue;
            };
            if self.auto_detect {
                self.serial = Some(address);
            } else if address != self.address {
                return Err(FmaaError(format!(
                    "连接地址 {} 与实例 {} 的实际地址 {address} 不一致。",
                    self.address, self.index
                )));
            }
            if self.ready() {
                return Ok(true);
            }
        }
        Err(FmaaError(
            "等待安卓启动超时，请确认 MuMu 已开启本地 ADB 调试。".into(),
        ))
    }

    pub fn ensure_connected(&mut self) -> Result<(), FmaaError> {
        let Some(adb) = self.adb.clone() else {
            return Err(FmaaError(
                "未找到 adb.exe，请填写正确的 ADB 路径。".into(),
            ));
        };
        if !adb.is_file() {
            return Err(FmaaError(
                "未找到 adb.exe，请填写正确的 ADB 路径。".into(),
            ));
        }
        if self.serial.is_none() {
            self.serial = self.resolve_address()?;
        }
        if self.serial.is_some() && self.ready() {
            return Ok(());
        }
        if setting_bool(&self.settings, "launch_on_failure", true) && self.launch()? {
            return Ok(());
        }
        if self.serial.is_none() {
            return Err(FmaaError(
                "未检测到运行中的 MuMu 实例，请启动模拟器或开启失败时启动模拟器。".into(),
            ));
        }
        if setting_bool(&self.settings, "restart_adb_server", true) {
            log("重启 ADB Server 后重试连接");
            self.restart_server()?;
            if self.ready() {
                return Ok(());
            }
        }
        if setting_bool(&self.settings, "restart_adb_process", false) {
            log("关闭并重启 ADB 进程后重试连接");
            self.restart_process()?;
            if self.ready() {
                return Ok(());
            }
        }
        Err(FmaaError(format!(
            "无法连接 MuMu（{}），请检查连接设置。",
            self.serial.clone().unwrap_or_default()
        )))
    }

    pub fn start(&mut self) -> Result<(), FmaaError> {
        self.ensure_connected()?;
        log(&format!("已连接 {}", self.serial.clone().unwrap_or_default()));
        let mut installed = false;
        let mut install_error: Option<FmaaError> = None;
        for _ in 0..3 {
            match self.shell(&["pm", "path", PACKAGE], None, 12) {
                Ok(pm) => {
                    installed = pm.starts_with("package:");
                    install_error = None;
                    break;
                }
                Err(error) => {
                    install_error = Some(error);
                    std::thread::sleep(Duration::from_secs(1));
                }
            }
        }
        if !installed {
            if let Some(error) = install_error {
                return Err(error);
            }
            return Err(FmaaError("请在所选实例安装智汇福大。".into()));
        }
        // 模拟器刚开机时桌面可能稍晚覆盖到前台：确认智汇福大真正在前台后再返回。
        let deadline = Instant::now() + Duration::from_secs(40);
        let mut last_error: Option<FmaaError> = None;
        let mut attempt = 0;
        while Instant::now() < deadline && attempt < 10 {
            if attempt > 0 {
                std::thread::sleep(Duration::from_millis(1000));
            }
            let launch_failed = match self.launch_app_activity(true) {
                Ok(()) => None,
                Err(error) => Some(error),
            };
            std::thread::sleep(Duration::from_millis(800));
            match self.screen_with_attempts(1) {
                Ok(_) => return Ok(()),
                Err(error) => last_error = launch_failed.or(Some(error)),
            }
            attempt += 1;
        }
        Err(last_error.unwrap_or_else(|| {
            FmaaError("请将智汇福大置于前台，并在模拟器内处理权限提示。".into())
        }))
    }

    pub fn launch_app_activity(&self, wait: bool) -> Result<(), FmaaError> {
        let mut args: Vec<&str> = vec!["am", "start"];
        if wait {
            args.push("-W");
        }
        args.extend([
            "-a",
            "android.intent.action.MAIN",
            "-c",
            "android.intent.category.LAUNCHER",
            "-n",
            ACTIVITY,
        ]);
        self.shell(&args, None, 25)?;
        Ok(())
    }

    pub fn shell(&self, args: &[&str], stdin: Option<&[u8]>, timeout_secs: u64) -> Result<String, FmaaError> {
        let adb = self
            .adb
            .as_ref()
            .ok_or_else(|| FmaaError("未找到 adb.exe，请填写正确的 ADB 路径。".into()))?;
        let serial = self
            .serial
            .as_ref()
            .ok_or_else(|| FmaaError("未连接 MuMu 实例。".into()))?;
        let log_prefix = format!("[FMAA] 已连接 {serial}");
        let _ = log_prefix;
        let mut full: Vec<String> = vec!["-s".into(), serial.clone(), "shell".into()];
        full.extend(args.iter().map(|s| s.to_string()));
        command(adb, &full, stdin, timeout_secs)
    }

    /// 截一张图，返回耗时（毫秒）和分辨率。
    pub fn screenshot(&self) -> Result<(f64, (u32, u32)), FmaaError> {
        let adb = self
            .adb
            .as_ref()
            .ok_or_else(|| FmaaError("未找到 adb.exe，请填写正确的 ADB 路径。".into()))?;
        let serial = self
            .serial
            .as_ref()
            .ok_or_else(|| FmaaError("未连接 MuMu 实例。".into()))?;
        let started = Instant::now();
        let args = vec![
            "-s".to_string(),
            serial.clone(),
            "exec-out".to_string(),
            "screencap".to_string(),
            "-p".to_string(),
        ];
        let (code, stdout, _stderr) = run_bytes(adb, &args, None, Duration::from_secs(30))
            .map_err(|_| FmaaError("截图超时，请确认模拟器画面已点亮。".into()))?;
        let elapsed = started.elapsed().as_secs_f64() * 1000.0;
        if code != 0 || stdout.len() < 24 || !stdout.starts_with(b"\x89PNG\r\n\x1a\n") {
            return Err(FmaaError(
                "截图失败，请确认模拟器画面已点亮。".into(),
            ));
        }
        let width = u32::from_be_bytes([stdout[16], stdout[17], stdout[18], stdout[19]]);
        let height = u32::from_be_bytes([stdout[20], stdout[21], stdout[22], stdout[23]]);
        Ok((elapsed, (width, height)))
    }

    /// 通过 MuMuManager 控制所选实例窗口（hide_window / show_window / shutdown）。
    fn manager_control(&self, action: &str) -> Result<(), FmaaError> {
        let manager = self.manager.as_ref().ok_or_else(|| {
            FmaaError("未找到 MuMu 安装目录，无法控制模拟器窗口，请在 FMAA 页填写 MuMu 安装路径。".into())
        })?;
        let args: Vec<String> = vec![
            "control".into(),
            "-v".into(),
            self.index.clone(),
            action.into(),
        ];
        command(manager, &args, None, 20)?;
        Ok(())
    }

    /// 最小化（隐藏）所选 MuMu 实例窗口。
    pub fn hide_window(&self) -> Result<(), FmaaError> {
        self.manager_control("hide_window")
    }

    /// 恢复显示所选 MuMu 实例窗口。
    pub fn show_window(&self) -> Result<(), FmaaError> {
        self.manager_control("show_window")
    }

    /// 关闭所选 MuMu 实例；若管理器窗口本就不显示（隐藏启动的常驻主程序），一并清理。
    pub fn shutdown(&self) -> Result<(), FmaaError> {
        self.manager_control("shutdown")?;
        if !self.manager_visible() && !self.other_instances_running() {
            self.close_resident_main();
        }
        Ok(())
    }

    /// 导出一份当前界面的控件树。
    ///
    /// 必须使用 `adb exec-out uiautomator dump /dev/tty`（与 2.6.0 实现一致）：
    /// `adb shell uiautomator dump /dev/tty` 在 MuMu 12 / Android 15 上会以
    /// 非零码退出且不输出 XML（只有一行 dumped 提示），导致连接后立刻报错。
    /// 这里同时容忍偶发的命令失败与解析失败，最多重试 4 次。
    pub fn screen(&self) -> Result<Screen, FmaaError> {
        self.screen_with_attempts(4)
    }

    pub fn screen_with_attempts(&self, attempts: usize) -> Result<Screen, FmaaError> {
        let adb = self
            .adb
            .as_ref()
            .ok_or_else(|| FmaaError("未找到 adb.exe，请填写正确的 ADB 路径。".into()))?;
        let serial = self
            .serial
            .as_ref()
            .ok_or_else(|| FmaaError("未连接 MuMu 实例。".into()))?;
        let args: Vec<String> = vec![
            "-s".into(),
            serial.clone(),
            "exec-out".into(),
            "uiautomator".into(),
            "dump".into(),
            "/dev/tty".into(),
        ];
        let mut last_error: Option<FmaaError> = None;
        let mut saw_xml = false;
        let mut recovered = 0u32;
        for attempt in 0..attempts.max(1) {
            if attempt > 0 {
                std::thread::sleep(Duration::from_secs(1));
            }
            match run_bytes(adb, &args, None, Duration::from_secs(15)) {
                Ok((code, stdout, stderr)) => {
                    let out = String::from_utf8_lossy(&stdout);
                    if let Some(screen) = parse_hierarchy_xml(&out) {
                        saw_xml = true;
                        if screen.is_foreground() {
                            return Ok(screen);
                        }
                        last_error = None;
                        // 桌面或其他应用盖住了智汇福大：重新拉到前台再抓（启动确认阶段除外）。
                        if attempts > 1 && recovered < 3 {
                            let _ = self.launch_app_activity(true);
                            recovered += 1;
                            std::thread::sleep(Duration::from_secs(1));
                        }
                    } else if code != 0 {
                        let detail = first_nonempty_line(&stderr)
                            .or_else(|| first_nonempty_line(&stdout))
                            .unwrap_or_else(|| "未知错误".into());
                        last_error = Some(FmaaError(format!("读取界面元素失败：{detail}")));
                    }
                }
                Err(e) => last_error = Some(e),
            }
        }
        if saw_xml || last_error.is_none() {
            Err(FmaaError(
                "请将智汇福大置于前台，并在模拟器内处理权限提示。".into(),
            ))
        } else {
            Err(last_error.unwrap())
        }
    }

    pub fn tap(&self, point: (i32, i32)) -> Result<(), FmaaError> {
        let x = point.0.to_string();
        let y = point.1.to_string();
        self.shell(&["input", "tap", &x, &y], None, 12)?;
        Ok(())
    }

    pub fn scroll(&self, screen: &Screen) -> Result<(), FmaaError> {
        // 向下滚动页面（手指上滑，露出下方内容）
        let x = (screen.width / 2).to_string();
        let y1 = ((screen.height as f64) * 0.78) as i32;
        let y2 = ((screen.height as f64) * 0.28) as i32;
        let y1 = y1.to_string();
        let y2 = y2.to_string();
        self.shell(&["input", "swipe", &x, &y1, &x, &y2, "450"], None, 12)?;
        Ok(())
    }

    pub fn scroll_back(&self, screen: &Screen) -> Result<(), FmaaError> {
        // 向上滚动页面（手指下滑，回到上方内容）
        let x = (screen.width / 2).to_string();
        let y1 = ((screen.height as f64) * 0.28) as i32;
        let y2 = ((screen.height as f64) * 0.78) as i32;
        let y1 = y1.to_string();
        let y2 = y2.to_string();
        self.shell(&["input", "swipe", &x, &y1, &x, &y2, "450"], None, 12)?;
        Ok(())
    }

    pub fn fill(&self, index: usize, value: &str) -> Result<(), FmaaError> {
        let screen = self.screen()?;
        let field = screen.field(index)?;
        self.tap(screen.center(field, false)?)?;
        self.shell(&["input", "keyevent", "KEYCODE_MOVE_END"], None, 12)?;
        let mut del_args: Vec<&str> = vec!["input", "keyevent"];
        let dels: Vec<&str> = vec!["KEYCODE_DEL"; 64];
        del_args.extend(dels);
        self.shell(&del_args, None, 12)?;
        let after = self.screen()?;
        let field_after = after.field(index)?;
        if after.nodes[field_after].focused != "true" {
            return Err(FmaaError(
                "登录输入框失去焦点，请手动登录。".into(),
            ));
        }
        let text = shlex_quote(&value.replace(' ', "%s"));
        let script = format!("input text {text}\n");
        self.shell(&["sh"], Some(script.as_bytes()), 12)?;
        Ok(())
    }
}

fn shlex_quote(value: &str) -> String {
    if value.is_empty() {
        return "''".into();
    }
    let safe = value
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c));
    if safe {
        return value.to_string();
    }
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}

// ============ 控件树 ============

#[derive(Debug, Clone, Default)]
pub struct ScreenNode {
    pub text: String,
    pub content_desc: String,
    pub class: String,
    pub package: String,
    pub clickable: String,
    pub enabled: String,
    pub password: String,
    pub focused: String,
    pub checked: String,
    pub bounds: (i32, i32, i32, i32),
}

impl ScreenNode {
    pub fn label(&self) -> String {
        let text = if !self.text.is_empty() {
            &self.text
        } else {
            &self.content_desc
        };
        text.trim().to_string()
    }
}

#[derive(Debug, Clone)]
pub struct Screen {
    pub nodes: Vec<ScreenNode>,
    pub width: i32,
    pub height: i32,
    pub root_package: String,
    pub text: String,
    pub web: Option<usize>,
    pub fields: Vec<usize>,
}

fn parse_hierarchy_xml(xml: &str) -> Option<Screen> {
    let start = xml.find("<hierarchy")?;
    let end = xml.find("</hierarchy>")?;
    if end < start {
        return None;
    }
    Screen::parse(&xml[start..end + "</hierarchy>".len()])
}

fn parse_bounds(raw: &str) -> (i32, i32, i32, i32) {
    let re = Regex::new(r"-?\d+").unwrap();
    let nums: Vec<i32> = re
        .find_iter(raw)
        .filter_map(|m| m.as_str().parse::<i32>().ok())
        .collect();
    if nums.len() != 4 {
        return (0, 0, 0, 0);
    }
    let (mut left, mut top, mut right, mut bottom) = (nums[0], nums[1], nums[2], nums[3]);
    if left > right {
        std::mem::swap(&mut left, &mut right);
    }
    if top > bottom {
        std::mem::swap(&mut top, &mut bottom);
    }
    (left, top, right, bottom)
}

impl Screen {
    pub fn parse(xml: &str) -> Option<Screen> {
        let doc = roxmltree::Document::parse(xml).ok()?;
        let root = doc.root_element();
        let first = root.children().find(|n| n.is_element())?;
        if first.tag_name().name() != "node" {
            return None;
        }
        let first_bounds = parse_bounds(first.attribute("bounds").unwrap_or(""));
        let root_package = first.attribute("package").unwrap_or("").to_string();
        let mut nodes = Vec::new();
        for node in doc
            .descendants()
            .filter(|n| n.is_element() && n.tag_name().name() == "node")
        {
            if node.attribute("package").unwrap_or("") != PACKAGE {
                continue;
            }
            nodes.push(ScreenNode {
                text: node.attribute("text").unwrap_or("").to_string(),
                content_desc: node.attribute("content-desc").unwrap_or("").to_string(),
                class: node.attribute("class").unwrap_or("").to_string(),
                package: node.attribute("package").unwrap_or("").to_string(),
                clickable: node.attribute("clickable").unwrap_or("").to_string(),
                enabled: node.attribute("enabled").unwrap_or("").to_string(),
                password: node.attribute("password").unwrap_or("").to_string(),
                focused: node.attribute("focused").unwrap_or("").to_string(),
                checked: node.attribute("checked").unwrap_or("").to_string(),
                bounds: parse_bounds(node.attribute("bounds").unwrap_or("")),
            });
        }
        let text = nodes
            .iter()
            .map(ScreenNode::label)
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        let web = nodes.iter().position(|n| n.class.ends_with("WebView"));
        let fields: Vec<usize> = nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| n.class.ends_with("EditText"))
            .map(|(i, _)| i)
            .collect();
        Some(Screen {
            nodes,
            width: first_bounds.2,
            height: first_bounds.3,
            root_package,
            text,
            web,
            fields,
        })
    }

    /// root[0].package == PACKAGE（与 2.6.0 的 `root[0].get("package")` 校验一致）
    pub fn is_foreground(&self) -> bool {
        self.root_package == PACKAGE
    }

    /// 查找当前页面上的签到按钮（“点击签到 / 立即签到 / 待签到 / 尚未签到”等）。
    pub fn find_sign_button(&self) -> Option<usize> {
        let visible = |n: &ScreenNode| {
            let (l, t, r, b) = n.bounds;
            l < r && t < b && n.enabled != "false"
        };
        if let Some(idx) = self.nodes.iter().enumerate().find_map(|(i, n)| {
            if !visible(n) {
                return None;
            }
            let label = n.label();
            let first = label.lines().next().unwrap_or("").trim();
            is_ready_button_label(first).then_some(i)
        }) {
            return Some(idx);
        }
        // 兜底：可点击且文字含“签到/打卡”的按钮（排除状态、提示和异常文案）
        self.nodes.iter().enumerate().find_map(|(i, n)| {
            if !visible(n) || n.clickable != "true" {
                return None;
            }
            let label = n.label();
            let first = label.lines().next().unwrap_or("").trim();
            let norm: String = first.chars().filter(|c| !c.is_whitespace()).collect();
            let bad = [
                "无法", "未到", "不在", "已签到", "成功", "定位中", "检查中",
                "加载中", "无需", "失败",
            ];
            if norm == "未签到" || bad.iter().any(|b| norm.contains(b)) {
                return None;
            }
            (norm.contains("签到") || norm.contains("打卡")).then_some(i)
        })
    }

    pub fn find(&self, names: &[&str]) -> Option<usize> {
        let norm = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
        let targets: Vec<String> = names.iter().map(|n| norm(n)).collect();
        for (idx, node) in self.nodes.iter().enumerate() {
            if node.enabled == "false" {
                continue;
            }
            let label = node.label();
            let first = label.lines().next().unwrap_or("");
            if !targets.contains(&norm(first)) {
                continue;
            }
            let (l, t, r, b) = node.bounds;
            if l < r && t < b {
                return Some(idx);
            }
        }
        None
    }

    pub fn visible(&self, index: usize) -> bool {
        let node = &self.nodes[index];
        let (left, top, right, bottom) = node.bounds;
        left < right
            && top < bottom
            && right > 0
            && bottom > 0
            && left < self.width
            && top < self.height
            && node.enabled != "false"
    }

    /// 是否有“可见”的已签到标记（忽略 WebView DOM 里隐藏的复用节点）。
    pub fn has_visible_done(&self) -> bool {
        const WORDS: [&str; 4] = ["已签到", "签到成功", "打卡成功", "今日已签到"];
        self.nodes.iter().enumerate().any(|(idx, node)| {
            if !self.visible(idx) {
                return false;
            }
            let label = node.label();
            let first = label.lines().next().unwrap_or("").trim();
            WORDS.iter().any(|word| {
                first
                    .strip_prefix(word)
                    .map(|rest| {
                        rest.is_empty()
                            || rest.starts_with(|c: char| {
                                c.is_whitespace() || "！!，,。:：".contains(c)
                            })
                    })
                    == Some(true)
            })
        })
    }

    /// 底部导航栏的“业务”标签（优先带“个标签”描述或位置最靠下的节点）。
    pub fn find_business_tab(&self) -> Option<usize> {
        let mut candidates: Vec<(bool, i32, usize)> = Vec::new();
        for (idx, node) in self.nodes.iter().enumerate() {
            if !self.visible(idx) {
                continue;
            }
            let label = node.label();
            let first = label.lines().next().unwrap_or("").trim();
            let desc = &node.content_desc;
            if first == "业务" || (desc.contains("个标签") && desc.contains("业务")) {
                candidates.push((desc.contains("个标签"), node.bounds.1, idx));
            }
        }
        candidates
            .into_iter()
            .max_by_key(|(tagged, top, _)| (*tagged, *top))
            .map(|(_, _, idx)| idx)
    }

    pub fn field(&self, index: usize) -> Result<usize, FmaaError> {
        if self.fields.len() != 2 || self.nodes[self.fields[1]].password != "true" {
            return Err(FmaaError(
                "请在智汇福大切换到账号密码登录页。".into(),
            ));
        }
        self.fields
            .get(index)
            .copied()
            .ok_or_else(|| FmaaError("登录输入框不存在。".into()))
    }

    pub fn center_opt(&self, node_index: usize, web: bool) -> Option<(i32, i32)> {
        self.center(node_index, web).ok()
    }

    pub fn center(&self, node_index: usize, web: bool) -> Result<(i32, i32), FmaaError> {
        let (left, top, right, bottom) = self.nodes[node_index].bounds;
        if left >= right || top >= bottom {
            return Err(FmaaError("目标控件在显示区域外。".into()));
        }
        let mut scale = 1.0f64;
        if web {
            if let Some(web_idx) = self.web {
                let (_, y0, width, y1) = self.nodes[web_idx].bounds;
                if width <= 0 || top < y0 || bottom > y1 {
                    return Err(FmaaError("签到按钮尚未完整显示。".into()));
                }
                scale = self.width as f64 / width as f64;
            }
        }
        let x = (((left + right) as f64) * scale / 2.0).round() as i32;
        let y = (((top + bottom) as f64) * scale / 2.0).round() as i32;
        if !(0 < x && x < self.width && 0 < y && y < self.height) {
            return Err(FmaaError("目标控件超出屏幕。".into()));
        }
        Ok((x, y))
    }
}

// ============ 页面流程 ============

fn find_student_ids(text: &str) -> Vec<String> {
    let re = Regex::new(r"[0-9]{8,14}").unwrap();
    let bytes = text.as_bytes();
    let mut ids = Vec::new();
    for m in re.find_iter(text) {
        let start = m.start();
        let end = m.end();
        let prev_digit = start > 0 && bytes[start - 1].is_ascii_digit();
        let next_digit = end < bytes.len() && bytes[end].is_ascii_digit();
        if !prev_digit && !next_digit {
            ids.push(m.as_str().to_string());
        }
    }
    ids
}

fn agreement_text_matches(text: &str) -> bool {
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.contains("登录即代表") || compact.contains("已阅读并同意") {
        return true;
    }
    if compact.contains("同意") && (compact.contains("协议") || compact.contains("政策")) {
        return true;
    }
    compact.contains("用户协议") && compact.contains("隐私")
}

/// 定位协议勾选控件，返回 (勾选控件下标, 是否已勾选, 协议文本节点下标)。
fn agreement_target(screen: &Screen) -> (Option<usize>, Option<bool>, Option<usize>) {
    let checked_of = |node: &ScreenNode| -> Option<bool> {
        if node.class.ends_with("CheckBox") {
            return Some(node.checked == "true");
        }
        // 智汇福大的协议勾选框是自绘控件：未勾选为 View，勾选后为 ImageView
        if node.class.ends_with("ImageView") {
            return Some(true);
        }
        if node.class == "android.view.View" {
            return Some(false);
        }
        None
    };
    let text_nodes: Vec<usize> = screen
        .nodes
        .iter()
        .enumerate()
        .filter_map(|(i, n)| {
            let label = n.label();
            (!label.is_empty() && agreement_text_matches(&label)).then_some(i)
        })
        .collect();
    for &ti in &text_nodes {
        let (tl, tt, tr, tb) = screen.nodes[ti].bounds;
        if tl >= tr || tt >= tb {
            continue;
        }
        // 1) 同一行的 CheckBox
        for (i, node) in screen.nodes.iter().enumerate() {
            if !node.class.ends_with("CheckBox") {
                continue;
            }
            let (l, t, r, b) = node.bounds;
            if l < r && t < b && b > tt && t < tb {
                return (Some(i), checked_of(node), Some(ti));
            }
        }
        // 2) 协议文本左侧的小圆形控件（ImageView/View 等）
        for (i, node) in screen.nodes.iter().enumerate() {
            if i == ti {
                continue;
            }
            let (l, t, r, b) = node.bounds;
            if l >= r || t >= b {
                continue;
            }
            let w = r - l;
            let h = b - t;
            if b > tt
                && t < tb
                && r <= tl + 4
                && (8..=90).contains(&w)
                && (8..=90).contains(&h)
                && (w - h).abs() <= w.max(h) * 6 / 10
            {
                return (Some(i), checked_of(node), Some(ti));
            }
        }
        return (None, None, Some(ti));
    }
    (None, None, None)
}

fn agreement_point(screen: &Screen, node_index: usize, is_checkbox: bool) -> (i32, i32) {
    let (l, t, r, b) = screen.nodes[node_index].bounds;
    if is_checkbox {
        return ((l + r) / 2, (t + b) / 2);
    }
    let h = (b - t).max(1);
    // 文本节点：勾选框在文字左侧；若节点本身包含整行则点在行首圆形处
    let mut x = if l < 50 {
        l + (h / 2).max(12)
    } else {
        l - (h / 2).max(12)
    };
    if x <= 2 {
        x = l + (h / 2).max(12);
    }
    x = x.max(4).min((r - 4).max(4));
    (x, (t + b) / 2)
}

/// 确保登录协议已勾选。协议行可能在首屏下方，会自动向下滑动查找并点击。
fn agree_protocol(device: &Device, mut screen: Screen) -> Screen {
    let mut scrolls = 0usize;
    let mut misses = 0usize;
    for _ in 0..8 {
        let (checkbox, checked, text_node) = agreement_target(&screen);
        let target = checkbox.or(text_node);
        if let Some(idx) = target {
            if checked == Some(true) {
                return screen;
            }
            let (l, t, r, b) = screen.nodes[idx].bounds;
            let fully =
                l >= 0 && t >= 0 && r <= screen.width && b <= screen.height && l < r && t < b;
            if !fully && scrolls < 5 {
                log("向下滑动查找登录协议");
                let _ = device.scroll(&screen);
                scrolls += 1;
                std::thread::sleep(Duration::from_millis(450));
                match device.screen() {
                    Ok(s) => {
                        screen = s;
                        continue;
                    }
                    Err(_) => return screen,
                }
            }
            let mut point = agreement_point(&screen, idx, checkbox.is_some());
            if !fully {
                point = (
                    point.0.clamp(4, (screen.width - 4).max(4)),
                    point.1.clamp(4, (screen.height - 4).max(4)),
                );
            }
            log("勾选同意用户协议");
            let _ = device.tap(point);
            std::thread::sleep(Duration::from_millis(450));
            let after = match device.screen() {
                Ok(s) => s,
                Err(_) => return screen,
            };
            // 误点进协议详情页时按返回键回到登录页
            if !after.text.contains("一键登录")
                && !after.text.contains("其他账户登录")
                && !after.text.contains("登录")
                && (after.text.contains("用户协议")
                    || after.text.contains("隐私协议")
                    || after.text.contains("隐私政策"))
            {
                let _ = device.shell(&["input", "keyevent", "KEYCODE_BACK"], None, 12);
                std::thread::sleep(Duration::from_millis(500));
                return device.screen().unwrap_or(after);
            }
            return after;
        }
        // 当前屏幕未发现协议节点：可能位于首屏下方，向下滑动查找；内容不再变化则结束
        if scrolls >= 4 || misses >= 2 {
            return screen;
        }
        let prev = screen.text.clone();
        let _ = device.scroll(&screen);
        scrolls += 1;
        std::thread::sleep(Duration::from_millis(450));
        match device.screen() {
            Ok(s) => {
                if s.text == prev {
                    misses += 1;
                } else {
                    misses = 0;
                }
                screen = s;
            }
            Err(_) => return screen,
        }
    }
    screen
}

fn scroll_to_top(device: &Device, mut screen: Screen, limit: usize) -> Screen {
    let mut prev = screen.text.clone();
    for _ in 0..limit {
        let _ = device.scroll_back(&screen);
        std::thread::sleep(Duration::from_millis(350));
        match device.screen() {
            Ok(s) => {
                if s.text == prev {
                    screen = s;
                    break;
                }
                prev = s.text.clone();
                screen = s;
            }
            Err(_) => break,
        }
    }
    screen
}

fn usable_point(screen: &Screen, names: &[&str]) -> Option<(usize, (i32, i32))> {
    let idx = screen.find(names)?;
    let point = screen.center_opt(idx, false)?;
    if point.0 > 0 && point.0 < screen.width && point.1 > 0 && point.1 < screen.height {
        Some((idx, point))
    } else {
        None
    }
}

/// 查找可点击目标；当前屏幕不可见时向下滑动，仍找不到再滑回顶部。
fn find_visible_node(
    device: &Device,
    mut screen: Screen,
    names: &[&str],
    max_scroll: usize,
    back: bool,
) -> (Option<usize>, Option<(i32, i32)>, Screen) {
    if let Some((idx, point)) = usable_point(&screen, names) {
        return (Some(idx), Some(point), screen);
    }
    let mut prev = screen.text.clone();
    for _ in 0..max_scroll {
        let _ = device.scroll(&screen);
        std::thread::sleep(Duration::from_millis(450));
        match device.screen() {
            Ok(s) => {
                if let Some((idx, point)) = usable_point(&s, names) {
                    return (Some(idx), Some(point), s);
                }
                if s.text == prev {
                    screen = s;
                    break;
                }
                prev = s.text.clone();
                screen = s;
            }
            Err(_) => break,
        }
    }
    if back {
        screen = scroll_to_top(device, screen, max_scroll + 2);
        if let Some((idx, point)) = usable_point(&screen, names) {
            return (Some(idx), Some(point), screen);
        }
    }
    (None, None, screen)
}

pub fn login(
    device: &Device,
    screen: &Screen,
    user: &Value,
    method: &str,
) -> Result<(), FmaaError> {
    let username = yaml_str(user, "username").trim().to_string();
    let password = yaml_str(user, "password");
    // 1) 勾选登录协议（可能在首屏下方，需要向下滑动）
    let mut screen = agree_protocol(device, screen.clone());
    // 2) 回到顶部后寻找「一键登录」/「其他账户登录」
    screen = scroll_to_top(device, screen, 6);
    let (quick, quick_point, next) = find_visible_node(device, screen, &["一键登录"], 4, true);
    screen = next;
    if let Some(_quick_idx) = quick {
        let ids = find_student_ids(&screen.text);
        if method == "quick" && (username.is_empty() || ids.contains(&username)) {
            log("使用上次账号一键登录");
            if let Some(point) = quick_point {
                device.tap(point)?;
            }
            return Ok(());
        }
        let (other, other_point, _next) =
            find_visible_node(device, screen.clone(), &["其他账户登录", "其他账号登录"], 4, true);
        let Some(_other_idx) = other else {
            return Err(FmaaError(
                "上次账号与配置不匹配，请核对学号或手动登录。".into(),
            ));
        };
        if username.is_empty() || password.is_empty() {
            return Err(FmaaError(
                "上次账号与配置不匹配，请核对学号或手动登录。".into(),
            ));
        }
        if let Some(point) = other_point {
            device.tap(point)?;
        }
        std::thread::sleep(Duration::from_secs(1));
        let current = device.screen()?;
        // 账号密码登录页也可能需要先同意协议
        screen = agree_protocol(device, current);
        screen = scroll_to_top(device, screen, 4);
    }
    if username.is_empty() || password.is_empty() {
        return Err(FmaaError(
            "请在配置页保存学号和密码，或在模拟器内先登录一次。".into(),
        ));
    }
    let ascii_ok = |v: &str| v.chars().all(|c| c.is_ascii() && !c.is_control()) && !v.contains("%s");
    if !ascii_ok(&username) || !ascii_ok(&password) {
        return Err(FmaaError(
            "凭据包含安卓输入命令不支持的字符，请手动登录后使用一键登录。".into(),
        ));
    }
    screen.field(1)?;
    log("使用配置中的学号和密码登录");
    device.fill(0, &username)?;
    device.fill(1, &password)?;
    let current = device.screen()?;
    let (button, button_point, after) =
        find_visible_node(device, current, &["登录", "登 录", "登  录"], 3, true);
    let field0_label = after
        .fields
        .first()
        .map(|&i| after.nodes[i].label())
        .unwrap_or_default();
    if button.is_none() {
        return Err(FmaaError(
            "未能确认学号或登录按钮，请手动检查登录页。".into(),
        ));
    }
    if username != field0_label {
        return Err(FmaaError(
            "未能确认学号或登录按钮，请手动检查登录页。".into(),
        ));
    }
    if let Some(point) = button_point {
        device.tap(point)?;
    }
    Ok(())
}

fn is_login_page(screen: &Screen) -> bool {
    const MARKERS: [&str; 13] = [
        "一键登录",
        "其他账户登录",
        "其他账号登录",
        "上次使用过的账号",
        "登录即代表",
        "用户协议",
        "隐私协议",
        "隐私政策",
        "点击注册",
        "账号登录",
        "密码登录",
        "短信登录",
        "验证码登录",
    ];
    if MARKERS.iter().any(|m| screen.text.contains(m)) {
        return true;
    }
    if screen.find(&["一键登录"]).is_some()
        || screen.find(&["其他账户登录", "其他账号登录"]).is_some()
    {
        return true;
    }
    !screen.fields.is_empty() && screen.text.contains("登录")
}

pub fn open_service(
    device: &Device,
    user: &Value,
    method: &str,
) -> Result<Screen, FmaaError> {
    let mut logged_in = false;
    let mut login_at: Option<Instant> = None;
    let mut login_scrolls = 0usize;
    let mut switched = false;
    let mut refreshed = false;
    let mut refresh_polls = 0u32;
    let mut opened = false;
    let mut opened_at: Option<Instant> = None;
    let mut opened_retries = 0u32;
    let mut scrolls = 0usize;
    let mut unknown_polls = 0u32;
    let mut backs = 0u32;
    let mut screen_errors = 0u32;
    let deadline = Instant::now() + Duration::from_secs(120);
    let bad_re = Regex::new("短信验证码|滑块验证|请进行手机验证|密码错误|登录失败").unwrap();
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(700));
        let screen = match device.screen() {
            Ok(screen) => {
                screen_errors = 0;
                screen
            }
            Err(error) => {
                screen_errors += 1;
                // 应用启动或页面切换时界面树可能短暂不可用，避免直接失败卡住流程。
                if screen_errors >= 6 {
                    return Err(error);
                }
                continue;
            }
        };
        let text = screen.text.clone();
        let entry = screen.find(&["晚点名签到", "晚点签到"]);

        // 1) 已经位于晚点名签到 WebView：首次进入需要先关闭旧页面再重新进入。
        if screen.web.is_some() && (opened || entry.is_some() || text.contains("晚点打卡")) {
            if opened {
                return Ok(screen);
            }
            if refreshed {
                refresh_polls += 1;
                if refresh_polls >= 6 {
                    return Err(FmaaError(
                        "旧的签到页面未能关闭，请手动返回业务页后重试。".into(),
                    ));
                }
                continue;
            }
            let web_bounds = screen.nodes[screen.web.unwrap()].bounds;
            let controls: Vec<usize> = screen
                .nodes
                .iter()
                .enumerate()
                .filter(|(_, n)| {
                    n.class == "android.widget.Button"
                        && (n.bounds.3 as f64) <= (web_bounds.1 as f64) * 1.5
                })
                .map(|(i, _)| i)
                .collect();
            if controls.len() < 2 {
                return Err(FmaaError(
                    "检测到旧的签到页面，但未找到关闭按钮，请手动关闭后重试。".into(),
                ));
            }
            let close = *controls.last().unwrap();
            device.tap(screen.center(close, false)?)?;
            refreshed = true;
            continue;
        }
        if opened {
            let elapsed = opened_at.map(|t| t.elapsed()).unwrap_or_default();
            if elapsed > Duration::from_secs(45) {
                return Err(FmaaError(
                    "打开晚点名签到失败：页面未出现，请检查智汇福大是否正常运行。".into(),
                ));
            }
            // 点击可能落在页面切换瞬间：等待数秒仍未出现 WebView 时补点一次入口。
            if elapsed > Duration::from_secs(8) && opened_retries < 2 {
                if let Some(entry_idx) = entry {
                    let node = &screen.nodes[entry_idx];
                    let height = node.bounds.3 - node.bounds.1;
                    if node.clickable == "true" && height >= 4 {
                        log("重新点击晚点名签到");
                        device.tap(screen.center(entry_idx, false)?)?;
                        opened_retries += 1;
                        opened_at = Some(Instant::now());
                    }
                }
            }
            continue;
        }
        if bad_re.is_match(&text) {
            return Err(FmaaError(
                "请在智汇福大完成身份验证后重试。".into(),
            ));
        }
        if is_login_page(&screen) {
            if !logged_in {
                login(device, &screen, user, method)?;
                logged_in = true;
                login_at = Some(Instant::now());
                continue;
            }
            // 登录后仍停留在登录页：可能是协议确认弹窗，或登录动作未生效
            for name in ["同意并登录", "同意并继续", "继续登录", "同意"] {
                if let Some(btn) = screen.find(&[name]) {
                    if name == "同意" && !text.contains("协议") && !text.contains("隐私") {
                        continue;
                    }
                    if let Ok(point) = screen.center(btn, false) {
                        log("确认同意协议并继续登录");
                        let _ = device.tap(point);
                        login_at = Some(Instant::now());
                    }
                    break;
                }
            }
            if login_at
                .map(|t| t.elapsed() > Duration::from_secs(20))
                .unwrap_or(false)
            {
                return Err(FmaaError(
                    "已点击登录但仍停留在登录页，请检查模拟器内是否需要勾选协议或手动登录一次。".into(),
                ));
            }
            continue;
        }
        let on_business = text.contains("我的服务")
            || text.contains("学工管理")
            || text.contains("学工服务");
        let business = screen.find_business_tab();
        // 2) 业务页：找到“我的服务 / 学工管理 / 学工服务”中的“晚点名签到”入口。
        if let Some(entry_idx) = entry {
            let node = &screen.nodes[entry_idx];
            let clickable = node.clickable == "true";
            let height = node.bounds.3 - node.bounds.1;
            let entry_visible = screen.visible(entry_idx);
            if entry_visible && clickable && height >= 4 && (business.is_some() || on_business) {
                log("打开晚点名签到");
                device.tap(screen.center(entry_idx, false)?)?;
                opened = true;
                opened_at = Some(Instant::now());
                opened_retries = 0;
                continue;
            }
            if entry_visible && height < 4 && scrolls < 12 {
                device.scroll(&screen)?;
                scrolls += 1;
                continue;
            }
        }
        if let Some(business_idx) = business {
            if !switched {
                log("切换到业务页");
                device.tap(screen.center(business_idx, false)?)?;
                switched = true;
                scrolls = 0;
                std::thread::sleep(Duration::from_millis(600));
                continue;
            }
        }
        if business.is_some() || on_business {
            if scrolls >= 12 {
                break;
            }
            device.scroll(&screen)?;
            scrolls += 1;
            unknown_polls = 0;
            continue;
        }
        // 3) 未识别的页面（弹窗/子页面）：连续多次无进展时按返回键回到主界面。
        unknown_polls += 1;
        if unknown_polls >= 6 {
            if !logged_in && login_scrolls < 3 {
                // 登录页内容可能因窗口过小未完整显示：先向下滑动再判断
                let _ = device.scroll(&screen);
                login_scrolls += 1;
                unknown_polls = 0;
                continue;
            }
            if backs >= 2 {
                return Err(FmaaError(
                    "未找到「我的服务 / 学工管理」中的晚点名签到入口，请确认已登录并停留在智汇福大首页。".into(),
                ));
            }
            let _ = device.shell(&["input", "keyevent", "KEYCODE_BACK"], None, 12);
            backs += 1;
            unknown_polls = 0;
            scrolls = 0;
            switched = false;
            std::thread::sleep(Duration::from_millis(700));
        }
    }
    if opened {
        return Err(FmaaError(
            "签到页面加载超时，请检查模拟器网络后重试。".into(),
        ));
    }
    Err(FmaaError(
        "未能进入晚点名，请检查登录状态及业务页的服务入口（我的服务 / 学工管理）。".into(),
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageState {
    Loading,
    Ready,
    Done,
    Outside,
    OutOfRange,
    Failed,
}

impl PageState {
    pub fn label(self) -> &'static str {
        match self {
            PageState::Loading => "加载/定位中",
            PageState::Ready => "可签到",
            PageState::Done => "已签到",
            PageState::Outside => "不在签到时段/无需签到",
            PageState::OutOfRange => "不在签到范围",
            PageState::Failed => "页面异常",
        }
    }
}

const DONE_MARKERS: &[&str] = &["签到成功", "打卡成功", "今日已签到", "已签到"];
const OUTSIDE_MARKERS: &[&str] = &[
    "未到签到时间",
    "不在签到时间范围内",
    "已过签到时间",
    "签到已结束",
    "非签到时段",
    "暂无签到计划",
    "无考勤计划",
    "无晚点名清单",
    "无需签到",
    "无需打卡",
    "今日无需",
];
const FAILED_MARKERS: &[&str] = &[
    "定位权限未开启",
    "定位权限被拒绝",
    "无法调用智汇福大",
    "定位服务不可用",
    "获取定位信息失败",
    "定位失败",
    "签到失败",
    "打卡失败",
    "无签到范围数据",
    "签到异常",
];
const OUT_OF_RANGE_MARKERS: &[&str] = &["不在签到范围内", "超出签到范围", "超出范围"];
const LOADING_MARKERS: &[&str] = &[
    "定位中",
    "检查中",
    "加载中",
    "正在定位",
    "正在获取",
    "获取位置中",
    "获取中",
    "等待定位",
    "定位加载中",
    "请稍候",
    "请求中",
    "提交中",
];

fn find_marker(text: &str, markers: &[&'static str]) -> Option<&'static str> {
    markers.iter().copied().find(|m| text.contains(m))
}

/// 判断按钮文字是否表示“可以点击签到”。
pub fn is_ready_button_label(label: &str) -> bool {
    let norm: String = label.chars().filter(|c| !c.is_whitespace()).collect();
    if norm.is_empty() {
        return false;
    }
    let bad = [
        "无法", "未到", "不在", "已签到", "成功", "定位中", "检查中", "加载中", "无需",
        "失败",
    ];
    if norm == "未签到" || bad.iter().any(|b| norm.contains(b)) {
        return false;
    }
    const EXACT: [&str; 15] = [
        "签到",
        "点击签到",
        "立即签到",
        "签到打卡",
        "点击打卡",
        "打卡",
        "立即打卡",
        "去签到",
        "开始签到",
        "待签到",
        "尚未签到",
        "外勤签到",
        "外勤打卡",
        "前往签到",
        "马上签到",
    ];
    if EXACT.contains(&norm.as_str()) {
        return true;
    }
    let prefixes = [
        "点击签到",
        "立即签到",
        "点击打卡",
        "立即打卡",
        "待签到",
        "尚未签到",
        "前往签到",
    ];
    prefixes.iter().any(|p| norm.starts_with(p))
}

/// 是否已经完成定位（兼容旧版页面文案与新版 H5 的“位置：XX校区”）。
pub fn location_ready(text: &str) -> bool {
    if find_marker(text, LOADING_MARKERS).is_some() {
        return false;
    }
    if find_marker(
        text,
        &[
            "无法签到",
            "定位失败",
            "定位权限未开启",
            "定位权限被拒绝",
            "定位服务不可用",
            "获取定位信息失败",
            "无法获取定位",
            "定位超时",
            "不在签到范围内",
            "超出签到范围",
            "超出范围",
        ],
    )
    .is_some()
    {
        return false;
    }
    let flat = Regex::new(r"\s+").unwrap().replace_all(text, " ");
    if find_marker(
        &flat,
        &[
            "定位成功",
            "定位完成",
            "定位已完成",
            "位置已获取",
            "在签到范围内",
            "已在签到范围内",
            "已进入",
            "已定位",
        ],
    )
    .is_some()
    {
        return true;
    }
    let place_re = Regex::new(r"(?:当前位置|当前定位|定位地点|位置)[：:]\s*([^\s：:]+)").unwrap();
    if let Some(caps) = place_re.captures(&flat) {
        if let Some(place) = caps.get(1) {
            let place = place.as_str().trim();
            let placeholder = Regex::new(r"^[-—_·.]+$|^(?:定位中|获取中|未知|暂无|加载中)$").unwrap();
            if place.chars().count() >= 2 && !placeholder.is_match(place) {
                return true;
            }
        }
    }
    let loc_re = Regex::new(r"[^\s：:]{2,}(?:省|市)[^\s：:]{1,}(?:区|县|路|街|大学)").unwrap();
    loc_re.is_match(&flat)
}

/// 根据页面文字和是否存在可点击签到按钮，判断当前签到页状态。
pub fn classify_text(text: &str, has_sign_button: bool) -> PageState {
    if find_marker(text, DONE_MARKERS).is_some() {
        return PageState::Done;
    }
    if find_marker(text, OUTSIDE_MARKERS).is_some() {
        return PageState::Outside;
    }
    if find_marker(text, FAILED_MARKERS).is_some() {
        return PageState::Failed;
    }
    if find_marker(text, OUT_OF_RANGE_MARKERS).is_some() {
        return PageState::OutOfRange;
    }
    if find_marker(text, LOADING_MARKERS).is_some() {
        return PageState::Loading;
    }
    if has_sign_button {
        return PageState::Ready;
    }
    if location_ready(text) {
        return PageState::Ready;
    }
    PageState::Loading
}

fn summarize_page_text(text: &str) -> String {
    let compact: Vec<&str> = text.split_whitespace().collect();
    let joined = compact.join(" ");
    let snippet: String = joined.chars().take(120).collect();
    snippet
}

pub fn attend(device: &Device, mut screen: Screen, preview: bool) -> Result<String, FmaaError> {
    let mut deadline = Instant::now() + Duration::from_secs(180);
    let mut submitted = false;
    let mut taps = 0u32;
    let mut ready_point: Option<(i32, i32)> = None;
    let mut last_state: Option<PageState> = None;
    let mut out_of_range_since: Option<Instant> = None;
    let mut lost_polls = 0u32;
    let mut screen_errors = 0u32;
    let mut last_tap_at: Option<Instant> = None;
    let mut scrolls = 0usize;
    let mut missing = 0u32;
    let mut last_page_text = String::new();
    let date_re = Regex::new(r"\d{4}-\d{2}-\d{2}").unwrap();
    log("检查签到时段和定位");
    loop {
        if Instant::now() >= deadline {
            break;
        }
        let text = screen.text.clone();
        let today = now_cn().format("%Y-%m-%d").to_string();
        if let Some(m) = date_re.find(&text) {
            if m.as_str() != today {
                return Err(FmaaError(format!(
                    "页面日期 {} 与今天 {} 不符，请重新进入晚点名。",
                    m.as_str(),
                    today
                )));
            }
        }
        let web_present = screen.web.is_some();
        let title_present = text.contains("晚点名签到") || text.contains("晚点打卡");
        let button = screen.find_sign_button();
        // 已签到必须由“可见”的页面节点确认：WebView 会保留隐藏的复用节点，
        // 参与分类时容易在未签到时误判为已签到。
        if web_present && screen.has_visible_done() {
            return Ok(if submitted { "submitted" } else { "done" }.into());
        }
        let on_page = web_present
            && (title_present
                || button.is_some()
                || text.contains("签到时段")
                || text.contains("可签到校区"));
        if !on_page {
            lost_polls += 1;
            if lost_polls >= 5 {
                return Err(FmaaError("已离开晚点名签到页面，请重新进入。".into()));
            }
        } else {
            lost_polls = 0;
            if !text.trim().is_empty() {
                last_page_text = summarize_page_text(&text);
            }
            let mut state = classify_text(&text, button.is_some());
            if (state == PageState::Done && !screen.has_visible_done())
                || (state == PageState::Ready && button.is_none())
            {
                state = PageState::Loading;
            }
            if last_state != Some(state) {
                log(&format!("页面状态：{}", state.label()));
                last_state = Some(state);
            }
            match state {
                PageState::Done => {
                    return Ok(if submitted { "submitted" } else { "done" }.into())
                }
                PageState::Outside => return Ok("outside".into()),
                PageState::Failed => {
                    let marker = find_marker(&text, FAILED_MARKERS).unwrap_or("页面异常");
                    return Err(FmaaError(format!(
                        "页面提示异常：{marker}。请核对 MuMu 的定位权限与应用设置。"
                    )));
                }
                PageState::OutOfRange => {
                    let since = *out_of_range_since.get_or_insert_with(Instant::now);
                    if since.elapsed() >= Duration::from_secs(8) {
                        return Err(FmaaError(
                            "当前定位不在签到范围内，请确认模拟器已开启定位并位于可签到校区。".into(),
                        ));
                    }
                }
                PageState::Loading => {
                    out_of_range_since = None;
                    ready_point = None;
                    missing += 1;
                    let loading = [
                        "定位中", "正在定位", "获取位置中", "正在获取", "获取中", "等待定位",
                        "加载中", "请求中", "提交中", "检查中", "请稍候",
                    ]
                    .iter()
                    .any(|m| text.contains(m));
                    // 页面可能因模拟器窗口过小把签到按钮挤到下方：多次未识别时向下滑动查找
                    if scrolls < 8 && missing >= if loading { 4 } else { 2 } {
                        log("未识别到签到按钮，向下滑动页面");
                        device.scroll(&screen)?;
                        scrolls += 1;
                        missing = 0;
                    }
                }
                PageState::Ready => {
                    out_of_range_since = None;
                    let Some(idx) = button else {
                        continue;
                    };
                    match screen.center(idx, true) {
                        Ok(point) => {
                            scrolls = 0;
                            missing = 0;
                            if preview {
                                if ready_point == Some(point) {
                                    return Ok("ready".into());
                                }
                                ready_point = Some(point);
                            } else if submitted {
                                if last_tap_at
                                    .map(|t| t.elapsed() >= Duration::from_secs(6))
                                    .unwrap_or(true)
                                    && taps < 3
                                {
                                    log("页面仍显示可签到，重新点击签到");
                                    device.tap(point)?;
                                    taps += 1;
                                    last_tap_at = Some(Instant::now());
                                }
                                ready_point = Some(point);
                            } else if ready_point == Some(point) {
                                log("定位已确认，点击签到并等待回执");
                                device.tap(point)?;
                                submitted = true;
                                taps = 1;
                                last_tap_at = Some(Instant::now());
                                ready_point = Some(point);
                                deadline = Instant::now() + Duration::from_secs(45);
                            } else {
                                ready_point = Some(point);
                            }
                        }
                        Err(e) => {
                            ready_point = None;
                            if scrolls >= 8 {
                                return Err(FmaaError(format!(
                                    "{e} 请检查模拟器内的页面显示状态。"
                                )));
                            }
                            log("签到按钮尚未完整显示，向下滑动页面");
                            device.scroll(&screen)?;
                            scrolls += 1;
                        }
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_secs(1));
        match device.screen() {
            Ok(next) => {
                screen = next;
                screen_errors = 0;
            }
            Err(error) => {
                // 页面刷新/跳转时偶发 dump 失败，连续失败多次才终止，避免卡死。
                screen_errors += 1;
                if screen_errors >= 8 {
                    return Err(error);
                }
            }
        }
    }
    if submitted {
        return Err(FmaaError(
            "已点击签到，未确认回执，请在智汇福大查看结果。".into(),
        ));
    }
    let hint = if last_page_text.is_empty() {
        String::new()
    } else {
        format!("（最后页面文字：{last_page_text}）")
    };
    Err(FmaaError(format!(
        "等待定位或签到按钮超时{hint}，请检查模拟器内的页面提示。"
    )))
}

fn fmaa_settings(cfg: &Value) -> Value {
    yaml_get(cfg, "fmaa")
        .cloned()
        .filter(|v| v.is_mapping())
        .unwrap_or(Value::Mapping(Default::default()))
}

/// 自动检测得到的 MuMu 连接信息：连接地址、ADB 路径与 MuMu 安装目录。
#[derive(Debug, Clone, Default)]
pub struct DetectInfo {
    pub addresses: Vec<String>,
    pub address: String,
    pub adb: String,
    pub mumu: String,
}

pub fn detect(cfg: &Value) -> DetectInfo {
    let mut info = DetectInfo::default();
    let mut settings = fmaa_settings(cfg);
    let configured_mumu = yaml_str(&settings, "mumu_path").trim().to_string();
    let configured_adb = yaml_str(&settings, "adb_path").trim().to_string();
    if !configured_mumu.is_empty() && find_mumu_dir(&configured_mumu).is_none() {
        if let Value::Mapping(map) = &mut settings {
            map.remove(Value::String("mumu_path".into()));
        }
    }
    if let Value::Mapping(map) = &mut settings {
        map.insert(Value::String("auto_detect".into()), Value::Bool(true));
    }
    let Ok(device) = Device::new(&settings) else {
        let mumu = find_mumu_dir(&configured_mumu);
        if let Some(dir) = &mumu {
            info.mumu = dir.display().to_string();
        }
        if let Some(adb) = resolve_adb(mumu.as_deref(), &configured_adb) {
            info.adb = adb.display().to_string();
        }
        return info;
    };
    if let Some(dir) = &device.mumu_dir {
        info.mumu = dir.display().to_string();
    }
    if let Some(adb) = &device.adb {
        info.adb = adb.display().to_string();
    }
    let instances = device.instances();
    for (_, value) in &instances {
        if let Some(addr) = address_of(value) {
            if !info.addresses.contains(&addr) {
                info.addresses.push(addr);
            }
        }
    }
    let selected = instances
        .iter()
        .find(|(key, _)| key == &device.index)
        .and_then(|(_, value)| address_of(value));
    info.address = selected
        .or_else(|| info.addresses.first().cloned())
        .unwrap_or_default();
    info
}

#[derive(Debug, Clone)]
pub struct ProbeResult {
    pub serial: Option<String>,
    pub timings: Vec<f64>,
    pub size: (u32, u32),
    pub installed: bool,
}

pub fn probe(cfg: &Value) -> Result<ProbeResult, FmaaError> {
    let settings = fmaa_settings(cfg);
    let mut device = Device::new(&settings)?;
    let _lock = instance_lock(&device.index, 0.0)?;
    device.ensure_connected()?;
    let installed = device
        .shell(&["pm", "path", PACKAGE], None, 12)?
        .starts_with("package:");
    let mut timings = Vec::new();
    let mut size = (0, 0);
    for _ in 0..3 {
        let (elapsed, dim) = device.screenshot()?;
        size = dim;
        timings.push(elapsed);
    }
    Ok(ProbeResult {
        serial: device.serial.clone(),
        timings,
        size,
        installed,
    })
}

pub fn run(cfg: &Value, preview: bool) -> Result<String, FmaaError> {
    let settings = fmaa_settings(cfg);
    let minimize = setting_bool(&settings, "minimize_emulator", false);
    let shutdown_after = setting_bool(&settings, "shutdown_after", false);
    let mut device = Device::new(&settings)?;
    let _lock = instance_lock(&device.index, 20.0)?;
    let mut minimized = false;
    let mut already_open = false;
    let result = (|| -> Result<String, FmaaError> {
        already_open = device.is_open();
        device.start()?;
        if already_open && (minimize || shutdown_after) {
            log("检测到 MuMu 已提前打开，忽略最小化和签到后关闭设置");
        }
        if minimize && !already_open {
            match device.hide_window() {
                Ok(()) => {
                    minimized = true;
                    log("已将 MuMu 窗口最小化");
                }
                Err(error) => log(&format!("最小化 MuMu 窗口失败：{error}")),
            }
        }
        let login_method = yaml_str(&settings, "login");
        let method = if login_method.trim().is_empty() {
            "quick".to_string()
        } else {
            login_method
        };
        let user = yaml_get(cfg, "user").cloned().unwrap_or(Value::Null);
        let screen = open_service(&device, &user, &method)?;
        attend(&device, screen, preview)
    })();
    let finished = matches!(
        result.as_ref().map(String::as_str),
        Ok("submitted") | Ok("done")
    );
    if finished && shutdown_after && !preview && !already_open {
        match device.shutdown() {
            Ok(()) => {
                minimized = false;
                log(&format!(
                    "签到流程完成，已关闭 MuMu 实例 {}",
                    device.index
                ));
            }
            Err(error) => log(&format!("关闭 MuMu 实例失败：{error}")),
        }
    }
    if minimized {
        if let Err(error) = device.show_window() {
            log(&format!("恢复 MuMu 窗口失败：{error}"));
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_validation() {
        assert!(valid_address("127.0.0.1:16416"));
        assert!(!valid_address("127.0.0.1:0"));
        assert!(!valid_address("127.0.0.1:70000"));
        assert!(!valid_address("host"));
    }

    #[test]
    fn address_from_instance_info() {
        let info = serde_json::json!({"adb_port": 16416, "adb_host_ip": "127.0.0.1"});
        assert_eq!(address_of(&info).as_deref(), Some("127.0.0.1:16416"));
        let info = serde_json::json!({"adb_port": true});
        assert_eq!(address_of(&info), None);
    }

    #[test]
    fn mumu_instance_ports_from_vm_config() {
        let root = std::env::temp_dir().join(format!(
            "fzu-mumu-test-{}",
            std::process::id()
        ));
        let dir = root.join("vms").join("MuMuPlayer-15.0-1").join("configs");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("vm_config.json"),
            r#"{"vm":{"nat":{"port_forward":{"adb":{"host_port":"16416"}}}}}"#,
        )
        .unwrap();
        let ports = instance_ports_from_config(&root);
        assert_eq!(ports.get("1").map(String::as_str), Some("127.0.0.1:16416"));
        let instances = instances_from_ports(&ports);
        assert_eq!(instances.len(), 1);
        assert_eq!(
            address_of(&instances[0].1).as_deref(),
            Some("127.0.0.1:16416")
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn location_ready_markers() {
        assert!(location_ready("定位成功 当前位置：宿舍"));
        assert!(location_ready("位置：\n旗山校区"));
        assert!(location_ready("可签到校区：旗山校区\n位置： 旗山校区"));
        assert!(!location_ready("正在定位中"));
        assert!(!location_ready("位置：\n定位中"));
        assert!(!location_ready("位置："));
        assert!(!location_ready("不在签到范围内"));
    }

    #[test]
    fn bounds_flipped_are_normalized() {
        assert_eq!(parse_bounds("[100,200][300,50]"), (100, 50, 300, 200));
    }

    #[test]
    fn screen_find_and_center() {
        let xml = r#"<hierarchy rotation="0"><node text="" package="cn.edu.fzu.fdxypa" class="android.widget.FrameLayout" bounds="[0,0][1080,2400]"><node text="签到" package="cn.edu.fzu.fdxypa" class="android.widget.Button" bounds="[100,100][500,200]" enabled="true"/></node></hierarchy>"#;
        let screen = Screen::parse(xml).unwrap();
        let idx = screen.find(&["签到"]).unwrap();
        assert_eq!(screen.center(idx, false).unwrap(), (300, 150));
        assert!(screen.is_foreground());
    }

    #[test]
    fn sign_button_label_filter() {
        for ok in ["签到", "点击签到", "立即签到", "点击打卡", "打卡", "待签到", "尚未签到", "外勤签到", "点击签到 21:35:02"] {
            assert!(is_ready_button_label(ok), "should accept {ok}");
        }
        for bad in ["无法签到", "未签到", "已签到", "已签到：21:35", "签到成功", "定位中...", "检查中...", "无需签到", "签到时段"] {
            assert!(!is_ready_button_label(bad), "should reject {bad}");
        }
    }

    #[test]
    fn page_state_detection_matches_h5_and_legacy() {
        let outside = "示例用户\n测试班级\n2026-12-16 星期三\n可签到校区：旗山校区\n签到时段：21:00 -23:59\n未签到\n无法签到\n未到签到时间";
        assert_eq!(classify_text(outside, false), PageState::Outside);
        assert_eq!(classify_text("未签到\n点击签到", true), PageState::Ready);
        assert_eq!(classify_text("签到时段：21:00 -23:59\n位置：旗山校区", false), PageState::Ready);
        assert_eq!(classify_text("尚未签到", true), PageState::Ready);
        assert_eq!(classify_text("未签到\n定位中...", false), PageState::Loading);
        assert_eq!(classify_text("未签到\n检查中...", false), PageState::Loading);
        assert_eq!(classify_text("已签到：21:35\n签到成功", false), PageState::Done);
        assert_eq!(classify_text("无法签到\n不在签到范围内", false), PageState::OutOfRange);
        assert_eq!(classify_text("无法签到\n无考勤计划", false), PageState::Outside);
        assert_eq!(classify_text("定位权限未开启", false), PageState::Failed);
        assert_eq!(classify_text("获取定位信息失败", false), PageState::Failed);
        assert_eq!(classify_text("正在加载页面", false), PageState::Loading);
    }

    #[test]
    fn hierarchy_wrapper_extracts_xml() {
        let wrapped = "UI hierchary dumped to: /dev/tty\r\n<?xml version='1.0' encoding='UTF-8'?><hierarchy rotation=\"1\"><node text=\"\" package=\"cn.edu.fzu.fdxypa\" class=\"android.widget.FrameLayout\" bounds=\"[0,0][1280,720]\"/></hierarchy>\r\n";
        let screen = parse_hierarchy_xml(wrapped).unwrap();
        assert_eq!(screen.width, 1280);
        assert!(screen.is_foreground());
    }

    #[test]
    fn h5_ready_button_center_uses_webview_scale() {
        let xml = r#"<hierarchy rotation="1"><node text="" package="cn.edu.fzu.fdxypa" class="android.widget.FrameLayout" bounds="[0,0][1280,720]"><node text="" content-desc="晚点名签到" package="cn.edu.fzu.fdxypa" class="android.view.View" bounds="[563,49][717,89]" enabled="true"/><node text="" package="cn.edu.fzu.fdxypa" class="android.webkit.WebView" bounds="[0,80][1000,563]" enabled="true"/><node text="未签到" package="cn.edu.fzu.fdxypa" class="android.widget.TextView" bounds="[54,413][948,443]" enabled="true"/><node text="点击签到" package="cn.edu.fzu.fdxypa" class="android.widget.TextView" bounds="[439,303][561,341]" enabled="true"/></node></hierarchy>"#;
        let screen = Screen::parse(xml).unwrap();
        assert!(screen.is_foreground());
        let idx = screen.find_sign_button().unwrap();
        assert_eq!(screen.center(idx, true).unwrap(), (640, 412));
        assert_eq!(classify_text(&screen.text, true), PageState::Ready);
    }

    #[test]
    fn h5_button_below_viewport_reports_not_fully_visible() {
        let xml = r#"<hierarchy rotation="1"><node text="" package="cn.edu.fzu.fdxypa" class="android.widget.FrameLayout" bounds="[0,0][1280,720]"><node text="" package="cn.edu.fzu.fdxypa" class="android.webkit.WebView" bounds="[0,80][1000,563]" enabled="true"/><node text="无法签到" package="cn.edu.fzu.fdxypa" class="android.widget.TextView" bounds="[439,648][561,563]" enabled="true"/><node text="未签到" package="cn.edu.fzu.fdxypa" class="android.widget.TextView" bounds="[54,413][948,443]" enabled="true"/><node text="未到签到时间" package="cn.edu.fzu.fdxypa" class="android.widget.TextView" bounds="[0,0][0,0]" enabled="true"/></node></hierarchy>"#;
        let screen = Screen::parse(xml).unwrap();
        assert_eq!(screen.find_sign_button(), None);
        assert_eq!(classify_text(&screen.text, false), PageState::Outside);
    }

    #[test]
    fn scroll_swapped_bounds_normalized_for_button_center() {
        let xml = r#"<hierarchy rotation="1"><node text="" package="cn.edu.fzu.fdxypa" class="android.widget.FrameLayout" bounds="[0,0][1280,720]"><node text="" package="cn.edu.fzu.fdxypa" class="android.webkit.WebView" bounds="[0,80][1000,563]" enabled="true"/><node text="点击签到" package="cn.edu.fzu.fdxypa" class="android.widget.TextView" bounds="[439,341][561,303]" enabled="true"/><node text="未签到" package="cn.edu.fzu.fdxypa" class="android.widget.TextView" bounds="[54,413][948,443]" enabled="true"/></node></hierarchy>"#;
        let screen = Screen::parse(xml).unwrap();
        let idx = screen.find_sign_button().unwrap();
        assert_eq!(screen.center(idx, true).unwrap(), (640, 412));
    }

    #[test]
    fn hidden_done_node_does_not_count_as_visible_done() {
        let xml = r#"<hierarchy rotation="1"><node text="" package="cn.edu.fzu.fdxypa" class="android.widget.FrameLayout" bounds="[0,0][1280,720]"><node text="晚点名签到" package="cn.edu.fzu.fdxypa" class="android.view.View" bounds="[563,49][717,89]" enabled="true"/><node text="" package="cn.edu.fzu.fdxypa" class="android.webkit.WebView" bounds="[0,80][1000,563]" enabled="true"/><node text="签到成功" package="cn.edu.fzu.fdxypa" class="android.widget.TextView" bounds="[0,0][0,0]" enabled="true"/><node text="签到" package="cn.edu.fzu.fdxypa" class="android.widget.TextView" bounds="[400,300][600,360]" enabled="true"/></node></hierarchy>"#;
        let screen = Screen::parse(xml).unwrap();
        assert!(!screen.has_visible_done());
        assert!(screen.find_sign_button().is_some());
        let signed_xml = xml.replace(r#"bounds="[0,0][0,0]""#, r#"bounds="[15,239][987,290]""#);
        let signed = Screen::parse(&signed_xml).unwrap();
        assert!(signed.has_visible_done());
    }

    #[test]
    fn agreement_checkbox_detected_checked_and_unchecked() {
        let base = r#"<hierarchy rotation="1"><node text="" package="cn.edu.fzu.fdxypa" class="android.widget.FrameLayout" bounds="[0,0][1280,720]"><node text="" package="cn.edu.fzu.fdxypa" class="android.widget.Button" bounds="[58,321][1222,405]" clickable="true" enabled="true"/><node text="" package="cn.edu.fzu.fdxypa" class="CHECK_CLASS" bounds="[65,537][96,579]" clickable="true" enabled="true" checked="false"/><node text="登录即代表您已同意" package="cn.edu.fzu.fdxypa" class="android.view.View" bounds="[96,538][319,588]" enabled="true"/></node></hierarchy>"#;
        let unchecked = Screen::parse(&base.replace("CHECK_CLASS", "android.view.View")).unwrap();
        let (idx, checked, text) = agreement_target(&unchecked);
        assert!(idx.is_some());
        assert_eq!(checked, Some(false));
        assert!(text.is_some());
        assert_eq!(agreement_point(&unchecked, idx.unwrap(), true), (80, 558));
        let checked_xml = base.replace("CHECK_CLASS", "android.widget.ImageView");
        let checked_screen = Screen::parse(&checked_xml).unwrap();
        assert_eq!(agreement_target(&checked_screen).1, Some(true));
    }

    #[test]
    fn small_screen_login_page_still_detected() {
        // 窗口过小时一屏只露出“上次使用过的账号”和“点击注册”，仍应识别为登录页
        let xml = r#"<hierarchy rotation="1"><node text="" package="cn.edu.fzu.fdxypa" class="android.widget.FrameLayout" bounds="[0,0][1280,420]"><node text="" content-desc="2020000000&#10;上次使用过的账号" package="cn.edu.fzu.fdxypa" class="android.widget.ImageView" bounds="[34,75][1246,357]" enabled="true"/><node text="点击注册" package="cn.edu.fzu.fdxypa" class="android.widget.Button" bounds="[609,366][671,389]" enabled="true"/></node></hierarchy>"#;
        let screen = Screen::parse(xml).unwrap();
        assert!(is_login_page(&screen));
        assert_eq!(agreement_target(&screen).0, None);
    }

    #[test]
    fn business_tab_prefers_bottom_label_node() {
        let xml = r#"<hierarchy rotation="1"><node text="" package="cn.edu.fzu.fdxypa" class="android.widget.FrameLayout" bounds="[0,0][1280,720]"><node text="业务" package="cn.edu.fzu.fdxypa" class="android.widget.TextView" bounds="[100,100][200,150]" enabled="true"/><node text="" content-desc="业务&#10;第 4 个标签，共 4 个" package="cn.edu.fzu.fdxypa" class="android.widget.FrameLayout" bounds="[960,640][1280,720]" enabled="true"/></node></hierarchy>"#;
        let screen = Screen::parse(xml).unwrap();
        let idx = screen.find_business_tab().unwrap();
        assert_eq!(screen.nodes[idx].bounds, (960, 640, 1280, 720));
    }
}
