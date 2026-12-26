//! 命令行分派：`fzu-checkin.exe` 与桌面程序（`福大晚点名.exe`）共用。
//!
//! 默认运行签到引擎（本地覆盖层入口 `local-src/main.py` + 嵌套上游模块），其余子命令覆盖原桌面端
//! 的计划任务入口、配置、计划任务、更新、校历与无界面调度等核心逻辑。

use std::io;
use std::path::{Path, PathBuf};

use crate::config::{load_config, save_token};
use crate::desktop::{academic_calendar, app, autostart, config_store, engine, local_source, preferences};
use crate::desktop::{task_scheduler, updater};
use crate::login::{self, LoginError};
use crate::value::{yaml_get, yaml_str};

const USAGE: &str = "\
fzu-checkin —— 福大晚点名 Rust 重构版

用法：
  fzu-checkin                           执行本地覆盖层入口 local-src/main.py（嵌套上游模块作为回退）
  fzu-checkin --engine-main [CONFIG]    执行本地覆盖层入口的 Python 签到引擎（可指定 config.yaml）
  fzu-checkin --checkin-once [--force]  计划任务入口：执行一次后退出（自动使用 --profile 指定的配置）
  fzu-checkin --summary                 概览（原「概览」页）
  fzu-checkin --validate-config         校验配置并输出脱敏摘要
  fzu-checkin --sync-local              检查 local-src 嵌套覆盖层是否完整（不修改上游项目）
  fzu-checkin --sms-login               用学号密码登录并支持短信二次验证换 Token
  fzu-checkin --install-tasks           按配置的计划时刻安装 Windows 计划任务
  fzu-checkin --remove-tasks            移除本目录安装的 Windows 计划任务
  fzu-checkin --check-updates           检查上游源码更新
  fzu-checkin --update                  下载并应用上游项目更新（经镜像站，保留本地配置与数据）
  fzu-checkin --bootstrap-engine        首次经镜像站下载上游项目到 fzu-auto-checkin-main/
  fzu-checkin --fetch-calendar          获取教务处校历中的寒暑假日期
  fzu-checkin --fmaa-probe              FMAA 连接与截图测试（需 MuMu 已启动）
  fzu-checkin --autostart-on            启用当前用户开机自启（fzu-checkin --silent）
  fzu-checkin --autostart-off           关闭开机自启
  fzu-checkin --gui                     打开轻量原生图形界面（等同于 fzu-checkin-gui.exe）
  fzu-checkin --silent                  无界面常驻自动调度（托盘模式的等效替代）
  fzu-checkin --check-token-deps        检查登录/TLS 依赖并写日志
  fzu-checkin --version                 显示版本
  fzu-checkin --help                    显示帮助

选项：
  --profile <id>       指定配置档案（默认 default；可放在任意位置，
                       也可写成 --profile=<id>；省略时使用默认配置）
                       适用于签到、概览、校验、计划任务、FMAA 测试等命令。
                       Windows 计划任务由桌面端自动在动作中带上此参数。

退出码与上游/桌面端保持一致：0 成功或静默跳过，非 0 失败。";

struct Args {
    flags: Vec<String>,
    values: Vec<Option<String>>,
}

impl Args {
    fn parse<I: IntoIterator<Item = String>>(iter: I) -> Self {
        let mut args = Vec::new();
        for item in iter {
            args.push(item);
        }
        // 支持 `--flag VALUE` 与 `--flag=VALUE` 两种写法。
        // 需要取值的长选项：--profile（配置 id）与 --engine-main（可选配置路径）。
        let mut flags = Vec::new();
        let mut values = Vec::new();
        let mut i = 0;
        while i < args.len() {
            let item = &args[i];
            if let Some((flag, value)) = item.split_once('=') {
                if flag.starts_with("--") {
                    flags.push(flag.to_string());
                    values.push(Some(value.to_string()));
                    i += 1;
                    continue;
                }
            }
            if item.starts_with("--") {
                flags.push(item.clone());
                if (item == "--engine-main" || item == "--profile")
                    && i + 1 < args.len()
                    && !args[i + 1].starts_with("--")
                {
                    values.push(Some(args[i + 1].clone()));
                    i += 2;
                    continue;
                }
                values.push(None);
            }
            i += 1;
        }
        Args { flags, values }
    }
    fn has(&self, flag: &str) -> bool {
        self.flags.iter().any(|f| f == flag)
    }
    fn flag_value(&self, flag: &str) -> Option<String> {
        let idx = self.flags.iter().position(|f| f == flag)?;
        self.values.get(idx).cloned().flatten()
    }
}

/// 命令行分派入口：供 `fzu-checkin.exe` 与桌面程序（计划任务 `--checkin-once` 等）共用。
pub fn run_args(args: &[String]) -> i32 {
    let parsed = Args::parse(args.iter().cloned());
    run(parsed)
}

fn run(args: Args) -> i32 {
    if args.has("--help") || args.has("-h") {
        println!("{USAGE}");
        return 0;
    }
    if args.has("--version") {
        println!("fzu-checkin {}", env!("CARGO_PKG_VERSION"));
        return 0;
    }

    if args.has("--gui") {
        println!("请直接运行桌面程序 福大晚点名.exe（已切换为 Tauri 界面）。");
        return 0;
    }

    let root = config_store::project_root();
    // 每个需要配置的命令都可用 `--profile <id>` 指定配置档案；省略时使用默认配置，
    // 这样 v2.6.x 创建的旧计划任务（动作中没有 --profile）仍可继续运行。
    let profile_arg = args
        .flag_value("--profile")
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty());
    let profile_id = profile_arg.clone().unwrap_or_else(|| preferences::DEFAULT_PROFILE_ID.to_string());
    if args.has("--profile") && profile_arg.is_none() {
        println!("--profile 缺少配置 id");
        return 1;
    }
    let needs_profile = args.has("--engine-main")
        || args.has("--checkin-once")
        || args.has("--run-engine")
        || args.has("--sms-login")
        || args.has("--summary")
        || args.has("--validate-config")
        || args.has("--install-tasks")
        || args.has("--remove-tasks")
        || args.has("--fmaa-probe")
        || args.flags.is_empty();
    if needs_profile && preferences::load_settings(&root).profile(&profile_id).is_none() {
        println!("找不到配置：{profile_id}");
        return 1;
    }

    // 引擎入口：执行目录内嵌套的上游项目 Python 代码（不再是内置 Rust 引擎）。
    if args.has("--engine-main") {
        let explicit = args
            .flag_value("--engine-main")
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty());
        let settings = preferences::load_settings(&root);
        return match explicit {
            Some(config_path) => {
                // Tauri 会同时传 --profile 与显式配置路径；外部只传任意 YAML 路径时沿用旧行为（允 FMAA）。
                let matched = if profile_arg.is_some() {
                    Some(profile_id.clone())
                } else {
                    settings
                        .profiles
                        .iter()
                        .find(|p| preferences::profile_config_path(&root, &p.id) == config_path)
                        .map(|p| p.id.clone())
                };
                match matched {
                    Some(id) => engine::run_engine_with(
                        &root,
                        &config_path,
                        Some(&preferences::profile_data_dir(&root, &id)),
                        settings.is_first_profile(&id),
                    ),
                    None => engine::run_engine(&root, &config_path),
                }
            }
            None => {
                let config_path = preferences::profile_config_path(&root, &profile_id);
                engine::run_engine_with(
                    &root,
                    &config_path,
                    Some(&preferences::profile_data_dir(&root, &profile_id)),
                    settings.is_first_profile(&profile_id),
                )
            }
        };
    }
    if args.has("--check-token-deps") {
        return app::check_token_deps(&root);
    }
    if args.has("--checkin-once") {
        return app::run_checkin_once(&root, args.has("--force"), &profile_id);
    }
    if args.has("--run-engine") {
        // 兼容旧桌面入口：与默认行为一致，执行本地覆盖层入口的 Python 代码。
        let config_path = preferences::profile_config_path(&root, &profile_id);
        return engine::run_engine_with(
            &root,
            &config_path,
            Some(&preferences::profile_data_dir(&root, &profile_id)),
            preferences::load_settings(&root).is_first_profile(&profile_id),
        );
    }
    if args.has("--sms-login") && !args.has("--show") {
        return sms_login_cli(&root, &profile_id);
    }
    if args.has("--summary") {
        return print_summary(&root, &profile_id);
    }
    if args.has("--validate-config") {
        return validate_config_cli(&root, &profile_id);
    }
    if args.has("--sync-local") || args.has("--check-local") {
        return sync_local_cli(&root);
    }
    if args.has("--install-tasks") {
        return install_tasks_cli(&root, &profile_id);
    }
    if args.has("--remove-tasks") {
        return remove_tasks_cli(&root, &profile_id);
    }
    if args.has("--check-updates") {
        return check_updates_cli(&root, args.has("--quiet"));
    }
    if args.has("--update") {
        return update_cli(&root);
    }
    if args.has("--bootstrap-engine") {
        return bootstrap_cli(&root);
    }
    if args.has("--fetch-calendar") {
        return calendar_cli();
    }
    if args.has("--fmaa-probe") {
        return fmaa_probe_cli(&root, &profile_id);
    }
    if args.has("--autostart-on") {
        return match autostart::set_enabled(true) {
            Ok(()) => { println!("已启用开机自启（{}）", autostart::startup_command()); 0 }
            Err(e) => { println!("启用开机自启失败：{e}"); 1 }
        };
    }
    if args.has("--autostart-off") {
        return match autostart::set_enabled(false) {
            Ok(()) => { println!("已关闭开机自启"); 0 }
            Err(e) => { println!("关闭开机自启失败：{e}"); 1 }
        };
    }
    if args.has("--silent") || args.has("--autostart") {
        return app::watch_loop(&root);
    }
    if args.has("--show") {
        println!("请直接运行桌面程序 福大晚点名.exe（已切换为 Tauri 界面）。");
        return 0;
    }

    // 执行本地覆盖层入口，按配置和当前北京时间决策后执行一次。
    let config_path = preferences::profile_config_path(&root, &profile_id);
    engine::run_engine_with(
        &root,
        &config_path,
        Some(&preferences::profile_data_dir(&root, &profile_id)),
        preferences::load_settings(&root).is_first_profile(&profile_id),
    )
}

fn print_summary(root: &Path, profile_id: &str) -> i32 {
    for line in app::overview_lines(root, profile_id) {
        println!("{line}");
    }
    let path = preferences::profile_config_path(root, profile_id);
    match config_store::read_config(&path) {
        Ok((cfg, _)) => {
            println!("\n配置摘要（已脱敏）：");
            for (key, value) in config_store::safe_summary(&cfg) {
                println!("  {key}：{value}");
            }
        }
        Err(e) => {
            println!("配置读取失败：{e}");
            return 1;
        }
    }
    0
}

fn validate_config_cli(root: &Path, profile_id: &str) -> i32 {
    let path = preferences::profile_config_path(root, profile_id);
    match config_store::read_config(&path) {
        Ok((cfg, _)) => {
            let (errors, warnings) = config_store::validate_config(&cfg);
            for w in &warnings {
                println!("[警告] {w}");
            }
            for e in &errors {
                println!("[错误] {e}");
            }
            if errors.is_empty() {
                println!("配置校验通过：{}", path.display());
                for (key, value) in config_store::safe_summary(&cfg) {
                    println!("  {key}：{value}");
                }
                0
            } else {
                println!("配置校验未通过（{} 项错误）。", errors.len());
                1
            }
        }
        Err(e) => {
            println!("配置读取失败：{e}");
            1
        }
    }
}

fn sync_local_cli(root: &Path) -> i32 {
    match local_source::verify_local_overrides(root, None) {
        Ok(()) => {
            println!("本地覆盖层就绪：运行时优先执行 local-src，不修改嵌套上游项目。");
            0
        }
        Err(e) => {
            println!("本地覆盖层检查失败：{e}");
            1
        }
    }
}

fn install_tasks_cli(root: &Path, profile_id: &str) -> i32 {
    let cfg_path = preferences::profile_config_path(root, profile_id);
    let cfg = match load_config(Some(&cfg_path)) {
        Ok(c) => c,
        Err(e) => {
            println!("读取配置失败：{e}");
            return 1;
        }
    };
    let sched = yaml_get(&cfg, "checkin")
        .and_then(|c| yaml_get(c, "schedule"))
        .cloned()
        .unwrap_or(serde_yaml::Value::Null);
    let times: Vec<String> = match yaml_get(&sched, "times") {
        Some(serde_yaml::Value::Sequence(items)) => items
            .iter()
            .map(|v| match v {
                serde_yaml::Value::String(s) => s.trim().to_string(),
                other => serde_yaml::to_string(other)
                    .unwrap_or_default()
                    .trim()
                    .to_string(),
            })
            .filter(|s| !s.is_empty())
            .collect(),
        _ => Vec::new(),
    };
    let times = if times.is_empty() {
        vec!["21:35".to_string()]
    } else {
        times
    };
    match task_scheduler::install_times(root, profile_id, &times) {
        Ok(info) => {
            println!(
                "已为配置安装 {} 个每日计划任务：{}",
                info.get("count").map(String::as_str).unwrap_or("?"),
                info.get("times").map(String::as_str).unwrap_or("")
            );
            let mut settings = preferences::load_settings(root);
            if let Some(profile) = settings.profile_mut(profile_id) {
                profile.scheduled_tasks = times
                    .iter()
                    .filter_map(|t| task_scheduler::as_time(t).ok())
                    .map(task_scheduler::clock)
                    .collect();
                profile.scheduled_tasks.sort();
                profile.scheduled_tasks.dedup();
            }
            let _ = preferences::save_settings(root, &settings);
            0
        }
        Err(e) => {
            println!("安装计划任务失败：{e}");
            1
        }
    }
}

fn remove_tasks_cli(root: &Path, profile_id: &str) -> i32 {
    let removed = match task_scheduler::remove(root, profile_id) {
        Ok(names) => names,
        Err(e) => {
            println!("移除计划任务失败：{e}");
            return 1;
        }
    };
    let mut settings = preferences::load_settings(root);
    if let Some(profile) = settings.profile_mut(profile_id) {
        profile.scheduled_tasks.clear();
    }
    let _ = preferences::save_settings(root, &settings);
    if removed.is_empty() {
        println!("没有找到本目录安装的计划任务，已清除本地记录。");
    } else {
        println!("已移除本目录安装的计划任务：{}", removed.join("、"));
    }
    0
}

fn check_updates_cli(root: &Path, quiet: bool) -> i32 {
    match updater::check_for_updates(root, 15.0, None) {
        Ok(info) => {
            if !quiet {
                println!("当前版本：{}（上游 {}）", info.local_version, info.remote_version);
                println!("上游分支：{} @ {}", info.branch, short_sha(&info.remote_sha));
                println!("{}", if info.has_update { "发现更新" } else { "已是最新" });
                println!("{}", info.message);
                if info.has_update {
                    println!("可运行 fzu-checkin --update 下载并应用更新。");
                }
            }
            0
        }
        Err(e) => {
            if !quiet {
                println!("检查更新失败：{e}");
            }
            1
        }
    }
}

fn update_cli(root: &Path) -> i32 {
    let info = match updater::check_for_updates(root, 15.0, None) {
        Ok(i) => i,
        Err(e) => {
            println!("检查更新失败：{e}");
            return 1;
        }
    };
    if !info.has_update {
        println!("已是最新，无需更新。");
        return 0;
    }
    println!("发现更新：{}", info.message);
    let backups = root.join("backups");
    if let Err(e) = std::fs::create_dir_all(&backups) {
        println!("创建下载目录失败：{e}");
        return 1;
    }
    let archive = backups.join("upstream-update.zip");
    if let Err(e) = updater::download_archive(&info.remote_sha, &archive, 60.0) {
        println!("下载失败：{e}");
        return 1;
    }
    let result = updater::apply_update(root, &archive, &info.remote_sha, None);
    let _ = std::fs::remove_file(&archive);
    match result {
        Ok(r) => {
            println!(
                "{}（更新 {} 个文件，移除 {} 个，备份：{}）",
                r.message, r.updated_files, r.removed_files, r.backup_path
            );
            if r.success { 0 } else { 1 }
        }
        Err(e) => {
            println!("应用更新失败：{e}");
            1
        }
    }
}

fn bootstrap_cli(root: &Path) -> i32 {
    match updater::bootstrap_engine(root, 60.0) {
        Ok(path) => {
            println!("上游引擎已就绪：{}", path.display());
            0
        }
        Err(e) => {
            println!("下载上游引擎失败：{e}");
            1
        }
    }
}

fn calendar_cli() -> i32 {
    match academic_calendar::fetch_fzu_holidays(15.0) {
        Ok(cal) => {
            println!("{}", cal.title);
            println!("来源：{}", cal.source_url);
            for h in &cal.holidays {
                println!("{}：{} ~ {}", h.name, h.start, h.end);
            }
            0
        }
        Err(e) => {
            println!("获取校历失败：{e}");
            1
        }
    }
}

fn fmaa_probe_cli(root: &Path, profile_id: &str) -> i32 {
    let settings = preferences::load_settings(root);
    if !settings.is_first_profile(profile_id) {
        println!("仅排序第一的配置可以使用 FMAA。");
        return 1;
    }
    let cfg = match load_config(Some(&preferences::profile_config_path(root, profile_id))) {
        Ok(c) => c,
        Err(e) => {
            println!("连接失败：读取配置失败：{e}");
            return 1;
        }
    };
    match crate::fmaa::probe(&cfg) {
        Ok(result) => {
            if result.timings.is_empty() {
                println!("连接失败：截图测试没有返回结果");
                return 1;
            }
            let min = result.timings.iter().cloned().fold(f64::INFINITY, f64::min);
            let max = result.timings.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
            let avg = result.timings.iter().sum::<f64>() / result.timings.len() as f64;
            println!("最短 {min:.0} / 平均 {avg:.0} / 最长 {max:.0} ms · {}×{}", result.size.0, result.size.1);
            let serial = result.serial.unwrap_or_else(|| "未知设备".into());
            println!(
                "已连接 {serial}，{}",
                if result.installed { "智汇福大已安装" } else { "智汇福大未安装" }
            );
            0
        }
        Err(e) => {
            println!("连接失败：{}", e.0);
            1
        }
    }
}

/// 命令行版「自动获取 Token」：支持短信二次验证，成功后将新 Token 回写配置。
fn sms_login_cli(root: &Path, profile_id: &str) -> i32 {
    let path = preferences::profile_config_path(root, profile_id);
    let cfg = match load_config(Some(&path)) {
        Ok(c) => c,
        Err(e) => {
            println!("读取配置失败：{e}");
            return 1;
        }
    };
    let user = yaml_get(&cfg, "user").cloned().unwrap_or(serde_yaml::Value::Null);
    let username = yaml_str(&user, "username");
    let password = yaml_str(&user, "password");
    if username.trim().is_empty() || password.is_empty() {
        println!("未配置学号和密码，无法自动获取 Token。");
        return 1;
    }
    let login_url = yaml_str(&user, "login_url");
    let service_url = yaml_str(&user, "service_url");
    let phone = yaml_str(&user, "phone");
    let sso_base = (!login_url.trim().is_empty()).then_some(login_url.as_str());
    let service = (!service_url.trim().is_empty()).then_some(service_url.as_str());
    let phone_opt = (!phone.trim().is_empty()).then_some(phone.trim());

    match login::login(&username, &password, sso_base, service, phone_opt) {
        Ok(token) => {
            println!("登录成功，已获取 Token。");
            if save_token(&cfg, &token) {
                println!("Token 已写回 config.yaml。");
            } else {
                println!("警告：Token 未能写回 config.yaml。");
            }
            0
        }
        Err(LoginError::SecondAuthRequired(mut pending)) => {
            println!("{}", pending.message());
            if let Err(e) = pending.send_code() {
                println!("发送验证码失败：{e}");
                return 1;
            }
            println!(
                "验证码已发送到 {}，有效期约 {} 秒。",
                pending.masked_phone(),
                pending.code_expire
            );
            for attempt in 0..3 {
                println!("请输入短信验证码（直接回车放弃）：");
                let mut line = String::new();
                if io::stdin().read_line(&mut line).is_err() {
                    println!("\n读取输入失败。");
                    return 1;
                }
                let code = line.trim();
                if code.is_empty() {
                    println!("已取消。");
                    return 1;
                }
                match pending.verify(code) {
                    Ok(token) => {
                        println!("验证成功，已获取 Token。");
                        if save_token(&cfg, &token) {
                            println!("Token 已写回 config.yaml。");
                        } else {
                            println!("警告：Token 未能写回 config.yaml。");
                        }
                        return 0;
                    }
                    Err(LoginError::SmsCodeRejected(msg)) => {
                        println!("{msg}（剩余尝试 {} 次）", 2 - attempt);
                    }
                    Err(e) => {
                        println!("验证失败：{e}");
                        return 1;
                    }
                }
            }
            println!("验证码尝试次数已用尽，请重新运行 --sms-login。");
            1
        }
        Err(e) => {
            println!("SSO 登录失败：{}", e.message());
            1
        }
    }
}

fn short_sha(sha: &str) -> &str {
    &sha[..sha.len().min(8)]
}
