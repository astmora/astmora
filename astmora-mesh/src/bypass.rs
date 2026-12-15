//! IPv4 CIDR utilities, `O(log n)` mainland China (`geoip:cn`) lookup, and MoraLink-compatible
//! exit-proxy split bypass policy (LAN, `geoip:cn`, Clash `IP-CIDR` / `DOMAIN-SUFFIX`, V2Ray `ip:` / `domain:`).

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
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
    let [a, b, c, _] = ip.octets();
    !(ip.is_unspecified()
        || a == 0
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_multicast()
        || ip.is_broadcast()
        || (a == 100 && (64..=127).contains(&b))
        || (a == 192 && b == 0 && (c == 0 || c == 2))
        || (a == 198 && (b == 18 || b == 19))
        || (a == 198 && b == 51 && c == 100)
        || (a == 203 && b == 0 && c == 113)
        || a >= 240)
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
}

impl Default for ExitBypassPolicy {
    fn default() -> Self {
        Self {
            bypass_lan: true,
            bypass_china_ips: true,
            exclude_cidrs: Vec::new(),
            exclude_domains: Vec::new(),
        }
    }
}

impl ExitBypassPolicy {
    /// Parses mixed CIDR + domain-suffix bypass lines:
    /// - Bare CIDR / IP: `203.0.114.0/24`, `198.51.100.5`
    /// - Clash syntax: `IP-CIDR,203.0.114.0/24,DIRECT`, `DOMAIN-SUFFIX,qq.com,DIRECT`, `DOMAIN,a.com,DIRECT`
    /// - V2Ray syntax: `ip:198.51.100.5`, `domain:corp.example.com`
    /// - Bare domain suffix: `.corp.internal`, `example.cn`
    pub fn from_lines(
        bypass_lan: bool,
        bypass_china_ips: bool,
        lines: &[String],
    ) -> Result<Self, String> {
        let mut exclude_cidrs = Vec::new();
        let mut exclude_domains = Vec::new();

        for (idx, raw) in lines.iter().enumerate() {
            let line = raw.trim();
            if line.is_empty()
                || line.starts_with('#')
                || line.starts_with("//")
                || line.starts_with(';')
            {
                continue;
            }
            let clean = line.trim_matches(|c| c == '"' || c == '\'');
            let lower = clean.to_ascii_lowercase();

            if let Some(rest) = lower
                .strip_prefix("domain-suffix,")
                .or_else(|| lower.strip_prefix("domain,"))
            {
                let mut parts = rest.split(',');
                let dom = parts.next().unwrap_or("").trim().trim_matches('.');
                let outbound = parts.next().unwrap_or("direct").trim();
                if !outbound.is_empty() && outbound != "direct" {
                    return Err(format!("第 {} 行仅支持 DIRECT 规则：{}", idx + 1, clean));
                }
                if dom.is_empty() {
                    return Err(format!("第 {} 行域名规则为空", idx + 1));
                }
                exclude_domains.push(dom.to_owned());
                continue;
            }
            if let Some(rest) = lower.strip_prefix("domain:") {
                let dom = rest.trim().trim_matches('.');
                if dom.is_empty() {
                    return Err(format!("第 {} 行域名规则为空", idx + 1));
                }
                exclude_domains.push(dom.to_owned());
                continue;
            }
            if let Some(rest) = lower
                .strip_prefix("ip-cidr,")
                .or_else(|| lower.strip_prefix("ip-cidr6,"))
            {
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
                exclude_cidrs.push(cidr);
                continue;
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
                exclude_cidrs.push(cidr);
                continue;
            }

            // Try bare IPv4 / CIDR first; otherwise treat as domain suffix.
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
                exclude_cidrs.push(cidr);
            } else {
                let dom = lower.trim_matches('.');
                if dom.is_empty() || dom.chars().any(|c| c.is_whitespace() || c == '/') {
                    return Err(format!("第 {} 行规则格式无效：{}", idx + 1, clean));
                }
                exclude_domains.push(dom.to_owned());
            }
        }

        exclude_cidrs.sort_unstable();
        exclude_cidrs.dedup();
        exclude_domains.sort_unstable();
        exclude_domains.dedup();
        if exclude_cidrs.len() + exclude_domains.len() > MAX_EXCLUDE_RULES {
            return Err(format!("最多允许配置 {MAX_EXCLUDE_RULES} 条自定义直连排除规则"));
        }

        Ok(Self {
            bypass_lan,
            bypass_china_ips,
            exclude_cidrs,
            exclude_domains,
        })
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

    pub fn accepts_domestic_dns_ipv4(&self, ip: Ipv4Addr) -> bool {
        if ip.is_unspecified()
            || ip.octets()[0] == 0
            || ip.is_loopback()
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
        if domain_matches_suffix(&lower, &self.exclude_domains) {
            return true;
        }
        if is_force_exit_domain(&lower) {
            return false;
        }
        if self.bypass_china_ips && (lower == "cn" || lower.ends_with(".cn")) {
            return true;
        }

        // Anti-DNS-poisoning domestic IP check: only bypass when local resolution completes
        // quickly AND every returned IPv4 belongs to LAN (if bypass_lan) or genuine geoip:cn /
        // user-excluded CIDRs. Overseas domains keep their domain name and resolve on Exit Node.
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
                if !v4s.is_empty()
                    && v4s.iter().all(|&ip| {
                        (self.bypass_lan && is_private_lan_ipv4(ip))
                            || self.accepts_domestic_dns_ipv4(ip)
                    })
                {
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
}
