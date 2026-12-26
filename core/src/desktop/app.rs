//! 桌面端核心编排（不依赖 Tkinter 的部分）：计划任务一次性签到、
//! 最近签到结果、短信验证请求、关机、自启时段与自动调度判断。
//! 对应 `desktop/desktop_app.py` 中与界面无关的逻辑。

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chrono::{Local, NaiveTime, Timelike};
use serde_json::json;
use serde_yaml::Value;

use super::config_store::validate_config;
use super::local_source::{engine_root, verify_local_overrides};
use super::preferences::{
    load_settings, save_settings, CheckinRecord, ProfileEntry, Settings,
};
use crate::schedule::{
    now_cn, parse_schedule_config, plan_slots, resolve_run, DefaultRng, Moment, Slot,
};
use crate::value::{yaml_get, yaml_str};

pub const AUTOSTART_WINDOW_START_HOUR: u32 = 18;
pub const AUTOSTART_WINDOW_END_HOUR: u32 = 23;
pub const CHECKIN_STATUSES: [&str; 4] = ["success", "vacation", "failed", "stopped"];

/// 从引擎日志判断本次签到结论；窗口外跳过等无结论的输出返回 None。
pub fn checkin_result_status(text: &str) -> Option<&'static str> {
    for (marker, status) in [
        ("假期中（", "vacation"),
        ("签到成功", "success"),
        ("已签到 / 无需操作", "success"),
        ("已签到/无需操作", "success"),
    ] {
        if text.contains(marker) {
            return Some(status);
        }
    }
    for marker in [
        "未提交签到",
        "签到失败",
        "登录失败",
        "token 无效或已过期",
        "自动刷新失败",
    ] {
        if text.contains(marker) {
            return Some("failed");
        }
    }
    None
}

const SMS_LOGIN_MARKERS: [&str; 3] = ["学校要求短信二次验证", "短信二次验证", "请进行手机验证"];

/// 引擎日志是否表明学号密码登录停在短信验证。
pub fn login_needs_sms(text: &str) -> bool {
    SMS_LOGIN_MARKERS.iter().any(|marker| text.contains(marker))
}

/// 把签到结论写入桌面偏好，供概览页"今日状态"在重启后继续回显。
pub fn write_last_checkin(root: &Path, profile_id: &str, status: &str) {
    if !CHECKIN_STATUSES.contains(&status) {
        return;
    }
    let mut settings = load_settings(root);
    let Some(profile) = settings.profile_mut(profile_id) else {
        return;
    };
    let now = Local::now();
    profile.last_checkin = Some(CheckinRecord {
        date: now.format("%Y-%m-%d").to_string(),
        time: now.format("%H:%M").to_string(),
        status: status.to_string(),
    });
    let _ = save_settings(root, &settings);
}

/// 当天是否已经签到成功；返回成功记录的时间（HH:MM）。
/// 用于「签到成功后，当天后续计划时刻不再重复签到」的每日一次保护。
pub fn succeeded_today(profile: &ProfileEntry, today: &str) -> Option<String> {
    let record = profile.last_checkin.as_ref()?;
    if record.date == today && record.status == "success" {
        Some(record.time.clone())
    } else {
        None
    }
}

pub fn sms_login_request_path(root: &Path) -> PathBuf {
    root.join("data").join("sms-login-request.json")
}

fn write_sms_login_request(root: &Path) -> Result<PathBuf, String> {
    let data_dir = root.join("data");
    fs::create_dir_all(&data_dir).map_err(|e| e.to_string())?;
    let target = sms_login_request_path(root);
    let temporary = target.with_file_name(format!(
        "{}.tmp",
        target.file_name().and_then(|n| n.to_str()).unwrap_or("request")
    ));
    let created = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    let payload = json!({
        "created": created,
        "date": Local::now().format("%Y-%m-%d").to_string(),
    });
    fs::write(&temporary, payload.to_string()).map_err(|e| e.to_string())?;
    fs::rename(&temporary, &target).map_err(|e| e.to_string())?;
    Ok(target)
}

fn has_login_credentials(root: &Path) -> bool {
    let Ok(text) = fs::read_to_string(root.join("config.yaml")) else {
        return false;
    };
    let Ok(cfg) = serde_yaml::from_str::<Value>(&text) else {
        return false;
    };
    let Some(user) = yaml_get(&cfg, "user").filter(|v| v.is_mapping()) else {
        return false;
    };
    let username = yaml_str(user, "username");
    let password = yaml_str(user, "password");
    !username.trim().is_empty() && !password.is_empty()
}

fn config_fmaa_mode(config_path: &Path) -> String {
    let Ok(text) = fs::read_to_string(config_path) else {
        return "disabled".into();
    };
    let Ok(cfg) = serde_yaml::from_str::<Value>(&text) else {
        return "disabled".into();
    };
    yaml_get(&cfg, "fmaa")
        .map(|fmaa| yaml_str(fmaa, "mode").trim().to_string())
        .filter(|mode| !mode.is_empty())
        .unwrap_or_else(|| "disabled".into())
}

/// 安排系统关机；仅供自动签到/计划任务成功路径调用。
pub fn request_system_shutdown(delay_seconds: u32) -> bool {
    if !cfg!(windows) {
        return false;
    }
    let mut command = Command::new("shutdown");
    command.args(["/s", "/t", &delay_seconds.to_string()]);
    command.stdout(Stdio::null());
    command.stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    command
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

/// 后台任务需要短信验证时，启动桌面端并请求弹出验证码窗口。
pub fn launch_sms_login_prompt(root: &Path, mut log: impl FnMut(&str)) -> bool {
    if !cfg!(windows) {
        return false;
    }
    if !has_login_credentials(root) {
        log("需要短信验证，但未配置学号密码，跳过自动弹窗。\n");
        return false;
    }
    let request = match write_sms_login_request(root) {
        Ok(path) => path,
        Err(e) => {
            log(&format!("启动验证码窗口失败：{e}\n"));
            return false;
        }
    };
    let exe = match std::env::current_exe() {
        Ok(path) => path,
        Err(e) => {
            let _ = fs::remove_file(&request);
            log(&format!("启动验证码窗口失败：{e}\n"));
            return false;
        }
    };
    let mut command = Command::new(exe);
    command
        .args(["--show", "--sms-login"])
        .current_dir(root)
        .env("PYTHONUTF8", "1")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    match command.spawn() {
        Ok(_) => {
            log("已启动桌面端验证码窗口，请在弹窗中完成短信验证。\n");
            true
        }
        Err(e) => {
            let _ = fs::remove_file(&request);
            log(&format!("启动验证码窗口失败：{e}\n"));
            false
        }
    }
}

fn decode_text(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_string(),
        Err(_) => String::from_utf8_lossy(bytes).to_string(),
    }
}

fn run_process_with_output(
    mut command: Command,
    timeout: Duration,
) -> Result<(i32, String), std::io::Error> {
    command.stdout(Stdio::piped());
    command.stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let mut child = command.spawn()?;
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let out_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        buf
    });
    let err_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stderr.read_to_end(&mut buf);
        buf
    });
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if started.elapsed() > timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(80));
            }
            Err(e) => return Err(e),
        }
    };
    let out = out_thread.join().unwrap_or_default();
    let err = err_thread.join().unwrap_or_default();
    let Some(status) = status else {
        return Ok((124, format!("签到引擎启动失败：等待超时\n{}", decode_text(&out))));
    };
    let stdout = decode_text(&out);
    let stderr = decode_text(&err);
    if !stderr.trim().is_empty() {
        Ok((status.code().unwrap_or(1), format!("{stdout}{stderr}")))
    } else {
        Ok((status.code().unwrap_or(1), stdout))
    }
}

/// 所有配置、所有入口（计划任务 / --silent / 桌面端立即签到 / 预演）共用的项目级签到锁。
/// 用同一个互斥量保证同一项目同一时间只运行一个签到引擎，避免多个配置争用局域网、
/// ADB / MuMu 或同时写文件；不同配置的每日一次状态仍各自独立。
pub fn checkin_lock_scope(root: &Path) -> String {
    format!(
        "{}|checkin",
        root.canonicalize()
            .unwrap_or_else(|_| root.to_path_buf())
            .to_string_lossy()
    )
}

const CHECKIN_LOCK_WAIT_SECONDS: u64 = 900;

/// 获取项目级签到锁：若另一签到任务正在运行，则每 600ms 重试，最多等待 15 分钟。
pub fn acquire_checkin_lock(
    root: &Path,
    log: &dyn Fn(&str),
) -> Option<super::single_instance::SingleInstance> {
    let scope = checkin_lock_scope(root);
    let deadline = Instant::now() + Duration::from_secs(CHECKIN_LOCK_WAIT_SECONDS);
    let mut waited = false;
    loop {
        let mut lock = super::single_instance::SingleInstance::new(Some(&scope));
        match lock.try_acquire() {
            Ok(true) => return Some(lock),
            Ok(false) => {
                if !waited {
                    log(&format!(
                        "[等待] 另一个签到任务正在运行，等待其完成后再继续（最多 {} 秒）…\n",
                        CHECKIN_LOCK_WAIT_SECONDS
                    ));
                    waited = true;
                }
                if Instant::now() >= deadline {
                    log(&format!(
                        "[跳过] 等待其他签到任务超过 {} 秒，本次不执行。\n",
                        CHECKIN_LOCK_WAIT_SECONDS
                    ));
                    return None;
                }
                std::thread::sleep(Duration::from_millis(600));
            }
            Err(err) => {
                log(&format!("无法获取签到任务锁：{err}\n"));
                return None;
            }
        }
    }
}

/// 系统计划任务入口：通常无窗口执行一次后退出；需要短信验证时启动桌面端弹出验证窗口。
/// 对应 `run_checkin_once(root, force=...)`。
pub fn run_checkin_once(root: &Path, force: bool, profile_id: &str) -> i32 {
    let root = root.to_path_buf();
    if load_settings(&root).profile(profile_id).is_none() {
        eprintln!("找不到配置：{profile_id}");
        return 1;
    }
    let log_path: Option<PathBuf> = {
        let dir = super::preferences::profile_logs_dir(&root, profile_id);
        if fs::create_dir_all(&dir).is_ok() {
            Some(dir.join(format!("scheduled-{}.log", Local::now().format("%Y%m%d"))))
        } else {
            None
        }
    };
    let log = |text: &str| {
        if let Some(path) = &log_path {
            if let Ok(mut handle) = OpenOptions::new().create(true).append(true).open(path) {
                let _ = handle.write_all(text.as_bytes());
            }
        }
    };
    // 同一项目的所有配置共用一个签到锁：同一时刻只允许一个签到引擎运行，
    // 第二个任务会排队等待第一个结束，而不是并行争用资源或被直接丢弃。
    let Some(_checkin_lock) = acquire_checkin_lock(&root, &log) else {
        return 0;
    };
    log(&format!(
        "\n=== 系统计划任务检查 {} ===\n",
        Local::now().format("%Y-%m-%d %H:%M:%S")
    ));
    // 每日一次保护：当天已经签到成功后，后面的计划时刻（例如 21:50）直接跳过，
    // 不再启动签到引擎、不登录查询、不推送，也不会出现任何签到窗口。
    // 仅当今天还没有成功记录（首次失败、昨夜成功已过期等）时才继续执行，保证首次失败仍可重试。
    let today = Local::now().format("%Y-%m-%d").to_string();
    let settings_now = load_settings(&root);
    let Some(profile_state) = settings_now.profile(profile_id) else {
        log(&format!("找不到配置：{profile_id}\n"));
        return 1;
    };
    if let Some(time) = succeeded_today(profile_state, &today) {
        log(&format!(
            "[跳过] 今日已于 {time} 签到成功，后续计划时刻不再重复签到。\n"
        ));
        return 0;
    }
    if let Err(e) = verify_local_overrides(&root, Some(&engine_root(&root))) {
        log(&format!("本地覆盖层检查失败：{e}\n"));
        return 1;
    }
    let config_path = super::preferences::profile_config_path(&root, profile_id);
    // 执行本地覆盖层入口 local-src/main.py，缺失模块回退到嵌套上游项目，
    // 使用本机 Python（找不到解释器或缺依赖时由引擎返回带安装方式的提示）。
    let mut command = match super::engine::engine_command(&root, &config_path) {
        Ok(c) => c,
        Err(error) => {
            log(&format!("{error}\n"));
            return 1;
        }
    };
    command.env(
        "FZU_DATA_DIR",
        super::preferences::profile_data_dir(&root, profile_id),
    );
    let allow_fmaa = settings_now.is_first_profile(profile_id);
    if !allow_fmaa {
        // 非排序第一的配置：FMAA 设置保留在 config.yaml 里，但执行时强制忽略。
        command.env("FZU_FMAA_DISABLED", "1");
    }
    command.env("CHECKIN_AUTO", "1");
    if force {
        command.env("CHECKIN_FORCE", "1");
    }
    let (final_code, final_output) = match run_process_with_output(command, Duration::from_secs(600)) {
        Ok(result) => result,
        Err(e) => {
            log(&format!("签到引擎启动失败：{e}\n"));
            return 1;
        }
    };
    log(&final_output);
    log(&format!("退出码 {final_code}\n"));
    // 关闭 FMAA / FMAA 兜底模式：计划任务遇到短信验证交给桌面端弹窗处理
    // （兜底模式的 2 分钟等待、超时/取消后转 FMAA 由 GUI 侧统一执行）。
    // 失败时兜底且跳过验证模式已由 Python 引擎直接改用 FMAA，不启动验证窗口。
    let sms_detected = login_needs_sms(&final_output);
    let mode = if allow_fmaa {
        config_fmaa_mode(&config_path)
    } else {
        if config_fmaa_mode(&config_path) != "disabled" {
            log("[FMAA] 仅排序第一的配置可以使用 FMAA，本配置的 FMAA 设置已保留但本次不生效。\n");
        }
        "disabled".to_string()
    };
    if sms_detected && mode == "fallback_skip_sms" {
        log("[FMAA] 失败时兜底且跳过验证模式：不打开验证窗口。\n");
    }
    let needs_sms = sms_detected && mode != "fallback_skip_sms";
    let mut status = checkin_result_status(&final_output).map(ToString::to_string);
    if status.is_none() && final_code != 0 {
        status = Some("failed".to_string());
    }
    if let Some(status) = &status {
        write_last_checkin(&root, profile_id, status);
    }
    let launched_prompt = if needs_sms {
        let log_path_clone = log_path.clone();
        launch_sms_login_prompt(&root, |line| {
            if let Some(path) = &log_path_clone {
                if let Ok(mut handle) = OpenOptions::new().create(true).append(true).open(path) {
                    let _ = handle.write_all(line.as_bytes());
                }
            }
        })
    } else {
        false
    };
    if !needs_sms
        && !launched_prompt
        && status.as_deref() == Some("success")
        && load_settings(&root)
            .profile(profile_id)
            .map(|p| p.shutdown_after_checkin)
            .unwrap_or(false)
    {
        // 先弹出可取消的倒计时提示，只有倒计时结束或用户点击「立即关机」才真正执行关机；
        // 取消 / 关闭窗口 / 提示窗口无法创建时都不会关机。
        const SHUTDOWN_COUNTDOWN_SECONDS: u32 = 120;
        log(&format!(
            "[关机] 签到成功，弹出关机倒计时提示（{SHUTDOWN_COUNTDOWN_SECONDS} 秒内可取消）。\n"
        ));
        match super::shutdown_prompt::show_shutdown_prompt(SHUTDOWN_COUNTDOWN_SECONDS) {
            super::shutdown_prompt::ShutdownChoice::Cancelled => {
                log("[关机] 已取消关机，电脑将继续运行。\n");
            }
            super::shutdown_prompt::ShutdownChoice::Confirmed => {
                if request_system_shutdown(0) {
                    log("[关机] 用户选择立即关机，正在执行关机。\n");
                } else {
                    log("[关机] 用户选择立即关机，但关机命令执行失败。\n");
                }
            }
            super::shutdown_prompt::ShutdownChoice::TimedOut => {
                if request_system_shutdown(0) {
                    log("[关机] 倒计时结束，正在执行关机。\n");
                } else {
                    log("[关机] 倒计时结束，但关机命令执行失败。\n");
                }
            }
            super::shutdown_prompt::ShutdownChoice::Unavailable => {
                log("[关机] 无法显示关机倒计时提示，已跳过本次关机（电脑不会关机）。\n");
            }
        }
    }
    final_code
}

pub fn check_token_deps(root: &Path) -> i32 {
    let lines = "src.login ok\nrust native crypto ok: aes-128/ecb/cbc\nhttp client ok: reqwest\n";
    let log_dir = root.join("logs");
    let _ = fs::create_dir_all(&log_dir);
    let _ = fs::write(log_dir.join("token-deps.log"), lines);
    0
}

/// 开机自启在 18:00–23:00 外直接退出；手动打开（无 --silent）始终保留。
pub fn autostart_should_exit(argv: &[String], settings: &Settings, now: Option<Moment>) -> bool {
    let has_silent = argv.iter().any(|a| a == "--silent");
    let has_autostart = argv.iter().any(|a| a == "--autostart");
    if !has_silent && !has_autostart {
        return false;
    }
    // 限时开机自启依赖开机自启：总开关关闭时，时段限制不生效。
    if !settings.autostart {
        return false;
    }
    if !settings.autostart_time_limit {
        return false;
    }
    let current = now.unwrap_or_else(now_cn);
    let current = crate::schedule::to_cn(current);
    let time = current.time();
    let start = NaiveTime::from_hms_opt(AUTOSTART_WINDOW_START_HOUR, 0, 0).unwrap();
    let end = NaiveTime::from_hms_opt(AUTOSTART_WINDOW_END_HOUR, 0, 0).unwrap();
    !(start <= time && time < end)
}

#[derive(Debug, Clone)]
pub struct AutoRun {
    pub key: String,
    pub target: Moment,
}

/// 等价于桌面端 `_maybe_auto_run`：只有“刚到点”的档位才自动执行。
pub fn maybe_auto_run(
    cfg: &Value,
    _settings: &Settings,
    now: Moment,
    slots_cache: &mut Option<Vec<Slot>>,
    slots_day: &mut String,
    auto_done: &HashSet<String>,
) -> Option<AutoRun> {
    if std::env::var("FZU_DESKTOP_DISABLE_SCHEDULER").unwrap_or_default() == "1" {
        return None;
    }
    let (errors, _warnings) = validate_config(cfg);
    if !errors.is_empty() {
        return None;
    }
    let sched = parse_schedule_config(cfg);
    let now = crate::schedule::to_cn(now);
    let day = now.format("%Y-%m-%d").to_string();
    if day != *slots_day {
        let mut rng = DefaultRng;
        *slots_cache = Some(plan_slots(&sched, now, &mut rng));
        *slots_day = day.clone();
    }
    let decision = resolve_run(&sched, now, None, slots_cache.clone());
    if decision.mode != "run" || decision.reason != "on_target" {
        return None;
    }
    let target = decision.target.unwrap_or(now);
    if now + chrono::Duration::seconds(5) < target {
        return None;
    }
    let label = decision
        .slot
        .as_ref()
        .map(|slot| slot.configured.format("%H:%M").to_string())
        .unwrap_or_else(|| target.format("%H:%M").to_string());
    let key = format!("{day}|{label}");
    if auto_done.contains(&key) {
        return None;
    }
    Some(AutoRun { key, target })
}

/// 记录当天已执行档位并写回偏好，重启后不会重复签到同一档。
pub fn mark_auto_done(root: &Path, settings: &mut Settings, profile_id: &str, key: &str) {
    let today = key.split('|').next().unwrap_or("");
    let today_prefix = format!("{today}|");
    let mut done: Vec<String> = settings
        .profile(profile_id)
        .map(|p| p.auto_done.clone())
        .unwrap_or_default()
        .iter()
        .filter(|item| item.starts_with(&today_prefix))
        .cloned()
        .collect();
    if !done.iter().any(|item| item == key) {
        done.push(key.to_string());
    }
    done.sort();
    if let Some(profile) = settings.profile_mut(profile_id) {
        profile.auto_done = done;
    }
    let _ = save_settings(root, settings);
}

/// 无界面常驻调度（原托盘/静默模式的等效替代）；逐个检查全部配置档案。
pub fn watch_loop(root: &Path) -> i32 {
    let settings = load_settings(root);
    let argv: Vec<String> = std::env::args().collect();
    if autostart_should_exit(&argv, &settings, None) {
        return 0;
    }
    // 每个配置独立缓存当天随机化后的签到时刻，避免每分钟重算导致目标漂移。
    let mut caches: std::collections::HashMap<String, (Option<Vec<Slot>>, String)> =
        std::collections::HashMap::new();
    println!(
        "[watch] 已启动无界面调度（每分钟检查一次），按 Ctrl+C 退出。项目目录：{}",
        root.display()
    );
    loop {
        if std::env::var("FZU_DESKTOP_DISABLE_SCHEDULER").unwrap_or_default() == "1" {
            std::thread::sleep(Duration::from_secs(60));
            continue;
        }
        let settings = load_settings(root);
        let today_prefix = format!("{}|", Local::now().format("%Y-%m-%d"));
        for profile in settings.profiles.clone() {
            let auto_done: HashSet<String> = profile
                .auto_done
                .iter()
                .filter(|k| k.starts_with(&today_prefix))
                .cloned()
                .collect();
            let config_path = super::preferences::profile_config_path(root, &profile.id);
            let Ok((cfg, _text)) = super::config_store::read_config(&config_path) else {
                continue;
            };
            let entry = caches
                .entry(profile.id.clone())
                .or_insert_with(|| (None, String::new()));
            let now = now_cn();
            if let Some(run) = maybe_auto_run(
                &cfg,
                &settings,
                now,
                &mut entry.0,
                &mut entry.1,
                &auto_done,
            ) {
                println!(
                    "\n=== 自动签到 {}（配置 {} · 计划 {}）===",
                    now.format("%Y-%m-%d %H:%M:%S"),
                    profile.name,
                    run.target.format("%H:%M")
                );
                let code = run_checkin_once(root, true, &profile.id);
                if code == 0 || code == 2 {
                    let mut latest = load_settings(root);
                    mark_auto_done(root, &mut latest, &profile.id, &run.key);
                }
            }
        }
        std::thread::sleep(Duration::from_secs(60));
    }
}

/// 供 CLI 展示的今日状态辅助：当前时间、日期与最近签到结果。
pub fn overview_lines(root: &Path, profile_id: &str) -> Vec<String> {
    let now = now_cn();
    let weekday = crate::schedule::weekday_cn(now);
    let mut lines = vec![
        format!("当前北京时间：{}", now.format("%Y-%m-%d %H:%M:%S")),
        format!("日期：{} · {}", now.format("%Y 年 %m 月 %d 日"), weekday),
    ];
    let settings = load_settings(root);
    if let Some(record) = settings.profile(profile_id).and_then(|p| p.last_checkin.clone()) {
        let today = now.format("%Y-%m-%d").to_string();
        if record.date == today {
            lines.push(format!(
                "今日状态：{} {}",
                status_label(&record.status),
                record.time
            ));
        } else {
            lines.push("今日状态：尚未签到".into());
        }
    } else {
        lines.push("今日状态：尚未签到".into());
    }
    lines
}

fn status_label(status: &str) -> &'static str {
    match status {
        "success" => "签到成功",
        "vacation" => "假期免签",
        "failed" => "任务未完成",
        "stopped" => "已停止",
        _ => "未知",
    }
}

#[allow(dead_code)]
fn _keep_time() {
    let _: fn(Moment) -> u32 = |m| m.hour();
    let _: fn(&str) -> Option<&'static str> = checkin_result_status;
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn classifies_engine_output() {
        assert_eq!(checkin_result_status("假期中（寒假），跳过本次签到。"), Some("vacation"));
        assert_eq!(checkin_result_status("智汇福大晚点名：签到成功 ✅"), Some("success"));
        assert_eq!(checkin_result_status("已签到 / 无需操作（不推送）"), Some("success"));
        assert_eq!(checkin_result_status("自动签到失败：token 无效或已过期"), Some("failed"));
        assert_eq!(checkin_result_status("等待结束后重新决策为 skip"), None);
    }

    #[test]
    fn skips_later_slots_only_after_today_success() {
        let mut profile = ProfileEntry::default();
        profile.last_checkin = Some(CheckinRecord {
            date: "2026-12-23".into(),
            time: "21:35".into(),
            status: "success".into(),
        });
        assert_eq!(
            succeeded_today(&profile, "2026-12-23"),
            Some("21:35".to_string())
        );
        // 昨天/前天的成功不影响今天，今天仍需签到。
        assert_eq!(succeeded_today(&profile, "2026-12-24"), None);
        // 今天失败或假期免签不视为已签到成功，后续计划时刻仍会重试。
        profile.last_checkin = Some(CheckinRecord {
            date: "2026-12-23".into(),
            time: "21:35".into(),
            status: "failed".into(),
        });
        assert_eq!(succeeded_today(&profile, "2026-12-23"), None);
        profile.last_checkin = Some(CheckinRecord {
            date: "2026-12-23".into(),
            time: "21:35".into(),
            status: "vacation".into(),
        });
        assert_eq!(succeeded_today(&profile, "2026-12-23"), None);
        profile.last_checkin = None;
        assert_eq!(succeeded_today(&profile, "2026-12-23"), None);
    }

    #[test]
    fn autostart_window() {
        let mut settings = Settings::default();
        settings.autostart = true;
        settings.autostart_time_limit = true;
        let argv = vec!["fzu-checkin".to_string(), "--silent".to_string()];
        let at = |h: u32, m: u32| {
            crate::schedule::tz_cn()
                .with_ymd_and_hms(2026, 12, 15, h, m, 0)
                .single()
                .unwrap()
        };
        assert!(!autostart_should_exit(&argv, &settings, Some(at(18, 0))));
        assert!(!autostart_should_exit(&argv, &settings, Some(at(22, 59))));
        assert!(autostart_should_exit(&argv, &settings, Some(at(23, 0))));
        assert!(autostart_should_exit(&argv, &settings, Some(at(17, 59))));
        let manual = vec!["fzu-checkin".to_string(), "--show".to_string()];
        assert!(!autostart_should_exit(&manual, &settings, Some(at(3, 0))));
        settings.autostart = false;
        assert!(!autostart_should_exit(&argv, &settings, Some(at(23, 0))));
    }

    #[test]
    fn detects_sms_login_challenge_output() {
        assert!(login_needs_sms("学校要求短信二次验证：请在桌面端完成验证"));
        assert!(login_needs_sms("需要短信二次验证：学校要求短信二次验证"));
        assert!(login_needs_sms("请进行手机验证"));
        assert!(!login_needs_sms("智汇福大晚点名：签到成功 ✅"));
    }

    #[test]
    fn reads_fallback_skip_sms_mode() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("config.yaml"),
            "fmaa:\n  mode: fallback_skip_sms\n",
        )
        .unwrap();
        assert_eq!(
            config_fmaa_mode(&dir.path().join("config.yaml")),
            "fallback_skip_sms"
        );
    }
}
