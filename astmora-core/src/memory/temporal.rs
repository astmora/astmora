use std::collections::HashSet;

use chrono::{DateTime, Datelike, Duration as ChronoDuration, NaiveDate, TimeZone, Utc};

use crate::domain::tokenize_for_fts;

/// Structured temporal window extracted deterministically from a natural-language recall query.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TemporalFilter {
    pub after: Option<DateTime<Utc>>,
    pub before: Option<DateTime<Utc>>,
    /// Query text with explicit temporal phrases removed so strict AND FTS & coverage checks
    /// focus strictly on topical content terms.
    pub cleaned_query: String,
    pub has_temporal_cue: bool,
}

impl TemporalFilter {
    pub fn matches_timestamp(&self, ts: DateTime<Utc>) -> bool {
        if let Some(after) = self.after {
            if ts < after {
                return false;
            }
        }
        if let Some(before) = self.before {
            if ts > before {
                return false;
            }
        }
        true
    }
}

/// Deterministically parse Chinese & English temporal constraints from `query` relative to `now`
/// (zero tokens, sub-microsecond).
pub fn parse_temporal_query(query: &str, now: DateTime<Utc>) -> TemporalFilter {
    let mut cleaned = query.trim().to_owned();
    let mut after: Option<DateTime<Utc>> = None;
    let mut before: Option<DateTime<Utc>> = None;
    let mut has_cue = false;

    let today_start = start_of_day_utc(now.date_naive());

    // 1. Explicit ISO date `YYYY-MM-DD` or `YYYY-MM`
    if let Some((span_text, y, m, d_opt)) = find_explicit_date(&cleaned) {
        if let Some(day) = d_opt {
            if let Some(date) = NaiveDate::from_ymd_opt(y, m, day) {
                let s = start_of_day_utc(date);
                let e = s + ChronoDuration::days(1) - ChronoDuration::seconds(1);
                after = Some(s);
                before = Some(e);
                has_cue = true;
                cleaned = cleaned.replace(&span_text, " ");
            }
        } else if let Some((s, e)) = month_bounds_utc(y, m) {
            after = Some(s);
            before = Some(e);
            has_cue = true;
            cleaned = cleaned.replace(&span_text, " ");
        }
    }

    // 2. Explicit Chinese date `YYYY年M月D日` / `YYYY年M月` / `M月D日`
    if !has_cue {
        if let Some((span_text, y_opt, m, d_opt)) = find_cjk_date(&cleaned) {
            let year = y_opt.unwrap_or_else(|| now.year());
            if let Some(day) = d_opt {
                if let Some(date) = NaiveDate::from_ymd_opt(year, m, day) {
                    let s = start_of_day_utc(date);
                    let e = s + ChronoDuration::days(1) - ChronoDuration::seconds(1);
                    after = Some(s);
                    before = Some(e);
                    has_cue = true;
                    cleaned = cleaned.replace(&span_text, " ");
                }
            } else if let Some((s, e)) = month_bounds_utc(year, m) {
                after = Some(s);
                before = Some(e);
                has_cue = true;
                cleaned = cleaned.replace(&span_text, " ");
            }
        }
    }

    // 3. Relative numeric spans: `最近N天`, `近N天`, `last N days`, `past N weeks`, etc.
    if !has_cue {
        if let Some((span_text, days)) = find_relative_days_span(&cleaned) {
            after = Some(now - ChronoDuration::days(days.clamp(1, 3650)));
            before = Some(now);
            has_cue = true;
            cleaned = remove_case_insensitive(&cleaned, &span_text);
        }
    }

    // 4. Named relative windows (Chinese + English)
    if !has_cue {
        let lower = cleaned.to_lowercase();
        if contains_any(&lower, &["今天", "今日", "today"]) {
            after = Some(today_start);
            before = Some(now);
            has_cue = true;
            cleaned = strip_tokens(&cleaned, &["今天", "今日", "today"]);
        } else if contains_any(&lower, &["昨天", "昨日", "yesterday"]) {
            let y_start = today_start - ChronoDuration::days(1);
            let y_end = today_start - ChronoDuration::seconds(1);
            after = Some(y_start);
            before = Some(y_end);
            has_cue = true;
            cleaned = strip_tokens(&cleaned, &["昨天", "昨日", "yesterday"]);
        } else if contains_any(&lower, &["前天"]) {
            let d_start = today_start - ChronoDuration::days(2);
            let d_end = today_start - ChronoDuration::days(1) - ChronoDuration::seconds(1);
            after = Some(d_start);
            before = Some(d_end);
            has_cue = true;
            cleaned = strip_tokens(&cleaned, &["前天"]);
        } else if contains_any(&lower, &["上周", "上星期", "上礼拜", "last week"]) {
            let days_since_mon = i64::from(now.weekday().num_days_from_monday());
            let this_mon = today_start - ChronoDuration::days(days_since_mon);
            let last_mon = this_mon - ChronoDuration::days(7);
            let last_sun_end = this_mon - ChronoDuration::seconds(1);
            after = Some(last_mon);
            before = Some(last_sun_end);
            has_cue = true;
            cleaned = strip_tokens(&cleaned, &["上周", "上星期", "上礼拜", "last week"]);
        } else if contains_any(&lower, &["本周", "这周", "这星期", "this week"]) {
            let days_since_mon = i64::from(now.weekday().num_days_from_monday());
            let this_mon = today_start - ChronoDuration::days(days_since_mon);
            after = Some(this_mon);
            before = Some(now);
            has_cue = true;
            cleaned = strip_tokens(&cleaned, &["本周", "这周", "这星期", "this week"]);
        } else if contains_any(&lower, &["上个月", "上月", "last month"]) {
            let (py, pm) = if now.month() == 1 {
                (now.year() - 1, 12)
            } else {
                (now.year(), now.month() - 1)
            };
            if let Some((s, e)) = month_bounds_utc(py, pm) {
                after = Some(s);
                before = Some(e);
                has_cue = true;
                cleaned = strip_tokens(&cleaned, &["上个月", "上月", "last month"]);
            }
        } else if contains_any(&lower, &["本月", "这个月", "this month"]) {
            if let Some((s, _)) = month_bounds_utc(now.year(), now.month()) {
                after = Some(s);
                before = Some(now);
                has_cue = true;
                cleaned = strip_tokens(&cleaned, &["本月", "这个月", "this month"]);
            }
        } else if contains_any(&lower, &["去年", "last year"]) {
            let py = now.year() - 1;
            if let (Some(s), Some(e)) = (
                NaiveDate::from_ymd_opt(py, 1, 1).map(start_of_day_utc),
                NaiveDate::from_ymd_opt(py + 1, 1, 1)
                    .map(|d| start_of_day_utc(d) - ChronoDuration::seconds(1)),
            ) {
                after = Some(s);
                before = Some(e);
                has_cue = true;
                cleaned = strip_tokens(&cleaned, &["去年", "last year"]);
            }
        }
    }

    let normalized_cleaned = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let final_cleaned = if normalized_cleaned.trim().is_empty() {
        query.trim().to_owned()
    } else {
        normalized_cleaned
    };

    TemporalFilter {
        after,
        before,
        cleaned_query: final_cleaned,
        has_temporal_cue: has_cue,
    }
}

/// Detect whether `query` relies on conversational coreference ("上次那个", "刚才的方案", "it",
/// "that one", or a terse follow-up <= 12 chars) and deterministically enrich it with salient
/// anchor tokens from the immediately preceding 1-2 turns for recall ONLY (never mutates prompt).
pub fn contextualize_recall_query(query: &str, recent_turn_texts: &[String]) -> String {
    let clean = query.trim();
    if clean.is_empty() || recent_turn_texts.is_empty() {
        return clean.to_owned();
    }
    let lower = clean.to_lowercase();
    let compact_len = clean.chars().filter(|c| !c.is_whitespace()).count();

    const COREF_MARKERS: &[&str] = &[
        "上次",
        "刚才",
        "刚刚",
        "那个",
        "这个",
        "那条",
        "这条",
        "上面",
        "前面",
        "之前",
        "原先",
        "原来的",
        "按之前",
        "照旧",
        "继续",
        "它的",
        "把它",
        "它",
        "那套",
        "该方案",
        "the same",
        "that one",
        "previous",
        "earlier",
        "above",
        "last time",
    ];
    let has_coref_marker = COREF_MARKERS.iter().any(|m| lower.contains(m))
        || lower
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|w| matches!(w, "it" | "its" | "that" | "those" | "them" | "this"));

    let needs_context = has_coref_marker || compact_len <= 12;
    if !needs_context {
        return clean.to_owned();
    }

    let query_toks: HashSet<String> = tokenize_for_fts(&lower)
        .split_whitespace()
        .map(ToOwned::to_owned)
        .collect();

    const STOP_ANCHORS: &[&str] = &[
        "the",
        "and",
        "for",
        "with",
        "from",
        "this",
        "that",
        "have",
        "will",
        "into",
        "about",
        "your",
        "our",
        "user",
        "assistant",
        "http",
        "https",
        "true",
        "false",
        "null",
        "什么",
        "怎么",
        "如何",
        "可以",
        "需要",
        "应该",
        "我们",
        "你们",
        "这个",
        "那个",
        "一下",
        "已经",
        "完成",
        "继续",
        "刚才",
        "上次",
        "之前",
        "目前",
        "现在",
        "问题",
        "处理",
        "确认",
    ];

    let mut anchors: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    // Scan newest recent turns first and prefer distinctive identifiers / technical symbols / CJK bigrams.
    for turn in recent_turn_texts.iter().rev().take(3) {
        let stripped = strip_injected_memory_blocks(turn);
        // 1) Backticked symbols & hyphenated/snake_case/CamelCase ASCII terms first (highest signal)
        for raw in stripped.split(|c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    '`' | '"'
                        | '\''
                        | '('
                        | ')'
                        | '['
                        | ']'
                        | '{'
                        | '}'
                        | ','
                        | ';'
                        | '，'
                        | '。'
                        | '：'
                        | '（'
                        | '）'
                        | '《'
                        | '》'
                        | '、'
                        | '？'
                        | '！'
                )
        }) {
            let tok = raw.trim_matches(|c: char| matches!(c, '.' | ':' | '/' | '-' | '_'));
            if tok.len() >= 3 && tok.len() <= 36 {
                let is_ascii_ident = tok
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
                let has_alpha_or_port = tok.bytes().any(|b| b.is_ascii_alphabetic())
                    || (tok.len() >= 4 && tok.bytes().all(|b| b.is_ascii_digit()));
                if is_ascii_ident && has_alpha_or_port {
                    let low_tok = tok.to_ascii_lowercase();
                    if !STOP_ANCHORS.contains(&low_tok.as_str())
                        && !query_toks.contains(&low_tok)
                        && seen.insert(low_tok)
                    {
                        anchors.push(tok.to_owned());
                        if anchors.len() >= 6 {
                            break;
                        }
                    }
                }
            }
        }
        if anchors.len() >= 6 {
            break;
        }
        // 2) Salient CJK bigrams/terms if we still need context anchors
        for tok in tokenize_for_fts(&stripped).split_whitespace() {
            if tok.chars().count() < 2 || tok.is_ascii() {
                continue;
            }
            if STOP_ANCHORS.contains(&tok) || query_toks.contains(tok) {
                continue;
            }
            if seen.insert(tok.to_owned()) {
                anchors.push(tok.to_owned());
                if anchors.len() >= 6 {
                    break;
                }
            }
        }
        if anchors.len() >= 6 {
            break;
        }
    }

    if anchors.is_empty() {
        clean.to_owned()
    } else {
        format!("{clean} {}", anchors.join(" "))
    }
}

/// Strip runtime-injected context / memory / board / hint XML blocks from a user or assistant
/// message before coreference extraction, session distillation, or session-to-KB sync.
pub fn strip_injected_memory_blocks(raw: &str) -> String {
    const TAGS: &[&str] = &[
        "memory-recall",
        "kb-hints",
        "memory-delta",
        "board-state",
        "experience-hints",
        "memory-correction-hint",
        "system-reminder",
        "context-hints",
    ];
    let mut cur = raw.to_owned();
    for tag in TAGS {
        let open = format!("<{tag}");
        let close = format!("</{tag}>");
        while let Some(s) = cur.find(&open) {
            let next_byte = cur.as_bytes().get(s + open.len()).copied();
            if !matches!(next_byte, Some(b'>' | b' ' | b'\t' | b'\n' | b'\r')) {
                break;
            }
            if let Some(e_rel) = cur[s..].find(&close) {
                cur.replace_range(s..s + e_rel + close.len(), " ");
            } else {
                break;
            }
        }
    }
    cur
}

fn start_of_day_utc(date: NaiveDate) -> DateTime<Utc> {
    Utc.from_utc_datetime(&date.and_hms_opt(0, 0, 0).expect("valid midnight"))
}

fn month_bounds_utc(year: i32, month: u32) -> Option<(DateTime<Utc>, DateTime<Utc>)> {
    let start = NaiveDate::from_ymd_opt(year, month, 1)?;
    let (ny, nm) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    let next_start = NaiveDate::from_ymd_opt(ny, nm, 1)?;
    Some((
        start_of_day_utc(start),
        start_of_day_utc(next_start) - ChronoDuration::seconds(1),
    ))
}

fn contains_any(hay: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| hay.contains(n))
}

fn strip_tokens(input: &str, needles: &[&str]) -> String {
    let mut out = input.to_owned();
    for n in needles {
        out = remove_case_insensitive(&out, n);
    }
    out
}

fn remove_case_insensitive(input: &str, needle: &str) -> String {
    if needle.is_empty() {
        return input.to_owned();
    }
    if needle.is_ascii() {
        let lower = input.to_ascii_lowercase();
        let n_low = needle.to_ascii_lowercase();
        if let Some(pos) = lower.find(&n_low) {
            let mut out = String::with_capacity(input.len());
            out.push_str(&input[..pos]);
            out.push(' ');
            out.push_str(&input[pos + needle.len()..]);
            return out;
        }
        input.to_owned()
    } else {
        input.replace(needle, " ")
    }
}

fn find_explicit_date(text: &str) -> Option<(String, i32, u32, Option<u32>)> {
    let bytes = text.as_bytes();
    let n = bytes.len();
    for i in 0..n {
        if i + 7 > n {
            break;
        }
        if bytes[i..i + 4].iter().all(u8::is_ascii_digit)
            && matches!(bytes[i + 4], b'-' | b'/')
            && bytes[i + 5..i + 7].iter().all(u8::is_ascii_digit)
        {
            let year: i32 = text[i..i + 4].parse().ok()?;
            let month: u32 = text[i + 5..i + 7].parse().ok()?;
            if !(1990..=2100).contains(&year) || !(1..=12).contains(&month) {
                continue;
            }
            if i + 10 <= n
                && matches!(bytes[i + 7], b'-' | b'/')
                && bytes[i + 8..i + 10].iter().all(u8::is_ascii_digit)
            {
                let day: u32 = text[i + 8..i + 10].parse().ok()?;
                if (1..=31).contains(&day) {
                    return Some((text[i..i + 10].to_owned(), year, month, Some(day)));
                }
            }
            return Some((text[i..i + 7].to_owned(), year, month, None));
        }
    }
    None
}

fn find_cjk_date(text: &str) -> Option<(String, Option<i32>, u32, Option<u32>)> {
    // Match `YYYY年M月D日`, `YYYY年M月`, or `M月D日`
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    for idx in 0..chars.len() {
        if !chars[idx].1.is_ascii_digit() {
            continue;
        }
        let start_byte = chars[idx].0;
        let mut cur = idx;
        let mut num1 = 0u32;
        let mut digits1 = 0usize;
        while cur < chars.len() && chars[cur].1.is_ascii_digit() && digits1 < 4 {
            num1 = num1 * 10 + (chars[cur].1 as u32 - '0' as u32);
            cur += 1;
            digits1 += 1;
        }
        if cur >= chars.len() {
            continue;
        }
        if chars[cur].1 == '年' && digits1 == 4 && (1990..=2100).contains(&(num1 as i32)) {
            cur += 1;
            let mut m = 0u32;
            let mut dm = 0usize;
            while cur < chars.len() && chars[cur].1.is_ascii_digit() && dm < 2 {
                m = m * 10 + (chars[cur].1 as u32 - '0' as u32);
                cur += 1;
                dm += 1;
            }
            if dm > 0 && cur < chars.len() && chars[cur].1 == '月' && (1..=12).contains(&m) {
                cur += 1;
                let end_after_month = if cur < chars.len() {
                    chars[cur].0
                } else {
                    text.len()
                };
                // Optional day `D日` or `D号`
                let mut d = 0u32;
                let mut dd = 0usize;
                while cur < chars.len() && chars[cur].1.is_ascii_digit() && dd < 2 {
                    d = d * 10 + (chars[cur].1 as u32 - '0' as u32);
                    cur += 1;
                    dd += 1;
                }
                if dd > 0
                    && cur < chars.len()
                    && matches!(chars[cur].1, '日' | '号')
                    && (1..=31).contains(&d)
                {
                    let end_byte = if cur + 1 < chars.len() {
                        chars[cur + 1].0
                    } else {
                        text.len()
                    };
                    return Some((
                        text[start_byte..end_byte].to_owned(),
                        Some(num1 as i32),
                        m,
                        Some(d),
                    ));
                }
                return Some((
                    text[start_byte..end_after_month].to_owned(),
                    Some(num1 as i32),
                    m,
                    None,
                ));
            }
        } else if chars[cur].1 == '月' && (1..=12).contains(&num1) {
            cur += 1;
            let mut d = 0u32;
            let mut dd = 0usize;
            while cur < chars.len() && chars[cur].1.is_ascii_digit() && dd < 2 {
                d = d * 10 + (chars[cur].1 as u32 - '0' as u32);
                cur += 1;
                dd += 1;
            }
            if dd > 0
                && cur < chars.len()
                && matches!(chars[cur].1, '日' | '号')
                && (1..=31).contains(&d)
            {
                let end_byte = if cur + 1 < chars.len() {
                    chars[cur + 1].0
                } else {
                    text.len()
                };
                return Some((text[start_byte..end_byte].to_owned(), None, num1, Some(d)));
            }
        }
    }
    None
}

fn find_relative_days_span(text: &str) -> Option<(String, i64)> {
    // Chinese: `最近3天` / `近7天` / `最近2周` / `近3个月`
    for prefix in ["最近", "过去", "近"] {
        if let Some(pos) = text.find(prefix) {
            let after = &text[pos + prefix.len()..];
            let trimmed_after = after.trim_start();
            let ws_len = after.len() - trimmed_after.len();
            let digits: String = trimmed_after
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if !digits.is_empty() {
                if let Ok(n) = digits.parse::<i64>() {
                    let rest = &trimmed_after[digits.len()..];
                    for (unit, mult) in [
                        ("个月", 30),
                        ("月", 30),
                        ("周", 7),
                        ("星期", 7),
                        ("天", 1),
                        ("日", 1),
                    ] {
                        if rest.starts_with(unit) {
                            let end = pos + prefix.len() + ws_len + digits.len() + unit.len();
                            return Some((text[pos..end].to_owned(), n.saturating_mul(mult)));
                        }
                    }
                }
            }
        }
    }
    // English: `last 7 days` / `past 2 weeks` / `last 3 months`
    let lower = text.to_ascii_lowercase();
    for prefix in ["last ", "past "] {
        if let Some(pos) = lower.find(prefix) {
            let after = &lower[pos + prefix.len()..];
            let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !digits.is_empty() {
                if let Ok(n) = digits.parse::<i64>() {
                    let rest = after[digits.len()..].trim_start();
                    let ws = after[digits.len()..].len() - rest.len();
                    for (unit, mult) in [
                        ("months", 30),
                        ("month", 30),
                        ("weeks", 7),
                        ("week", 7),
                        ("days", 1),
                        ("day", 1),
                    ] {
                        if rest.starts_with(unit) {
                            let end = pos + prefix.len() + digits.len() + ws + unit.len();
                            return Some((text[pos..end].to_owned(), n.saturating_mul(mult)));
                        }
                    }
                }
            }
        }
    }
    None
}

/// Deterministically detect whether the user's message is correcting or invalidating an outdated
/// fact / suggestion from the previous turn (zero tokens, conservative against false positives).
pub fn detect_user_correction_intent(text: &str) -> bool {
    let clean = text.trim();
    if clean.is_empty() {
        return false;
    }
    let lower = clean.to_lowercase();
    const CORRECTION_PHRASES: &[&str] = &[
        "不对",
        "错了",
        "说错了",
        "弄错了",
        "搞错了",
        "不是这样",
        "早就改了",
        "已经改了",
        "早改了",
        "早就换了",
        "已经换了",
        "早就迁了",
        "别再用",
        "不要再用",
        "那是旧的",
        "这是旧的",
        "过时了",
        "已经过时",
        "已过时",
        "已弃用",
        "已经废弃",
        "早废弃了",
        "不再使用",
        "that's wrong",
        "that is wrong",
        "you're wrong",
        "outdated",
        "no longer valid",
        "no longer used",
        "stop using that",
        "that's old",
        "already changed",
        "deprecated now",
    ];
    CORRECTION_PHRASES.iter().any(|p| lower.contains(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_chinese_and_english_temporal_expressions() {
        let now = Utc.with_ymd_and_hms(2026, 12, 13, 10, 0, 0).unwrap(); // Sunday

        let f1 = parse_temporal_query("昨天我们定的网关端口是多少", now);
        assert!(f1.has_temporal_cue);
        assert_eq!(
            f1.after.unwrap().date_naive(),
            NaiveDate::from_ymd_opt(2026, 12, 12).unwrap()
        );
        assert_eq!(
            f1.before.unwrap().date_naive(),
            NaiveDate::from_ymd_opt(2026, 12, 12).unwrap()
        );
        assert!(!f1.cleaned_query.contains("昨天"));
        assert!(f1.cleaned_query.contains("网关端口"));

        let f2 = parse_temporal_query("最近7天部署失败的原因", now);
        assert!(f2.has_temporal_cue);
        assert_eq!(f2.after.unwrap(), now - ChronoDuration::days(7));
        assert!(!f2.cleaned_query.contains("最近7天"));

        let f3 = parse_temporal_query("2026年10月支付架构决策", now);
        assert!(f3.has_temporal_cue);
        assert_eq!(f3.after.unwrap().month(), 10);
        assert_eq!(f3.before.unwrap().day(), 31);
        assert!(!f3.cleaned_query.contains("2026年10月"));

        let f4 = parse_temporal_query("decisions from last 14 days about postgres", now);
        assert!(f4.has_temporal_cue);
        assert_eq!(f4.after.unwrap(), now - ChronoDuration::days(14));
        assert!(f4.cleaned_query.contains("postgres"));
    }

    #[test]
    fn contextualize_recall_query_resolves_pronouns_from_recent_turns() {
        let history = vec![
            "帮我排查 `pg_bouncer` 连接池和 `billing-gateway` 8443 端口超时问题".to_owned(),
            "已确认 `pg_bouncer` 上限为 40，`billing-gateway` 监听 8443。".to_owned(),
        ];
        let expanded = contextualize_recall_query("还是按上次那个配置改吧", &history);
        assert!(
            expanded.contains("pg_bouncer") || expanded.contains("billing-gateway"),
            "expected contextual anchors in expanded query: {expanded}"
        );

        // Self-contained long query without pronouns should remain untouched.
        let standalone = "请总结 Astmora Android 投屏低延迟编码参数与码率控制方案";
        assert_eq!(contextualize_recall_query(standalone, &history), standalone);
    }
}
