//! 构建后把原版 `app.ico` 写入可执行文件的资源段（相当于 windres/rc 的等效替代）。
//!
//! 用法：`embed-icon <app.ico> <exe> [exe...]`
//! 仅调用 Windows 自带的 `BeginUpdateResourceW/UpdateResourceW/EndUpdateResourceW`，
//! 不依赖 MinGW/windres，也不改变 exe 的其它内容。

#[cfg(windows)]
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
fn embed(exe: &str, ico: &[u8]) -> Result<(), String> {
    use std::ffi::c_void;
    use windows_sys::Win32::System::LibraryLoader::{
        BeginUpdateResourceW, EndUpdateResourceW, UpdateResourceW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{RT_GROUP_ICON, RT_ICON};

    if ico.len() < 6 {
        return Err("图标文件过短".into());
    }
    let reserved = u16::from_le_bytes([ico[0], ico[1]]);
    let kind = u16::from_le_bytes([ico[2], ico[3]]);
    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    if reserved != 0 || kind != 1 || count == 0 {
        return Err("不是有效的 ICO 文件".into());
    }
    let mut entries = Vec::with_capacity(count);
    for i in 0..count {
        let off = 6 + i * 16;
        if off + 16 > ico.len() {
            return Err("ICO 目录不完整".into());
        }
        let size = u32::from_le_bytes([ico[off + 8], ico[off + 9], ico[off + 10], ico[off + 11]])
            as usize;
        let image = u32::from_le_bytes([
            ico[off + 12],
            ico[off + 13],
            ico[off + 14],
            ico[off + 15],
        ]) as usize;
        if image + size > ico.len() {
            return Err("ICO 图像数据越界".into());
        }
        entries.push((off, image, size));
    }

    let path = wide(exe);
    let handle = unsafe { BeginUpdateResourceW(path.as_ptr(), 1) };
    if handle.is_null() {
        return Err(format!("无法打开资源句柄：{}", std::io::Error::last_os_error()));
    }
    let mut failed: Option<String> = None;
    for (i, &(_, image, size)) in entries.iter().enumerate() {
        let id = (i + 1) as usize as *const u16;
        let ok = unsafe {
            UpdateResourceW(
                handle,
                RT_ICON,
                id,
                1033,
                ico[image..].as_ptr() as *const c_void,
                size as u32,
            )
        };
        if ok == 0 {
            failed = Some(format!(
                "写入图标帧 {} 失败：{}",
                i + 1,
                std::io::Error::last_os_error()
            ));
            break;
        }
    }
    if failed.is_none() {
        // GRPICONDIR：保留/类型/数量，再加每帧的 GRPICONDIRENTRY（最后一字段是图标资源 ID）。
        let mut group = Vec::with_capacity(6 + count * 14);
        group.extend_from_slice(&0u16.to_le_bytes());
        group.extend_from_slice(&1u16.to_le_bytes());
        group.extend_from_slice(&(count as u16).to_le_bytes());
        for (i, &(off, _, _)) in entries.iter().enumerate() {
            group.extend_from_slice(&ico[off..off + 12]);
            group.extend_from_slice(&((i + 1) as u16).to_le_bytes());
        }
        let ok = unsafe {
            UpdateResourceW(
                handle,
                RT_GROUP_ICON,
                1 as *const u16,
                1033,
                group.as_ptr() as *const c_void,
                group.len() as u32,
            )
        };
        if ok == 0 {
            failed = Some(format!(
                "写入图标组失败：{}",
                std::io::Error::last_os_error()
            ));
        }
    }
    if let Some(err) = failed {
        unsafe {
            EndUpdateResourceW(handle, 1);
        }
        return Err(err);
    }
    let ok = unsafe { EndUpdateResourceW(handle, 0) };
    if ok == 0 {
        return Err(format!("保存资源失败：{}", std::io::Error::last_os_error()));
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 2 {
        eprintln!("用法: embed-icon <app.ico> <exe> [exe...]");
        std::process::exit(2);
    }
    #[cfg(windows)]
    {
        let ico = match std::fs::read(&args[0]) {
            Ok(data) => data,
            Err(e) => {
                eprintln!("读取图标失败 {}：{e}", args[0]);
                std::process::exit(1);
            }
        };
        let mut failed = false;
        for exe in &args[1..] {
            match embed(exe, &ico) {
                Ok(()) => println!("已写入图标：{exe}"),
                Err(e) => {
                    eprintln!("写入失败 {exe}：{e}");
                    failed = true;
                }
            }
        }
        if failed {
            std::process::exit(1);
        }
    }
    #[cfg(not(windows))]
    {
        let _ = args;
        eprintln!("仅支持 Windows");
        std::process::exit(1);
    }
}
