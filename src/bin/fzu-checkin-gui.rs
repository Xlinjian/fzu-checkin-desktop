#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
//! 桌面程序入口（构建后复制为 `福大晚点名.exe`，与 `启动桌面程序.cmd` / 原版位置一致）。
//!
//! - 无参数、`--show`、`--gui`：打开桌面界面（等同原 Tkinter 桌面端）。
//! - `--checkin-once [--force]`、`--silent`、`--engine-main <config>` 等：交给共用命令行分派，
//!   因此系统计划任务里已有的 `福大晚点名.exe --checkin-once --force` 可以直接延续使用。
//! - `--engine-main <config>`：GUI 启动签到任务时以子进程方式调用内置 Rust 引擎。

fn main() {
    #[cfg(windows)]
    {
        let args: Vec<String> = std::env::args().collect();
        let rest: Vec<String> = args.iter().skip(1).cloned().collect();
        let gui_only =
            rest.is_empty() || rest.iter().all(|a| a == "--show" || a == "--gui");
        if gui_only {
            std::process::exit(fzu_checkin::gui::run_cli());
        }
        std::process::exit(fzu_checkin::cli::run_args(&rest));
    }
    #[cfg(not(windows))]
    {
        let args: Vec<String> = std::env::args().skip(1).collect();
        std::process::exit(fzu_checkin::cli::run_args(&args));
    }
}
