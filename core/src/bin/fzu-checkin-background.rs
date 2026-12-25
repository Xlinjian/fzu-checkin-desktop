//! 无控制台窗口的后台启动器（供 Windows 计划任务与开机自启使用）。
//!
//! `fzu-checkin.exe` 是控制台程序，直接由任务计划程序或开机自启在交互会话中启动时，
//! Windows 会为它创建一个可见的控制台窗口（签到时会弹出黑窗口）。
//! 本程序是 GUI 子系统程序（没有控制台），以 `CREATE_NO_WINDOW` 启动同目录的
//! `fzu-checkin.exe` 并原样转发参数、等待其退出、转发退出码。签到日志仍由
//! `fzu-checkin.exe` 写入 `logs/scheduled-YYYYMMDD.log`，不依赖控制台输出。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn log_failure(dir: &Path, message: &str) {
    let logs = dir.join("logs");
    if std::fs::create_dir_all(&logs).is_ok() {
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(logs.join("background-launcher.log"))
        {
            let _ = writeln!(file, "{} {message}", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"));
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dir = std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(|parent| parent.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    let target = dir.join("fzu-checkin.exe");
    let mut command = Command::new(&target);
    command
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW：不分配控制台，子进程也不会显示任何窗口。
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    match command.spawn() {
        Ok(mut child) => match child.wait() {
            Ok(status) => std::process::exit(status.code().unwrap_or(1)),
            Err(e) => {
                log_failure(&dir, &format!("等待 fzu-checkin.exe 失败：{e}"));
                std::process::exit(1);
            }
        },
        Err(e) => {
            log_failure(&dir, &format!("启动 {} 失败：{e}", target.display()));
            std::process::exit(1);
        }
    }
}
