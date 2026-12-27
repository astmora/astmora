//! Lightweight client-side voice noise filter and continuous-call action detector for native pet.
//!
//! All real command routing (0ms fast-paths, site/app resolution, cross-device prefix extraction,
//! LLM intent brain, visible Chrome CDP, and desktop/Android control) lives on `astmora-server`
//! (`devices/live_smart.rs`) so desktop, web, and Android clients share identical smart routing.

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WakeWordMatch {
    /// User only called the wake word (e.g. "Astmora", "阿斯莫拉", "莫拉你在吗").
    BareWake,
    /// User spoke a full command or question in one breath after the wake word (e.g. "阿斯莫拉，打开微信").
    WithPayload(String),
}

const DEFAULT_WAKE_WORDS: &[&str] = &[
    "阿斯莫拉",
    "astmora",
    "莫拉莫拉",
    "智能中枢",
    "小墨小墨",
    "小柠小柠",
    "小墨",
    "小柠",
    "莫拉",
    "中枢",
];

pub fn parse_custom_wake_words(raw: Option<&str>) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(val) = raw {
        for part in val.split([',', '，', ';', '；', '|']) {
            let trimmed = part.trim();
            if !trimmed.is_empty() && !out.iter().any(|x: &String| x.eq_ignore_ascii_case(trimmed)) {
                out.push(trimmed.to_owned());
            }
        }
    }
    out
}

fn strip_leading_attention_interjections(mut s: &str) -> &str {
    loop {
        s = trim_edge_punct(s);
        let mut changed = false;
        for filler in [
            "喂", "哎", "诶", "唉", "啊", "嗯", "嘿", "嗨", "你好", "哈喽", "哈啰", "那个", "请问",
            "hey", "hi", "hello",
        ] {
            let lower = s.to_ascii_lowercase();
            if lower.starts_with(filler) && s.is_char_boundary(filler.len()) {
                let rest = trim_edge_punct(&s[filler.len()..]);
                if !rest.is_empty() {
                    s = rest;
                    changed = true;
                    break;
                }
            }
        }
        if !changed {
            return s;
        }
    }
}

fn strip_one_wake_prefix<'a>(s: &'a str, custom_words: &[String]) -> Option<&'a str> {
    let trimmed = trim_edge_punct(s);
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();

    let mut candidates: Vec<String> = custom_words
        .iter()
        .map(|w| w.trim().to_ascii_lowercase())
        .filter(|w| !w.is_empty())
        .collect();
    for &w in DEFAULT_WAKE_WORDS {
        if !candidates.iter().any(|c| c == w) {
            candidates.push(w.to_owned());
        }
    }
    candidates.sort_by(|a, b| b.len().cmp(&a.len()));

    for word in candidates {
        if lower.starts_with(&word) && trimmed.is_char_boundary(word.len()) {
            return Some(&trimmed[word.len()..]);
        }
    }
    None
}

fn is_bare_wake_tail(raw: &str) -> bool {
    let norm = trim_edge_punct(raw).to_ascii_lowercase();
    if norm.is_empty() {
        return true;
    }
    matches!(
        norm.as_str(),
        "在吗"
            | "你在吗"
            | "在不在"
            | "你在不在"
            | "在不在呀"
            | "在不在啊"
            | "在呢"
            | "听得到吗"
            | "能听到吗"
            | "听见了吗"
            | "你好"
            | "嗨"
            | "嘿"
            | "醒醒"
            | "醒一下"
            | "过来"
            | "出来"
            | "啊"
            | "呀"
            | "呢"
            | "哦"
    )
}

/// Detects ASR hotword-prompt regurgitation echoes (where qwen3-asr echoes its comma-separated
/// bias prompt during silence/ambient breath) so they never trigger wake-ups or chat turns.
pub fn is_asr_prompt_hallucination(raw: &str) -> bool {
    let trimmed = trim_edge_punct(raw);
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    const SIGNATURES: &[&str] = &[
        "打开微信,打开浏览器",
        "打开浏览器,打开百度",
        "关闭唤醒,关闭主动对话",
        "libreoffice,workstation",
        "网易云音乐,飞书",
        "淘宝,京东,b站",
        "往下滚,往上滚",
        "小牛,傻妞",
        "astmora,阿斯莫拉",
        "阿斯莫拉,莫拉",
        "莫拉,小墨",
        "小墨,小柠",
    ];
    if SIGNATURES.iter().any(|sig| lower.contains(sig)) {
        return true;
    }
    let parts: Vec<&str> = trimmed
        .split([',', '，', '、'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if parts.len() >= 3 {
        const VOCAB: &[&str] = &[
            "astmora", "阿斯莫拉", "莫拉", "小墨", "小柠", "智能中枢", "小牛", "傻妞",
            "打开微信", "打开浏览器", "打开百度", "搜索", "点击", "往下滚", "往上滚",
            "刷新", "关闭标签页", "急停", "继续", "恢复", "交还ai", "闭麦", "关闭唤醒",
            "关闭主动对话", "确认", "取消", "隔离屏", "淘宝", "京东", "b站", "知乎",
            "抖音", "小红书", "网易云音乐", "飞书", "libreoffice", "workstation",
        ];
        let hits = parts
            .iter()
            .filter(|p| {
                let pl = p.to_ascii_lowercase();
                VOCAB.iter().any(|v| *v == pl)
            })
            .count();
        if hits >= 3 && hits * 2 >= parts.len() {
            return true;
        }
    }
    false
}

/// Matches wake words ONLY at the beginning of an utterance (after optional short interjections)
/// to avoid accidental activations when videos, meetings, or background speech mention "Astmora".
pub fn match_wake_word_utterance(raw: &str, custom_words: &[String]) -> Option<WakeWordMatch> {
    if is_asr_prompt_hallucination(raw) {
        return None;
    }
    let cleaned = strip_leading_attention_interjections(raw);
    let mut rest = strip_one_wake_prefix(cleaned, custom_words)?;

    // Allow repeated wake calls like "莫拉，莫拉，打开微信"
    while let Some(next_rest) = strip_one_wake_prefix(rest, custom_words) {
        rest = next_rest;
    }

    let payload = trim_edge_punct(rest);
    if is_asr_prompt_hallucination(payload) {
        return None;
    }
    if is_bare_wake_tail(payload) {
        Some(WakeWordMatch::BareWake)
    } else {
        Some(WakeWordMatch::WithPayload(payload.to_owned()))
    }
}

pub fn match_pip_window_voice_command(raw: &str) -> Option<bool> {
    let norm = collapse_repeated_short_phrase(raw).to_ascii_lowercase();
    match norm.as_str() {
        "打开小窗"
        | "显示小窗"
        | "展开小窗"
        | "弹出小窗"
        | "打开隔离屏"
        | "显示隔离屏"
        | "打开虚拟屏"
        | "显示虚拟屏"
        | "小窗呢"
        | "小窗怎么没有了"
        | "小窗怎么没了" => Some(true),
        "关闭小窗" | "关掉小窗" | "隐藏小窗" | "收起小窗" | "关掉隔离屏" => Some(false),
        _ => None,
    }
}

pub fn match_wake_standby_toggle_voice_command(raw: &str) -> Option<bool> {
    let norm = collapse_repeated_short_phrase(raw).to_ascii_lowercase();
    match norm.as_str() {
        "关闭唤醒"
        | "关掉唤醒"
        | "停止唤醒"
        | "关闭语音唤醒"
        | "关掉语音唤醒"
        | "不要监听"
        | "别监听了"
        | "关闭监听"
        | "关闭常驻监听"
        | "彻底闭麦" => Some(false),
        "开启唤醒"
        | "打开唤醒"
        | "恢复唤醒"
        | "开启语音唤醒"
        | "打开语音唤醒" => Some(true),
        _ => None,
    }
}

fn trim_edge_punct(raw: &str) -> &str {
    raw.trim().trim_matches(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '.' | '。' | '!' | '！' | '?' | '？' | ',' | '，' | '、' | ';' | '；' | ':' | '：'
            )
    })
}

pub fn strip_polite_prefixes(mut s: &str) -> &str {
    loop {
        s = trim_edge_punct(s);
        let mut changed = false;
        for prefix in ["阿斯莫拉", "astmora", "莫拉", "智能中枢", "请帮我", "麻烦帮我", "帮我", "请你", "麻烦", "请"] {
            if let Some(rest) = s.strip_prefix(prefix) {
                let rest_trimmed = trim_edge_punct(rest);
                if !rest_trimmed.is_empty() {
                    s = rest_trimmed;
                    changed = true;
                    break;
                }
            }
        }
        if !changed {
            return s;
        }
    }
}

fn looks_like_url_or_domain(raw: &str) -> bool {
    let t = raw.trim();
    let lower = t.to_ascii_lowercase();
    if (lower.starts_with("http://") || lower.starts_with("https://"))
        && !t.contains(char::is_whitespace)
    {
        return true;
    }
    if t.contains(char::is_whitespace) || !t.contains('.') {
        return false;
    }
    let host = t.split('/').next().unwrap_or("");
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() < 2 {
        return false;
    }
    let tld = parts.last().copied().unwrap_or("");
    (2..=12).contains(&tld.len()) && tld.chars().all(|c| c.is_ascii_alphabetic())
}

pub fn collapse_repeated_short_phrase(raw: &str) -> String {
    let clean = strip_polite_prefixes(raw);
    if clean.is_empty() {
        return String::new();
    }
    let parts: Vec<&str> = clean
        .split(|c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    ',' | '，' | '.' | '。' | '!' | '！' | '?' | '？' | '、' | ';' | '；'
                )
        })
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if parts.len() >= 2 && parts.len() <= 4 {
        let first = parts[0];
        if first.chars().count() <= 6 && parts.iter().all(|p| p.eq_ignore_ascii_case(first)) {
            return first.to_owned();
        }
    }
    clean.to_owned()
}

fn is_raw_dsl_or_control(lower: &str) -> bool {
    let first = lower.split_whitespace().next().unwrap_or("");
    if matches!(
        first,
        "move"
            | "click"
            | "double"
            | "drag"
            | "scroll"
            | "press"
            | "focus"
            | "type"
            | "key"
            | "wait"
            | "open"
            | "point_click"
            | "point"
            | "circle"
            | "arrow"
            | "highlight"
            | "clear"
            | "say"
            | "done"
    ) {
        return true;
    }
    matches!(
        lower,
        "stop"
            | "emergency stop"
            | "halt"
            | "停止"
            | "急停"
            | "停下"
            | "停"
            | "继续"
            | "继续吧"
            | "继续执行"
            | "继续操作"
            | "恢复"
            | "恢复控制"
            | "恢复执行"
            | "解除急停"
            | "取消急停"
            | "交还"
            | "交还ai"
            | "交还控制"
            | "交给你"
            | "交给你了"
            | "还给你"
            | "resume"
            | "continue"
            | "clear overlay"
            | "clear drawings"
            | "清除标注"
            | "清空标注"
            | "guide"
            | "guide mode"
            | "引导模式"
            | "教学模式"
            | "dry run"
            | "dry-run"
            | "dryrun"
            | "dry run mode"
            | "演练模式"
            | "background"
            | "background mode"
            | "后台模式"
            | "drive"
            | "drive mode"
            | "接管模式"
            | "画引导圈"
    )
}

fn has_screen_action_verb(s: &str) -> bool {
    if s.starts_with('点') || s.starts_with('按') || s.starts_with('填') {
        return true;
    }
    const ACTION_KEYWORDS: &[&str] = &[
        "点击", "点一下", "点开", "点选", "点进", "双击", "右键", "拖动", "拖拽", "输入",
        "打字", "按下", "快捷键", "关闭窗口", "关掉", "最小化", "最大化", "切到", "切换窗口",
        "切换标签", "截图", "画个圈", "画圈", "圈出", "标注", "帮我点", "帮我按", "帮我填",
        "右上角", "左上角", "右下角", "左下角", "按钮", "滚动", "翻页", "向下滚", "向上滚",
        "往下滚", "往上滚", "打开", "启动", "搜索", "急停", "停止", "查", "找", "价格",
        "多少钱", "天气", "刷新", "返回", "后退", "前进",
    ];
    ACTION_KEYWORDS.iter().any(|kw| s.contains(kw))
}

pub fn is_stop_voice_control_command(raw: &str) -> bool {
    let norm = collapse_repeated_short_phrase(raw).to_ascii_lowercase();
    matches!(
        norm.as_str(),
        "关闭声控"
            | "停止声控"
            | "退出声控"
            | "结束声控"
            | "关掉声控"
            | "闭麦"
            | "关麦"
            | "关闭麦克风"
            | "不用听了"
            | "别听了"
    )
}

pub fn is_end_dialogue_voice_command(raw: &str) -> bool {
    let norm = collapse_repeated_short_phrase(raw).to_ascii_lowercase();
    matches!(
        norm.as_str(),
        "闭麦"
            | "关麦"
            | "结束对话"
            | "关闭对话"
            | "停止对话"
            | "挂断"
            | "退下"
            | "退下吧"
            | "下去吧"
            | "歇着去"
            | "歇着吧"
            | "回去吧"
            | "回待机"
            | "待机吧"
            | "闭嘴"
            | "滚"
            | "先这样"
            | "先这样吧"
            | "行了"
            | "好了"
            | "好了好了"
            | "不用了"
            | "不用啦"
            | "不用"
            | "没事"
            | "没事了"
            | "没事啦"
            | "没啥事"
            | "没有了"
            | "没了"
            | "算了"
            | "拜拜"
            | "再见"
            | "别说了"
            | "安静"
            | "不用管了"
    )
}

pub fn match_proactive_toggle_voice_command(raw: &str) -> Option<bool> {
    let norm = collapse_repeated_short_phrase(raw).to_ascii_lowercase();
    match norm.as_str() {
        "关闭主动对话"
        | "关掉主动对话"
        | "停止主动对话"
        | "不要主动说话"
        | "别主动说话"
        | "不要主动搭话"
        | "别主动搭话"
        | "开启免打扰"
        | "免打扰"
        | "先别打扰我"
        | "现在别打扰" => Some(false),
        "开启主动对话"
        | "打开主动对话"
        | "恢复主动对话"
        | "开启主动搭话"
        | "可以主动找我聊"
        | "关闭免打扰" => Some(true),
        _ => None,
    }
}

pub fn is_emergency_stop_voice_command(raw: &str) -> bool {
    let norm = collapse_repeated_short_phrase(raw).to_ascii_lowercase();
    matches!(
        norm.as_str(),
        "急停" | "紧急停止" | "停" | "停下" | "停止" | "stop" | "emergency stop" | "halt"
    )
}

pub fn match_confirm_voice_decision(raw: &str) -> Option<bool> {
    let norm = collapse_repeated_short_phrase(raw).to_ascii_lowercase();
    match norm.as_str() {
        "确认" | "确定" | "同意" | "允许" | "批准" | "可以" | "执行" | "继续执行" | "好的" | "confirm"
        | "yes" => Some(true),
        "取消" | "拒绝" | "不要" | "别执行" | "不执行" | "算了" | "不用了" | "不确认" | "cancel"
        | "no" => Some(false),
        _ => None,
    }
}

pub fn is_noise_or_dismissive_filler(raw: &str) -> bool {
    let clean = strip_polite_prefixes(raw);
    if clean.is_empty() {
        return true;
    }
    if is_asr_prompt_hallucination(raw) {
        return true;
    }
    let collapsed = collapse_repeated_short_phrase(clean);
    let lower = collapsed.to_ascii_lowercase();
    if is_raw_dsl_or_control(&lower)
        || is_stop_voice_control_command(clean)
        || has_screen_action_verb(clean)
    {
        return false;
    }

    let compact: String = clean
        .chars()
        .filter(|c| {
            !c.is_whitespace()
                && !matches!(
                    c,
                    '.' | '。' | '!' | '！' | '?' | '？' | ',' | '，' | '、' | ';' | '；' | ':' | '：'
                )
        })
        .collect();

    if compact.is_empty() {
        return true;
    }
    if compact.chars().count() <= 1 && compact != "停" {
        return true;
    }
    if compact.contains("没事") || compact.contains("算了") || compact.contains("不用了") {
        return true;
    }

    let mut rem = compact.clone();
    for token in [
        "没什么", "好的", "好吧", "行吧", "测试", "试试", "喂喂", "喂呀", "喂啊", "哈哈", "行了",
    ] {
        rem = rem.replace(token, "");
    }
    if rem.chars().all(|c| {
        matches!(
            c,
            '有' | '啊' | '嗯' | '哦' | '呃' | '额' | '喂' | '哈' | '吧' | '呢' | '呀' | '嘛' | '了' | '啦' | '好' | '行' | '咦'
        )
    }) {
        return true;
    }
    let starts_mic_check = compact.starts_with("喂喂")
        || compact.starts_with("喂呀")
        || compact.starts_with("喂啊")
        || compact.starts_with("测试测试");
    let has_question = clean.contains('?')
        || clean.contains('？')
        || clean.contains('吗')
        || clean.contains("什么")
        || clean.contains("怎么");
    starts_mic_check && !has_question && rem.chars().count() <= 2
}

#[allow(dead_code)]
pub fn looks_like_action_or_lookup(raw: &str) -> bool {
    let clean = strip_polite_prefixes(raw);
    if clean.is_empty() {
        return false;
    }
    if is_asr_prompt_hallucination(raw) {
        return true;
    }
    let collapsed = collapse_repeated_short_phrase(clean);
    let lower = collapsed.to_ascii_lowercase();
    if is_raw_dsl_or_control(&lower)
        || has_screen_action_verb(clean)
        || looks_like_url_or_domain(clean)
    {
        return true;
    }
    const SITE_OR_LOOKUP_HINTS: &[&str] = &[
        "百度",
        "baidu",
        "谷歌",
        "google",
        "必应",
        "bing",
        "b站",
        "哔哩哔哩",
        "bilibili",
        "github",
        "知乎",
        "淘宝",
        "京东",
        "小红书",
        "抖音",
        "微博",
        "youtube",
        "网易云",
        "微信",
        "wechat",
        "workstation",
        "home-server",
        "work-m",
        "小米",
        "oppo",
        "网页",
        "网站",
        "页面",
        "浏览器",
        "第一条",
        "第二条",
        "热搜",
        "总结",
        "看看",
        "告诉我",
        "播放",
        "放歌",
        "放一首",
        "暂停",
        "切歌",
        "下一首",
        "上一首",
        "听歌",
        "听音乐",
        "放音乐",
        "播音乐",
        "音乐",
        "来首歌",
        "放首歌",
        "点歌",
        "登录",
        "登陆",
        "二维码",
        "弹窗",
        "屏幕",
        "画面",
    ];
    SITE_OR_LOOKUP_HINTS
        .iter()
        .any(|kw| lower.contains(kw))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_fillers_and_preserves_controls() {
        assert!(is_noise_or_dismissive_filler("有有有。啊，没事。"));
        assert!(is_noise_or_dismissive_filler("嗯嗯"));
        assert!(is_noise_or_dismissive_filler("   "));
        assert!(is_noise_or_dismissive_filler("喂呀，喂呀。自己"));
        assert!(!is_noise_or_dismissive_filler("停"));
        assert!(!is_noise_or_dismissive_filler("急停"));
        assert!(!is_noise_or_dismissive_filler("继续，继续。"));
        assert!(!is_noise_or_dismissive_filler("打开微信"));
        assert!(!is_noise_or_dismissive_filler("click 100 200"));
        assert!(!is_noise_or_dismissive_filler("你是谁"));
    }

    #[test]
    fn detects_action_or_lookup_utterances() {
        assert!(looks_like_action_or_lookup("阿斯莫拉，请帮我打开百度搜索天气"));
        assert!(looks_like_action_or_lookup("播放飙升榜第一首歌"));
        assert!(looks_like_action_or_lookup("在 workstation 上打开微信"));
        assert!(looks_like_action_or_lookup("打开 github.com"));
        assert!(looks_like_action_or_lookup("继续，继续。"));
        assert!(looks_like_action_or_lookup("交还AI"));
        assert!(!looks_like_action_or_lookup("你叫什么名字？"));
        assert!(!looks_like_action_or_lookup("今天心情怎么样"));

        assert!(is_stop_voice_control_command("关闭声控"));
        assert!(is_stop_voice_control_command("闭麦，闭麦。"));
        assert!(!is_stop_voice_control_command("打开微信"));

        assert!(is_emergency_stop_voice_command("急停，急停！"));
        assert!(is_emergency_stop_voice_command("停下"));
        assert!(!is_emergency_stop_voice_command("停止声控"));

        assert_eq!(match_confirm_voice_decision("确认"), Some(true));
        assert_eq!(match_confirm_voice_decision("取消，取消"), Some(false));
        assert_eq!(match_confirm_voice_decision("打开微信"), None);

        assert!(is_end_dialogue_voice_command("先这样吧"));
        assert!(is_end_dialogue_voice_command("退下。"));
        assert!(is_end_dialogue_voice_command("不用了"));
        assert!(is_end_dialogue_voice_command("拜拜"));
        assert!(!is_end_dialogue_voice_command("帮我看下代码"));
        assert!(looks_like_action_or_lookup("登录了吗？"));

        assert_eq!(match_proactive_toggle_voice_command("关闭主动对话"), Some(false));
        assert_eq!(match_proactive_toggle_voice_command("别主动搭话"), Some(false));
        assert_eq!(match_proactive_toggle_voice_command("开启主动对话"), Some(true));
        assert_eq!(match_proactive_toggle_voice_command("你好"), None);

        assert_eq!(match_wake_word_utterance("阿斯莫拉", &[]), Some(WakeWordMatch::BareWake));
        assert_eq!(match_wake_word_utterance("嘿，Astmora，你在吗？", &[]), Some(WakeWordMatch::BareWake));
        assert_eq!(match_wake_word_utterance("莫拉莫拉", &[]), Some(WakeWordMatch::BareWake));
        assert_eq!(
            match_wake_word_utterance("哎莫拉，帮我打开微信", &[]),
            Some(WakeWordMatch::WithPayload("帮我打开微信".to_owned()))
        );
        assert_eq!(
            match_wake_word_utterance("阿斯莫拉，明天深圳天气怎么样？", &[]),
            Some(WakeWordMatch::WithPayload("明天深圳天气怎么样".to_owned()))
        );
        assert_eq!(match_wake_word_utterance("今天天气真不错啊", &[]), None);
        assert_eq!(match_wake_word_utterance("打开微信", &[]), None);
        let custom = parse_custom_wake_words(Some("贾维斯,小助手"));
        assert_eq!(
            match_wake_word_utterance("贾维斯，打开百度", &custom),
            Some(WakeWordMatch::WithPayload("打开百度".to_owned()))
        );
        assert_eq!(match_wake_standby_toggle_voice_command("关闭唤醒"), Some(false));
        assert_eq!(match_wake_standby_toggle_voice_command("开启语音唤醒"), Some(true));
        assert_eq!(match_pip_window_voice_command("打开小窗"), Some(true));
        assert_eq!(match_pip_window_voice_command("小窗怎么没有了"), Some(true));
        assert_eq!(match_pip_window_voice_command("关闭小窗"), Some(false));

        // ASR prompt-echo hallucination must never wake up or pass as real user speech
        assert!(is_asr_prompt_hallucination(
            "Astmora,阿斯莫拉,莫拉,小墨,小柠,智能中枢,打开微信,打开浏览器,打开百度,搜索,点击,往下滚,往上滚,刷新,关闭标签页,急停,继续,恢复,交还AI,闭麦,关闭唤醒,关闭主动对话,确认,取消,隔离屏,淘宝,京东,B站,知乎,抖音,小红书,网易云音乐,飞书,LibreOffice,workstation"
        ));
        assert_eq!(
            match_wake_word_utterance(
                "Astmora,阿斯莫拉,莫拉,小墨,小柠,智能中枢,打开微信,打开浏览器,打开百度,workstation",
                &[]
            ),
            None
        );
        assert!(is_noise_or_dismissive_filler(
            "小牛,傻妞,打开微信,打开浏览器,打开百度,LibreOffice,workstation。"
        ));
        assert!(!is_asr_prompt_hallucination("小墨，帮我打开微信"));
    }
}
