use chrono::{DateTime, Datelike, Duration, FixedOffset, TimeZone, Timelike, Utc};

use super::error::DomainError;

const CRON_SEARCH_DAYS: i64 = 366 * 2;
const DEFAULT_TZ_OFFSET_SECS: i32 = 8 * 3600; // Asia/Shanghai (+08:00)

/// Default scheduler timezone: Asia/Shanghai (+08:00).
pub(super) fn default_tz() -> FixedOffset {
    FixedOffset::east_opt(DEFAULT_TZ_OFFSET_SECS).expect("valid +08:00 offset")
}

// ---------------------------------------------------------------------------
// 5-field standard Cron parser (`min hour dom month dow`, Asia/Shanghai +08:00)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
pub(super) struct ParsedCron {
    minute: u64,
    hour: u64,
    dom: u64,
    month: u64,
    dow: u64,
    dom_any: bool,
    dow_any: bool,
}

pub(super) fn normalize_cron(raw: &str) -> Result<String, DomainError> {
    let fields: Vec<&str> = raw.split_whitespace().collect();
    if fields.len() != 5 {
        return Err(DomainError::InvalidInput(format!(
            "cron must have 5 whitespace-separated fields (min hour dom month dow), got {}",
            fields.len()
        )));
    }
    let norm = fields.join(" ");
    if norm.len() > 80 {
        return Err(DomainError::InvalidInput("cron expression too long".into()));
    }
    Ok(norm)
}

pub(super) fn parse_cron(expr: &str) -> Result<ParsedCron, DomainError> {
    let fields: Vec<&str> = expr.split_whitespace().collect();
    if fields.len() != 5 {
        return Err(DomainError::InvalidInput(
            "cron must have 5 fields: min hour dom month dow".into(),
        ));
    }
    let minute = parse_cron_field(fields[0], 0, 59, false)?;
    let hour = parse_cron_field(fields[1], 0, 23, false)?;
    let dom = parse_cron_field(fields[2], 1, 31, false)?;
    let month = parse_cron_field(fields[3], 1, 12, false)?;
    let dow = parse_cron_field(fields[4], 0, 7, true)?;

    Ok(ParsedCron {
        minute,
        hour,
        dom,
        month,
        dow,
        dom_any: fields[2] == "*",
        dow_any: fields[4] == "*",
    })
}

fn parse_cron_field(raw: &str, min: u32, max: u32, is_dow: bool) -> Result<u64, DomainError> {
    let mut mask = 0u64;
    for part in raw.split(',') {
        let part = part.trim();
        if part.is_empty() {
            return Err(DomainError::InvalidInput(format!(
                "empty item in cron field '{raw}'"
            )));
        }
        let (range_part, step) = match part.split_once('/') {
            Some((left, step_str)) => {
                let s: u32 = step_str.parse().map_err(|_| {
                    DomainError::InvalidInput(format!("invalid cron step '{step_str}'"))
                })?;
                if s == 0 {
                    return Err(DomainError::InvalidInput("cron step cannot be 0".into()));
                }
                (left, s)
            }
            None => (part, 1),
        };

        let (start, end) = if range_part == "*" {
            (min, if is_dow { 6 } else { max })
        } else if let Some((a, b)) = range_part.split_once('-') {
            let start = parse_cron_num(a, min, max)?;
            let end = parse_cron_num(b, min, max)?;
            if start > end {
                return Err(DomainError::InvalidInput(format!(
                    "invalid cron range '{range_part}'"
                )));
            }
            (start, end)
        } else {
            let val = parse_cron_num(range_part, min, max)?;
            if part.contains('/') {
                (val, if is_dow { 6 } else { max })
            } else {
                (val, val)
            }
        };

        let mut v = start;
        while v <= end {
            let bit = if is_dow && v == 7 { 0 } else { v };
            mask |= 1u64 << bit;
            match v.checked_add(step) {
                Some(next) => v = next,
                None => break,
            }
        }
    }
    if mask == 0 {
        return Err(DomainError::InvalidInput(format!(
            "cron field '{raw}' matched no values"
        )));
    }
    Ok(mask)
}

fn parse_cron_num(raw: &str, min: u32, max: u32) -> Result<u32, DomainError> {
    let n: u32 = raw
        .parse()
        .map_err(|_| DomainError::InvalidInput(format!("invalid cron number '{raw}'")))?;
    if n < min || n > max {
        return Err(DomainError::InvalidInput(format!(
            "cron value {n} out of range {min}..={max}"
        )));
    }
    Ok(n)
}

pub(super) fn next_after(cron: &ParsedCron, after_utc: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let tz = default_tz();
    let local = after_utc.with_timezone(&tz);
    // Start strictly on the next whole minute.
    let truncated = local.with_second(0)?.with_nanosecond(0)?;
    let mut candidate = truncated + Duration::minutes(1);
    let deadline = candidate + Duration::days(CRON_SEARCH_DAYS);

    while candidate <= deadline {
        if (cron.month & (1u64 << candidate.month())) == 0 {
            let next_month = if candidate.month() == 12 {
                tz.with_ymd_and_hms(candidate.year() + 1, 1, 1, 0, 0, 0)
                    .single()?
            } else {
                tz.with_ymd_and_hms(candidate.year(), candidate.month() + 1, 1, 0, 0, 0)
                    .single()?
            };
            candidate = next_month;
            continue;
        }

        let dom_match = (cron.dom & (1u64 << candidate.day())) != 0;
        let dow_num = candidate.weekday().num_days_from_sunday(); // Sun=0..Sat=6
        let dow_match = (cron.dow & (1u64 << dow_num)) != 0;
        let day_ok = match (cron.dom_any, cron.dow_any) {
            (true, true) => true,
            (true, false) => dow_match,
            (false, true) => dom_match,
            (false, false) => dom_match || dow_match,
        };
        if !day_ok {
            let next_day = (candidate + Duration::days(1))
                .with_hour(0)?
                .with_minute(0)?
                .with_second(0)?;
            candidate = next_day;
            continue;
        }

        if (cron.hour & (1u64 << candidate.hour())) == 0 {
            candidate = (candidate + Duration::hours(1)).with_minute(0)?;
            continue;
        }

        if (cron.minute & (1u64 << candidate.minute())) == 0 {
            candidate += Duration::minutes(1);
            continue;
        }

        return Some(candidate.with_timezone(&Utc));
    }

    None
}
