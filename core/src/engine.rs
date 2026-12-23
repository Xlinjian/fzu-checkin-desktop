//! 引擎主流程，对应 `fzu-auto-checkin-main/main.py`。
//! 时间决策 → 假期 → SSO/Token → 查询/打卡 → 推送，行为与输出文案保持一致。

use std::path::PathBuf;
use std::time::Duration;

use serde_json::Value as JsonValue;
use serde_yaml::Value;

use crate::checkin::{
    do_checkin, query_today_task, query_today_task as _query, AttnClient, CheckinError,
};
use crate::config::{load_config, save_token};
use crate::fmaa;
use crate::login::{self, LoginError};
use crate::notify::notify;
use crate::schedule::{
    in_window, now_cn, parse_schedule_config, plan_slots, resolve_run, verify_in_window, Decision,
    DefaultRng, Schedule, Slot,
};
use crate::vacation::matched_range;
use crate::value::{get_path, yaml_get, yaml_get_mut, yaml_str};

pub fn force_enabled() -> bool {
    std::env::var("CHECKIN_FORCE").unwrap_or_default().trim() == "1"
}

pub fn auto_enabled() -> bool {
    std::env::var("CHECKIN_AUTO").unwrap_or_default().trim() == "1"
}

fn window_text(sched: &Schedule) -> String {
    format!(
        "{}-{}",
        sched.window_start.format("%H:%M"),
        sched.window_end.format("%H:%M")
    )
}

fn target_text(decision: &Decision) -> String {
    let Some(target) = decision.target else {
        return "（无目标时刻）".to_string();
    };
    let mut text = target.format("%H:%M:%S").to_string();
    if let Some(slot) = &decision.slot {
        if slot.jittered {
            text.push_str(&format!(
                "（配置 {} + 时间抖动）",
                slot.configured.format("%H:%M")
            ));
        }
        if slot.clamped {
            text.push_str("（抖动越界，已钳制回窗口边界）");
        }
    }
    text
}

/// 把"现在签 / 等一会儿 / 跳过"收敛成一个不联网、不 sleep 的纯决策。
pub fn decide(
    sched: &Schedule,
    now: chrono::DateTime<chrono::FixedOffset>,
    slots: Option<Vec<Slot>>,
) -> Decision {
    let mut decision = resolve_run(sched, now, None, slots);
    if !force_enabled() || decision.mode == "run" {
        return decision;
    }
    let target = decision.target.unwrap_or(now);
    decision.mode = "run".into();
    decision.target = Some(target);
    decision.wait_seconds = 0.0;
    decision.reason = format!("force:{}", decision.reason);
    decision
}

fn skip_message(decision: &Decision, now: chrono::DateTime<chrono::FixedOffset>, sched: &Schedule) -> String {
    if decision.reason == "out_of_window" {
        return format!(
            "北京时间 {} 不在签到窗口 {} 内：判定为延迟触发/跨日的补跑，静默跳过（不登录、不推送）。",
            now.format("%H:%M:%S"),
            window_text(sched)
        );
    }
    if decision.reason == "wait_too_long" {
        let gap = decision
            .target
            .map(|t| {
                (((t - now).num_milliseconds() as f64 / 1000.0) / 60.0).round() as i64
            })
            .map(|m| format!("{m} 分钟"))
            .unwrap_or_else(|| "未知".to_string());
        return format!(
            "最近的签到时刻 {} 距今还有 {}，超过 max_wait_minutes 上限：交给后续 cron 档处理，本次静默跳过（不推送）。",
            target_text(decision),
            gap
        );
    }
    format!(
        "调度器判定跳过（{}），本次静默结束（不推送）。",
        decision.reason
    )
}

fn fallback(cfg: &Value) -> bool {
    yaml_get(cfg, "fmaa")
        .map(|f| matches!(yaml_str(f, "mode").as_str(), "fallback" | "fallback_skip_sms"))
        .unwrap_or(false)
}

fn redacted_login_error(exc: &str, cfg: &Value) -> String {
    let mut message = exc.to_string();
    let user = yaml_get(cfg, "user");
    for key in ["username", "password"] {
        let value = user.map(|u| yaml_str(u, key)).unwrap_or_default();
        if !value.is_empty() {
            message = message.replace(&value, "[已隐藏]");
        }
    }
    message
}

fn sso_login_with_config(cfg: &Value) -> Result<String, String> {
    let user = yaml_get(cfg, "user").cloned().unwrap_or(Value::Null);
    let username = yaml_str(&user, "username");
    let password = yaml_str(&user, "password");
    if username.trim().is_empty() || password.is_empty() {
        return Err("未配置可用的学号和密码，无法自动刷新 token".into());
    }
    let login_url = yaml_str(&user, "login_url");
    let service_url = yaml_str(&user, "service_url");
    let phone = yaml_str(&user, "phone");
    let sso_base = if login_url.trim().is_empty() {
        None
    } else {
        Some(login_url.as_str())
    };
    let service = if service_url.trim().is_empty() {
        None
    } else {
        Some(service_url.as_str())
    };
    let phone_opt = if phone.trim().is_empty() {
        None
    } else {
        Some(phone.trim())
    };
    login::login(&username, &password, sso_base, service, phone_opt)
        .map_err(|e| e.message())
}

fn run_fmaa(cfg: &Value, preview: bool) -> i32 {
    match fmaa::run(cfg, preview) {
        Err(exc) => {
            if preview {
                println!("[FMAA] 预演中止：{exc}");
                return 1;
            }
            let title = "智汇福大晚点名：FMAA 签到失败";
            println!("{title} {exc}");
            notify(cfg, title, &exc.0);
            1
        }
        Ok(outcome) => {
            if preview {
                let desc = match outcome.as_str() {
                    "outside" => "当前不在签到时段或暂无计划",
                    "done" => "今日已完成",
                    "ready" => "定位就绪",
                    _ => "定位就绪",
                };
                println!("[FMAA] 预演完成，{desc}。");
            } else if outcome == "outside" {
                println!("[FMAA] 当前不在签到时段或暂无计划，跳过。");
            } else if outcome == "done" {
                println!("[FMAA] 已签到 / 无需操作");
            } else if outcome == "submitted" {
                let title = "智汇福大晚点名：FMAA 签到成功";
                println!("{title}");
                notify(cfg, title, "智汇福大已确认今日签到。");
            }
            0
        }
    }
}

fn is_http(err: &CheckinError) -> bool {
    err.is_http()
}

fn execute_checkin(
    cfg: &mut Value,
    mut token: String,
    mut login_attempts: i32,
) -> Result<(String, bool), CheckinError> {
    let mut client = AttnClient::new(&token);
    let mut stage = "query";
    loop {
        let outcome: Result<Result<(String, bool), CheckinError>, CheckinError> = (|| {
            let status = query_today_task(&client, cfg)?;
            let need = status
                .get("need_checkin")
                .and_then(JsonValue::as_bool)
                .unwrap_or(false);
            if !need {
                return Ok(Ok(("done".to_string(), true)));
            }
            let init = status.get("init").cloned().unwrap_or(JsonValue::Null);
            let has_school = init
                .get("schoolData")
                .and_then(|v| match v {
                    JsonValue::Array(a) => Some(!a.is_empty()),
                    JsonValue::Object(o) => Some(!o.is_empty()),
                    JsonValue::String(s) => Some(!s.is_empty()),
                    _ => None,
                })
                .unwrap_or(false);
            if !has_school {
                return Ok(Ok(("no_plan".to_string(), false)));
            }
            let ok = do_checkin(&client, cfg, &init, None)?;
            Ok(Ok(("submitted".to_string(), ok)))
        })();

        match outcome {
            Ok(result) => return result,
            Err(exc) => {
                if !is_http(&exc) {
                    return Err(exc);
                }
                let login_required = exc.is_login_required();
                if !login_required {
                    if stage == "submit" || fallback(cfg) {
                        return Err(exc);
                    }
                    return Ok(("no_plan".to_string(), false));
                }
                if login_attempts > 0 {
                    if fallback(cfg) {
                        return Ok(("auth_failed".to_string(), false));
                    }
                    let title = "智汇福大晚点名：token 自动刷新失败";
                    println!("{title} 刷新后仍被学校拒绝，本次未提交签到。");
                    notify(
                        cfg,
                        title,
                        "新 token 仍被学校拒绝，请手动打开 App 检查登录状态，或稍后重试。",
                    );
                    return Ok(("auth_failed".to_string(), false));
                }
                let user = yaml_get(cfg, "user").cloned().unwrap_or(Value::Null);
                let username = yaml_str(&user, "username");
                let password = yaml_str(&user, "password");
                if username.trim().is_empty() || password.is_empty() {
                    if fallback(cfg) {
                        return Ok(("auth_failed".to_string(), false));
                    }
                    let title = "智汇福大晚点名：token 无效或已过期";
                    println!("{title} 学校接口要求重新登录，且未配置学号密码，本次未提交签到。");
                    notify(
                        cfg,
                        title,
                        "当前免登 token 已失效，请在客户端重新获取并保存 token，或补填学号密码后自动刷新。",
                    );
                    return Ok(("auth_failed".to_string(), false));
                }
                match sso_login_with_config(cfg) {
                    Err(login_exc) => {
                        if fallback(cfg) {
                            return Ok(("auth_failed".to_string(), false));
                        }
                        let detail = redacted_login_error(&login_exc, cfg);
                        let title = "智汇福大晚点名：token 自动刷新失败";
                        println!("{title} {detail}");
                        notify(
                            cfg,
                            title,
                            &format!("使用配置中的学号密码刷新 token 失败：{detail}\n本次未提交签到。"),
                        );
                        return Ok(("auth_failed".to_string(), false));
                    }
                    Ok(new_token) => {
                        login_attempts = 1;
                        if let Some(user_slot) = yaml_get_mut(cfg, "user") {
                            if !user_slot.is_mapping() {
                                *user_slot = Value::Mapping(Default::default());
                            }
                            if let Some(map) = user_slot.as_mapping_mut() {
                                map.insert(
                                    Value::String("token".into()),
                                    Value::String(new_token.clone()),
                                );
                            }
                        }
                        if save_token(cfg, &new_token) {
                            println!("token 已自动刷新并保存，正在重新查询并重试");
                        } else {
                            println!("token 已自动刷新，但保存失败；本次仍使用新 token 重试");
                        }
                        token = new_token;
                        client = AttnClient::new(&token);
                        stage = "query";
                    }
                }
            }
        }
    }
}

/// 引擎入口；返回进程退出码。
pub fn engine_main(config_path: Option<PathBuf>) -> i32 {
    let mut cfg = match load_config(config_path.as_deref()) {
        Ok(c) => c,
        Err(message) => {
            // 与原程序一致：配置错误信息直接输出并退出（非零）。
            println!("{message}");
            return 1;
        }
    };

    if std::env::var("FZU_FMAA_PREVIEW").unwrap_or_default() == "1" {
        return run_fmaa(&cfg, true);
    }

    let sched = parse_schedule_config(&cfg);
    let now = now_cn();
    let force = force_enabled();
    let auto = auto_enabled();
    if force {
        let inside = in_window(now, sched.window_start, sched.window_end);
        let trigger = if auto { "桌面自动调度" } else { "CHECKIN_FORCE=1" };
        println!(
            "{trigger}：当前北京时间 {}，签到窗口 {}（{}）。",
            now.format("%Y-%m-%d %H:%M:%S"),
            window_text(&sched),
            if inside { "窗口内" } else { "窗口外" }
        );
        if !inside {
            if auto {
                println!("[警告] 桌面自动调度（窗口外）：仍按已到点的档位继续尝试签到。");
            } else {
                println!("[警告] 手动强制补签（窗口外）：当前不在窗口内，仍按 CHECKIN_FORCE=1 继续尝试签到。");
            }
        }
    }

    let mut rng = DefaultRng;
    let slots = plan_slots(&sched, now, &mut rng);
    let mut decision = decide(&sched, now, Some(slots.clone()));
    if decision.reason.starts_with("force:") {
        let trigger = if auto { "桌面自动调度" } else { "CHECKIN_FORCE=1" };
        println!(
            "{trigger}：调度器原结论为 {}，跳过等待与窗口外跳过，立即尝试签到（目标 {}）。",
            decision.reason.split_once(':').map(|(_, r)| r).unwrap_or(""),
            target_text(&decision)
        );
    }

    if decision.mode == "skip" {
        println!("{}", skip_message(&decision, now, &sched));
        return 0;
    }

    if decision.mode == "wait" {
        let mut executed = false;
        for _ in 0..3 {
            let wait_seconds = decision.wait_seconds.max(0.0);
            println!(
                "北京时间 {} 距目标签到时刻 {} 还有 {} 秒，等待后执行。",
                now_cn().format("%H:%M:%S"),
                target_text(&decision),
                wait_seconds as i64
            );
            let pause = wait_seconds + 1.0;
            std::thread::sleep(Duration::from_secs_f64(pause.max(0.0)));
            decision = decide(&sched, now_cn(), Some(slots.clone()));
            if decision.mode == "run" {
                executed = true;
                break;
            }
            if decision.mode == "wait" && decision.wait_seconds <= 120.0 {
                continue;
            }
            println!(
                "等待结束后重新决策为 {}（{}），按跳过处理（不推送）。",
                decision.mode, decision.reason
            );
            return 0;
        }
        if !executed {
            println!(
                "连续 3 轮等待后仍未到执行点（{}），按跳过处理（不推送）。",
                decision.reason
            );
            return 0;
        }
    }

    let started = now_cn();
    match verify_in_window(
        Some(started),
        Some(sched.window_start),
        Some(sched.window_end),
        0.0,
    ) {
        Ok(_) => {}
        Err(e) => {
            if !force {
                println!("{e}，放弃本次执行（不推送）。");
                return 0;
            }
            if auto {
                println!(
                    "[警告] 桌面自动调度（窗口外）：{e}；当前北京时间 {}，窗口 {}，继续尝试签到。",
                    started.format("%Y-%m-%d %H:%M:%S"),
                    window_text(&sched)
                );
            } else {
                println!(
                    "[警告] 手动强制补签（窗口外）：{e}；当前北京时间 {}，窗口 {}，按 CHECKIN_FORCE=1 继续尝试签到。",
                    started.format("%Y-%m-%d %H:%M:%S"),
                    window_text(&sched)
                );
            }
        }
    }

    let exec_text = started.format("%H:%M:%S").to_string();

    if let Some(vac) = matched_range(&cfg, None) {
        println!("假期中（{vac}），跳过本次签到。今天是 {}。", crate::vacation::today_cn());
        let should_notify = yaml_get(&cfg, "vacation")
            .map(|v| {
                matches!(yaml_get(v, "notify"), Some(Value::Bool(true)))
            })
            .unwrap_or(false);
        if should_notify {
            notify(
                &cfg,
                &format!("智汇福大晚点名：假期中，已跳过（{vac}）"),
                "假期期间自动签到暂停。",
            );
        }
        return 0;
    }

    let fmaa_mode = yaml_get(&cfg, "fmaa")
        .map(|f| yaml_str(f, "mode"))
        .unwrap_or_default();
    if fmaa_mode == "takeover" {
        println!("[FMAA] 完全接管");
        return run_fmaa(&cfg, false);
    }

    let mut token = yaml_get(&cfg, "user")
        .map(|u| yaml_str(u, "token"))
        .unwrap_or_default();
    let mut login_attempts = 0;
    if token.is_empty() {
        match sso_login_with_config(&cfg) {
            Ok(new_token) => {
                token = new_token;
                login_attempts = 1;
                println!("SSO 登录成功，已获取新 token");
                save_token(&cfg, &token);
            }
            Err(exc) => {
                if fallback(&cfg) {
                    println!("[FMAA] 常规登录未完成，启动兜底");
                    return run_fmaa(&cfg, false);
                }
                println!("SSO 登录失败：{}", redacted_login_error(&exc, &cfg));
                return 1;
            }
        }
    }

    match execute_checkin(&mut cfg, token, login_attempts) {
        Err(exc) => {
            if fallback(&cfg) {
                println!("[FMAA] 常规接口异常（CheckinError），启动兜底");
                return run_fmaa(&cfg, false);
            }
            let title = "智汇福大晚点名：签到失败 ❌";
            println!("{title} {exc}");
            notify(
                &cfg,
                title,
                &format!("自动签到失败：{exc}\n执行时刻 {exec_text}，请手动打开 App 签到。"),
            );
            0
        }
        Ok((outcome, ok)) => {
            if outcome == "done" {
                println!("已签到 / 无需操作（不推送，避免每晚重复通知）");
                return 0;
            }
            if !ok && fallback(&cfg) {
                println!("[FMAA] 常规任务未完成（{outcome}），启动兜底");
                return run_fmaa(&cfg, false);
            }
            if outcome == "auth_failed" {
                return 0;
            }
            if outcome == "no_plan" {
                let title = "智汇福大晚点名：服务器暂未返回今日计划";
                println!("{title}");
                let cutoff = chrono::NaiveTime::from_hms_opt(22, 0, 0).unwrap();
                if now_cn().time() < cutoff {
                    notify(
                        &cfg,
                        title,
                        "服务器未返回签到范围或今日计划（可能今日无晚点名），未执行打卡。",
                    );
                } else {
                    println!("（晚间兜底跑：无考勤计划，静默跳过，不重复推送）");
                }
                return 0;
            }
            if outcome == "submitted" {
                if ok {
                    let title = "智汇福大晚点名：签到成功 ✅";
                    println!("{title}");
                    notify(
                        &cfg,
                        title,
                        &format!("今日晚点名已自动签到成功（执行时刻 {exec_text}）。"),
                    );
                } else {
                    let title = "智汇福大晚点名：不在签到范围 ❌";
                    println!("{title}");
                    notify(
                        &cfg,
                        title,
                        &format!("定位校验未命中任何校区，请确认配置的经纬度。（执行时刻 {exec_text}）"),
                    );
                }
            }
            0
        }
    }
}

#[allow(dead_code)]
fn _keep_imports() {
    let _ = _query as fn(&AttnClient, &Value) -> Result<JsonValue, CheckinError>;
    let _ = get_path;
    let _: Option<&Slot> = None;
    let _: Option<LoginError> = None;
}
