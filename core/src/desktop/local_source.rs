//! 本地覆盖层 A（`local-src/`）与嵌套上游项目 B（`fzu-auto-checkin-main/`）路径约定。
//!
//! 运行签到时执行 `local-src/main.py`，并把 `local-src/` 放在 `sys.path` 最前面：
//! 本地覆盖层里的 `src.*` 模块优先加载，本地没有的模块（`checkin.py`、`schedule.py`）
//! 回退到嵌套上游项目的 `src/`。上游目录只读，不再把本地文件复制进去。

use std::fmt;
use std::path::{Path, PathBuf};

pub const ENGINE_DIR_NAME: &str = "fzu-auto-checkin-main";
pub const LOCAL_SOURCE_DIR_NAME: &str = "local-src";
pub const LOCAL_SOURCE_FILES: &[&str] = &[
    "main.py",
    "src/__init__.py",
    "src/config.py",
    "src/fmaa.py",
    "src/login.py",
    "src/notify.py",
    "src/vacation.py",
];

#[derive(Debug, Clone)]
pub enum LocalSourceError {
    Missing(String),
    Io(String),
}

impl fmt::Display for LocalSourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LocalSourceError::Missing(m) | LocalSourceError::Io(m) => write!(f, "{m}"),
        }
    }
}
impl std::error::Error for LocalSourceError {}

pub fn engine_root(project_root: &Path) -> PathBuf {
    project_root.join(ENGINE_DIR_NAME)
}

pub fn local_source_root(project_root: &Path) -> PathBuf {
    project_root.join(LOCAL_SOURCE_DIR_NAME)
}

pub fn ensure_engine_dir(project_root: &Path) -> Option<PathBuf> {
    let engine = engine_root(project_root);
    if engine.join("src").is_dir() {
        Some(engine)
    } else {
        None
    }
}

fn relative_path(relative: &str) -> PathBuf {
    relative.split('/').collect::<PathBuf>()
}

/// 检查本地覆盖层文件是否齐全；只读校验，不向嵌套上游项目写入任何文件。
pub fn verify_local_overrides(
    project_root: &Path,
    _engine_dir: Option<&Path>,
) -> Result<(), LocalSourceError> {
    let source_root = local_source_root(project_root);
    if !source_root.is_dir() {
        return Ok(());
    }
    for relative in LOCAL_SOURCE_FILES {
        let source = source_root.join(relative_path(relative));
        if !source.is_file() {
            return Err(LocalSourceError::Missing(format!(
                "本地覆盖文件缺失：{LOCAL_SOURCE_DIR_NAME}/{relative}"
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn verify_checks_local_files_without_touching_upstream() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("local-src/src")).unwrap();
        fs::write(root.join("local-src/main.py"), "print('local')").unwrap();
        for rel in &LOCAL_SOURCE_FILES[1..] {
            fs::write(
                root.join("local-src").join(relative_path(rel)),
                format!("# {rel}"),
            )
            .unwrap();
        }
        fs::create_dir_all(root.join("fzu-auto-checkin-main/src")).unwrap();
        let upstream_main = root.join("fzu-auto-checkin-main/main.py");
        fs::write(&upstream_main, "print('upstream')").unwrap();
        verify_local_overrides(root, None).unwrap();
        // 上游文件保持原样，不生成任何覆盖文件
        assert_eq!(fs::read_to_string(&upstream_main).unwrap(), "print('upstream')");
        assert!(!root.join("fzu-auto-checkin-main/src/config.py").exists());
        assert!(!root.join("fzu-auto-checkin-main/src/__init__.py").exists());

        fs::remove_file(root.join("local-src/src/login.py")).unwrap();
        let err = verify_local_overrides(root, None).unwrap_err();
        assert!(err.to_string().contains("local-src/src/login.py"));
    }
}
