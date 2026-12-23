//! 签到时间调度：与 `fzu-auto-checkin-main/src/schedule.py` 逐分支等价。
//! 所有时间一律按北京时间（UTC+8）解释，随机源可注入以便测试重放。

use chrono::{DateTime, Datelike, Duration, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Timelike};
use serde_yaml::Value;


pub const DEFAULT_TIMES: &[&str] = &["21:35"];
pub const DEFAULT_WINDOW_START: &str = "21:00";
pub const DEFAULT_WINDOW_END: &str = "23:59";
pub const DEFAULT_MAX_WAIT_MINUTES: f64 = 12.0;
pub const DEFAULT_TOLERANCE_MINUTES: f64 = 5.0;
pub const MAX_JITTER_REDRAWS: usize = 8;
pub const CLAMP_JITTER_SECONDS: f64 = 60.0;

pub type Moment = DateTime<FixedOffset>;

pub fn tz_cn() -> FixedOffset {
    FixedOffset::east_opt(8 * 3600).expect("valid +08:00 offset")
}

pub fn now_cn() -> Moment {
    chrono::Utc::now().with_timezone(&tz_cn())
}

pub fn to_cn(when: Moment) -> Moment {
    when.with_timezone(&tz_cn())
}

fn as_float(value: Option<&Value>, default: f64) -> f64 {
    let Some(value) = value else { return default };
    if matches!(value, Value::Bool(_) | Value::Null) {
        return default;
    }
    let parsed = match value {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => {
            if s.trim().is_empty() {
                return default;
            }
            s.trim().parse::<f64>().ok()
        }
        _ => None,
    };
    match parsed {
        Some(v) if v.is_finite() => v,
        _ => default,
    }
}

/// 解析 "21:35" / "21:35:00" / "21:35:59" → time；解析失败返回 default。
pub fn parse_hhmm(text: &str, default: Option<NaiveTime>) -> Option<NaiveTime> {
    let raw = text.trim().replace('：', ":");
    if raw.is_empty() {
        return default;
    }
    let parts: Vec<&str> = raw.split(':').collect();
    if parts.len() != 2 && parts.len() != 3 {
        return default;
    }
    let Ok(hour) = parts[0].trim().parse::<i64>() else {
        return default;
    };
    let Ok(minute) = parts[1].trim().parse::<i64>() else {
        return default;
    };
    let second = if parts.len() == 3 {
        match parts[2].trim().parse::<i64>() {
            Ok(v) => v,
            Err(_) => return default,
        }
    } else {
        0
    };
    if !(0..=23).contains(&hour) || !(0..=59).contains(&minute) || !(0..=59).contains(&second) {
        return default;
    }
    NaiveTime::from_hms_opt(hour as u32, minute as u32, second as u32)
}

fn coerce_time(value: &Value) -> Option<NaiveTime> {
    match value {
        Value::String(s) => parse_hhmm(s, None),
        _ => None,
    }
}

fn default_times() -> Vec<NaiveTime> {
    let parsed: Vec<NaiveTime> = DEFAULT_TIMES
        .iter()
        .filter_map(|x| parse_hhmm(x, None))
        .collect();
    if parsed.is_empty() {
        vec![NaiveTime::from_hms_opt(21, 35, 0).unwrap()]
    } else {
        parsed
    }
}

fn schedule_section(cfg: &Value) -> Option<&serde_yaml::Mapping> {
    let root = cfg.as_mapping()?;
    if let Some(checkin) = root.get(Value::String("checkin".into())).and_then(Value::as_mapping) {
        if let Some(nested) = checkin
            .get(Value::String("schedule".into()))
            .and_then(Value::as_mapping)
        {
            return Some(nested);
        }
    }
    if let Some(direct) = root.get(Value::String("schedule".into())).and_then(Value::as_mapping) {
        return Some(direct);
    }
    Some(root)
}

fn parse_times(raw: Option<&Value>) -> Vec<NaiveTime> {
    let items: Vec<&Value> = match raw {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::String(_)) => vec![raw.unwrap()],
        Some(Value::Sequence(seq)) => seq.iter().collect(),
        Some(other) => vec![other],
    };
    let parsed: Vec<NaiveTime> = items
        .into_iter()
        .filter_map(|v| coerce_time(v))
        .collect();
    if parsed.is_empty() {
        default_times()
    } else {
        parsed
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Schedule {
    pub window_start: NaiveTime,
    pub window_end: NaiveTime,
    pub times: Vec<NaiveTime>,
    pub time_jitter_minutes: f64,
    pub max_wait_minutes: f64,
    pub tolerance_minutes: f64,
}

impl Schedule {
    pub fn hhmm_start(&self) -> String {
        self.window_start.format("%H:%M").to_string()
    }
    pub fn hhmm_end(&self) -> String {
        self.window_end.format("%H:%M").to_string()
    }
}

pub fn parse_schedule_config(cfg: &Value) -> Schedule {
    let empty = serde_yaml::Mapping::new();
    let sched = schedule_section(cfg).unwrap_or(&empty);

    let default_start = parse_hhmm(DEFAULT_WINDOW_START, None)
        .unwrap_or_else(|| NaiveTime::from_hms_opt(21, 0, 0).unwrap());
    let default_end = parse_hhmm(DEFAULT_WINDOW_END, None)
        .unwrap_or_else(|| NaiveTime::from_hms_opt(23, 59, 0).unwrap());

    let mut window_start = sched
        .get(Value::String("window_start".into()))
        .and_then(coerce_time)
        .unwrap_or(default_start);
    let mut window_end = sched
        .get(Value::String("window_end".into()))
        .and_then(coerce_time)
        .unwrap_or(default_end);
    if window_end <= window_start {
        println!(
            "schedule 窗口配置无效：window_end {} 不晚于 window_start {}，已回退默认窗口 {}-{}（暂不支持跨日窗口）。",
            window_end.format("%H:%M"),
            window_start.format("%H:%M"),
            DEFAULT_WINDOW_START,
            DEFAULT_WINDOW_END
        );
        window_start = default_start;
        window_end = default_end;
    }

    let get = |key: &str| sched.get(Value::String(key.into()));
    Schedule {
        window_start,
        window_end,
        times: parse_times(get("times")),
        time_jitter_minutes: as_float(get("time_jitter_minutes"), 0.0).max(0.0),
        max_wait_minutes: as_float(get("max_wait_minutes"), DEFAULT_MAX_WAIT_MINUTES).max(0.0),
        tolerance_minutes: as_float(get("tolerance_minutes"), DEFAULT_TOLERANCE_MINUTES).max(0.0),
    }
}

fn effective_end(end: NaiveTime) -> NaiveTime {
    if end.second() == 0 && end.nanosecond() == 0 {
        end.with_second(59)
            .and_then(|t| t.with_nanosecond(999_999_999))
            .unwrap_or(end)
    } else {
        end
    }
}

fn on_day(day: NaiveDate, moment: NaiveTime) -> Moment {
    let naive = NaiveDateTime::new(day, moment);
    tz_cn().from_local_datetime(&naive).single().unwrap()
}

pub fn in_window(when: Moment, start: NaiveTime, end: NaiveTime) -> bool {
    let moment = to_cn(when).time();
    start <= moment && moment <= effective_end(end)
}

pub fn verify_in_window(
    when: Option<Moment>,
    start: Option<NaiveTime>,
    end: Option<NaiveTime>,
    margin_seconds: f64,
) -> Result<Moment, String> {
    let Some(when) = when else {
        return Err("打卡时间为空，无法校验签到窗口".to_string());
    };
    let (Some(start), Some(end)) = (start, end) else {
        return Err("签到窗口配置无效".to_string());
    };
    if in_window(when, start, end) {
        return Ok(when);
    }
    if margin_seconds > 0.0 {
        let moment = to_cn(when);
        let day = moment.date_naive();
        let low = on_day(day, start) - Duration::milliseconds((margin_seconds * 1000.0) as i64);
        let high =
            on_day(day, effective_end(end)) + Duration::milliseconds((margin_seconds * 1000.0) as i64);
        if low <= moment && moment <= high {
            return Ok(when);
        }
    }
    Err(format!(
        "当前时间 {} 不在签到窗口 {}-{} 内",
        to_cn(when).format("%Y-%m-%d %H:%M:%S"),
        start.format("%H:%M"),
        end.format("%H:%M")
    ))
}

#[derive(Debug, Clone)]
pub struct Slot {
    pub configured: NaiveTime,
    pub target: Moment,
    pub valid: bool,
    pub jittered: bool,
    pub clamped: bool,
    pub reason: String,
}

#[derive(Debug, Clone)]
pub struct Decision {
    pub mode: String,
    pub slot: Option<Slot>,
    pub target: Option<Moment>,
    pub wait_seconds: f64,
    pub reason: String,
}

pub trait UniformRng {
    fn uniform(&mut self, low: f64, high: f64) -> f64;
}

pub struct DefaultRng;

impl UniformRng for DefaultRng {
    fn uniform(&mut self, low: f64, high: f64) -> f64 {
        use rand::Rng;
        let mut rng = rand::thread_rng();
        if high <= low {
            low
        } else {
            rng.gen_range(low..=high)
        }
    }
}

fn rng_uniform(rng: &mut dyn UniformRng, low: f64, high: f64) -> f64 {
    rng.uniform(low, high)
}

fn clamp_into_window(target: Moment, day: NaiveDate, start: NaiveTime, end_eff: NaiveTime) -> Moment {
    let low = on_day(day, start);
    let high = on_day(day, end_eff);
    if target < low {
        low
    } else if target > high {
        high
    } else {
        target
    }
}

pub fn plan_slots(sched: &Schedule, now: Moment, rng: &mut dyn UniformRng) -> Vec<Slot> {
    let now = to_cn(now);
    let day = now.date_naive();
    let start = sched.window_start;
    let end_eff = effective_end(sched.window_end);
    let jitter = sched.time_jitter_minutes.max(0.0);
    let mut slots: Vec<Slot> = Vec::new();

    let times = if sched.times.is_empty() {
        default_times()
    } else {
        sched.times.clone()
    };

    for configured in times {
        let base = on_day(day, configured);
        if !in_window(base, start, sched.window_end) {
            slots.push(Slot {
                configured,
                target: base,
                valid: false,
                jittered: false,
                clamped: false,
                reason: "out_of_window".into(),
            });
            continue;
        }
        if jitter <= 0.0 {
            slots.push(Slot {
                configured,
                target: base,
                valid: true,
                jittered: false,
                clamped: false,
                reason: "ok".into(),
            });
            continue;
        }

        let mut target: Option<Moment> = None;
        let mut last = base;
        for _ in 0..=MAX_JITTER_REDRAWS {
            let delta = rng_uniform(rng, -jitter, jitter);
            let candidate = base + Duration::milliseconds((delta * 60_000.0).round() as i64);
            if in_window(candidate, start, sched.window_end) {
                target = Some(candidate);
                break;
            }
            last = candidate;
        }
        if let Some(target) = target {
            slots.push(Slot {
                configured,
                target,
                valid: true,
                jittered: true,
                clamped: false,
                reason: "ok".into(),
            });
            continue;
        }

        let reason;
        let mut target;
        let start_day = on_day(day, start);
        if last < start_day {
            reason = "clamped_low";
            target = start_day
                + Duration::milliseconds(
                    (rng_uniform(rng, 0.0, CLAMP_JITTER_SECONDS) * 1000.0) as i64,
                );
        } else {
            reason = "clamped_high";
            target = on_day(day, end_eff)
                - Duration::milliseconds(
                    (rng_uniform(rng, 0.0, CLAMP_JITTER_SECONDS) * 1000.0) as i64,
                );
        }
        target = clamp_into_window(target, day, start, end_eff);
        slots.push(Slot {
            configured,
            target,
            valid: true,
            jittered: true,
            clamped: true,
            reason: reason.into(),
        });
    }

    slots.sort_by_key(|slot| slot.target);
    slots
}

fn guarded_target(target: Moment, now: Moment, start: NaiveTime, end: NaiveTime) -> Moment {
    if in_window(target, start, end) {
        target
    } else {
        now
    }
}

pub fn resolve_run(
    sched: &Schedule,
    now: Moment,
    rng: Option<&mut dyn UniformRng>,
    slots: Option<Vec<Slot>>,
) -> Decision {
    let now = to_cn(now);
    let start = sched.window_start;
    let end = sched.window_end;

    if !in_window(now, start, end) {
        return Decision {
            mode: "skip".into(),
            slot: None,
            target: None,
            wait_seconds: 0.0,
            reason: "out_of_window".into(),
        };
    }

    let owned_slots;
    let slots_ref: &[Slot] = match slots {
        Some(s) => {
            owned_slots = s;
            &owned_slots
        }
        None => {
            let mut default_rng = DefaultRng;
            let r = match rng {
                Some(r) => r,
                None => &mut default_rng,
            };
            owned_slots = plan_slots(sched, now, r);
            &owned_slots
        }
    };

    let usable: Vec<&Slot> = slots_ref.iter().filter(|s| s.valid).collect();
    if usable.is_empty() {
        return Decision {
            mode: "run".into(),
            slot: None,
            target: Some(now),
            wait_seconds: 0.0,
            reason: "no_slot_fallback".into(),
        };
    }

    let max_wait_seconds = sched.max_wait_minutes.max(0.0) * 60.0;
    let tolerance_seconds = sched.tolerance_minutes.max(0.0) * 60.0;

    let touched: Vec<&&Slot> = usable
        .iter()
        .filter(|s| {
            s.target <= now
                && (now - s.target).num_milliseconds() as f64 / 1000.0 <= tolerance_seconds + 1e-9
        })
        .collect();
    if !touched.is_empty() {
        let nearest = touched.into_iter().max_by_key(|s| s.target).unwrap();
        let target = guarded_target(nearest.target, now, start, end);
        return Decision {
            mode: "run".into(),
            slot: Some((*nearest).clone()),
            target: Some(target),
            wait_seconds: 0.0,
            reason: "on_target".into(),
        };
    }

    let future: Vec<&&Slot> = usable.iter().filter(|s| s.target >= now).collect();
    if !future.is_empty() {
        let nearest = future.into_iter().min_by_key(|s| s.target).unwrap();
        let wait_seconds = (nearest.target - now).num_milliseconds() as f64 / 1000.0;
        let target = guarded_target(nearest.target, now, start, end);
        if wait_seconds <= max_wait_seconds + 1e-9 {
            return Decision {
                mode: "wait".into(),
                slot: Some((*nearest).clone()),
                target: Some(target),
                wait_seconds,
                reason: "wait_until_target".into(),
            };
        }
        return Decision {
            mode: "skip".into(),
            slot: Some((*nearest).clone()),
            target: Some(target),
            wait_seconds: 0.0,
            reason: "wait_too_long".into(),
        };
    }

    let latest = usable.iter().max_by_key(|s| s.target).unwrap();
    let target = guarded_target(latest.target, now, start, end);
    Decision {
        mode: "run".into(),
        slot: Some((**latest).clone()),
        target: Some(target),
        wait_seconds: 0.0,
        reason: "late_fallback".into(),
    }
}

/// 供配置/计划任务使用的时刻解析：接受 HH:MM 或 HH:MM:SS。
pub fn as_clock(value: &str) -> Option<NaiveTime> {
    let text = value.trim().replace('：', ":");
    parse_hhmm(&text, None)
}

pub fn day_of(when: Moment) -> NaiveDate {
    to_cn(when).date_naive()
}

pub fn weekday_cn(when: Moment) -> &'static str {
    match to_cn(when).weekday().number_from_monday() {
        1 => "星期一",
        2 => "星期二",
        3 => "星期三",
        4 => "星期四",
        5 => "星期五",
        6 => "星期六",
        _ => "星期日",
    }
}

#[allow(dead_code)]
pub fn _slot_debug(slot: &Slot) -> String {
    format!(
        "configured={} target={} valid={} jittered={} clamped={} reason={}",
        slot.configured, slot.target, slot.valid, slot.jittered, slot.clamped, slot.reason
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_yaml::Value;

    struct SeqRng(Vec<f64>, usize);
    impl UniformRng for SeqRng {
        fn uniform(&mut self, _low: f64, _high: f64) -> f64 {
            let v = self.0[self.1 % self.0.len()];
            self.1 += 1;
            v
        }
    }

    fn sched(times: &[&str], jitter: f64, max_wait: f64, tolerance: f64) -> Schedule {
        let mut m = serde_yaml::Mapping::new();
        m.insert("window_start".into(), Value::String("21:00".into()));
        m.insert("window_end".into(), Value::String("23:59".into()));
        m.insert(
            "times".into(),
            Value::Sequence(times.iter().map(|t| Value::String((*t).into())).collect()),
        );
        m.insert("time_jitter_minutes".into(), Value::from(jitter));
        m.insert("max_wait_minutes".into(), Value::from(max_wait));
        m.insert("tolerance_minutes".into(), Value::from(tolerance));
        parse_schedule_config(&Value::Mapping(m))
    }

    fn at(day: u32, hour: u32, min: u32) -> Moment {
        let naive = NaiveDate::from_ymd_opt(2026, 12, day)
            .unwrap()
            .and_hms_opt(hour, min, 0)
            .unwrap();
        tz_cn().from_local_datetime(&naive).single().unwrap()
    }

    #[test]
    fn parse_hhmm_accepts_fullwidth_and_seconds() {
        assert_eq!(
            parse_hhmm(" 21：35 ", None),
            NaiveTime::from_hms_opt(21, 35, 0)
        );
        assert_eq!(
            parse_hhmm("21:35:59", None),
            NaiveTime::from_hms_opt(21, 35, 59)
        );
        assert_eq!(parse_hhmm("24:00", None), None);
    }

    #[test]
    fn defaults_when_missing() {
        let s = parse_schedule_config(&Value::Mapping(Default::default()));
        assert_eq!(s.window_start, NaiveTime::from_hms_opt(21, 0, 0).unwrap());
        assert_eq!(s.window_end, NaiveTime::from_hms_opt(23, 59, 0).unwrap());
        assert_eq!(s.times, vec![NaiveTime::from_hms_opt(21, 35, 0).unwrap()]);
        assert_eq!(s.max_wait_minutes, 12.0);
        assert_eq!(s.tolerance_minutes, 5.0);
    }

    #[test]
    fn window_end_includes_235959() {
        let start = NaiveTime::from_hms_opt(21, 0, 0).unwrap();
        let end = NaiveTime::from_hms_opt(23, 59, 0).unwrap();
        assert!(in_window(at(14, 23, 59) + Duration::seconds(59), start, end));
        assert!(!in_window(at(15, 0, 0), start, end));
    }

    #[test]
    fn touched_preferred_over_future_too_long() {
        let s = sched(&["21:35", "21:50"], 0.0, 12.0, 5.0);
        let d = resolve_run(&s, at(14, 21, 37), None, None);
        assert_eq!(d.mode, "run");
        assert_eq!(d.reason, "on_target");
    }

    #[test]
    fn waits_when_within_max_wait() {
        let s = sched(&["21:35"], 0.0, 12.0, 5.0);
        let d = resolve_run(&s, at(14, 21, 30), None, None);
        assert_eq!(d.mode, "wait");
        assert_eq!(d.reason, "wait_until_target");
        assert!((d.wait_seconds - 300.0).abs() < 1e-6);
    }

    #[test]
    fn skip_when_wait_too_long() {
        let s = sched(&["21:35"], 0.0, 12.0, 5.0);
        let d = resolve_run(&s, at(14, 21, 20), None, None);
        assert_eq!(d.mode, "skip");
        assert_eq!(d.reason, "wait_too_long");
    }

    #[test]
    fn late_fallback_inside_window() {
        let s = sched(&["21:35"], 0.0, 12.0, 5.0);
        let d = resolve_run(&s, at(14, 22, 0), None, None);
        assert_eq!(d.mode, "run");
        assert_eq!(d.reason, "late_fallback");
    }

    #[test]
    fn out_of_window_skips() {
        let s = sched(&["21:35"], 0.0, 12.0, 5.0);
        let d = resolve_run(&s, at(14, 20, 59), None, None);
        assert_eq!(d.mode, "skip");
        assert_eq!(d.reason, "out_of_window");
    }

    #[test]
    fn jitter_clamped_into_window() {
        let s = sched(&["21:00"], 20.0, 12.0, 5.0);
        let mut rng = SeqRng(vec![-1.0; 8], 0);
        let slots = plan_slots(&s, at(14, 20, 0), &mut rng);
        assert_eq!(slots.len(), 1);
        assert!(slots[0].clamped);
        assert_eq!(slots[0].reason, "clamped_low");
        assert!(in_window(
            slots[0].target,
            s.window_start,
            s.window_end
        ));
    }
}
