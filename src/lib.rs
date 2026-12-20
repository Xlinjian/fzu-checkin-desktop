//! 福大晚点名 Rust 重构版。
//!
//! 模块划分：
//! - `config` / `checkin` / `schedule` / `vacation` / `login` / `notify` / `fmaa`
//!   —— 对应 `fzu-auto-checkin-main/src/` 的上游引擎
//! - `engine` —— 对应 `fzu-auto-checkin-main/main.py` 的主流程
//! - `desktop::*` —— 对应 `desktop/` 下与界面无关的桌面核心逻辑
//! - `value` —— YAML/JSON 兼容访问辅助

pub mod checkin;
pub mod cli;
pub mod config;
pub mod desktop;
pub mod engine;
#[cfg(windows)]
pub mod gui;
pub mod fmaa;
pub mod login;
pub mod notify;
pub mod schedule;
pub mod value;
pub mod vacation;
