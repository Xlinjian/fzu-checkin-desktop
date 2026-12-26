//! Windows 计划任务：每个计划时刻创建一个强制签到任务，对应 `desktop/task_scheduler.py`。

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use chrono::NaiveTime;
use regex::Regex;
use sha2::{Digest, Sha256};

use super::preferences::DEFAULT_PROFILE_ID;

pub const TASK_PREFIX: &str = "FzuAutoCheckin";

/// 把路径规范成与 Python `os.path.realpath(root).lower()` 一致的形态：
/// Windows 的 `canonicalize` 会带 `\\?\`（或 `\\?\UNC\`）前缀，必须先去掉再算哈希，
/// 否则算出的 scope 与旧版/Python 创建的任务名不同，导致查不到也删不掉旧任务。
fn normalize_casefold(text: &str) -> String {
    let mut text = text.replace('/', "\\");
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        text = format!(r"\\{rest}");
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        text = rest.to_string();
    }
    text.to_lowercase()
}

fn resolved_casefold(root: &Path) -> String {
    let resolved = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    normalize_casefold(&resolved.to_string_lossy())
}

/// 旧版 Rust 构建没有去掉 `\\?\` 前缀，按那种形式创建的任务也要能被识别和清理。
fn legacy_casefold(root: &Path) -> String {
    let resolved = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    resolved.to_string_lossy().replace('/', "\\").to_lowercase()
}

fn scope_of(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    hex::encode(digest)[..8].to_string()
}

pub fn scope(root: &Path) -> String {
    scope_of(&resolved_casefold(root))
}

fn legacy_scope(root: &Path) -> String {
    scope_of(&legacy_casefold(root))
}

pub fn as_time(value: &str) -> Result<NaiveTime, String> {
    let text = value.trim().replace('：', ":");
    for pattern in ["%H:%M:%S", "%H:%M"] {
        if let Ok(t) = NaiveTime::parse_from_str(&text, pattern) {
            return Ok(t);
        }
    }
    Err(format!("无效的签到时刻：{value:?}"))
}

pub fn clock(moment: NaiveTime) -> String {
    moment.format("%H:%M").to_string()
}

/// 每个项目、每个计划时刻一个任务，例如 FzuAutoCheckin-ab12cd34-2135。
pub fn task_name(root: &Path, moment: &str) -> Result<String, String> {
    task_name_for(root, DEFAULT_PROFILE_ID, moment)
}

/// 每个项目、每个配置、每个计划时刻各一个任务。默认配置沿用旧命名，新增配置在
/// 时间前多一段配置 id，避免不同配置在同一时刻互相覆盖。
pub fn task_name_for(root: &Path, profile_id: &str, moment: &str) -> Result<String, String> {
    let time = as_time(moment)?;
    let digest = scope(root);
    if profile_id == DEFAULT_PROFILE_ID {
        Ok(format!("{TASK_PREFIX}-{digest}-{}", time.format("%H%M")))
    } else {
        Ok(format!("{TASK_PREFIX}-{digest}-{profile_id}-{}", time.format("%H%M")))
    }
}

/// 兼容 Python 桌面端的动作字符串（冻结版调 EXE，源码运行调 desktop_app.py）。
pub fn launch_command_python(root: &Path, frozen: bool, executable: &str, force: bool) -> String {
    let suffix = if force {
        " --checkin-once --force"
    } else {
        " --checkin-once"
    };
    if frozen {
        return format!("\"{executable}\"{suffix}");
    }
    let script = root.join("desktop").join("desktop_app.py");
    format!("\"{executable}\" \"{}\"{suffix}", script.display())
}

/// Rust 重构版的动作字符串：当前二进制直接处理 `--checkin-once`。
/// 必须带 `--profile <id>`，这样每个配置的计划任务只读取自己的配置与状态。
pub fn launch_command_native(executable: &str, profile_id: &str, force: bool) -> String {
    let suffix = if force {
        " --checkin-once --force"
    } else {
        " --checkin-once"
    };
    format!("\"{executable}\" --profile {profile_id}{suffix}")
}

fn decode_output(bytes: &[u8]) -> String {
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_string(),
        Err(_) => {
            let (decoded, _, _) = encoding_rs::GBK.decode(bytes);
            decoded.to_string()
        }
    }
}

fn run(args: &[String]) -> (i32, String, String) {
    match Command::new(&args[0]).args(&args[1..]).output() {
        Ok(output) => (
            output.status.code().unwrap_or(1),
            decode_output(&output.stdout),
            decode_output(&output.stderr),
        ),
        Err(e) => (
            1,
            String::new(),
            if e.kind() == std::io::ErrorKind::NotFound {
                "计划任务命令不可用".into()
            } else {
                e.to_string()
            },
        ),
    }
}

/// 列出本目录安装过的任务名；schtasks 的 CSV 首列就是任务名，与系统语言无关。
/// 同时匹配旧版 Rust 构建误算出的带 `\\?\` 前缀 scope，确保历史残留能被清理。
fn installed_names(root: &Path) -> Vec<String> {
    query_installed_names(root, DEFAULT_PROFILE_ID).unwrap_or_default()
}

fn query_installed_names(root: &Path, profile_id: &str) -> Result<Vec<String>, String> {
    let suffix = if profile_id == DEFAULT_PROFILE_ID {
        String::new()
    } else {
        format!("{profile_id}-")
    };
    let prefixes = {
        let current = format!("{TASK_PREFIX}-{}-{suffix}", scope(root));
        let legacy = format!("{TASK_PREFIX}-{}-{suffix}", legacy_scope(root));
        if legacy == current {
            vec![current]
        } else {
            vec![current, legacy]
        }
    };
    let args = vec![
        "schtasks".to_string(),
        "/Query".to_string(),
        "/FO".to_string(),
        "CSV".to_string(),
        "/NH".to_string(),
    ];
    let (code, stdout, stderr) = run(&args);
    if code != 0 {
        let detail = if !stderr.trim().is_empty() {
            stderr.trim().to_string()
        } else {
            stdout.trim().to_string()
        };
        return Err(if detail.is_empty() {
            "查询系统计划任务失败".into()
        } else {
            format!("查询系统计划任务失败：{detail}")
        });
    }
    let mut names = Vec::new();
    for line in stdout.lines() {
        let first = line
            .split(',')
            .next()
            .unwrap_or("")
            .trim()
            .trim_matches('"')
            .trim_start_matches('\\');
        let matches_profile = prefixes.iter().any(|prefix| {
            first
                .strip_prefix(prefix.as_str())
                .map(|rest| rest.len() == 4 && rest.chars().all(|c| c.is_ascii_digit()))
                .unwrap_or(false)
        });
        if matches_profile && !names.iter().any(|n| n == first) {
            names.push(first.to_string());
        }
    }
    Ok(names)
}

pub fn has_legacy_window_task(root: &Path) -> bool {
    if !cfg!(windows) {
        return false;
    }
    installed_names(root)
        .iter()
        .any(|name| name.ends_with("-window"))
}

#[allow(dead_code)]
fn _keep_regex() {
    let _ = Regex::new(r"^.*$").unwrap();
}

/// 按每个计划时刻创建每日强制签到任务；先清理本目录的旧任务。
pub fn install_times(
    root: &Path,
    profile_id: &str,
    moments: &[String],
) -> Result<BTreeMap<String, String>, String> {
    let exe = std::env::current_exe()
        .ok()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| "fzu-checkin".into());
    let launch_exe = background_launcher(&exe);
    let launch = launch_command_native(&launch_exe, profile_id, true);
    install_times_with_launch(root, profile_id, moments, &launch)
}

/// 计划任务 / 开机自启使用的无窗口启动器：优先同目录下的 GUI 子系统程序
/// `fzu-checkin-background.exe`（不会弹出控制台窗口）；找不到时才退回直接调用原程序。
pub fn background_launcher(executable: &str) -> String {
    let path = Path::new(executable);
    if let Some(dir) = path.parent() {
        let candidate = dir.join("fzu-checkin-background.exe");
        if candidate.is_file() {
            return candidate.to_string_lossy().to_string();
        }
    }
    executable.to_string()
}

pub fn install_times_with_launch(
    root: &Path,
    profile_id: &str,
    moments: &[String],
    launch: &str,
) -> Result<BTreeMap<String, String>, String> {
    if !cfg!(windows) {
        return Err("仅支持 Windows 计划任务".into());
    }
    let mut clocks: Vec<String> = Vec::new();
    for moment in moments {
        let text = clock(as_time(moment)?);
        if !clocks.contains(&text) {
            clocks.push(text);
        }
    }
    clocks.sort();
    if clocks.is_empty() {
        return Err("没有可安装的计划时刻".into());
    }
    if let Err(e) = remove(root, profile_id) {
        return Err(e);
    }
    for clock_text in &clocks {
        let args = vec![
            "schtasks".to_string(),
            "/Create".to_string(),
            "/TN".to_string(),
            task_name_for(root, profile_id, clock_text)?,
            "/TR".to_string(),
            launch.to_string(),
            "/SC".to_string(),
            "DAILY".to_string(),
            "/ST".to_string(),
            clock_text.clone(),
            "/F".to_string(),
        ];
        let (code, stdout, stderr) = run(&args);
        if code != 0 {
            let detail = if !stderr.trim().is_empty() {
                stderr.trim().to_string()
            } else {
                stdout.trim().to_string()
            };
            return Err(format!(
                "{clock_text}：{}",
                if detail.is_empty() {
                    "创建计划任务失败"
                } else {
                    &detail
                }
            ));
        }
    }
    let mut result = BTreeMap::new();
    result.insert("times".into(), clocks.join("、"));
    result.insert("count".into(), clocks.len().to_string());
    Ok(result)
}

/// 删除本目录安装过的全部计划任务，并确认系统里确实已不存在；失败时返回可读原因。
pub fn remove(root: &Path, profile_id: &str) -> Result<Vec<String>, String> {
    if !cfg!(windows) {
        return Ok(Vec::new());
    }
    let names = query_installed_names(root, profile_id)?;
    if names.is_empty() {
        return Ok(Vec::new());
    }
    let mut failures = Vec::new();
    for name in &names {
        let args = vec![
            "schtasks".to_string(),
            "/Delete".to_string(),
            "/TN".to_string(),
            name.clone(),
            "/F".to_string(),
        ];
        let (code, stdout, stderr) = run(&args);
        if code != 0 {
            let detail = if !stderr.trim().is_empty() {
                stderr.trim().to_string()
            } else {
                stdout.trim().to_string()
            };
            if !detail.is_empty() {
                failures.push(format!("{name}（{detail}）"));
            }
        }
    }
    let remaining = query_installed_names(root, profile_id)?;
    if !remaining.is_empty() {
        let mut message = format!(
            "以下系统计划任务仍未能移除：{}。请以管理员身份运行本程序，或在“任务计划程序”中手动删除后重试。",
            remaining.join("、")
        );
        if !failures.is_empty() {
            message.push_str(&format!("\n系统返回：{}", failures.join("；")));
        }
        return Err(message);
    }
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_times() {
        assert_eq!(clock(as_time("21:35").unwrap()), "21:35");
        assert_eq!(clock(as_time("21：35：10").unwrap()), "21:35");
        assert!(as_time("25:00").is_err());
    }

    #[test]
    fn scope_matches_python_realpath_lower() {
        // Python: sha256(os.path.realpath(r"C:\project\fzu-checkin").lower().encode())[:8] == a955c32a
        assert_eq!(scope(Path::new(r"C:\project\fzu-checkin")), "a955c32a");
        assert_eq!(
            normalize_casefold(r"\\?\C:\project\fzu-checkin"),
            r"c:\project\fzu-checkin"
        );
        assert_eq!(normalize_casefold(r"\\?\UNC\srv\share\Demo"), r"\\srv\share\demo");
    }

    #[test]
    fn task_name_shape() {
        let root = Path::new("C:\\project");
        let name = task_name(root, "21:35").unwrap();
        assert!(name.starts_with("FzuAutoCheckin-"));
        assert!(name.ends_with("-2135"));
        assert_eq!(name.len(), "FzuAutoCheckin-".len() + 8 + 1 + 4);
    }

    #[test]
    fn prefers_windowless_background_launcher_when_present() {
        let dir = tempfile::tempdir().unwrap();
        let cli = dir.path().join("fzu-checkin.exe");
        std::fs::write(&cli, b"").unwrap();
        let cli_text = cli.to_string_lossy().to_string();
        // 没有无窗口启动器时退回 CLI 本体，保持旧行为。
        assert_eq!(background_launcher(&cli_text), cli_text);
        let background = dir.path().join("fzu-checkin-background.exe");
        std::fs::write(&background, b"").unwrap();
        assert_eq!(
            background_launcher(&cli_text),
            background.to_string_lossy().to_string()
        );
        let launch = launch_command_native(&background_launcher(&cli_text), "default", true);
        assert!(launch.ends_with(
            "fzu-checkin-background.exe\" --profile default --checkin-once --force"
        ));
    }

    #[test]
    fn profile_tasks_have_their_own_names() {
        let root = Path::new(r"C:\project\fzu-checkin");
        let default_name = task_name_for(root, "default", "21:35").unwrap();
        let extra_name = task_name_for(root, "p2", "21:35").unwrap();
        assert_eq!(default_name, "FzuAutoCheckin-a955c32a-2135");
        assert_eq!(extra_name, "FzuAutoCheckin-a955c32a-p2-2135");
        assert_ne!(default_name, extra_name);
    }
}
