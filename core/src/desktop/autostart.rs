//! Windows 开机自启（当前用户 Run 注册表项），对应 `desktop/autostart.py`。

pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub const VALUE_NAME: &str = "FzuAutoCheckin";

/// 返回写入注册表的启动命令（静默启动，只显示托盘图标）。
pub fn startup_command() -> String {
    let exe = std::env::current_exe()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|_| "fzu-checkin".into());
    // 通过同目录的无窗口后台启动器运行 `--silent`，登录自启时不会弹出控制台窗口。
    let exe = super::task_scheduler::background_launcher(&exe);
    format!("\"{exe}\" --silent")
}

#[cfg(windows)]
pub fn is_enabled() -> bool {
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};
    use winreg::RegKey;
    let Ok(key) = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(RUN_KEY, KEY_READ)
    else {
        return false;
    };
    match key.get_value::<String, _>(VALUE_NAME) {
        Ok(value) => !value.trim().is_empty(),
        Err(_) => false,
    }
}

#[cfg(not(windows))]
pub fn is_enabled() -> bool {
    false
}

#[cfg(windows)]
pub fn set_enabled(enabled: bool) -> Result<(), String> {
    use winreg::enums::{HKEY_CURRENT_USER, KEY_CREATE_SUB_KEY, KEY_SET_VALUE};
    use winreg::RegKey;
    let run = RegKey::predef(HKEY_CURRENT_USER);
    // 只申请写入值所需的最小权限：部分机器上 Run 键的 ACL 不允许 KEY_ALL_ACCESS，
    // 直接 create_subkey（内部用 KEY_ALL_ACCESS）会报「拒绝访问」。
    let key = match run.open_subkey_with_flags(RUN_KEY, KEY_SET_VALUE) {
        Ok(key) => key,
        Err(_) => run
            .create_subkey_with_flags(RUN_KEY, KEY_SET_VALUE | KEY_CREATE_SUB_KEY)
            .map(|(key, _)| key)
            .map_err(|e| e.to_string())?,
    };
    if enabled {
        key.set_value(VALUE_NAME, &startup_command())
            .map_err(|e| e.to_string())?;
    } else if let Err(e) = key.delete_value(VALUE_NAME) {
        if e.kind() != std::io::ErrorKind::NotFound {
            return Err(e.to_string());
        }
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn set_enabled(enabled: bool) -> Result<(), String> {
    if enabled {
        Err("当前系统不支持写入 Windows 开机自启项".into())
    } else {
        Ok(())
    }
}

/// 仅在目标状态与当前状态不同时写注册表，返回是否发生修改。
pub fn apply(enabled: bool) -> Result<bool, String> {
    if enabled == is_enabled() {
        return Ok(false);
    }
    set_enabled(enabled)?;
    Ok(true)
}
