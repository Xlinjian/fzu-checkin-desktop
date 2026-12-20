//! 从福州大学教务处校历通知中提取寒假、暑假日期，
//! 对应 `desktop/academic_calendar.py`。

use std::fmt;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::NaiveDate;
use regex::Regex;
use url::Url;

pub const CALENDAR_INDEX_URL: &str = "https://jwch.fzu.edu.cn/jxtz/jxyx.htm";

#[derive(Debug, Clone)]
pub struct CalendarError(pub String);

impl fmt::Display for CalendarError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}
impl std::error::Error for CalendarError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Holiday {
    pub name: String,
    pub start: NaiveDate,
    pub end: NaiveDate,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcademicCalendar {
    pub title: String,
    pub source_url: String,
    pub holidays: Vec<Holiday>,
}

fn decode_bytes(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_string(),
        Err(_) => {
            // 页面可能是 GB18030/GBK
            let (decoded, _, _) = encoding_rs::GB18030.decode(bytes);
            decoded.to_string()
        }
    }
}

fn get(url: &str, timeout: f64) -> Result<String, CalendarError> {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let separator = if url.contains('?') { '&' } else { '?' };
    let target = format!("{url}{separator}_fzu_calendar={millis}");
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs_f64(timeout.max(0.1)))
        .build()
        .map_err(|e| CalendarError(format!("无法访问福州大学教务处：{e}")))?;
    let response = client
        .get(&target)
        .header("User-Agent", "Mozilla/5.0 FZU-Desktop-Calendar")
        .header("Cache-Control", "no-cache")
        .send()
        .map_err(|e| CalendarError(format!("无法访问福州大学教务处：{e}")))?;
    let status = response.status();
    if !status.is_success() {
        return Err(CalendarError(format!(
            "无法访问福州大学教务处：HTTP {}",
            status.as_u16()
        )));
    }
    let bytes = response
        .bytes()
        .map_err(|e| CalendarError(format!("无法访问福州大学教务处：{e}")))?;
    Ok(decode_bytes(&bytes))
}

fn plain_text(source: &str) -> String {
    let script_re = Regex::new(r"(?is)<script\b[^>]*>.*?</script\s*>").unwrap();
    let without_script = script_re.replace_all(source, " ");
    let style_re = Regex::new(r"(?is)<style\b[^>]*>.*?</style\s*>").unwrap();
    let without_style = style_re.replace_all(&without_script, " ");
    let tag_re = Regex::new(r"(?s)<[^>]+>").unwrap();
    let without_tags = tag_re.replace_all(&without_style, " ");
    let decoded = html_escape::decode_html_entities(&without_tags);
    Regex::new(r"\s+")
        .unwrap()
        .replace_all(&decoded, " ")
        .trim()
        .to_string()
}

fn find_calendar_url(index_html: &str) -> Option<String> {
    let base = Url::parse(CALENDAR_INDEX_URL).ok()?;
    let anchor_re = Regex::new(r#"(?is)<a\b[^>]*href=["']([^"']+)["'][^>]*>(.*?)</a>"#).unwrap();
    let years_re = Regex::new(r"(20\d{2})\s*[—–－-]\s*(20\d{2})\s*学年").unwrap();
    let mut candidates: Vec<(i32, String)> = Vec::new();
    for caps in anchor_re.captures_iter(index_html) {
        let href = &caps[1];
        let title = plain_text(&caps[2]);
        if !title.contains("校历") {
            continue;
        }
        if let Some(years) = years_re.captures(&title) {
            if let Ok(year) = years[1].parse::<i32>() {
                if let Ok(url) = base.join(html_escape::decode_html_entities(href).as_ref()) {
                    candidates.push((year, url.to_string()));
                }
            }
        }
    }
    candidates
        .into_iter()
        .max_by_key(|(year, _)| *year)
        .map(|(_, url)| url)
}

fn pagination_urls(index_html: &str) -> Vec<String> {
    let prefix = CALENDAR_INDEX_URL
        .rsplit_once('/')
        .map(|(base, _)| format!("{base}/"))
        .unwrap_or_default();
    let base = Url::parse(CALENDAR_INDEX_URL).ok();
    let href_re = Regex::new(r#"(?is)<a\b[^>]*href=["']([^"']+)["']"#).unwrap();
    let mut urls: Vec<String> = Vec::new();
    for caps in href_re.captures_iter(index_html) {
        let decoded = html_escape::decode_html_entities(&caps[1]).to_string();
        let joined = match base.as_ref().and_then(|b| b.join(&decoded).ok()) {
            Some(url) => url.to_string(),
            None => continue,
        };
        if joined.starts_with(&prefix) && joined != CALENDAR_INDEX_URL && !urls.contains(&joined) {
            urls.push(joined);
        }
    }
    urls
}

fn latest_calendar_url(timeout: f64) -> Result<String, CalendarError> {
    let mut pending: Vec<String> = vec![CALENDAR_INDEX_URL.to_string()];
    let mut visited: Vec<String> = Vec::new();
    while !pending.is_empty() {
        let url = pending.remove(0);
        if visited.contains(&url) {
            continue;
        }
        visited.push(url.clone());
        let source = get(&url, timeout)?;
        if let Some(calendar_url) = find_calendar_url(&source) {
            return Ok(calendar_url);
        }
        pending.extend(pagination_urls(&source));
    }
    Err(CalendarError(
        "教务处校历列表中未找到新学年校历，请稍后重试或检查页面是否改版。".into(),
    ))
}

fn parse_holiday(text: &str, label: &str, default_year: i32) -> Result<Holiday, CalendarError> {
    let pattern = format!(
        r"(?:(20\d{{2}})年\s*)?(\d{{1,2}})月\s*(\d{{1,2}})日至(?:(20\d{{2}})年\s*)?(\d{{1,2}})月\s*(\d{{1,2}})日\s*放?{label}"
    );
    let re = Regex::new(&pattern).map_err(|e| CalendarError(e.to_string()))?;
    let Some(caps) = re.captures(text) else {
        return Err(CalendarError(format!(
            "校历正文中未找到{label}日期，页面格式可能已变化。"
        )));
    };
    let int = |idx: usize| -> Option<i32> { caps.get(idx).and_then(|m| m.as_str().parse().ok()) };
    let start_year = int(1).or_else(|| int(4)).unwrap_or(default_year);
    let start_month = int(2).unwrap_or(1);
    let start_day = int(3).unwrap_or(1);
    let end_year = int(4).or_else(|| int(1)).unwrap_or(default_year);
    let end_month = int(5).unwrap_or(1);
    let end_day = int(6).unwrap_or(1);
    let start = NaiveDate::from_ymd_opt(start_year, start_month as u32, start_day as u32)
        .ok_or_else(|| CalendarError(format!("校历中的{label}日期无效。")))?;
    let end = NaiveDate::from_ymd_opt(end_year, end_month as u32, end_day as u32)
        .ok_or_else(|| CalendarError(format!("校历中的{label}日期无效。")))?;
    if end < start {
        return Err(CalendarError(format!(
            "校历中的{label}结束日期早于开始日期。"
        )));
    }
    Ok(Holiday {
        name: label.to_string(),
        start,
        end,
    })
}

/// 读取最新校历通知；失败时明确报错，不猜测日期。
pub fn fetch_fzu_holidays(timeout: f64) -> Result<AcademicCalendar, CalendarError> {
    let calendar_url = latest_calendar_url(timeout)?;
    let calendar_html = get(&calendar_url, timeout)?;
    let text = plain_text(&calendar_html);
    let title_re = Regex::new(
        r"福州大学关于印发(20\d{2})\s*[—–－-]\s*(20\d{2})学年校历的通知",
    )
    .unwrap();
    let (first_year, second_year, title) = if let Some(caps) = title_re.captures(&text) {
        let first: i32 = caps[1].parse().unwrap_or(0);
        let second: i32 = caps[2].parse().unwrap_or(0);
        (
            first,
            second,
            format!("福州大学 {first}—{second} 学年校历"),
        )
    } else {
        let year = chrono::Utc::now()
            .with_timezone(&chrono::FixedOffset::east_opt(8 * 3600).unwrap())
            .format("%Y")
            .to_string()
            .parse::<i32>()
            .unwrap_or(2026);
        (year, year, "福州大学学年校历".to_string())
    };
    let winter = parse_holiday(&text, "寒假", first_year)?;
    let summer = parse_holiday(&text, "暑假", second_year)?;
    Ok(AcademicCalendar {
        title,
        source_url: calendar_url,
        holidays: vec![winter, summer],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_calendar_url_and_holidays() {
        let html = r#"<a href="/info/1.htm"><span>福州大学关于印发2026—2027学年校历的通知</span></a>"#;
        let url = find_calendar_url(html).unwrap();
        assert!(url.ends_with("/info/1.htm"));
        let text = plain_text(
            "2026年1月23日至2027年2月21日放寒假，2027年7月3日至2027年8月29日放暑假。",
        );
        let winter = parse_holiday(&text, "寒假", 2026).unwrap();
        assert_eq!(winter.start, NaiveDate::from_ymd_opt(2026, 1, 23).unwrap());
        assert_eq!(winter.end, NaiveDate::from_ymd_opt(2027, 2, 21).unwrap());
    }
}
