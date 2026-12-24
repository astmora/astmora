//! IPv4 CIDR utilities, `O(log n)` mainland China (`geoip:cn`) lookup, and MoraLink-compatible
//! exit-proxy split bypass policy (LAN, `geoip:cn`, Clash `IP-CIDR` / `DOMAIN-SUFFIX`, V2Ray `ip:` / `domain:`).

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::str::FromStr;
use std::sync::OnceLock;
use std::time::Duration;

use serde::{Deserialize, Serialize};

const GEOIP_CN_TEXT: &str = include_str!("../data/geoip-cn.txt");

pub const MAX_EXCLUDE_RULES: usize = 256;
pub const MAX_ADVERTISE_SUBNETS: usize = 32;

/// Key global domains that must always go through the Exit Node so poisoned local DNS
/// answers cannot hijack them onto Direct.
const FORCE_EXIT_DOMAINS: &[&str] = &[
    "google.com",
    "googleapis.com",
    "gstatic.com",
    "googleusercontent.com",
    "googlevideo.com",
    "youtube.com",
    "youtube-nocookie.com",
    "youtu.be",
    "yt.be",
    "ytimg.com",
    "ggpht.com",
    "gvt1.com",
    "gvt2.com",
    "gvt3.com",
    "1e100.net",
    "appspot.com",
    "google.com.hk",
    "google.co.jp",
    "google.com.tw",
    "github.com",
    "githubusercontent.com",
    "githubassets.com",
    "openai.com",
    "chatgpt.com",
    "oaistatic.com",
    "oaiusercontent.com",
    "anthropic.com",
    "claude.ai",
    "gemini.google.com",
    "perplexity.ai",
    "x.ai",
    "grok.com",
    "cursor.com",
    "cursor.sh",
    "x.com",
    "twitter.com",
    "twimg.com",
    "t.co",
    "facebook.com",
    "fbcdn.net",
    "instagram.com",
    "cdninstagram.com",
    "whatsapp.com",
    "whatsapp.net",
    "telegram.org",
    "t.me",
    "signal.org",
    "line.me",
    "discord.com",
    "discordapp.com",
    "reddit.com",
    "redd.it",
    "netflix.com",
    "nflxvideo.net",
    "nflximg.net",
    "spotify.com",
    "scdn.co",
    "twitch.tv",
    "ttvnw.net",
    "tiktok.com",
    "tiktokv.com",
    "pixiv.net",
    "pximg.net",
    "wikipedia.org",
    "medium.com",
    "notion.so",
    "vercel.com",
    "dropbox.com",
    "duckduckgo.com",
    "bbc.com",
    "nytimes.com",
    "reuters.com",
    "bloomberg.com",
    "v2ex.com",
    "huggingface.co",
    "docker.io",
    "npmjs.org",
    "crates.io",
];

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Ipv4Cidr {
    pub network: Ipv4Addr,
    pub prefix_len: u8,
}

impl Ipv4Cidr {
    pub fn new(ip: Ipv4Addr, prefix_len: u8) -> Result<Self, String> {
        if prefix_len > 32 {
            return Err(format!("无效的 IPv4 CIDR：{ip}/{prefix_len}"));
        }
        let mask = prefix_mask(prefix_len);
        let network = Ipv4Addr::from(u32::from(ip) & mask);
        Ok(Self {
            network,
            prefix_len,
        })
    }

    pub const fn host(ip: Ipv4Addr) -> Self {
        Self {
            network: ip,
            prefix_len: 32,
        }
    }

    pub fn range_u32(self) -> (u32, u32) {
        let start = u32::from(self.network);
        let mask = prefix_mask(self.prefix_len);
        let end = start | !mask;
        (start, end)
    }

    pub fn contains(self, ip: Ipv4Addr) -> bool {
        let (start, end) = self.range_u32();
        let v = u32::from(ip);
        v >= start && v <= end
    }

    pub fn overlaps(self, other: Self) -> bool {
        let (a0, a1) = self.range_u32();
        let (b0, b1) = other.range_u32();
        a0 <= b1 && b0 <= a1
    }
}

impl fmt::Display for Ipv4Cidr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.network, self.prefix_len)
    }
}

impl fmt::Debug for Ipv4Cidr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Ipv4Cidr({self})")
    }
}

impl FromStr for Ipv4Cidr {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let trimmed = s.trim();
        let (ip_s, pfx_s) = trimmed
            .split_once('/')
            .ok_or_else(|| format!("无效的 IPv4 CIDR（需含 /前缀）：{trimmed}"))?;
        let ip: Ipv4Addr = ip_s
            .trim()
            .parse()
            .map_err(|_| format!("无效的 IPv4 地址：{trimmed}"))?;
        let pfx: u8 = pfx_s
            .trim()
            .parse()
            .map_err(|_| format!("无效的子网前缀长度：{trimmed}"))?;
        Self::new(ip, pfx)
    }
}

impl Serialize for Ipv4Cidr {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for Ipv4Cidr {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

fn prefix_mask(prefix_len: u8) -> u32 {
    if prefix_len == 0 {
        0
    } else {
        !0u32 << (32 - prefix_len)
    }
}

fn merge_intervals(cidrs: &[Ipv4Cidr]) -> Vec<(u32, u32)> {
    let mut intervals: Vec<(u32, u32)> = cidrs.iter().map(|c| c.range_u32()).collect();
    intervals.sort_unstable();
    let mut merged: Vec<(u32, u32)> = Vec::with_capacity(intervals.len());
    for (start, end) in intervals {
        if let Some(last) = merged.last_mut() {
            if start <= last.1.saturating_add(1) {
                last.1 = last.1.max(end);
                continue;
            }
        }
        merged.push((start, end));
    }
    merged
}

pub fn geoip_cn_ipv4() -> &'static [Ipv4Cidr] {
    static ROUTES: OnceLock<Vec<Ipv4Cidr>> = OnceLock::new();
    ROUTES.get_or_init(|| {
        let mut routes = Vec::new();
        for line in GEOIP_CN_TEXT.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Ok(cidr) = line.parse::<Ipv4Cidr>() {
                if cidr.prefix_len >= 2 {
                    routes.push(cidr);
                }
            }
        }
        routes.sort_unstable();
        routes.dedup();
        routes
    })
}

fn geoip_cn_intervals() -> &'static [(u32, u32)] {
    static RANGES: OnceLock<Vec<(u32, u32)>> = OnceLock::new();
    RANGES.get_or_init(|| merge_intervals(geoip_cn_ipv4()))
}

/// `O(log n)` lookup whether `ip` belongs to mainland China (`geoip:cn`).
pub fn is_geoip_cn_ipv4(ip: Ipv4Addr) -> bool {
    let target = u32::from(ip);
    let ranges = geoip_cn_intervals();
    let idx = ranges.partition_point(|&(start, _)| start <= target);
    idx > 0 && target <= ranges[idx - 1].1
}

pub fn is_routable_public_ipv4(ip: Ipv4Addr) -> bool {
    implicit_reserved_prefix_len(ip).is_none()
}

/// Prefix length of the implicit reserved / LAN range that covers `ip`, if any.
///
/// The values mirror the ranges that "not routable public IPv4" used to spell out, but they
/// carry the prefix length so they can take part in a longest-prefix comparison against a
/// remote peer's advertised subnet.
fn implicit_reserved_prefix_len(ip: Ipv4Addr) -> Option<u8> {
    let [a, b, c, _] = ip.octets();
    if ip.is_unspecified() {
        return Some(8); // 0.0.0.0/8
    }
    if a == 0 {
        return Some(8); // 0.0.0.0/8
    }
    if ip.is_loopback() {
        return Some(8); // 127.0.0.0/8
    }
    if ip.is_private() {
        if a == 10 {
            return Some(8); // 10.0.0.0/8
        }
        if a == 172 && (16..=31).contains(&b) {
            return Some(12); // 172.16.0.0/12
        }
        if a == 192 && b == 168 {
            return Some(16); // 192.168.0.0/16
        }
    }
    if ip.is_link_local() {
        return Some(16); // 169.254.0.0/16
    }
    if ip.is_multicast() {
        return Some(4); // 224.0.0.0/4
    }
    if ip.is_broadcast() {
        return Some(4); // 255.255.255.255
    }
    if a == 100 && (64..=127).contains(&b) {
        return Some(10); // 100.64.0.0/10
    }
    if a == 192 && b == 0 && (c == 0 || c == 2) {
        return Some(24); // 192.0.0.0/24 / 192.0.2.0/24
    }
    if a == 198 && (b == 18 || b == 19) {
        return Some(15); // 198.18.0.0/15
    }
    if a == 198 && b == 51 && c == 100 {
        return Some(24); // 198.51.100.0/24
    }
    if a == 203 && b == 0 && c == 113 {
        return Some(24); // 203.0.113.0/24
    }
    if a >= 240 {
        return Some(4); // 240.0.0.0/4
    }
    None
}

pub fn is_private_lan_ipv4(ip: Ipv4Addr) -> bool {
    ip.is_private() || ip.is_loopback() || ip.is_link_local()
}

pub fn is_local_domain(host_lc: &str) -> bool {
    host_lc == "localhost"
        || host_lc.ends_with(".localhost")
        || host_lc.ends_with(".local")
        || host_lc.ends_with(".lan")
        || host_lc.ends_with(".internal")
        || !host_lc.contains('.')
}

pub fn is_force_exit_domain(host_lc: &str) -> bool {
    domain_matches_suffix(host_lc, FORCE_EXIT_DOMAINS)
}

/// Well-known domestic China domain suffixes routed Direct (and resolved via domestic DNS)
/// when `bypass_china_ips` is enabled. Shared as the single source of truth by the mixed
/// Exit Proxy (`forward.rs`), unified Split-DNS engine (`dns.rs`), and L3 TUN stack (`exit_stack.rs`).
pub const DOMESTIC_CN_DOMAIN_SUFFIXES: &[&str] = &[
    ".cn",
    "qq.com",
    "wechat.com",
    "weixin.com",
    "gtimg.com",
    "qpic.cn",
    "baidu.com",
    "bdstatic.com",
    "bcebos.com",
    "taobao.com",
    "tmall.com",
    "alicdn.com",
    "alipay.com",
    "alibaba.com",
    "aliyun.com",
    "jd.com",
    "360buyimg.com",
    "bilibili.com",
    "hdslb.com",
    "douyin.com",
    "bytedance.com",
    "toutiao.com",
    "zhihu.com",
    "meituan.com",
    "dianping.com",
    "xiaomi.com",
    "mi.com",
    "miui.com",
    "163.com",
    "126.com",
    "netease.com",
    "weibo.com",
    "sina.com",
    "pinduoduo.com",
    "ctrip.com",
    "amap.com",
    "dingtalk.com",
    "feishu.cn",
    "wps.cn",
    "csdn.net",
    "gitee.com",
    "huawei.com",
    "oppo.com",
    "vivo.com",
];

/// Pure-string domestic-China domain check (no DNS lookup).
pub fn is_domestic_cn_domain(domain_lc: &str) -> bool {
    let clean = domain_lc.trim().trim_end_matches('.');
    if clean.is_empty() {
        return false;
    }
    DOMESTIC_CN_DOMAIN_SUFFIXES.iter().any(|suffix| {
        if let Some(tld) = suffix.strip_prefix('.') {
            clean == tld || clean.ends_with(suffix)
        } else {
            clean == *suffix || clean.ends_with(&format!(".{suffix}"))
        }
    })
}

pub fn domain_matches_suffix<S: AsRef<str>>(host_lc: &str, patterns: &[S]) -> bool {
    for pat in patterns {
        let p = pat.as_ref().trim().trim_matches('.');
        if p.is_empty() {
            continue;
        }
        if host_lc == p || host_lc.ends_with(&format!(".{p}")) {
            return true;
        }
    }
    false
}

/// Validates and canonicalizes advertised LAN IPv4 subnets (`/8..=/32`).
/// Rejects unspecified (`0/8`), loopback (`127/8`), link-local (`169.254/16`), CGNAT/overlay
/// (`100.64/10`), and multicast/reserved (`>= 224`).
pub fn parse_advertise_subnets(raw: &[String]) -> Result<Vec<Ipv4Cidr>, String> {
    let mut out = Vec::new();
    for item in raw {
        for part in item.split(|c: char| c == ',' || c == ';' || c.is_whitespace()) {
            let trimmed = part.trim();
            if trimmed.is_empty() {
                continue;
            }
            let with_pfx = if trimmed.contains('/') {
                trimmed.to_owned()
            } else {
                format!("{trimmed}/32")
            };
            let cidr: Ipv4Cidr = with_pfx.parse()?;
            if cidr.prefix_len < 8 {
                return Err(format!("宣告网段前缀过宽（仅允许 /8 ~ /32）：{trimmed}"));
            }
            let [a, b, _, _] = cidr.network.octets();
            if a == 0
                || a == 127
                || (a == 169 && b == 254)
                || (a == 100 && (64..=127).contains(&b))
                || a >= 224
            {
                return Err(format!("不允许宣告保留/回环/组播网段：{trimmed}"));
            }
            if !out.contains(&cidr) {
                out.push(cidr);
            }
        }
    }
    if out.len() > MAX_ADVERTISE_SUBNETS {
        return Err(format!("最多允许宣告 {MAX_ADVERTISE_SUBNETS} 条网段"));
    }
    out.sort_unstable();
    Ok(out)
}

/// Parsed split-routing bypass policy for the Exit Proxy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExitBypassPolicy {
    pub bypass_lan: bool,
    pub bypass_china_ips: bool,
    pub exclude_cidrs: Vec<Ipv4Cidr>,
    pub exclude_domains: Vec<String>,
    pub exclude_exact_domains: Vec<String>,
}

impl Default for ExitBypassPolicy {
    fn default() -> Self {
        Self {
            bypass_lan: true,
            bypass_china_ips: true,
            exclude_cidrs: Vec::new(),
            exclude_domains: Vec::new(),
            exclude_exact_domains: Vec::new(),
        }
    }
}

/// One parsed bypass rule.
#[derive(Clone, Debug, PartialEq, Eq)]
enum BypassRule {
    Cidr(Ipv4Cidr),
    Domain(String),
    DomainExact(String),
}

fn validate_bypass_domain(idx: usize, raw_dom: &str, clean: &str) -> Result<String, String> {
    let dom = raw_dom.trim().trim_matches('.');
    if dom.is_empty() {
        return Err(format!("第 {} 行域名规则为空", idx + 1));
    }
    if dom.contains('*') {
        return Err(format!(
            "第 {} 行不支持通配符域名规则（请改用 DOMAIN-SUFFIX 或纯域名后缀）：{}",
            idx + 1,
            clean
        ));
    }
    if dom.contains("..")
        || dom.chars().any(|c| {
            c.is_whitespace()
                || c.is_control()
                || matches!(c, ':' | '/' | '\\' | '?' | '#' | '@' | '[' | ']' | ',')
        })
    {
        return Err(format!("第 {} 行域名规则包含非法字符：{}", idx + 1, clean));
    }
    Ok(dom.to_owned())
}

fn is_bare_ipv6_or_cidr(s: &str) -> bool {
    let unbracketed = s.trim_start_matches('[').trim_end_matches(']');
    if unbracketed.parse::<Ipv6Addr>().is_ok() {
        return true;
    }
    if let Some((ip_part, pfx_part)) = s.split_once('/') {
        let ip_clean = ip_part.trim().trim_start_matches('[').trim_end_matches(']');
        if ip_clean.parse::<Ipv6Addr>().is_ok()
            && pfx_part.trim().parse::<u8>().is_ok_and(|p| p <= 128)
        {
            return true;
        }
    }
    false
}

/// Parses a single bypass line. `Ok(None)` means "blank line or comment".
///
/// Shared by the strict parser (used when the user saves a rule, so they get immediate
/// feedback on a bad line) and the lenient parser (used when loading a persisted config,
/// so one legacy rule cannot discard the whole policy).
fn parse_bypass_line(idx: usize, raw: &str) -> Result<Option<BypassRule>, String> {
    let line = raw.trim();
    if line.is_empty()
        || line.starts_with('#')
        || line.starts_with("//")
        || line.starts_with(';')
    {
        return Ok(None);
    }
    let clean = line.trim_matches(|c| c == '"' || c == '\'');
    let lower = clean.to_ascii_lowercase();

    if let Some(rest) = lower.strip_prefix("domain-suffix,") {
        let mut parts = rest.split(',');
        let dom_raw = parts.next().unwrap_or("");
        let outbound = parts.next().unwrap_or("direct").trim();
        if !outbound.is_empty() && outbound != "direct" {
            return Err(format!("第 {} 行仅支持 DIRECT 规则：{}", idx + 1, clean));
        }
        let dom = validate_bypass_domain(idx, dom_raw, clean)?;
        return Ok(Some(BypassRule::Domain(dom)));
    }
    if let Some(rest) = lower.strip_prefix("domain,") {
        let mut parts = rest.split(',');
        let dom_raw = parts.next().unwrap_or("");
        let outbound = parts.next().unwrap_or("direct").trim();
        if !outbound.is_empty() && outbound != "direct" {
            return Err(format!("第 {} 行仅支持 DIRECT 规则：{}", idx + 1, clean));
        }
        let dom = validate_bypass_domain(idx, dom_raw, clean)?;
        return Ok(Some(BypassRule::DomainExact(dom)));
    }
    if let Some(rest) = lower.strip_prefix("domain:") {
        let dom = validate_bypass_domain(idx, rest, clean)?;
        return Ok(Some(BypassRule::Domain(dom)));
    }
    if lower.starts_with("ip-cidr6,") {
        return Err(format!(
            "第 {} 行暂不支持 IPv6 CIDR 规则（出口与分流仅处理 IPv4）：{}",
            idx + 1,
            clean
        ));
    }
    if let Some(rest) = lower.strip_prefix("ip-cidr,") {
        let mut parts = rest.split(',');
        let cidr_s = parts.next().unwrap_or("").trim();
        let outbound = parts.next().unwrap_or("direct").trim();
        if !outbound.is_empty() && outbound != "direct" {
            return Err(format!("第 {} 行仅支持 DIRECT 规则：{}", idx + 1, clean));
        }
        let with_pfx = if cidr_s.contains('/') {
            cidr_s.to_owned()
        } else {
            format!("{cidr_s}/32")
        };
        let cidr: Ipv4Cidr = with_pfx
            .parse()
            .map_err(|e| format!("第 {} 行：{e}", idx + 1))?;
        if cidr.prefix_len < 2 {
            return Err(format!("第 {} 行不允许 /0 或 /1 过宽网段", idx + 1));
        }
        return Ok(Some(BypassRule::Cidr(cidr)));
    }
    if let Some(rest) = lower.strip_prefix("ip:") {
        let ip_s = rest.trim();
        let with_pfx = if ip_s.contains('/') {
            ip_s.to_owned()
        } else {
            format!("{ip_s}/32")
        };
        let cidr: Ipv4Cidr = with_pfx
            .parse()
            .map_err(|e| format!("第 {} 行：{e}", idx + 1))?;
        if cidr.prefix_len < 2 {
            return Err(format!("第 {} 行不允许 /0 或 /1 过宽网段", idx + 1));
        }
        return Ok(Some(BypassRule::Cidr(cidr)));
    }

    // Anything else that still carries a comma is a Clash/Mihomo rule type we do not
    // implement (DOMAIN-KEYWORD, GEOIP, PROCESS-NAME, MATCH, RULE-SET, ...). Storing it as
    // a "domain suffix" would silently create a rule that can never match.
    if lower.contains(',') {
        return Err(format!(
            "第 {} 行不支持的规则类型（仅支持 DOMAIN / DOMAIN-SUFFIX / IP-CIDR / IP / 纯域名或 CIDR）：{}",
            idx + 1,
            clean
        ));
    }

    // Try bare IPv4 / CIDR first.
    let maybe_cidr = if lower.contains('/') {
        lower.parse::<Ipv4Cidr>().ok()
    } else {
        lower
            .parse::<Ipv4Addr>()
            .ok()
            .and_then(|ip| Ipv4Cidr::new(ip, 32).ok())
    };
    if let Some(cidr) = maybe_cidr {
        if cidr.prefix_len < 2 {
            return Err(format!("第 {} 行不允许 /0 或 /1 过宽网段", idx + 1));
        }
        return Ok(Some(BypassRule::Cidr(cidr)));
    }

    // Explicitly detect bare IPv6 literals or IPv6 CIDRs instead of silently storing them as
    // inert Domain rules. IPv4-mapped IPv6 literals canonicalize to an IPv4 /32 rule.
    if is_bare_ipv6_or_cidr(&lower) {
        let unbracketed = lower.trim_start_matches('[').trim_end_matches(']');
        if let Ok(v6) = unbracketed.parse::<Ipv6Addr>() {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return Ok(Some(BypassRule::Cidr(Ipv4Cidr::host(v4))));
            }
        }
        return Err(format!(
            "第 {} 行暂不支持 IPv6 地址/CIDR 规则（出口与分流仅处理 IPv4）：{}",
            idx + 1,
            clean
        ));
    }

    let dom = validate_bypass_domain(idx, &lower, clean)?;
    Ok(Some(BypassRule::Domain(dom)))
}

impl ExitBypassPolicy {
    /// Parses mixed CIDR + domain-suffix / exact-domain bypass lines:
    /// - Bare CIDR / IP: `203.0.114.0/24`, `198.51.100.5`
    /// - Clash syntax: `IP-CIDR,203.0.114.0/24,DIRECT`, `DOMAIN-SUFFIX,qq.com,DIRECT`, `DOMAIN,a.com,DIRECT`
    /// - V2Ray syntax: `ip:198.51.100.5`, `domain:corp.example.com`
    /// - Bare domain suffix: `.corp.internal`, `example.cn`
    ///
    /// Strict: the first invalid line fails the whole set. Use this when the user is editing
    /// rules so they get told exactly which line is wrong.
    pub fn from_lines(
        bypass_lan: bool,
        bypass_china_ips: bool,
        lines: &[String],
    ) -> Result<Self, String> {
        let mut exclude_cidrs = Vec::new();
        let mut exclude_domains = Vec::new();
        let mut exclude_exact_domains = Vec::new();

        for (idx, raw) in lines.iter().enumerate() {
            match parse_bypass_line(idx, raw)? {
                Some(BypassRule::Cidr(cidr)) => exclude_cidrs.push(cidr),
                Some(BypassRule::Domain(dom)) => exclude_domains.push(dom),
                Some(BypassRule::DomainExact(dom)) => exclude_exact_domains.push(dom),
                None => {}
            }
        }

        Self::assemble(
            bypass_lan,
            bypass_china_ips,
            exclude_cidrs,
            exclude_domains,
            exclude_exact_domains,
        )
    }

    /// Load-path parser: keeps every rule that parses and reports the ones that do not.
    ///
    /// A single unsupported legacy Clash rule (e.g. `GEOIP,CN,DIRECT`, which older Astmora
    /// builds accepted and persisted as an inert "domain suffix") must never discard the
    /// whole DIRECT policy: falling back to the default policy silently re-routes the
    /// user's excluded traffic through the Exit Node. Invalid lines are dropped and
    /// returned so the caller can surface them instead of swallowing them.
    pub fn from_lines_lenient(
        bypass_lan: bool,
        bypass_china_ips: bool,
        lines: &[String],
    ) -> (Self, Vec<String>) {
        let mut exclude_cidrs = Vec::new();
        let mut exclude_domains = Vec::new();
        let mut exclude_exact_domains = Vec::new();
        let mut errors = Vec::new();

        for (idx, raw) in lines.iter().enumerate() {
            match parse_bypass_line(idx, raw) {
                Ok(Some(BypassRule::Cidr(cidr))) => exclude_cidrs.push(cidr),
                Ok(Some(BypassRule::Domain(dom))) => exclude_domains.push(dom),
                Ok(Some(BypassRule::DomainExact(dom))) => exclude_exact_domains.push(dom),
                Ok(None) => {}
                Err(msg) => errors.push(msg),
            }
        }

        exclude_cidrs.sort_unstable();
        exclude_cidrs.dedup();
        exclude_domains.sort_unstable();
        exclude_domains.dedup();
        exclude_exact_domains.sort_unstable();
        exclude_exact_domains.dedup();

        // Cap the rule count by dropping the excess instead of discarding the whole policy.
        let total = exclude_cidrs.len() + exclude_domains.len() + exclude_exact_domains.len();
        if total > MAX_EXCLUDE_RULES {
            errors.push(format!(
                "自定义直连排除规则共 {total} 条，超过 {MAX_EXCLUDE_RULES} 条上限，超出的规则已忽略"
            ));
            let mut budget = MAX_EXCLUDE_RULES;
            if exclude_cidrs.len() > budget {
                exclude_cidrs.truncate(budget);
                budget = 0;
            } else {
                budget -= exclude_cidrs.len();
            }
            if exclude_domains.len() > budget {
                exclude_domains.truncate(budget);
                budget = 0;
            } else {
                budget -= exclude_domains.len();
            }
            exclude_exact_domains.truncate(budget);
        }

        (
            Self {
                bypass_lan,
                bypass_china_ips,
                exclude_cidrs,
                exclude_domains,
                exclude_exact_domains,
            },
            errors,
        )
    }

    fn assemble(
        bypass_lan: bool,
        bypass_china_ips: bool,
        mut exclude_cidrs: Vec<Ipv4Cidr>,
        mut exclude_domains: Vec<String>,
        mut exclude_exact_domains: Vec<String>,
    ) -> Result<Self, String> {
        exclude_cidrs.sort_unstable();
        exclude_cidrs.dedup();
        exclude_domains.sort_unstable();
        exclude_domains.dedup();
        exclude_exact_domains.sort_unstable();
        exclude_exact_domains.dedup();
        if exclude_cidrs.len() + exclude_domains.len() + exclude_exact_domains.len()
            > MAX_EXCLUDE_RULES
        {
            return Err(format!("最多允许配置 {MAX_EXCLUDE_RULES} 条自定义直连排除规则"));
        }

        Ok(Self {
            bypass_lan,
            bypass_china_ips,
            exclude_cidrs,
            exclude_domains,
            exclude_exact_domains,
        })
    }

    /// Matches `host_lc` (lowercase, no trailing dot) against both exact (`DOMAIN,`) and
    /// suffix (`DOMAIN-SUFFIX,` / `domain:` / bare) user exclude rules.
    pub fn matches_excluded_domain(&self, host_lc: &str) -> bool {
        let clean = host_lc.trim().trim_end_matches('.');
        if clean.is_empty() {
            return false;
        }
        self.exclude_exact_domains.iter().any(|d| d == clean)
            || domain_matches_suffix(clean, &self.exclude_domains)
    }

    pub fn should_bypass_ipv4(&self, ip: Ipv4Addr) -> bool {
        if self.bypass_lan && !is_routable_public_ipv4(ip) {
            return true;
        }
        if self.exclude_cidrs.iter().any(|r| r.contains(ip)) {
            return true;
        }
        self.bypass_china_ips && is_routable_public_ipv4(ip) && is_geoip_cn_ipv4(ip)
    }

    /// Prefix length of the most specific LOCAL bypass rule covering `ip`, if any.
    ///
    /// The implicit LAN ranges count with their real prefix length, so a locally excluded
    /// `192.168.1.0/24` is more specific than a remote peer's advertised `192.168.0.0/16` and
    /// therefore wins the longest-prefix comparison.
    pub fn local_bypass_prefix_len(&self, ip: Ipv4Addr) -> Option<u8> {
        let mut best: Option<u8> = None;
        for r in &self.exclude_cidrs {
            if r.contains(ip) {
                best = Some(best.map_or(r.prefix_len, |b: u8| b.max(r.prefix_len)));
            }
        }
        if self.bypass_lan {
            if let Some(len) = implicit_reserved_prefix_len(ip) {
                best = Some(best.map_or(len, |b: u8| b.max(len)));
            }
        }
        best
    }

    pub fn accepts_domestic_dns_ipv4(&self, ip: Ipv4Addr) -> bool {
        if ip.is_unspecified()
            || ip.octets()[0] == 0
            || ip.is_loopback()
            || ip.is_link_local()
            || ip.is_multicast()
            || ip.is_broadcast()
        {
            return false;
        }
        if self.exclude_cidrs.iter().any(|r| r.contains(ip)) {
            return true;
        }
        self.bypass_china_ips && is_routable_public_ipv4(ip) && is_geoip_cn_ipv4(ip)
    }

    /// Validates a locally resolved IPv4 answer before treating it as a valid LAN / domestic
    /// bypass target. Never accepts loopback (`127.0.0.0/8`) or link-local (`169.254.0.0/16`)
    /// answers, defeating `127.0.0.1` / APIPA DNS poisoning.
    fn accepts_local_dns_bypass_ipv4(&self, ip: Ipv4Addr) -> bool {
        if ip.is_unspecified()
            || ip.octets()[0] == 0
            || ip.is_loopback()
            || ip.is_link_local()
            || ip.is_multicast()
            || ip.is_broadcast()
        {
            return false;
        }
        (self.bypass_lan && ip.is_private()) || self.accepts_domestic_dns_ipv4(ip)
    }

    /// Evaluates whether a target `(host, port)` should connect directly via local ISP
    /// rather than traversing the Exit Node, mirroring MoraLink's anti-DNS-poisoning logic.
    pub async fn should_bypass_host(&self, host: &str, port: u16) -> bool {
        let trimmed = host
            .trim()
            .trim_start_matches('[')
            .trim_end_matches(']')
            .trim_end_matches('.');
        if trimmed.is_empty() {
            return false;
        }

        if let Ok(ip) = trimmed.parse::<IpAddr>() {
            return match ip {
                IpAddr::V4(v4) => self.should_bypass_ipv4(v4),
                IpAddr::V6(v6) => {
                    if let Some(v4) = v6.to_ipv4_mapped() {
                        self.should_bypass_ipv4(v4)
                    } else {
                        self.bypass_lan
                            && (v6.is_loopback()
                                || v6.is_unspecified()
                                || v6.is_multicast()
                                || (v6.segments()[0] & 0xfe00) == 0xfc00
                                || (v6.segments()[0] & 0xffc0) == 0xfe80)
                    }
                }
            };
        }

        let lower = trimmed.to_ascii_lowercase();

        if self.bypass_lan && is_local_domain(&lower) {
            return true;
        }
        // The anti-poisoning list wins over user exclude rules: these names must always resolve and
        // connect through the Exit Node, otherwise a poisoned local answer can hijack them onto
        // Direct even though the user never intended to expose them to the local ISP.
        if is_force_exit_domain(&lower) {
            return false;
        }
        if self.matches_excluded_domain(&lower) {
            return true;
        }
        if self.bypass_china_ips && (lower == "cn" || lower.ends_with(".cn")) {
            return true;
        }

        // Anti-DNS-poisoning domestic IP check: only bypass when local resolution completes
        // quickly AND every returned IPv4 belongs to genuine RFC1918 LAN (if bypass_lan, never
        // loopback/link-local!) or genuine geoip:cn / user-excluded CIDRs. Overseas domains keep
        // their domain name and resolve on Exit Node.
        if self.bypass_china_ips || !self.exclude_cidrs.is_empty() {
            if let Ok(Ok(addrs)) = tokio::time::timeout(
                Duration::from_millis(800),
                tokio::net::lookup_host((trimmed, port)),
            )
            .await
            {
                let v4s: Vec<Ipv4Addr> = addrs
                    .filter_map(|sa| match sa {
                        SocketAddr::V4(v4) => Some(*v4.ip()),
                        SocketAddr::V6(_) => None,
                    })
                    .collect();
                if !v4s.is_empty() && v4s.iter().all(|&ip| self.accepts_local_dns_bypass_ipv4(ip)) {
                    return true;
                }
            }
        }

        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geoip_cn_and_mixed_rules_work() {
        assert!(geoip_cn_ipv4().len() > 5000);
        assert!(is_geoip_cn_ipv4("223.5.5.5".parse().unwrap()));
        assert!(!is_geoip_cn_ipv4("1.1.1.1".parse().unwrap()));

        let policy = ExitBypassPolicy::from_lines(
            true,
            true,
            &[
                "# comment".into(),
                "IP-CIDR,203.0.114.0/24,DIRECT".into(),
                "ip:198.51.101.5".into(),
                "DOMAIN-SUFFIX,corp.example.com,DIRECT".into(),
                "domain:my.internal".into(),
                ".foo.bar".into(),
            ],
        )
        .unwrap();

        assert!(policy.should_bypass_ipv4("223.5.5.5".parse().unwrap()));
        assert!(policy.should_bypass_ipv4("192.168.31.104".parse().unwrap()));
        assert!(policy.should_bypass_ipv4("203.0.114.42".parse().unwrap()));
        assert!(policy.should_bypass_ipv4("198.51.101.5".parse().unwrap()));
        assert!(!policy.should_bypass_ipv4("8.8.8.8".parse().unwrap()));

        assert!(domain_matches_suffix("git.corp.example.com", &policy.exclude_domains));
        assert!(domain_matches_suffix("my.internal", &policy.exclude_domains));
        assert!(domain_matches_suffix("a.foo.bar", &policy.exclude_domains));
        assert!(!domain_matches_suffix("github.com", &policy.exclude_domains));
        assert!(is_force_exit_domain("api.github.com"));
        assert!(is_force_exit_domain("chatgpt.com"));
    }

    #[test]
    fn advertise_subnets_validation_rejects_reserved_ranges() {
        let ok = parse_advertise_subnets(&["192.168.2.15/24".into(), "10.20.0.0/16".into()])
            .unwrap();
        assert_eq!(ok.len(), 2);
        assert_eq!(ok[0].to_string(), "10.20.0.0/16");
        assert_eq!(ok[1].to_string(), "192.168.2.0/24");

        assert!(parse_advertise_subnets(&["127.0.0.0/8".into()]).is_err());
        assert!(parse_advertise_subnets(&["100.64.0.0/10".into()]).is_err());
        assert!(parse_advertise_subnets(&["0.0.0.0/1".into()]).is_err());
    }

    #[test]
    fn strict_parser_rejects_unsupported_clash_rule_types() {
        // Saving must tell the user exactly which line is wrong.
        assert!(ExitBypassPolicy::from_lines(
            true,
            true,
            &["GEOIP,CN,DIRECT".into()]
        )
        .is_err());
        assert!(ExitBypassPolicy::from_lines(
            true,
            true,
            &["DOMAIN-SUFFIX,corp.example.com,DIRECT".into(), "MATCH,DIRECT".into()]
        )
        .is_err());
    }

    #[test]
    fn lenient_parser_keeps_valid_rules_and_reports_invalid_ones() {
        // A legacy `GEOIP,CN,DIRECT` line (accepted and persisted by older builds) must not
        // discard the rest of the DIRECT policy: the valid rules stay and the bad line is
        // reported instead of being swallowed.
        let (policy, errors) = ExitBypassPolicy::from_lines_lenient(
            true,
            true,
            &[
                "DOMAIN-SUFFIX,corp.example.com,DIRECT".into(),
                "GEOIP,CN,DIRECT".into(),
                "IP-CIDR,203.0.114.0/24,DIRECT".into(),
                "ip:198.51.101.5".into(),
            ],
        );

        assert_eq!(errors.len(), 1, "the unsupported rule must be reported: {errors:?}");
        assert!(errors[0].contains("GEOIP,CN,DIRECT"));

        // The surviving rules are still in force.
        assert!(domain_matches_suffix("git.corp.example.com", &policy.exclude_domains));
        assert!(policy.should_bypass_ipv4("203.0.114.42".parse().unwrap()));
        assert!(policy.should_bypass_ipv4("198.51.101.5".parse().unwrap()));
        // ...and the rule that was dropped is not silently applied as a domain suffix.
        assert!(!domain_matches_suffix("geoip,cn,direct", &policy.exclude_domains));
    }

    #[test]
    fn lenient_parser_truncates_instead_of_dropping_the_whole_policy() {
        let mut lines: Vec<String> = (0..MAX_EXCLUDE_RULES + 10)
            .map(|i| format!("host{i}.example.com"))
            .collect();
        lines.push("GEOIP,CN,DIRECT".into());
        let (policy, errors) = ExitBypassPolicy::from_lines_lenient(true, true, &lines);

        assert_eq!(
            policy.exclude_cidrs.len() + policy.exclude_domains.len(),
            MAX_EXCLUDE_RULES
        );
        assert!(
            errors.iter().any(|e| e.contains("上限")),
            "the cap must be reported: {errors:?}"
        );
        // The valid rules survive the truncation.
        assert!(domain_matches_suffix("host0.example.com", &policy.exclude_domains));
    }

    #[test]
    fn domain_exact_vs_domain_suffix_rules_are_distinct() {
        let policy = ExitBypassPolicy::from_lines(
            true,
            true,
            &[
                "DOMAIN,api.example.org,DIRECT".into(),
                "DOMAIN-SUFFIX,corp.example.net,DIRECT".into(),
            ],
        )
        .unwrap();

        // Exact rule matches only the exact hostname, never subdomains.
        assert!(policy.matches_excluded_domain("api.example.org"));
        assert!(!policy.matches_excluded_domain("sub.api.example.org"));
        assert!(!policy.matches_excluded_domain("example.org"));

        // Suffix rule matches both apex and subdomains.
        assert!(policy.matches_excluded_domain("corp.example.net"));
        assert!(policy.matches_excluded_domain("git.corp.example.net"));
        assert!(!policy.matches_excluded_domain("notcorp.example.net"));
    }

    #[test]
    fn parser_rejects_wildcards_invalid_chars_and_bare_ipv6() {
        assert!(ExitBypassPolicy::from_lines(true, true, &["*.example.com".into()]).is_err());
        assert!(ExitBypassPolicy::from_lines(
            true,
            true,
            &["DOMAIN-SUFFIX,*.example.com,DIRECT".into()]
        )
        .is_err());
        assert!(ExitBypassPolicy::from_lines(
            true,
            true,
            &["DOMAIN,bad:host.com,DIRECT".into()]
        )
        .is_err());
        assert!(ExitBypassPolicy::from_lines(true, true, &["bad host.com".into()]).is_err());
        assert!(ExitBypassPolicy::from_lines(true, true, &["2001:db8::1".into()]).is_err());
        assert!(ExitBypassPolicy::from_lines(true, true, &["2001:db8::/32".into()]).is_err());

        // Lenient loader reports invalid lines cleanly without creating inert domain rules.
        let (policy, errors) = ExitBypassPolicy::from_lines_lenient(
            true,
            true,
            &[
                "*.wildcard.com".into(),
                "2001:db8::1".into(),
                "DOMAIN,exact.example.com,DIRECT".into(),
            ],
        );
        assert_eq!(errors.len(), 2);
        assert!(policy.exclude_domains.is_empty());
        assert_eq!(policy.exclude_exact_domains, vec!["exact.example.com".to_owned()]);
    }

    #[test]
    fn dns_poisoning_loopback_and_link_local_are_never_accepted_as_lan_bypass() {
        let policy = ExitBypassPolicy::default();
        assert!(policy.bypass_lan);

        // Poisoned DNS replies to loopback / link-local / unspecified must NEVER trigger bypass.
        assert!(!policy.accepts_local_dns_bypass_ipv4(Ipv4Addr::new(127, 0, 0, 1)));
        assert!(!policy.accepts_local_dns_bypass_ipv4(Ipv4Addr::new(127, 0, 1, 1)));
        assert!(!policy.accepts_local_dns_bypass_ipv4(Ipv4Addr::new(169, 254, 169, 254)));
        assert!(!policy.accepts_local_dns_bypass_ipv4(Ipv4Addr::new(0, 0, 0, 0)));

        // Genuine RFC1918 LAN and mainland China IPs are still accepted.
        assert!(policy.accepts_local_dns_bypass_ipv4(Ipv4Addr::new(192, 168, 31, 104)));
        assert!(policy.accepts_local_dns_bypass_ipv4(Ipv4Addr::new(10, 0, 0, 5)));
        assert!(policy.accepts_local_dns_bypass_ipv4(Ipv4Addr::new(223, 5, 5, 5)));
        assert!(!policy.accepts_local_dns_bypass_ipv4(Ipv4Addr::new(1, 1, 1, 1)));
    }
}
