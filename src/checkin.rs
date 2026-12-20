//! 晚点名签到客户端（接口版），对应 `fzu-auto-checkin-main/src/checkin.py`。
//! AES-128-CBC(key=iv="apexinfoapexinfo")、位置抖动/位置池、迟到判定全部保持原语义。

use std::fmt;
use std::time::Duration;

use aes::cipher::{block_padding::Pkcs7, BlockDecryptMut, BlockEncryptMut, KeyInit, KeyIvInit};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use chrono::{FixedOffset, TimeZone, Timelike};
use serde_json::{json, Value as JsonValue};
use serde_yaml::Value;

use crate::schedule::UniformRng;
use crate::value::{yaml_get, yaml_to_text};

type Aes128CbcEnc = cbc::Encryptor<aes::Aes128>;
type Aes128CbcDec = cbc::Decryptor<aes::Aes128>;
type Aes128EcbEnc = ecb::Encryptor<aes::Aes128>;

pub const BASE_URL: &str = "https://yzsxg.fzu.edu.cn";
pub const API_PREFIX: &str = "/livecloud/project/fzu/attn";
pub const AES_KEY: &[u8; 16] = b"apexinfoapexinfo";
pub const DEFAULT_JITTER_RADIUS_M: f64 = 200.0;
pub const JITTER_MAX_ATTEMPTS: usize = 3;
pub const UA: &str = "Mozilla/5.0 (Linux; Android 13) AppleWebKit/537.36 Chrome/120 Mobile Safari/537.36";

const CAMPUS_TAG: &str = "旗山校区";
const NEAR_SEP: &str = "靠近";
const ADMIN_HEADS: [&str; 3] = ["福建省", "福州市", "闽侯县"];
const MERGE_MIN: usize = 4;
const DUP_MIN: usize = 3;

#[derive(Debug, Clone)]
pub enum CheckinError {
    Http { status: u16, body: String, url: String },
    Api(String),
    Location(String),
    Network(String),
    Json(String),
    Other(String),
}

impl fmt::Display for CheckinError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CheckinError::Http { status, body, .. } => {
                write!(f, "HTTP {status}: {}", body.chars().take(300).collect::<String>())
            }
            CheckinError::Api(m) | CheckinError::Location(m) | CheckinError::Network(m)
            | CheckinError::Json(m) | CheckinError::Other(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for CheckinError {}

impl CheckinError {
    pub fn is_login_required(&self) -> bool {
        match self {
            CheckinError::Http { body, .. } => body.contains("请先登录"),
            _ => false,
        }
    }
    pub fn is_http(&self) -> bool {
        matches!(self, CheckinError::Http { .. })
    }
}

// ============ 加解密 ============

pub fn encrypt_value(obj: &JsonValue) -> String {
    let data = match obj {
        JsonValue::String(s) => s.clone(),
        other => serde_json::to_string(other).unwrap_or_else(|_| "null".into()),
    };
    let mut buf = data.into_bytes();
    let msg_len = buf.len();
    buf.resize(msg_len + 16, 0);
    let encrypted = Aes128CbcEnc::new(AES_KEY.into(), AES_KEY.into())
        .encrypt_padded_mut::<Pkcs7>(&mut buf, msg_len)
        .expect("buffer has enough space");
    B64.encode(encrypted)
}

pub fn encrypt_text(text: &str) -> String {
    encrypt_value(&JsonValue::String(text.to_string()))
}

pub fn decrypt(b64text: &str) -> Result<String, CheckinError> {
    let raw = B64
        .decode(b64text.trim())
        .map_err(|e| CheckinError::Other(format!("Base64 解码失败：{e}")))?;
    if raw.is_empty() || raw.len() % 16 != 0 {
        return Err(CheckinError::Other("密文长度无效".into()));
    }
    let decrypted = Aes128CbcDec::new(AES_KEY.into(), AES_KEY.into())
        .decrypt_padded_vec_mut::<Pkcs7>(&raw)
        .map_err(|e| CheckinError::Other(format!("解密失败：{e}")))?;
    String::from_utf8(decrypted).map_err(|e| CheckinError::Other(format!("解密内容不是 UTF-8：{e}")))
}

/// 登录页密码字段：AES-128-ECB(croypto_base64_key, PKCS7, UTF-8) → Base64。
pub fn encrypt_ecb(key_b64: &str, plain: &str) -> Result<String, String> {
    let key = B64.decode(key_b64).map_err(|e| format!("croypto 解码失败：{e}"))?;
    if key.is_empty() {
        return Err("croypto 为空".into());
    }
    let mut buf = plain.as_bytes().to_vec();
    let msg_len = buf.len();
    buf.resize(msg_len + 16, 0);
    let encrypted = Aes128EcbEnc::new_from_slice(&key)
        .map_err(|e| format!("croypto 密钥长度无效：{e}"))?
        .encrypt_padded_mut::<Pkcs7>(&mut buf, msg_len)
        .map_err(|e| format!("密码加密失败：{e}"))?;
    Ok(B64.encode(encrypted))
}

// ============ 打卡坐标抖动 ============

pub fn meters_per_degree(latitude: f64) -> (f64, f64) {
    let phi = latitude.to_radians();
    let m_per_lat = 111132.92 - 559.82 * (2.0 * phi).cos() + 1.175 * (4.0 * phi).cos();
    let m_per_lon = 111412.84 * phi.cos() - 93.5 * (3.0 * phi).cos();
    (m_per_lat, m_per_lon.max(1e-9))
}

pub fn jitter_location(
    longitude: f64,
    latitude: f64,
    radius_m: f64,
    rng: &mut dyn UniformRng,
) -> (f64, f64) {
    if radius_m <= 0.0 || radius_m.is_nan() {
        return (longitude, latitude);
    }
    let r = radius_m * rng.uniform(0.0, 1.0).sqrt();
    let theta = rng.uniform(0.0, 2.0 * std::f64::consts::PI);
    let north_m = r * theta.cos();
    let east_m = r * theta.sin();
    let (m_per_lat, m_per_lon) = meters_per_degree(latitude);
    (
        longitude + east_m / m_per_lon,
        latitude + north_m / m_per_lat,
    )
}

// ============ 位置配置解析 ============

fn coordinate_error(where_: &str, value: Option<&Value>) -> CheckinError {
    let shown = match value {
        None | Some(Value::Null) => "空（未配置）".to_string(),
        Some(Value::String(s)) if s.trim().is_empty() => "空（未配置）".to_string(),
        Some(v) => format!("{v:?}"),
    };
    CheckinError::Location(format!(
        "checkin 未配置有效坐标：{where_} 的值是{shown}。请修改 config.yaml 的 checkin 段，填高德坐标拾取器（https://lbs.amap.com/tools/picker）复制来的数字，如 longitude: \"119.20463\" / latitude: \"26.04920\"；也可以改用 checkin.locations 位置池，在每一项里分别填写 longitude / latitude。"
    ))
}

fn parse_coordinate(value: Option<&Value>, where_: &str) -> Result<f64, CheckinError> {
    let Some(value) = value else {
        return Err(coordinate_error(where_, None));
    };
    match value {
        Value::Null | Value::Bool(_) => Err(coordinate_error(where_, Some(value))),
        Value::Number(n) => n
            .as_f64()
            .ok_or_else(|| coordinate_error(where_, Some(value))),
        Value::String(s) => {
            let text = s.trim();
            if text.is_empty() {
                return Err(coordinate_error(where_, Some(value)));
            }
            text.parse::<f64>()
                .map_err(|_| coordinate_error(where_, Some(value)))
        }
        _ => Err(coordinate_error(where_, Some(value))),
    }
}

fn translate_invisible(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\u{200b}' | '\u{feff}' | '\u{00a0}' | '\u{3000}' => ' ',
            other => other,
        })
        .collect()
}

pub fn normalize_actual_location(raw: &str) -> String {
    let cleaned = translate_invisible(raw);
    let text = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        return String::new();
    }
    let tagged = text.starts_with(CAMPUS_TAG);
    let mut body = if tagged {
        text[CAMPUS_TAG.len()..].trim().to_string()
    } else {
        text.clone()
    };
    if body.starts_with(CAMPUS_TAG) {
        body = body[CAMPUS_TAG.len()..].trim().to_string();
    }
    let body = collapse_adjacent_repeat(&merge_near(&body)).trim().to_string();
    if body.is_empty() {
        return if tagged {
            CAMPUS_TAG.to_string()
        } else {
            String::new()
        };
    }
    if tagged || ADMIN_HEADS.iter().any(|head| body.starts_with(head)) {
        format!("{CAMPUS_TAG} {body}")
    } else {
        body
    }
}

fn merge_near(text: &str) -> String {
    let parts: Vec<&str> = text.split(NEAR_SEP).collect();
    if parts.len() < 2 {
        return text.to_string();
    }
    let mut merged = parts[0].trim().to_string();
    for part in &parts[1..] {
        merged = merge_head_tail(&merged, part.trim());
    }
    merged
}

fn merge_head_tail(head: &str, tail: &str) -> String {
    if tail.is_empty() {
        return head.to_string();
    }
    if head.is_empty() {
        return tail.to_string();
    }
    if head.contains(tail) {
        return head.to_string();
    }
    if tail.contains(head) {
        return tail.to_string();
    }
    let h: Vec<char> = head.chars().collect();
    let t: Vec<char> = tail.chars().collect();
    let max_k = h.len().min(t.len());
    for k in (MERGE_MIN..=max_k).rev() {
        if h[h.len() - k..] == t[..k] {
            let suffix: String = t[k..].iter().collect();
            return format!("{head}{suffix}");
        }
    }
    format!("{head}{NEAR_SEP}{tail}")
}

fn collapse_adjacent_repeat(text: &str) -> String {
    let mut chars: Vec<char> = text.chars().collect();
    loop {
        let mut cut: Option<(usize, usize)> = None;
        'outer: for i in 0..chars.len() {
            let max_k = (chars.len() - i) / 2;
            if max_k < DUP_MIN {
                continue;
            }
            for k in (DUP_MIN..=max_k).rev() {
                if chars[i..i + k] == chars[i + k..i + 2 * k] {
                    cut = Some((i, k));
                    break 'outer;
                }
            }
        }
        let Some((i, k)) = cut else {
            return chars.into_iter().collect();
        };
        chars.drain(i + k..i + 2 * k);
    }
}

fn actual_location_text(value: Option<&Value>, fallback: &str) -> String {
    let Some(value) = value else {
        return fallback.to_string();
    };
    if value.is_null() {
        return fallback.to_string();
    }
    let text = normalize_actual_location(&yaml_to_text(value));
    if text.is_empty() {
        fallback.to_string()
    } else {
        text
    }
}

fn location_weight(value: Option<&Value>) -> f64 {
    let Some(value) = value else {
        return 1.0;
    };
    match value {
        Value::Bool(_) | Value::Null => 1.0,
        Value::Number(n) => n.as_f64().filter(|w| *w > 0.0).unwrap_or(1.0),
        Value::String(s) => {
            let text = s.trim();
            if text.is_empty() {
                return 1.0;
            }
            text.parse::<f64>().ok().filter(|w| *w > 0.0).unwrap_or(1.0)
        }
        _ => 1.0,
    }
}

/// 本次打卡的位置抖动半径（米），0 表示不抖动。
pub fn get_jitter_radius(cfg: &Value) -> f64 {
    let Some(checkin) = yaml_get(cfg, "checkin") else {
        return DEFAULT_JITTER_RADIUS_M;
    };
    for key in ["location_jitter_m", "jitter_radius_m"] {
        let Some(raw) = yaml_get(checkin, key) else {
            continue;
        };
        if raw.is_null() {
            continue;
        }
        if let Value::String(s) = raw {
            if s.trim().is_empty() {
                continue;
            }
        }
        if raw.is_bool() {
            return DEFAULT_JITTER_RADIUS_M;
        }
        let radius_m = match raw {
            Value::Number(n) => n.as_f64(),
            Value::String(s) => s.trim().parse::<f64>().ok(),
            _ => None,
        };
        let Some(radius_m) = radius_m else {
            return DEFAULT_JITTER_RADIUS_M;
        };
        if radius_m < 0.0 {
            println!(
                "checkin.{key} 写成了负数（{}），已按默认 {:.0}m 处理；关闭位置抖动请显式写 0。",
                yaml_to_text(raw),
                DEFAULT_JITTER_RADIUS_M
            );
            return DEFAULT_JITTER_RADIUS_M;
        }
        return radius_m;
    }
    DEFAULT_JITTER_RADIUS_M
}

#[derive(Debug, Clone)]
pub struct Location {
    pub longitude: f64,
    pub latitude: f64,
    pub actual_location: String,
    pub label: String,
}

pub fn resolve_location(cfg: &Value, rng: Option<&mut dyn UniformRng>) -> Result<Location, CheckinError> {
    let checkin = yaml_get(cfg, "checkin");
    if let Some(pool) = checkin
        .and_then(|c| yaml_get(c, "locations"))
        .and_then(Value::as_sequence)
        .filter(|p| !p.is_empty())
    {
        return location_from_pool(pool, checkin.unwrap(), rng);
    }
    location_from_single(checkin)
}

fn location_from_single(checkin: Option<&Value>) -> Result<Location, CheckinError> {
    let checkin = checkin.unwrap_or(&Value::Null);
    Ok(Location {
        longitude: parse_coordinate(yaml_get(checkin, "longitude"), "checkin.longitude")?,
        latitude: parse_coordinate(yaml_get(checkin, "latitude"), "checkin.latitude")?,
        actual_location: actual_location_text(yaml_get(checkin, "actual_location"), ""),
        label: "single".into(),
    })
}

fn location_from_pool(
    pool: &[Value],
    checkin: &Value,
    rng: Option<&mut dyn UniformRng>,
) -> Result<Location, CheckinError> {
    struct Candidate {
        index: usize,
        longitude: f64,
        latitude: f64,
        weight: f64,
        actual_location: Option<Value>,
    }
    let mut candidates = Vec::new();
    for (index, item) in pool.iter().enumerate() {
        let where_ = format!("checkin.locations[{index}]");
        if !item.is_mapping() {
            return Err(CheckinError::Location(format!(
                "checkin 未配置有效坐标：{where_} 不是键值对。请照 config.example.yaml 里 checkin.locations 的示例，在 config.yaml 中写成 - longitude / latitude / actual_location / weight 这样的子项。"
            )));
        }
        candidates.push(Candidate {
            index,
            longitude: parse_coordinate(
                yaml_get(item, "longitude"),
                &format!("{where_}.longitude"),
            )?,
            latitude: parse_coordinate(
                yaml_get(item, "latitude"),
                &format!("{where_}.latitude"),
            )?,
            weight: location_weight(yaml_get(item, "weight")),
            actual_location: yaml_get(item, "actual_location").cloned(),
        });
    }
    let total: f64 = candidates.iter().map(|c| c.weight).sum();
    let mut default_rng = crate::schedule::DefaultRng;
    let chooser = rng.unwrap_or(&mut default_rng);
    let point = chooser.uniform(0.0, 1.0) * total;
    let mut chosen_idx = candidates.len() - 1;
    let mut cursor = 0.0;
    for (i, candidate) in candidates.iter().enumerate() {
        cursor += candidate.weight;
        if point < cursor {
            chosen_idx = i;
            break;
        }
    }
    let chosen = &candidates[chosen_idx];
    let default_text = actual_location_text(yaml_get(checkin, "actual_location"), "");
    Ok(Location {
        longitude: chosen.longitude,
        latitude: chosen.latitude,
        actual_location: actual_location_text(chosen.actual_location.as_ref(), &default_text),
        label: format!("locations[{}]", chosen.index),
    })
}

// ============ URL 编码与时间 ============

fn percent_encode_all(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.as_bytes() {
        let c = *byte as char;
        if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~') {
            out.push(c);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

pub fn beijing_now(ts_ms: Option<i64>) -> chrono::DateTime<FixedOffset> {
    let tz = FixedOffset::east_opt(8 * 3600).unwrap();
    match ts_ms {
        Some(ms) => chrono::Utc
            .timestamp_millis_opt(ms)
            .single()
            .map(|dt| dt.with_timezone(&tz))
            .unwrap_or_else(crate::schedule::now_cn),
        None => chrono::Utc::now().with_timezone(&tz),
    }
}

// ============ 客户端 ============

pub struct AttnClient {
    pub token: String,
    pub http: reqwest::blocking::Client,
}

impl AttnClient {
    pub fn new(token: &str) -> Self {
        let http = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(15))
            .user_agent(UA)
            .build()
            .unwrap_or_else(|_| reqwest::blocking::Client::new());
        AttnClient {
            token: token.to_string(),
            http,
        }
    }

    fn parse_json(
        &self,
        path: &str,
        status: u16,
        body_text: String,
        url: &str,
    ) -> Result<JsonValue, CheckinError> {
        if status >= 400 {
            return Err(CheckinError::Http {
                status,
                body: body_text,
                url: url.to_string(),
            });
        }
        serde_json::from_str(&body_text).map_err(|e| CheckinError::Json(format!("{path} 返回无效 JSON：{e}")))
    }

    fn api_data(&self, path: &str, body: JsonValue) -> Result<JsonValue, CheckinError> {
        let success = body.get("success").and_then(JsonValue::as_bool).unwrap_or(false);
        let code = body.get("code").and_then(JsonValue::as_i64);
        if !(success && code == Some(1)) {
            let msg = body
                .get("msg")
                .and_then(JsonValue::as_str)
                .map(ToString::to_string)
                .unwrap_or_else(|| body.to_string());
            return Err(CheckinError::Api(format!("{path} 失败: {msg}")));
        }
        Ok(body.get("data").cloned().unwrap_or(JsonValue::Null))
    }

    fn enc_get(&self, path: &str, payload: &JsonValue) -> Result<JsonValue, CheckinError> {
        let cipher = encrypt_value(payload);
        let param = percent_encode_all(&percent_encode_all(&cipher));
        let url = format!("{BASE_URL}{API_PREFIX}/{path}?param={param}");
        let response = self
            .http
            .get(&url)
            .header("token", &self.token)
            .send()
            .map_err(|e| CheckinError::Network(format!("请求 {path} 失败：{e}")))?;
        let status = response.status().as_u16();
        let final_url = response.url().to_string();
        let text = response
            .text()
            .map_err(|e| CheckinError::Network(format!("读取 {path} 响应失败：{e}")))?;
        let body = self.parse_json(path, status, text, &final_url)?;
        self.api_data(path, body)
    }

    pub fn init(&self) -> Result<JsonValue, CheckinError> {
        let url = format!("{BASE_URL}{API_PREFIX}/init.action");
        let response = self
            .http
            .post(&url)
            .header("token", &self.token)
            .header("Content-Type", "application/json")
            .body("{}")
            .send()
            .map_err(|e| CheckinError::Network(format!("请求 init 失败：{e}")))?;
        let status = response.status().as_u16();
        let final_url = response.url().to_string();
        let text = response
            .text()
            .map_err(|e| CheckinError::Network(format!("读取 init 响应失败：{e}")))?;
        let body = self.parse_json("init", status, text, &final_url)?;
        let data = self.api_data("init", body)?;
        Ok(if data.is_null() { json!({}) } else { data })
    }

    pub fn server_time(&self) -> Option<i64> {
        let data = self.enc_get("currentTimestamp.action", &json!({})).ok()?;
        data.get("timestamp").and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_f64().map(|f| f as i64))
                .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
        })
    }

    pub fn check(
        &self,
        longitude: f64,
        latitude: f64,
        school_position: &JsonValue,
    ) -> Result<Vec<JsonValue>, CheckinError> {
        let range_text = serde_json::to_string(school_position).unwrap_or_else(|_| "{}".into());
        let payload = json!({
            "mapType": "amap",
            "longitude": longitude,
            "latitude": latitude,
            "range": range_text,
        });
        let data = self.enc_get("check.action", &payload)?;
        Ok(data.as_array().cloned().unwrap_or_default())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn clock_in(
        &self,
        campus_id: &JsonValue,
        longitude: f64,
        latitude: f64,
        start_time: &str,
        end_time: &str,
        actual_location: &str,
        coll_unit: &JsonValue,
        way: &JsonValue,
        is_late: bool,
    ) -> Result<JsonValue, CheckinError> {
        let payload = json!({
            "campus": campus_id,
            "lon": longitude,
            "lat": latitude,
            "startTime": start_time,
            "endTime": end_time,
            "actualLocation": actual_location,
            "caIsNo": "0",
            "collUnit": coll_unit,
            "way": way,
            "isLate": if is_late { 1 } else { 0 },
        });
        let data = self.enc_get("clockIn.action", &payload)?;
        Ok(if data.is_null() { json!({}) } else { data })
    }
}

// ============ 与 main.py 的适配入口 ============

pub fn query_today_task(client: &AttnClient, _cfg: &Value) -> Result<JsonValue, CheckinError> {
    let data = client.init()?;
    let state = data
        .get("userData")
        .and_then(|u| u.get("FState"))
        .and_then(JsonValue::as_str)
        .unwrap_or("");
    let done = state == "SUCCESS" || state == "已签到";
    Ok(json!({"need_checkin": !done, "init": data}))
}

pub fn do_checkin(
    client: &AttnClient,
    cfg: &Value,
    init_data: &JsonValue,
    rng: Option<&mut dyn UniformRng>,
) -> Result<bool, CheckinError> {
    let user = init_data
        .get("userData")
        .ok_or_else(|| CheckinError::Other("init 响应缺少 userData".into()))?;
    let params = init_data
        .get("paramsData")
        .ok_or_else(|| CheckinError::Other("init 响应缺少 paramsData".into()))?;
    let mut default_rng = crate::schedule::DefaultRng;
    let jitter_rng: &mut dyn UniformRng = match rng {
        Some(r) => r,
        None => &mut default_rng,
    };
    let place = resolve_location(cfg, Some(&mut *jitter_rng))?;
    let base_lon = place.longitude;
    let base_lat = place.latitude;
    let radius_m = get_jitter_radius(cfg);
    if place.label != "single" {
        println!(
            "本次签到基准位置取自位置池 {}：{}",
            place.label,
            if place.actual_location.is_empty() {
                "（无文案）"
            } else {
                &place.actual_location
            }
        );
    }

    let mut polygons: Vec<JsonValue> = Vec::new();
    if let Some(school_data) = init_data.get("schoolData").and_then(JsonValue::as_array) {
        for sd in school_data {
            let Some(text) = sd.get("FPosition").and_then(JsonValue::as_str) else {
                continue;
            };
            let Ok(parsed) = serde_json::from_str::<JsonValue>(text) else {
                continue;
            };
            if let Some(range) = parsed.get("range").and_then(JsonValue::as_array) {
                polygons.extend(range.iter().cloned());
            }
        }
    }

    let mut longitude = base_lon;
    let mut latitude = base_lat;
    let mut matched: Option<Vec<JsonValue>> = None;
    if radius_m > 0.0 {
        for attempt in 0..JITTER_MAX_ATTEMPTS {
            let (j_lon, j_lat) = jitter_location(base_lon, base_lat, radius_m, jitter_rng);
            let j_matched = client.check(j_lon, j_lat, &json!({"range": polygons}))?;
            if !j_matched.is_empty() {
                longitude = j_lon;
                latitude = j_lat;
                matched = Some(j_matched);
                break;
            }
            println!("第 {} 次抖动点落在签到范围外，重新取点…", attempt + 1);
        }
    }

    let matched = match matched {
        Some(m) => m,
        None => {
            if radius_m > 0.0 {
                println!("抖动点均在范围外，回退到配置坐标打卡。");
            }
            let m = client.check(base_lon, base_lat, &json!({"range": polygons}))?;
            if m.is_empty() {
                return Ok(false);
            }
            m
        }
    };

    let ts = client.server_time();
    let now = beijing_now(ts);
    let late_line = ["FLateTime", "FEndTime"]
        .iter()
        .filter_map(|k| {
            params
                .get(*k)
                .and_then(JsonValue::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .next()
        .unwrap_or("23:59")
        .to_string();
    let is_late = {
        let parts: Vec<&str> = late_line.split(':').collect();
        if parts.len() >= 2 {
            match (parts[0].parse::<i64>(), parts[1].parse::<i64>()) {
                (Ok(h), Ok(m)) => (now.hour() as i64) * 60 + now.minute() as i64 > h * 60 + m,
                _ => false,
            }
        } else {
            false
        }
    };

    let campus_id = matched
        .first()
        .and_then(|m| m.get("id"))
        .filter(|v| !v.is_null())
        .cloned()
        .or_else(|| user.get("FDefaultCampus").cloned())
        .unwrap_or(JsonValue::Null);
    let start_time = params
        .get("FStartTime")
        .and_then(JsonValue::as_str)
        .unwrap_or("")
        .trim();
    let end_time = params
        .get("FEndTime")
        .and_then(JsonValue::as_str)
        .unwrap_or("")
        .trim();
    let coll_unit = user.get("FCollUnit").cloned().unwrap_or(JsonValue::Null);
    let way = user.get("FWay").cloned().unwrap_or(JsonValue::Null);
    client.clock_in(
        &campus_id,
        longitude,
        latitude,
        start_time,
        end_time,
        &place.actual_location,
        &coll_unit,
        &way,
        is_late,
    )?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aes_roundtrip_matches_python_vector() {
        // Python: encrypt({"a":1}) / decrypt 往返
        let cipher = encrypt_value(&json!({"a": 1}));
        assert_eq!(decrypt(&cipher).unwrap(), r#"{"a":1}"#);
        assert_eq!(decrypt(&encrypt_text("你好")).unwrap(), "你好");
    }

    #[test]
    fn encrypt_ecb_known_vector() {
        let key = B64.encode(b"0123456789abcdef");
        let out = encrypt_ecb(&key, "password").unwrap();
        // 与 OpenSSL AES-128-ECB(key=0123456789abcdef, PKCS7, plaintext="password") 一致
        assert_eq!(out, "R4lDIBO/32oRLZSjtsPrGQ==");
    }

    #[test]
    fn actual_location_normalization() {
        assert_eq!(
            normalize_actual_location("旗山校区 福建省福州市闽侯县学府南路辅路28号靠近福州大学旗山校区生活区X号楼"),
            "旗山校区 福建省福州市闽侯县学府南路辅路28号靠近福州大学旗山校区生活区X号楼"
        );
        assert_eq!(
            normalize_actual_location("旗山校区 福建省福州市闽侯县学府南路辅路28号靠近学府南路辅路28号"),
            "旗山校区 福建省福州市闽侯县学府南路辅路28号"
        );
        assert_eq!(
            normalize_actual_location("旗山校区 生活区X号楼生活区X号楼"),
            "旗山校区 生活区X号楼"
        );
    }

    #[test]
    fn jitter_stays_within_radius() {
        let mut rng = crate::schedule::DefaultRng;
        for _ in 0..20 {
            let (lon, lat) = jitter_location(119.2, 26.05, 200.0, &mut rng);
            let (m_lat, m_lon) = meters_per_degree(26.05);
            let dy = (lat - 26.05) * m_lat;
            let dx = (lon - 119.2) * m_lon;
            assert!((dx * dx + dy * dy).sqrt() <= 201.0);
        }
    }

    #[test]
    fn jitter_radius_precedence() {
        let cfg: Value = serde_yaml::from_str(
            "checkin:\n  location_jitter_m: 0\n  jitter_radius_m: 200\n",
        )
        .unwrap();
        assert_eq!(get_jitter_radius(&cfg), 0.0);
        let cfg: Value = serde_yaml::from_str(
            "checkin:\n  location_jitter_m: ''\n  jitter_radius_m: 50\n",
        )
        .unwrap();
        assert_eq!(get_jitter_radius(&cfg), 50.0);
    }
}
