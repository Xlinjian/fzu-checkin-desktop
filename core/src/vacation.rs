//! 假期跳过：与 `fzu-auto-checkin-main/src/vacation.py` 等价。

use chrono::{Datelike, FixedOffset, NaiveDate, Utc};
use serde_yaml::Value;

use crate::value::{yaml_bool, yaml_get, yaml_str};

fn tz_cn() -> FixedOffset {
    FixedOffset::east_opt(8 * 3600).unwrap()
}

pub fn today_cn() -> NaiveDate {
    Utc::now().with_timezone(&tz_cn()).date_naive()
}

fn parse_date(text: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(text.trim(), "%Y-%m-%d").ok()
}

/// 命中假期返回区间名，否则 None。
pub fn matched_range(cfg: &Value, today: Option<NaiveDate>) -> Option<String> {
    let vacation = yaml_get(cfg, "vacation")?;
    if let Some(Value::Bool(false)) = yaml_get(vacation, "enabled") {
        return None;
    }
    let today = today.unwrap_or_else(today_cn);
    let ranges = yaml_get(vacation, "skip_ranges")
        .and_then(Value::as_sequence)
        .cloned()
        .unwrap_or_default();
    for r in ranges {
        if !r.is_mapping() {
            continue;
        }
        let start = yaml_str(&r, "start");
        let end = yaml_str(&r, "end");
        let (Some(start), Some(end)) = (
            parse_date(&start),
            parse_date(&end),
        ) else {
            continue;
        };
        if start <= today && today <= end {
            let name = yaml_str(&r, "name").trim().to_string();
            return Some(if name.is_empty() {
                format!("{start} ~ {end}")
            } else {
                name
            });
        }
    }
    None
}

#[allow(dead_code)]
pub fn vacation_enabled(cfg: &Value) -> bool {
    yaml_bool(cfg, "vacation", true)
}

#[allow(dead_code)]
pub fn today_year() -> i32 {
    today_cn().year()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_inclusive_range() {
        let cfg: Value = serde_yaml::from_str(
            r#"
vacation:
  enabled: true
  skip_ranges:
    - name: 寒假
      start: "2027-01-23"
      end: "2027-02-21"
"#,
        )
        .unwrap();
        let day = NaiveDate::from_ymd_opt(2027, 1, 23).unwrap();
        assert_eq!(matched_range(&cfg, Some(day)).as_deref(), Some("寒假"));
        let day = NaiveDate::from_ymd_opt(2027, 2, 21).unwrap();
        assert_eq!(matched_range(&cfg, Some(day)).as_deref(), Some("寒假"));
        let day = NaiveDate::from_ymd_opt(2027, 2, 22).unwrap();
        assert_eq!(matched_range(&cfg, Some(day)), None);
    }

    #[test]
    fn disabled_ignores_ranges() {
        let cfg: Value = serde_yaml::from_str(
            r#"
vacation:
  enabled: false
  skip_ranges:
    - name: 寒假
      start: "2027-01-23"
      end: "2027-02-21"
"#,
        )
        .unwrap();
        let day = NaiveDate::from_ymd_opt(2027, 1, 25).unwrap();
        assert_eq!(matched_range(&cfg, Some(day)), None);
    }
}
