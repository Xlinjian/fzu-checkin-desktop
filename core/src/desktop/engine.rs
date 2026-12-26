//! 嵌套上游签到项目（`fzu-auto-checkin-main/`）的 Python 执行入口。
//!
//! 签到不再把上游逻辑内置进可执行文件：程序目录内保留上游项目的根目录文件夹，
//! 签到时使用本机已安装的 Python 3 执行本地覆盖层入口 `local-src/main.py`，
//! 并把 `local-src/` 排在 `sys.path` 最前面、`fzu-auto-checkin-main/` 作为回退；
//! 上游目录保持只读、不写入任何文件。找不到 Python 或缺少依赖时返回带安装
//! 方式的提示。

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::local_source::{ENGINE_DIR_NAME, LOCAL_SOURCE_DIR_NAME};

// 用 -c 启动器显式设置 sys.path：本地覆盖层目录在前，嵌套上游项目目录在后。
// 兼容 isolated 模式（例如设置了 `_pth` 的 Python 发行版）也不依赖 PYTHONPATH。
const FROZEN_RUNNER: &str = "import os, runpy, sys; p = os.path.abspath(sys.argv[1]); root = os.path.abspath(sys.argv[2]); sys.path.insert(0, root); sys.path.insert(0, os.path.dirname(p)); sys.argv = [p]; runpy.run_path(p, run_name='__main__')";
const DEP_CHECK: &str = "import sys\nif sys.version_info < (3, 9):\n    print('FZU_PY_OLD:' + sys.version.split()[0])\n    raise SystemExit(3)\nimport requests, yaml, Crypto";
const PIP_PACKAGES: &str = "requests pyyaml pycryptodome";

/// 实际执行的入口脚本：优先本地覆盖层 `local-src/main.py`，没有时才回退上游入口。
pub fn engine_main_script(project_root: &Path) -> PathBuf {
    let local = project_root.join(LOCAL_SOURCE_DIR_NAME).join("main.py");
    if local.is_file() {
        local
    } else {
        project_root.join(ENGINE_DIR_NAME).join("main.py")
    }
}

pub fn engine_available(project_root: &Path) -> bool {
    engine_main_script(project_root).is_file()
}

enum PyState {
    Ok,
    OldVersion(String),
    MissingDeps(String),
    Unusable(String),
}

fn no_window(command: &mut Command) {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
}

fn check_python(path: &Path) -> PyState {
    let mut command = Command::new(path);
    command.arg("-c").arg(DEP_CHECK);
    no_window(&mut command);
    let output = match command.output() {
        Ok(output) => output,
        Err(e) => return PyState::Unusable(e.to_string()),
    };
    if output.status.success() {
        return PyState::Ok;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    if let Some(version) = stdout.trim().strip_prefix("FZU_PY_OLD:") {
        return PyState::OldVersion(version.to_string());
    }
    let detail = stderr
        .lines()
        .chain(stdout.lines())
        .map(str::trim)
        .find(|line| {
            !line.is_empty()
                && (line.contains("ModuleNotFoundError")
                    || line.contains("ImportError")
                    || line.contains("No module named"))
        })
        .or_else(|| stderr.lines().map(str::trim).find(|line| !line.is_empty()))
        .unwrap_or("Python 依赖导入失败")
        .to_string();
    if detail.contains("ModuleNotFoundError")
        || detail.contains("ImportError")
        || detail.contains("No module named")
    {
        PyState::MissingDeps(detail)
    } else {
        PyState::Unusable(detail)
    }
}

fn py_launcher_python() -> Option<PathBuf> {
    let mut command = Command::new("py");
    command.args(["-3", "-c", "import sys; print(sys.executable)"]);
    no_window(&mut command);
    let output = command.output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    let path = PathBuf::from(line);
    path.is_file().then_some(path)
}

fn candidate_pythons(project_root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut push = |path: PathBuf| {
        if path.is_file() && !out.contains(&path) {
            out.push(path);
        }
    };
    // 兼容早期随包附带的便携 runtime（当前默认不随项目分发）。
    push(project_root.join("runtime").join("python.exe"));
    #[cfg(windows)]
    {
        if let Some(path) = py_launcher_python() {
            push(path);
        }
        if let Ok(paths) = std::env::var("PATH") {
            for dir in std::env::split_paths(&paths) {
                push(dir.join("python.exe"));
                push(dir.join("python3.exe"));
            }
        }
    }
    #[cfg(not(windows))]
    {
        if let Ok(paths) = std::env::var("PATH") {
            for dir in std::env::split_paths(&paths) {
                push(dir.join("python3"));
                push(dir.join("python"));
            }
        }
    }
    out
}

fn missing_deps_message(
    path: Option<&Path>,
    detail: Option<&str>,
    old_version: Option<&str>,
) -> String {
    let mut message = String::new();
    if let Some(version) = old_version {
        message.push_str(&format!(
            "检测到的 Python 版本过低（{version}），本项目需要 Python 3.9 或更高版本。\n\n"
        ));
    } else {
        message.push_str("检测到本机 Python 运行环境不满足签到依赖。\n\n");
    }
    if let Some(path) = path {
        message.push_str(&format!("Python 路径：{}\n", path.display()));
    }
    if let Some(detail) = detail {
        message.push_str(&format!("检测结果：{detail}\n"));
    }
    message.push_str(&format!(
        "\n缺少的依赖包：{PIP_PACKAGES}\n\n\
安装方式（复制到命令提示符执行）：\n"
    ));
    if let Some(path) = path {
        message.push_str(&format!(
            "  \"{}\" -m pip install {PIP_PACKAGES}\n",
            path.display()
        ));
    } else {
        message.push_str(&format!("  python -m pip install {PIP_PACKAGES}\n"));
    }
    message.push_str(
        "若 pip 不可用，可先执行 \"python -m ensurepip --upgrade\" 或重新安装 Python 时勾选 pip。\n\
若该 Python 不是你要使用的环境，可设置环境变量 FZU_PYTHON 指向已装好依赖的 python.exe，\n\
例如：set FZU_PYTHON=D:\\Python312\\python.exe\n\
下载 Python 3.10+：https://www.python.org/downloads/ （安装时勾选 “Add python.exe to PATH”）",
    );
    message
}

fn no_python_message() -> String {
    format!(
        "未找到可用的 Python 3 运行环境，无法执行本地覆盖层签到入口 local-src/main.py。\n\n\
请按以下任一方式安装 Python 3.10+ 与依赖：\n\
1. 下载并安装 Python：https://www.python.org/downloads/ （安装时勾选 “Add python.exe to PATH”）\n\
   然后打开命令提示符执行：\n\
     python -m pip install {PIP_PACKAGES}\n\
2. 若已安装 Python 但未加入 PATH，可设置环境变量指向解释器：\n\
     set FZU_PYTHON=C:\\Path\\To\\python.exe\n\
3. 也可以用 winget 安装：\n\
     winget install Python.Python.3.12\n\
   安装完成后重新打开程序，并执行 python -m pip install {PIP_PACKAGES}"
    )
}

/// 找到可用的 Python：优先 FZU_PYTHON，其次 py 启动器与 PATH 中每个解释器；
/// 对每个候选都实际检测是否具备 requests / PyYAML / pycryptodome 依赖。
pub fn resolve_python(project_root: &Path) -> Result<PathBuf, String> {
    if let Ok(custom) = std::env::var("FZU_PYTHON") {
        let custom = custom.trim().trim_matches('"');
        if !custom.is_empty() {
            let path = PathBuf::from(custom);
            if !path.is_file() {
                return Err(format!(
                    "环境变量 FZU_PYTHON 指向的解释器不存在：{}\n\n\
请修正 FZU_PYTHON，或删除该环境变量后使用系统 Python。\n\
如需安装 Python 与依赖：https://www.python.org/downloads/ ，然后执行：\n\
  python -m pip install {PIP_PACKAGES}",
                    path.display()
                ));
            }
            return match check_python(&path) {
                PyState::Ok => Ok(path),
                PyState::OldVersion(version) => Err(missing_deps_message(
                    Some(&path),
                    None,
                    Some(&version),
                )),
                PyState::MissingDeps(detail) | PyState::Unusable(detail) => {
                    Err(missing_deps_message(Some(&path), Some(&detail), None))
                }
            };
        }
    }

    let candidates = candidate_pythons(project_root);
    let mut deps_issue: Option<(PathBuf, String)> = None;
    let mut old_issue: Option<(PathBuf, String)> = None;
    let mut unusable_issue: Option<(PathBuf, String)> = None;
    for path in candidates {
        match check_python(&path) {
            PyState::Ok => return Ok(path),
            PyState::OldVersion(version) => {
                if old_issue.is_none() {
                    old_issue = Some((path, version));
                }
            }
            PyState::MissingDeps(detail) => {
                if deps_issue.is_none() {
                    deps_issue = Some((path, detail));
                }
            }
            PyState::Unusable(detail) => {
                if unusable_issue.is_none() {
                    unusable_issue = Some((path, detail));
                }
            }
        }
    }

    if let Some((path, detail)) = deps_issue {
        return Err(missing_deps_message(Some(&path), Some(&detail), None));
    }
    if let Some((path, version)) = old_issue {
        return Err(missing_deps_message(Some(&path), None, Some(&version)));
    }
    if let Some((path, detail)) = unusable_issue {
        return Err(missing_deps_message(Some(&path), Some(&detail), None));
    }
    Err(no_python_message())
}

/// 检查运行环境；正常返回 `None`，否则返回带安装方式的错误提示。
pub fn environment_problem(project_root: &Path) -> Option<String> {
    resolve_python(project_root).err()
}

/// 构造执行本地覆盖层入口 `local-src/main.py` 的命令（尚未附加调用方的环境变量）。
/// 上游目录只作为只读模块来源加入 `sys.path`，不会被写入。
pub fn engine_command(project_root: &Path, config_path: &Path) -> Result<Command, String> {
    let main_script = engine_main_script(project_root);
    if !main_script.is_file() {
        return Err(format!(
            "缺少签到入口脚本 {}：请先运行 `fzu-checkin --bootstrap-engine` 下载上游项目，或打开桌面端按提示下载。",
            main_script.display()
        ));
    }
    let upstream_root = project_root.join(ENGINE_DIR_NAME);
    if !upstream_root.join("src").is_dir() {
        return Err(format!(
            "缺少嵌套上游项目 {}：请先运行 `fzu-checkin --bootstrap-engine` 下载上游项目，或打开桌面端按提示下载。",
            upstream_root.display()
        ));
    }
    let python = resolve_python(project_root)?;
    let project_abs = if project_root.is_absolute() {
        project_root.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(project_root))
            .unwrap_or_else(|_| project_root.to_path_buf())
    };
    let config_abs = if config_path.is_absolute() {
        config_path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(config_path))
            .unwrap_or_else(|_| config_path.to_path_buf())
    };
    let mut command = Command::new(&python);
    command
        .arg("-u")
        .arg("-c")
        .arg(FROZEN_RUNNER)
        .arg(&main_script)
        .arg(&upstream_root)
        .current_dir(project_root)
        .env("PYTHONUTF8", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("FZU_PROJECT_ROOT", &project_abs)
        .env("FZU_CONFIG_PATH", &config_abs);
    // 避免从父进程继承到上一次运行的触发标记；调用方按需设置。
    command
        .env_remove("FZU_FMAA_PREVIEW")
        .env_remove("FZU_FMAA_DIRECT")
        .env_remove("FZU_DATA_DIR")
        .env_remove("FZU_FMAA_DISABLED")
        .env_remove("CHECKIN_FORCE")
        .env_remove("CHECKIN_AUTO");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    Ok(command)
}

/// 检查 `local-src/` 本地覆盖层是否完整（只读校验，不修改上游项目）。
pub fn verify_local(project_root: &Path) -> Result<(), String> {
    super::local_source::verify_local_overrides(project_root, None).map_err(|e| e.to_string())
}

/// 同步执行签到引擎（本地覆盖层入口 + 嵌套上游模块），返回进程退出码。
pub fn run_engine(project_root: &Path, config_path: &Path) -> i32 {
    run_engine_with(project_root, config_path, None, true)
}

/// 按配置运行引擎：`data_dir` 指定该配置的设备数据目录（避免多配置共用登录设备标识）；
/// `allow_fmaa=false` 时通过环境变量强制禁用 FMAA（配置里的 FMAA 设置保持原样）。
pub fn run_engine_with(
    project_root: &Path,
    config_path: &Path,
    data_dir: Option<&Path>,
    allow_fmaa: bool,
) -> i32 {
    // 桌面端通过环境变量把「立即签到（CHECKIN_FORCE）」与「FMAA 预演」传进来；
    // engine_command 会清掉父进程继承的旧标记，这里先记下本次调用方明确传入的标记。
    let force_requested = std::env::var("CHECKIN_FORCE").map(|v| v.trim() == "1").unwrap_or(false);
    let preview_requested = std::env::var("FZU_FMAA_PREVIEW").map(|v| v.trim() == "1").unwrap_or(false);
    if let Err(error) = verify_local(project_root) {
        println!("本地覆盖层检查失败：{error}");
        return 1;
    }
    let lock_log = |text: &str| {
        use std::io::Write;
        let mut out = std::io::stdout();
        let _ = out.write_all(text.as_bytes());
        let _ = out.flush();
    };
    let Some(_checkin_lock) = super::app::acquire_checkin_lock(project_root, &lock_log) else {
        return 0;
    };
    let mut command = match engine_command(project_root, config_path) {
        Ok(c) => c,
        Err(error) => {
            println!("{error}");
            return 2;
        }
    };
    if let Some(dir) = data_dir {
        command.env("FZU_DATA_DIR", dir);
    }
    if !allow_fmaa {
        command.env("FZU_FMAA_DISABLED", "1");
    }
    if force_requested {
        command.env("CHECKIN_FORCE", "1");
    }
    if preview_requested {
        command.env("FZU_FMAA_PREVIEW", "1");
    }
    match command.status() {
        Ok(status) => status.code().unwrap_or(1),
        Err(error) => {
            println!("启动签到引擎失败：{error}");
            2
        }
    }
}
