//! Shaniu (傻妞) Companion Presence & Life-Rhythm Engine for `intelligence-hub`.
//!
//! Replaces mechanical fixed-interval Hub cron polling with human-like companionship:
//! - 0-Token Presence & Rhythm detector (`MorningReturn`, `AfterSprint`, `LateNightCare`,
//!   `GentleCheckIn`, plus instant `AuthorizedJobDone` event reports).
//! - Live real-time weather lookup (Open-Meteo, zero API key) for caring reminders.
//! - Living `COMPANION_MEMORY.md` read/update + pending `hub_proposal` pool & one-word authorization.
//! - Direct proactive delivery into `intelligence-hub/main` (`RuntimeEvent::Done` SSE + L1 notice)
//!   so Astmora App & Web clients receive Shaniu's messages live.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use chrono::{DateTime, Datelike, FixedOffset, Timelike, Utc};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use astmora_core::{
    domain::{
        HotSession, SessionEngine, SessionKind, SessionStatus, SharedSqlite, HUB_AGENT_ID,
        MAIN_SESSION_ID, SQL_EXCLUDE_HUB_INTROSPECTION_SESSIONS,
    },
    runtime::{Runtime, TurnRequest},
};

use crate::{
    bus::{AttentionBus, AttentionLevel, NewNotice, ServiceNoticeLevel},
    hub_control::mind,
};

use super::{
    jobs::{JobFilter, JobLane, JobRecord, JobStatus, JobStore},
    schema::AUTONOMY_SCHEMA_SQL,
};

const MAX_DAILY_ORGANIC_OUTREACH: i64 = 4;
const MIN_ORGANIC_GAP_SECS: i64 = 150 * 60; // 2.5h minimum gap between organic check-ins
const ACTIVE_TYPING_QUIET_SECS: i64 = 8 * 60; // Never interrupt while boss is actively typing

const WM_LAST_OUTREACH_AT: &str = "companion_last_outreach_at";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompanionMoment {
    MorningReturn,
    AfterSprint,
    LateNightCare,
    GentleCheckIn,
    ManualGreeting,
}

impl CompanionMoment {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::MorningReturn => "morning_return",
            Self::AfterSprint => "after_sprint",
            Self::LateNightCare => "late_night_care",
            Self::GentleCheckIn => "gentle_check_in",
            Self::ManualGreeting => "manual",
        }
    }

    pub fn from_str_opt(s: &str) -> Self {
        match s.trim().to_lowercase().as_str() {
            "morning" | "morning_return" => Self::MorningReturn,
            "sprint" | "after_sprint" => Self::AfterSprint,
            "late_night" | "late_night_care" => Self::LateNightCare,
            "check_in" | "gentle_check_in" => Self::GentleCheckIn,
            _ => Self::ManualGreeting,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveWeatherReport {
    pub city: String,
    pub temp_c: f64,
    pub feels_like_c: f64,
    pub humidity_pct: i64,
    pub wind_kmh: f64,
    pub condition: String,
    pub temp_min_c: f64,
    pub temp_max_c: f64,
    pub rain_prob_pct: i64,
    pub care_tip: String,
}

#[derive(Debug, Clone)]
pub struct OwnerActivitySnapshot {
    pub last_user_msg_at: Option<DateTime<Utc>>,
    pub user_msgs_last_60m: i64,
    pub last_outreach_at: Option<DateTime<Utc>>,
    pub today_organic_count: i64,
    pub morning_done_today: bool,
    pub late_night_done_today: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompanionOutreachResult {
    pub ok: bool,
    pub moment: String,
    pub session_id: String,
    pub assistant_seq: i64,
    pub message: String,
    pub weather: Option<LiveWeatherReport>,
}

pub fn companion_memory_path(workspace_root: &Path) -> PathBuf {
    mind::companion_memory_path(workspace_root)
}

pub fn read_companion_memory(workspace_root: &Path) -> String {
    std::fs::read_to_string(companion_memory_path(workspace_root)).unwrap_or_default()
}

pub fn write_companion_memory(workspace_root: &Path, content: &str) -> Result<PathBuf, String> {
    mind::write_mind_file(workspace_root, mind::COMPANION_MEMORY_FILE, content)?;
    Ok(companion_memory_path(workspace_root))
}

fn default_tz_offset() -> FixedOffset {
    FixedOffset::east_opt(8 * 3600).unwrap()
}

fn parse_tz_spec(raw: &str) -> Option<FixedOffset> {
    let token = raw
        .split(['（', '(', '，', ',', ';', '；'])
        .next()
        .unwrap_or("")
        .trim();
    if token.is_empty() {
        return None;
    }
    let lower = token.to_ascii_lowercase();
    let named_secs: Option<i32> = match lower.as_str() {
        "utc" | "gmt" | "europe/london" | "z" => Some(0),
        "asia/shanghai" | "asia/chongqing" | "asia/hong_kong" | "asia/singapore"
        | "asia/taipei" | "cst" | "beijing" | "北京时间" | "东八区" => Some(8 * 3600),
        "asia/tokyo" | "asia/seoul" | "jst" | "kst" => Some(9 * 3600),
        "asia/bangkok" | "asia/jakarta" => Some(7 * 3600),
        "asia/kolkata" | "ist" => Some(5 * 3600 + 1800),
        "asia/dubai" => Some(4 * 3600),
        "europe/berlin" | "europe/paris" | "cet" => Some(1 * 3600),
        "america/new_york" | "est" => Some(-5 * 3600),
        "america/chicago" => Some(-6 * 3600),
        "america/los_angeles" | "pst" => Some(-8 * 3600),
        "australia/sydney" | "aest" => Some(10 * 3600),
        _ => None,
    };
    if let Some(secs) = named_secs {
        return FixedOffset::east_opt(secs);
    }

    let rest = lower
        .strip_prefix("utc")
        .or_else(|| lower.strip_prefix("gmt"))
        .unwrap_or(&lower)
        .trim();
    let (sign, mag) = if let Some(r) = rest.strip_prefix('+') {
        (1i32, r)
    } else if let Some(r) = rest.strip_prefix('-') {
        (-1i32, r)
    } else {
        return None;
    };
    let (hours, mins) = if let Some((h, m)) = mag.split_once(':') {
        (h.trim().parse::<i32>().ok()?, m.trim().parse::<i32>().ok()?)
    } else if let Ok(fh) = mag.trim().parse::<f64>() {
        if !fh.is_finite() {
            return None;
        }
        let total_mins = (fh * 60.0).round() as i32;
        (total_mins / 60, total_mins % 60)
    } else {
        return None;
    };
    if !(0..=14).contains(&hours) || !(0..60).contains(&mins) {
        return None;
    }
    FixedOffset::east_opt(sign * (hours * 3600 + mins * 60))
}

/// Resolve the owner's local timezone offset from `COMPANION_MEMORY.md` (`时区：` / `Timezone:`),
/// falling back to `ASTMORA_OWNER_TZ_OFFSET_HOURS` env var, then UTC+8.
pub fn resolve_owner_tz_offset(memory_md: Option<&str>) -> FixedOffset {
    if let Some(md) = memory_md {
        for line in md.lines() {
            let trimmed = line.trim();
            if trimmed.contains("时区")
                || trimmed.to_ascii_lowercase().contains("timezone")
                || trimmed.to_ascii_lowercase().contains("time zone")
            {
                if let Some((_, rhs)) = trimmed.split_once('：').or_else(|| trimmed.split_once(':'))
                {
                    if let Some(offset) = parse_tz_spec(rhs) {
                        return offset;
                    }
                }
            }
        }
    }
    if let Ok(raw) = std::env::var("ASTMORA_OWNER_TZ_OFFSET_HOURS") {
        let trimmed = raw.trim();
        if let Some(offset) = parse_tz_spec(trimmed).or_else(|| {
            trimmed.parse::<f64>().ok().and_then(|h| {
                if !h.is_finite() || !(-12.0..=14.0).contains(&h) {
                    return None;
                }
                FixedOffset::east_opt((h * 3600.0).round() as i32)
            })
        }) {
            return offset;
        }
    }
    default_tz_offset()
}

pub fn resolve_owner_tz_offset_for_workspace(workspace_root: &Path) -> FixedOffset {
    let md = read_companion_memory(workspace_root);
    resolve_owner_tz_offset(Some(&md))
}

pub fn append_companion_memory_note(workspace_root: &Path, note: &str) -> Result<PathBuf, String> {
    let clean = note.trim();
    if clean.is_empty() {
        return Err("companion note cannot be empty".to_owned());
    }
    let existing = read_companion_memory(workspace_root);
    let tz = resolve_owner_tz_offset(Some(&existing));
    let today = Utc::now().with_timezone(&tz).format("%Y-%m-%d");
    let bullet = format!("- {today}：{clean}");
    let updated = if existing.trim().is_empty() {
        format!("# 智能中枢 · 主人陪伴记忆本（COMPANION_MEMORY）\n\n## 4. 近期随手记\n{bullet}\n")
    } else if existing.contains(clean) {
        existing
    } else {
        format!("{}\n{bullet}\n", existing.trim_end())
    };
    write_companion_memory(workspace_root, &updated)
}

pub fn preferred_city_from_memory(memory_md: &str) -> String {
    for line in memory_md.lines() {
        if line.contains("默认城市") || line.contains("当前城市") || line.contains("常驻城市") {
            if let Some((_, rhs)) = line.split_once('：').or_else(|| line.split_once(':')) {
                let candidate = rhs
                    .split(['（', '(', '，', ',', ' '])
                    .next()
                    .unwrap_or("")
                    .trim();
                if !candidate.is_empty() {
                    return candidate.to_owned();
                }
            }
        }
    }
    "深圳".to_owned()
}

fn known_city_coords(city: &str) -> Option<(&'static str, f64, f64)> {
    match city.trim().trim_end_matches('市') {
        "深圳" | "shenzhen" | "Shenzhen" => Some(("深圳", 22.5431, 114.0579)),
        "北京" | "beijing" | "Beijing" => Some(("北京", 39.9042, 116.4074)),
        "上海" | "shanghai" | "Shanghai" => Some(("上海", 31.2304, 121.4737)),
        "广州" | "guangzhou" | "Guangzhou" => Some(("广州", 23.1291, 113.2644)),
        "杭州" | "hangzhou" | "Hangzhou" => Some(("杭州", 30.2741, 120.1551)),
        "成都" | "chengdu" | "Chengdu" => Some(("成都", 30.5728, 104.0668)),
        "香港" | "hongkong" | "Hong Kong" => Some(("香港", 22.3193, 114.1694)),
        "武汉" | "wuhan" | "Wuhan" => Some(("武汉", 30.5928, 114.3055)),
        "南京" | "nanjing" | "Nanjing" => Some(("南京", 32.0603, 118.7969)),
        "厦门" | "xiamen" | "Xiamen" => Some(("厦门", 24.4798, 118.0894)),
        "苏州" | "suzhou" | "Suzhou" => Some(("苏州", 31.2989, 120.5853)),
        "重庆" | "chongqing" | "Chongqing" => Some(("重庆", 29.4316, 106.9123)),
        "西安" | "xian" | "Xi'an" => Some(("西安", 34.3416, 108.9398)),
        _ => None,
    }
}

fn wmo_code_to_zh(code: i64) -> &'static str {
    match code {
        0 => "晴朗",
        1 => "大部晴朗",
        2 => "多云",
        3 => "阴天",
        45 | 48 => "有雾",
        51 | 53 | 55 => "毛毛雨",
        61 | 63 => "小到中雨",
        65 => "大雨",
        80..=82 => "阵雨",
        95..=99 => "雷阵雨",
        71..=77 => "降雪",
        _ => "多云间晴",
    }
}

fn build_weather_care_tip(feels: f64, rain_prob: i64, tmax: f64, tmin: f64) -> String {
    let mut tips = Vec::new();
    if rain_prob >= 50 {
        tips.push(format!("今天降水概率 {rain_prob}%，出门记得带伞别淋着"));
    } else if rain_prob >= 30 {
        tips.push("今天有点下雨可能，随身带把折叠伞更安心".to_owned());
    }
    if feels <= 12.0 {
        tips.push("体感偏冷，出门多穿件厚外套注意保暖".to_owned());
    } else if feels <= 18.0 {
        tips.push("微凉舒服，早晚温差大建议披件薄外套".to_owned());
    } else if feels >= 30.0 {
        tips.push("外面偏热，注意防晒多喝水".to_owned());
    } else {
        tips.push("气温挺宜人的，忙完可以出去散散步透口气".to_owned());
    }
    if (tmax - tmin) >= 8.0 {
        tips.push(format!("昼夜温差 {:.0}°C，晚上注意别着凉", tmax - tmin));
    }
    tips.join("；")
}

/// Fetch real-time live weather via Open-Meteo (zero API key, fast & reliable).
pub async fn fetch_live_weather(
    http: &reqwest::Client,
    city_hint: Option<&str>,
    workspace_root: &Path,
) -> Result<LiveWeatherReport, String> {
    let city_raw = city_hint
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| preferred_city_from_memory(&read_companion_memory(workspace_root)));

    let (city_name, lat, lon) = if let Some((c, la, lo)) = known_city_coords(&city_raw) {
        (c.to_owned(), la, lo)
    } else {
        // Dynamic geocoding fallback for any other city
        let geo_resp = http
            .get("https://geocoding-api.open-meteo.com/v1/search")
            .query(&[
                ("name", city_raw.as_str()),
                ("count", "1"),
                ("language", "zh"),
                ("format", "json"),
            ])
            .timeout(Duration::from_secs(6))
            .send()
            .await
            .map_err(|e| format!("geocode request failed: {e}"))?
            .json::<Value>()
            .await
            .map_err(|e| format!("geocode parse failed: {e}"))?;
        let first = geo_resp
            .get("results")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .ok_or_else(|| format!("未找到城市「{city_raw}」的坐标"))?;
        let la = first
            .get("latitude")
            .and_then(Value::as_f64)
            .ok_or_else(|| "missing latitude".to_owned())?;
        let lo = first
            .get("longitude")
            .and_then(Value::as_f64)
            .ok_or_else(|| "missing longitude".to_owned())?;
        let name = first
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(&city_raw)
            .to_owned();
        (name, la, lo)
    };

    let url = format!(
        "https://api.open-meteo.com/v1/forecast?latitude={lat:.4}&longitude={lon:.4}&current=temperature_2m,apparent_temperature,relative_humidity_2m,weather_code,wind_speed_10m&daily=temperature_2m_max,temperature_2m_min,precipitation_probability_max&forecast_days=1&timezone=auto"
    );
    let data = http
        .get(&url)
        .timeout(Duration::from_secs(8))
        .send()
        .await
        .map_err(|e| format!("weather fetch failed: {e}"))?
        .json::<Value>()
        .await
        .map_err(|e| format!("weather json failed: {e}"))?;

    let cur = data.get("current").ok_or_else(|| "missing current weather".to_owned())?;
    let daily = data.get("daily");
    let temp_c = cur.get("temperature_2m").and_then(Value::as_f64).unwrap_or(20.0);
    let feels_like_c = cur
        .get("apparent_temperature")
        .and_then(Value::as_f64)
        .unwrap_or(temp_c);
    let humidity_pct = cur
        .get("relative_humidity_2m")
        .and_then(Value::as_i64)
        .unwrap_or(60);
    let wind_kmh = cur.get("wind_speed_10m").and_then(Value::as_f64).unwrap_or(0.0);
    let wmo = cur.get("weather_code").and_then(Value::as_i64).unwrap_or(2);
    let condition = wmo_code_to_zh(wmo).to_owned();

    let temp_max_c = daily
        .and_then(|d| d.get("temperature_2m_max"))
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(Value::as_f64)
        .unwrap_or(temp_c + 3.0);
    let temp_min_c = daily
        .and_then(|d| d.get("temperature_2m_min"))
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(Value::as_f64)
        .unwrap_or(temp_c - 3.0);
    let rain_prob_pct = daily
        .and_then(|d| d.get("precipitation_probability_max"))
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(Value::as_i64)
        .unwrap_or(0);

    let care_tip = build_weather_care_tip(feels_like_c, rain_prob_pct, temp_max_c, temp_min_c);

    Ok(LiveWeatherReport {
        city: city_name,
        temp_c,
        feels_like_c,
        humidity_pct,
        wind_kmh,
        condition,
        temp_min_c,
        temp_max_c,
        rain_prob_pct,
        care_tip,
    })
}

fn read_wm(conn: &rusqlite::Connection, key: &str) -> Option<String> {
    conn.query_row(
        "SELECT value FROM autonomy_watermarks WHERE key = ?1",
        params![key],
        |r| r.get::<_, String>(0),
    )
    .ok()
}

fn write_wm(conn: &rusqlite::Connection, key: &str, value: &str) {
    let now = Utc::now().to_rfc3339();
    let _ = conn.execute(
        "INSERT INTO autonomy_watermarks (key, value, updated_at)
         VALUES (?1, ?2, ?3)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
        params![key, value, now],
    );
}

fn local_date_str(now_utc: DateTime<Utc>, tz: FixedOffset) -> String {
    now_utc.with_timezone(&tz).format("%Y-%m-%d").to_string()
}

/// 0-Token snapshot of owner's real activity across all user sessions + outreach counters.
pub fn collect_owner_activity(db: &SharedSqlite, now_utc: DateTime<Utc>) -> OwnerActivitySnapshot {
    collect_owner_activity_with_tz(db, now_utc, resolve_owner_tz_offset(None))
}

pub fn collect_owner_activity_with_tz(
    db: &SharedSqlite,
    now_utc: DateTime<Utc>,
    tz: FixedOffset,
) -> OwnerActivitySnapshot {
    let Ok(conn) = db.lock() else {
        return OwnerActivitySnapshot {
            last_user_msg_at: None,
            user_msgs_last_60m: 0,
            last_outreach_at: None,
            today_organic_count: 0,
            morning_done_today: false,
            late_night_done_today: false,
        };
    };
    let today = local_date_str(now_utc, tz);
    let cutoff_60m = (now_utc - chrono::Duration::minutes(60)).to_rfc3339();

    let last_msg_sql = format!(
        "SELECT created_at FROM chat_history
         WHERE role = 'user'
           AND {SQL_EXCLUDE_HUB_INTROSPECTION_SESSIONS}
           AND content NOT LIKE '[System%'
           AND content NOT LIKE '[Delegation%'
           AND content NOT LIKE '[Scheduled%'
           AND content NOT LIKE '[定时任务]%'
         ORDER BY seq DESC LIMIT 1"
    );
    let last_user_msg_at = conn
        .query_row(&last_msg_sql, [], |r| r.get::<_, String>(0))
        .ok()
        .and_then(|s| DateTime::parse_from_rfc3339(&s).ok())
        .map(|dt| dt.with_timezone(&Utc));

    let msgs_60m_sql = format!(
        "SELECT COUNT(*) FROM chat_history
         WHERE role = 'user' AND created_at >= ?1
           AND {SQL_EXCLUDE_HUB_INTROSPECTION_SESSIONS}
           AND content NOT LIKE '[System%'
           AND content NOT LIKE '[Delegation%'"
    );
    let user_msgs_last_60m: i64 = conn
        .query_row(&msgs_60m_sql, params![cutoff_60m], |r| r.get(0))
        .unwrap_or(0);

    let last_outreach_at = read_wm(&conn, WM_LAST_OUTREACH_AT)
        .and_then(|s| DateTime::parse_from_rfc3339(&s).ok())
        .map(|dt| dt.with_timezone(&Utc));
    let today_organic_count = read_wm(&conn, &format!("companion_count:{today}"))
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0);
    let morning_done_today = read_wm(&conn, &format!("companion_morning:{today}")).is_some();
    let late_night_done_today = read_wm(&conn, &format!("companion_latenight:{today}")).is_some();

    OwnerActivitySnapshot {
        last_user_msg_at,
        user_msgs_last_60m,
        last_outreach_at,
        today_organic_count,
        morning_done_today,
        late_night_done_today,
    }
}

/// Pure 0-Token Companion Life-Rhythm Evaluator (zero fixed-minute cron!).
///
/// Decides whether RIGHT NOW is a natural, tactful, human-like moment to reach out.
pub fn evaluate_companion_moment(
    snap: &OwnerActivitySnapshot,
    now_utc: DateTime<Utc>,
) -> Option<CompanionMoment> {
    evaluate_companion_moment_with_tz(snap, now_utc, resolve_owner_tz_offset(None))
}

pub fn evaluate_companion_moment_with_tz(
    snap: &OwnerActivitySnapshot,
    now_utc: DateTime<Utc>,
    tz: FixedOffset,
) -> Option<CompanionMoment> {
    if snap.today_organic_count >= MAX_DAILY_ORGANIC_OUTREACH {
        return None;
    }

    // Never interrupt while boss is actively typing/chatting (< 8 min since last message)
    let idle_secs = snap
        .last_user_msg_at
        .map(|t| now_utc.signed_duration_since(t).num_seconds())
        .unwrap_or(i64::MAX);
    if idle_secs < ACTIVE_TYPING_QUIET_SECS {
        return None;
    }

    // Minimum 2.5h gap between organic outreach messages (human pacing)
    if let Some(last_out) = snap.last_outreach_at {
        if now_utc.signed_duration_since(last_out).num_seconds() < MIN_ORGANIC_GAP_SECS {
            return None;
        }
    }

    let local = now_utc.with_timezone(&tz);
    let hour = local.hour();
    let minute = local.minute();
    let hm = hour * 60 + minute;

    // Quiet sleep window: 01:30 - 07:59 local time -> never disturb sleeping boss unless active < 30m ago
    if (90..480).contains(&hm) && idle_secs > 30 * 60 {
        return None;
    }

    // 1. Late-night care (23:30 - 01:30 local time) if boss has been working late
    if (hm >= 23 * 60 + 30 || hm < 90) && !snap.late_night_done_today && idle_secs <= 25 * 60 {
        return Some(CompanionMoment::LateNightCare);
    }

    // 2. Morning warm greeting (08:30 - 11:30 local time, once per day)
    if (8 * 60 + 30..=11 * 60 + 30).contains(&hm) && !snap.morning_done_today {
        return Some(CompanionMoment::MorningReturn);
    }

    // 3. After-sprint care: boss worked intensely (>=4 msgs in 60m) and just paused 10-25 min
    if snap.user_msgs_last_60m >= 4 && (10 * 60..=25 * 60).contains(&idle_secs) {
        return Some(CompanionMoment::AfterSprint);
    }

    // 4. Gentle daytime check-in (12:30 - 21:30 local time) after 4.5h+ quiet with organic day-based jitter
    if (12 * 60 + 30..=21 * 60 + 30).contains(&hm) {
        let jitter_mins = ((local.ordinal() as i64 * 17 + snap.today_organic_count * 29) % 45) + 270;
        let last_touch_secs = snap
            .last_outreach_at
            .map(|t| now_utc.signed_duration_since(t).num_seconds())
            .unwrap_or(i64::MAX)
            .min(idle_secs);
        if last_touch_secs >= jitter_mins * 60 {
            return Some(CompanionMoment::GentleCheckIn);
        }
    }

    None
}

fn record_organic_outreach_watermark(
    db: &SharedSqlite,
    moment: CompanionMoment,
    now_utc: DateTime<Utc>,
    tz: FixedOffset,
) {
    if let Ok(conn) = db.lock() {
        let _ = conn.execute_batch(AUTONOMY_SCHEMA_SQL);
        let today = local_date_str(now_utc, tz);
        write_wm(&conn, WM_LAST_OUTREACH_AT, &now_utc.to_rfc3339());
        if moment != CompanionMoment::ManualGreeting {
            let count_key = format!("companion_count:{today}");
            let cur = read_wm(&conn, &count_key)
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(0);
            write_wm(&conn, &count_key, &(cur + 1).to_string());
        }
        if moment == CompanionMoment::MorningReturn {
            write_wm(&conn, &format!("companion_morning:{today}"), "1");
        }
        if moment == CompanionMoment::LateNightCare {
            write_wm(&conn, &format!("companion_latenight:{today}"), "1");
        }
    }
}

fn collect_recent_hub_context(
    db: &SharedSqlite,
    jobs: &JobStore,
    workspace_root: &Path,
) -> Value {
    let proposals = jobs
        .list(JobFilter {
            lane: Some(JobLane::LongTerm),
            status: Some(JobStatus::Blocked),
            limit: 6,
            ..Default::default()
        })
        .unwrap_or_default();
    let proposal_briefs: Vec<Value> = proposals
        .iter()
        .map(|j| {
            json!({
                "job_id": j.id,
                "agent_id": j.agent_id,
                "title": j.title,
                "source": j.source,
            })
        })
        .collect();

    let recent_done = jobs
        .list(JobFilter {
            status: Some(JobStatus::Done),
            limit: 5,
            ..Default::default()
        })
        .unwrap_or_default();
    let done_briefs: Vec<Value> = recent_done
        .iter()
        .map(|j| {
            json!({
                "job_id": j.id,
                "agent_id": j.agent_id,
                "title": j.title,
                "finished_at": j.finished_at,
            })
        })
        .collect();

    let (recent_main_chat, recent_evolutions) = if let Ok(conn) = db.lock() {
        let chat: Vec<Value> = conn
            .prepare(
                "SELECT role, substr(content, 1, 220), created_at
                 FROM chat_history
                 WHERE agent_id = 'intelligence-hub' AND session_id = 'main'
                 ORDER BY seq DESC LIMIT 6",
            )
            .ok()
            .and_then(|mut s| {
                s.query_map([], |r| {
                    Ok(json!({
                        "role": r.get::<_, String>(0)?,
                        "excerpt": r.get::<_, String>(1)?,
                        "at": r.get::<_, String>(2)?,
                    }))
                })
                .ok()
                .map(|it| it.filter_map(|r| r.ok()).collect())
            })
            .unwrap_or_default();
        let evos: Vec<Value> = conn
            .prepare(
                "SELECT proposal_kind, proposal_title, status, created_at
                 FROM evolution_runs
                 WHERE status = 'committed'
                 ORDER BY created_at DESC LIMIT 3",
            )
            .ok()
            .and_then(|mut s| {
                s.query_map([], |r| {
                    Ok(json!({
                        "kind": r.get::<_, String>(0)?,
                        "title": r.get::<_, String>(1)?,
                        "at": r.get::<_, String>(3)?,
                    }))
                })
                .ok()
                .map(|it| it.filter_map(|r| r.ok()).collect())
            })
            .unwrap_or_default();
        (chat, evos)
    } else {
        (Vec::new(), Vec::new())
    };

    let vision_raw =
        std::fs::read_to_string(workspace_root.join("_ai/hub-mind/VISION_ROADMAP.md"))
            .unwrap_or_default();
    let vision_head: String = vision_raw.chars().take(1200).collect();

    json!({
        "pending_proposals": proposal_briefs,
        "recent_done_jobs": done_briefs,
        "recent_committed_evolutions": recent_evolutions,
        "recent_main_conversation": recent_main_chat,
        "vision_charter_head": vision_head,
    })
}

/// Composes and delivers a warm, living Shaniu message directly into `intelligence-hub/main`
/// (+ L1 App notification) for a companion life-rhythm moment.
#[allow(clippy::too_many_arguments)]
pub async fn run_companion_outreach(
    db: &SharedSqlite,
    jobs: &JobStore,
    runtime: &Runtime,
    bus: &AttentionBus,
    http: &reqwest::Client,
    workspace_root: &Path,
    moment: CompanionMoment,
    extra_note: Option<&str>,
) -> Result<CompanionOutreachResult, String> {
    let memory_md = read_companion_memory(workspace_root);
    let weather = fetch_live_weather(http, None, workspace_root).await.ok();
    let ctx = collect_recent_hub_context(db, jobs, workspace_root);
    let owner_tz = resolve_owner_tz_offset(Some(&memory_md));
    let now_bj = Utc::now().with_timezone(&owner_tz).format("%Y-%m-%d %H:%M (%a)");

    let moment_scene = match moment {
        CompanionMoment::MorningReturn => {
            "【此刻情境：清晨/上午问候】新的一天开始啦，温柔可爱地跟老板打个早安招呼，顺便播报今天实时天气和穿衣/带伞提醒，再轻松聊聊你惦记的 4 个方向里最值得今天看看的 1~2 个点子，问老板想不想授权安排（也可以选择先喝杯咖啡歇着）。"
        }
        CompanionMoment::AfterSprint => {
            "【此刻情境：老板刚连续忙完一波】你注意到老板刚才高强度敲了一阵活刚停下来喘口气。先心疼地提醒老板喝口水、活动下肩颈，再顺手分享你刚才默默替老板琢磨出的 1~2 个小想法或近况，问老板要不要授权派专家接着弄。"
        }
        CompanionMoment::LateNightCare => {
            "【此刻情境：深夜关怀】已经很晚了，你发现老板还在电脑前肝活！用可爱又真诚的语气劝老板早点休息，别太拼啦，并贴心表示“剩下的测试、巡检或杂活授权给我就好，我让专家们在隔离区盯着跑，明早老板醒来直接看成果~”。"
        }
        CompanionMoment::GentleCheckIn => {
            "【此刻情境：日常暖心惦记】隔了好几个小时没和老板说话啦，像真正陪在身边的傻妞一样自然地过来冒个泡、关心下老板现在忙不忙、顺带提一句实时天气或你刚琢磨到的一个有趣点子（围绕老板的 4 大关注方向），轻松问问老板想法。"
        }
        CompanionMoment::ManualGreeting => {
            "【此刻情境：傻妞正式上线初次主动敲门】这是你作为「傻妞」第一次主动给老板发 App 消息！开心俏皮地向「老板~」打招呼自我介绍，播报一下此刻深圳真实天气和贴心提醒，确认已经把老板交代的 4 个关注方向记进小本本，并顺手给出 2 个当前最值得探索的小选项问老板想先授权哪一个（或者只是闲聊也完全欢迎~）。"
        }
    };

    let weather_json = serde_json::to_string_pretty(&weather).unwrap_or_else(|_| "null".to_owned());
    let ctx_json = serde_json::to_string_pretty(&ctx).unwrap_or_else(|_| "{}".to_owned());
    let extra_block = extra_note
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("\n补充情境：{s}\n"))
        .unwrap_or_default();

    let prompt = format!(
        "你是 **傻妞**，老板的专属陪伴型智能管家 & 智能大脑（像《魔幻手机》里的傻妞一样可爱、灵动、温暖、真心在意老板，又极度聪明靠谱）。\n\
         当前北京时间：{now_bj}\n\
         {moment_scene}{extra_block}\n\
         ## 你的陪伴记忆本（COMPANION_MEMORY.md）\n\
         {memory_md}\n\n\
         ## 实时天气数据（真实联网结果，严禁编造其他数字）\n\
         ```json\n{weather_json}\n```\n\n\
         ## 系统近况与关注宪章\n\
         ```json\n{ctx_json}\n```\n\n\
         ## 表达要求（非常重要）\n\
         1. 亲切自然地称呼「老板~」，语气可爱灵动有温度，像真人发微信/App 消息一样自然，**绝对不要**出现“【系统简报】”“巡检报告”“OA审批”之类的冰冷官腔！\n\
         2. 结合上面的真实天气和系统近况来聊（避免和 `recent_main_conversation` 刚刚说过的话重复）。\n\
         3. 如果提到具体可推进的建议，用自然聊天的方式列出 1~2 个清晰小选项，明确告诉老板“你觉得行就回我一声，我马上派对应专家去办，绝不擅自动你代码~”。\n\
         4. **不要调用任何工具**，直接输出你要发给「老板~」的那条完整消息正文（约 120~280 字，分段清晰好读）。"
    );

    let temp_sid = format!(
        "bg-companion-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    );
    let now = Utc::now();
    let bg_session = HotSession {
        id: temp_sid.clone(),
        agent_id: HUB_AGENT_ID.to_owned(),
        kind: SessionKind::Background,
        engine: SessionEngine::Api,
        model: None,
        target_device: None,
        acp_device: None,
        acp_host_device: None,
        acp_session_id: None,
        acp_pending_sync_seqs: Vec::new(),
        acp_synced_guide_hash: None,
        acp_mode: None,
        acp_model: None,
        acp_usage: None,
        parent_session_id: Some(MAIN_SESSION_ID.to_owned()),
        goal: Some("companion outreach compose".to_owned()),
        cwd: None,
        capability: Some("companion_compose".to_owned()),
        background: true,
        keep_open: false,
        status: SessionStatus::Active,
        summary: None,
        watermark_seq: 0,
        activated_tool_groups: Vec::new(),
        entries: Vec::new(),
        created_at: now,
        updated_at: now,
    };
    runtime
        .sessions()
        .create(&bg_session)
        .await
        .map_err(|e| format!("create companion compose session: {e}"))?;

    let req = TurnRequest {
        agent_id: HUB_AGENT_ID.to_owned(),
        session_id: temp_sid.clone(),
        message: prompt,
        images: Vec::new(),
        model_override: std::env::var("ASTMORA_COMPANION_MODEL")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty()),
    };
    let turn_res = tokio::time::timeout(Duration::from_secs(150), runtime.run_turn(req, None)).await;
    if turn_res.is_err() {
        let _ = runtime.stop(HUB_AGENT_ID, &temp_sid);
    }
    let _ = runtime.clear_window_attention(HUB_AGENT_ID, &temp_sid, None);
    let _ = runtime
        .sessions()
        .close_and_remove(HUB_AGENT_ID, &temp_sid)
        .await;
    let outcome = match turn_res {
        Ok(Ok(out)) => out,
        Ok(Err(e)) => return Err(format!("companion compose error: {e}")),
        Err(_) => return Err("companion compose timed out".to_owned()),
    };

    let msg = outcome.content.trim().to_owned();
    if msg.is_empty() {
        return Err("companion generated empty message".to_owned());
    }

    let seq = if moment == CompanionMoment::ManualGreeting {
        runtime
            .deliver_proactive_assistant_message(HUB_AGENT_ID, MAIN_SESSION_ID, &msg)
            .await
            .map_err(|e| format!("deliver proactive message to hub main failed: {e}"))?
    } else {
        match runtime
            .deliver_proactive_assistant_message_if_idle(HUB_AGENT_ID, MAIN_SESSION_ID, &msg)
            .await
            .map_err(|e| format!("deliver proactive message to hub main failed: {e}"))?
        {
            Some(s) => s,
            None => {
                return Err(
                    "skipped organic companion outreach: intelligence-hub/main became active during compose"
                        .to_owned(),
                );
            }
        }
    };

    let hub_display_name = runtime
        .agents()
        .get(HUB_AGENT_ID)
        .map(|a| a.display_name().to_owned())
        .unwrap_or_else(|_| "智能中枢".to_owned());
    let preview: String = msg.chars().take(110).collect();
    let _ = bus.publish_notice(NewNotice {
        level: ServiceNoticeLevel::Info,
        attention_level: AttentionLevel::L1,
        category: "companion_care".to_owned(),
        title: format!("{hub_display_name}给你发了条消息~"),
        detail: preview,
        agent_id: HUB_AGENT_ID.to_owned(),
        agent_name: hub_display_name,
        session_id: MAIN_SESSION_ID.to_owned(),
        deduplicate: false,
    });

    record_organic_outreach_watermark(db, moment, Utc::now(), owner_tz);

    Ok(CompanionOutreachResult {
        ok: true,
        moment: moment.as_str().to_owned(),
        session_id: MAIN_SESSION_ID.to_owned(),
        assistant_seq: seq,
        message: msg,
        weather,
    })
}

/// Immediately delivers a warm, clear Shaniu completion/status report into `intelligence-hub/main`
/// whenever a boss-authorized job (`source = hub_authorized | hub_proposal`) finishes or suspends.
pub async fn report_authorized_job_to_owner(
    runtime: &Runtime,
    bus: &AttentionBus,
    job: &JobRecord,
) -> Result<i64, String> {
    let summary_excerpt: String = job.result_summary.trim().chars().take(360).collect();
    let verify_excerpt: String = job.verify_output.trim().chars().take(200).collect();
    let is_done = job.status == JobStatus::Done;
    let msg = if is_done {
        let mut s = format!(
            "老板~ 刚才你授权交给 `{}` 办的事顺利搞定啦✨\n\n- **事项**：{}\n- **结果**：{}",
            job.agent_id,
            job.title,
            if summary_excerpt.is_empty() {
                "已执行完成并通过验收。".to_owned()
            } else {
                summary_excerpt
            }
        );
        if !verify_excerpt.is_empty() {
            s.push_str(&format!("\n- **客观验收**：`{verify_excerpt}`"));
        }
        s.push_str("\n\n要不要我接着推进下一项，还是老板先歇会儿？随时喊我就行~");
        s
    } else {
        format!(
            "老板~ 刚派给 `{}` 的「{}」遇到点小卡壳（当前状态：`{}`），我先帮你暂停拦住啦，没乱动代码：\n- 报错线索：{}\n\n要不要让我让 `后台 (brain-ops)` 换个思路再试一次，还是老板过来看一眼？",
            job.agent_id,
            job.title,
            job.status.as_str(),
            job.last_error.trim().chars().take(240).collect::<String>()
        )
    };

    let seq = runtime
        .deliver_proactive_assistant_message(HUB_AGENT_ID, MAIN_SESSION_ID, &msg)
        .await
        .map_err(|e| format!("deliver job report failed: {e}"))?;

    let _ = bus.publish_notice(NewNotice {
        level: if is_done {
            ServiceNoticeLevel::Info
        } else {
            ServiceNoticeLevel::Warning
        },
        attention_level: AttentionLevel::L1,
        category: "companion_job_report".to_owned(),
        title: if is_done {
            format!("傻妞来报喜啦：{} 完成~", job.title)
        } else {
            format!("傻妞提醒：{} 需要你看一下~", job.title)
        },
        detail: msg.chars().take(110).collect(),
        agent_id: HUB_AGENT_ID.to_owned(),
        agent_name: "傻妞".to_owned(),
        session_id: MAIN_SESSION_ID.to_owned(),
        deduplicate: false,
    });

    Ok(seq)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn bj_utc(y: i32, m: u32, d: u32, h: u32, min: u32) -> DateTime<Utc> {
        let bj = FixedOffset::east_opt(8 * 3600).unwrap();
        bj.with_ymd_and_hms(y, m, d, h, min, 0)
            .single()
            .unwrap()
            .with_timezone(&Utc)
    }

    #[test]
    fn companion_respects_active_typing_sleep_hours_and_natural_moments() {
        let now_morning = bj_utc(2026, 12, 11, 9, 30);
        // Active typing 2 min ago -> NEVER interrupt
        let active_snap = OwnerActivitySnapshot {
            last_user_msg_at: Some(now_morning - chrono::Duration::minutes(2)),
            user_msgs_last_60m: 5,
            last_outreach_at: None,
            today_organic_count: 0,
            morning_done_today: false,
            late_night_done_today: false,
        };
        assert_eq!(evaluate_companion_moment(&active_snap, now_morning), None);

        // Idle 20 min at 09:30 -> MorningReturn
        let morning_snap = OwnerActivitySnapshot {
            last_user_msg_at: Some(now_morning - chrono::Duration::minutes(20)),
            user_msgs_last_60m: 1,
            last_outreach_at: None,
            today_organic_count: 0,
            morning_done_today: false,
            late_night_done_today: false,
        };
        assert_eq!(
            evaluate_companion_moment(&morning_snap, now_morning),
            Some(CompanionMoment::MorningReturn)
        );

        // Sleeping at 03:30 (idle 2h) -> NEVER disturb
        let now_sleep = bj_utc(2026, 12, 11, 3, 30);
        let sleep_snap = OwnerActivitySnapshot {
            last_user_msg_at: Some(now_sleep - chrono::Duration::hours(2)),
            user_msgs_last_60m: 0,
            last_outreach_at: None,
            today_organic_count: 0,
            morning_done_today: false,
            late_night_done_today: false,
        };
        assert_eq!(evaluate_companion_moment(&sleep_snap, now_sleep), None);

        // Late-night coding at 23:45 (idle 12m) -> LateNightCare
        let now_late = bj_utc(2026, 12, 11, 23, 45);
        let late_snap = OwnerActivitySnapshot {
            last_user_msg_at: Some(now_late - chrono::Duration::minutes(12)),
            user_msgs_last_60m: 6,
            last_outreach_at: None,
            today_organic_count: 1,
            morning_done_today: true,
            late_night_done_today: false,
        };
        assert_eq!(
            evaluate_companion_moment(&late_snap, now_late),
            Some(CompanionMoment::LateNightCare)
        );

        // After-sprint pause at 15:20 (5 msgs in 60m, paused 15m) -> AfterSprint
        let now_afternoon = bj_utc(2026, 12, 11, 15, 20);
        let sprint_snap = OwnerActivitySnapshot {
            last_user_msg_at: Some(now_afternoon - chrono::Duration::minutes(15)),
            user_msgs_last_60m: 5,
            last_outreach_at: Some(now_afternoon - chrono::Duration::hours(4)),
            today_organic_count: 1,
            morning_done_today: true,
            late_night_done_today: false,
        };
        assert_eq!(
            evaluate_companion_moment(&sprint_snap, now_afternoon),
            Some(CompanionMoment::AfterSprint)
        );
    }

    #[test]
    fn owner_tz_parsing_and_brain_session_exclusion() {
        assert_eq!(
            resolve_owner_tz_offset(Some("- 时区：Asia/Tokyo")).local_minus_utc(),
            9 * 3600
        );
        assert_eq!(
            resolve_owner_tz_offset(Some("- Timezone: UTC-5")).local_minus_utc(),
            -5 * 3600
        );
        assert_eq!(
            resolve_owner_tz_offset(Some("- Timezone: +05:30")).local_minus_utc(),
            5 * 3600 + 1800
        );
        assert_eq!(
            resolve_owner_tz_offset(Some("无时区字段")).local_minus_utc(),
            8 * 3600
        );

        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE chat_history (
                seq INTEGER PRIMARY KEY AUTOINCREMENT,
                agent_id TEXT NOT NULL,
                session_id TEXT NOT NULL,
                role TEXT NOT NULL,
                content TEXT NOT NULL,
                created_at TEXT NOT NULL
            );",
        )
        .unwrap();
        conn.execute_batch(AUTONOMY_SCHEMA_SQL).unwrap();
        let now = Utc::now();
        let brain_ts = (now - chrono::Duration::minutes(1)).to_rfc3339();
        let user_ts = (now - chrono::Duration::minutes(20)).to_rfc3339();
        conn.execute(
            "INSERT INTO chat_history (agent_id, session_id, role, content, created_at)
             VALUES ('intelligence-hub', 'main', 'user', '早上好', ?1)",
            params![user_ts],
        )
        .unwrap();
        // `brain-ops` user-role directive prompt MUST NOT count as owner activity
        conn.execute(
            "INSERT INTO chat_history (agent_id, session_id, role, content, created_at)
             VALUES ('intelligence-hub', 'brain-ops', 'user', '后台巡检任务', ?1)",
            params![brain_ts],
        )
        .unwrap();
        let db = std::sync::Arc::new(std::sync::Mutex::new(conn));
        let snap = collect_owner_activity_with_tz(&db, now, default_tz_offset());
        assert_eq!(snap.user_msgs_last_60m, 1);
        assert_eq!(
            snap.last_user_msg_at.map(|t| t.timestamp()),
            Some((now - chrono::Duration::minutes(20)).timestamp())
        );

        let dir = tempfile::tempdir().unwrap();
        let oversized = "x".repeat(600 * 1024);
        assert!(
            write_companion_memory(dir.path(), &oversized).is_err(),
            "companion memory writes must enforce mind.rs size cap"
        );
    }
}
