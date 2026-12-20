//! Windows 开机自启（当前用户 Run 注册表项），对应 `desktop/autostart.py`。

pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub const VALUE_NAME: &str = "FzuAutoCheckin";

/// 返回写入注册表的启动命令（静默启动，只显示托盘图标）。
pub fn startup_command() -> String {
    let exe = std::env::current_exe()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|_| "fzu-checkin".into());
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
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;
    let key = RegKey::predef(HKEY_CURRENT_USER)
        .create_subkey(RUN_KEY)
        .map_err(|e| e.to_string())?;
    if enabled {
        key.0
            .set_value(VALUE_NAME, &startup_command())
            .map_err(|e| e.to_string())?;
    } else if let Err(e) = key.0.delete_value(VALUE_NAME) {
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
