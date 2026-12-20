//! `fzu-checkin` 命令行入口。
//!
//! 默认运行签到引擎（对应 main.py），其余子命令见 `cli` 模块。

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(fzu_checkin::cli::run_args(&args));
}
