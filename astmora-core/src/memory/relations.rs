use std::collections::HashSet;

use serde::{Deserialize, Serialize};

/// Lightweight bi-temporal factual triple extracted from a `MemoryRecord`
/// to power 1-hop and 2-hop multi-hop recall inside `astmora-core`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryTriple {
    pub subject: String,
    pub predicate: String,
    pub object: String,
}

/// Deterministically extract concise `(subject, predicate, object)` factual triples from a
/// memory statement (Chinese + English engineering, dependency, config, and preference patterns).
/// Conservative by design: emits only clean, bounded entities so the relation graph stays high-signal.
pub fn extract_memory_triples(text: &str) -> Vec<MemoryTriple> {
    let clean = text.trim();
    if clean.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<MemoryTriple> = Vec::new();
    let mut seen: HashSet<(String, String, String)> = HashSet::new();

    // Split into clauses on sentence punctuation while preserving technical symbols (`:`, `.`, `-`, `_`).
    for clause in clean.split(['。', '；', ';', '\n', '！', '？']) {
        let c = clause.trim();
        if c.chars().count() < 4 {
            continue;
        }
        // Ordered from more specific multi-char predicates to shorter predicates.
        const PATTERNS: &[(&str, &str)] = &[
            ("依赖", "depends_on"),
            ("连接", "connects_to"),
            ("部署在", "deployed_on"),
            ("运行在", "runs_on"),
            ("迁移到", "migrated_to"),
            ("切换为", "uses"),
            ("切换到", "uses"),
            ("改为", "uses"),
            ("改成", "uses"),
            ("监听", "listens_on"),
            ("使用", "uses"),
            ("采用", "uses"),
            ("绑定", "binds_to"),
            ("位于", "located_at"),
            ("上限为", "limit_is"),
            ("上限是", "limit_is"),
            ("端口为", "port_is"),
            ("端口是", "port_is"),
            ("depends on", "depends_on"),
            ("connects to", "connects_to"),
            ("deployed on", "deployed_on"),
            ("runs on", "runs_on"),
            ("migrated to", "migrated_to"),
            ("switched to", "uses"),
            ("listens on", "listens_on"),
            ("binds to", "binds_to"),
            ("uses ", "uses"),
            ("using ", "uses"),
        ];

        for &(cue, pred) in PATTERNS {
            if let Some((lhs, rhs)) = split_once_case_insensitive(c, cue) {
                let Some(subj) = extract_edge_anchor(lhs, true) else {
                    continue;
                };
                let Some(obj) = extract_edge_anchor(rhs, false) else {
                    continue;
                };
                if subj.eq_ignore_ascii_case(&obj) {
                    continue;
                }
                let key = (
                    subj.to_ascii_lowercase(),
                    pred.to_owned(),
                    obj.to_ascii_lowercase(),
                );
                if seen.insert(key) {
                    out.push(MemoryTriple {
                        subject: subj,
                        predicate: pred.to_owned(),
                        object: obj,
                    });
                    if out.len() >= 4 {
                        return out;
                    }
                }
            }
        }
    }

    // Fallback co-mention linkage when a memory mentions 2+ explicit backticked/technical entities
    // (enables 2-hop bridging across concise notes like "`billing-api` <-> `pg-cluster-2`").
    if out.is_empty() {
        let anchors = extract_query_anchors(clean);
        if anchors.len() >= 2 {
            for i in 0..anchors.len().min(3) {
                for j in (i + 1)..anchors.len().min(3) {
                    let s = anchors[i].clone();
                    let o = anchors[j].clone();
                    let key = (
                        s.to_ascii_lowercase(),
                        "related_to".to_owned(),
                        o.to_ascii_lowercase(),
                    );
                    if seen.insert(key) {
                        out.push(MemoryTriple {
                            subject: s,
                            predicate: "related_to".to_owned(),
                            object: o,
                        });
                    }
                }
            }
        }
    }

    out
}

/// Extract salient entity/service/project/concept anchors from a natural-language query or record
/// for 1-hop / 2-hop graph seeding.
pub fn extract_query_anchors(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut push = |raw: &str| {
        let clean = trim_entity_edges(raw);
        let char_len = clean.chars().count();
        if !(2..=40).contains(&char_len) {
            return;
        }
        let low = clean.to_ascii_lowercase();
        if is_generic_anchor(&low) {
            return;
        }
        if seen.insert(low) {
            out.push(clean.to_owned());
        }
    };

    // 1. Backticked symbols (`billing-api`, `workstation-88`)
    let mut rest = text;
    while let Some(s) = rest.find('`') {
        let after = &rest[s + 1..];
        let Some(e) = after.find('`') else { break };
        let inner = after[..e].trim();
        if !inner.contains('\n') && inner.split_whitespace().count() <= 2 {
            push(inner);
        }
        rest = &after[e + 1..];
    }

    // 2. Quoted titles `《...》` and bolded terms `**...**`
    let mut cur = text;
    while let Some(s) = cur.find('《') {
        let after = &cur[s + '《'.len_utf8()..];
        let Some(e) = after.find('》') else { break };
        push(&after[..e]);
        cur = &after[e + '》'.len_utf8()..];
    }

    // 3. Technical ASCII identifiers, hostnames, ports, versions (`pg_bouncer`, `node-88`, `8443`, `Postgres`)
    for raw in text.split(|c: char| {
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
                    | '；'
                    | '（'
                    | '）'
                    | '《'
                    | '》'
                    | '、'
                    | '！'
                    | '？'
                    | '/'
            )
    }) {
        let t = trim_entity_edges(raw);
        if t.len() < 2 || t.len() > 40 {
            continue;
        }
        let ascii_ident = t
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'));
        let has_alpha = t.bytes().any(|b| b.is_ascii_alphabetic());
        let is_port_num = t.len() >= 4 && t.bytes().all(|b| b.is_ascii_digit());
        let is_distinctive = t.contains('-')
            || t.contains('_')
            || t.contains('.')
            || is_port_num
            || (t.len() >= 3 && t.bytes().any(|b| b.is_ascii_uppercase()))
            || (t.len() >= 4 && has_alpha);
        if ascii_ident && (has_alpha || is_port_num) && is_distinctive {
            push(t);
        }
    }

    // 4. Short contiguous CJK noun-like runs (2..=8 chars) when splitting on punctuation & stop words.
    for seg in text.split(|c: char| !is_cjk_char(c)) {
        let stripped = strip_cjk_edge_fillers(seg);
        let len = stripped.chars().count();
        if (2..=8).contains(&len) {
            push(stripped);
        }
    }

    out.truncate(10);
    out
}

fn split_once_case_insensitive<'a>(haystack: &'a str, needle: &str) -> Option<(&'a str, &'a str)> {
    if needle.is_ascii() {
        let low_h = haystack.to_ascii_lowercase();
        let low_n = needle.to_ascii_lowercase();
        let pos = low_h.find(&low_n)?;
        if haystack.is_char_boundary(pos) && haystack.is_char_boundary(pos + needle.len()) {
            return Some((&haystack[..pos], &haystack[pos + needle.len()..]));
        }
        None
    } else {
        haystack.split_once(needle)
    }
}

/// Extract the cleanest anchor near the boundary of a predicate:
/// `from_end = true` picks the trailing entity of LHS (subject);
/// `from_end = false` picks the leading entity of RHS (object).
fn extract_edge_anchor(side: &str, from_end: bool) -> Option<String> {
    let trimmed = side.trim();
    if trimmed.is_empty() {
        return None;
    }
    let anchors = extract_query_anchors(trimmed);
    if !anchors.is_empty() {
        return if from_end {
            anchors.into_iter().last()
        } else {
            anchors.into_iter().next()
        };
    }
    // Fallback: take nearest non-empty token
    let toks: Vec<&str> = trimmed
        .split(|c: char| c.is_whitespace() || matches!(c, '，' | ',' | '：' | '（' | '）'))
        .map(trim_entity_edges)
        .filter(|s| {
            let l = s.chars().count();
            (2..=24).contains(&l) && !is_generic_anchor(&s.to_ascii_lowercase())
        })
        .collect();
    if from_end {
        toks.last().map(|s| (*s).to_owned())
    } else {
        toks.first().map(|s| (*s).to_owned())
    }
}

fn trim_entity_edges(s: &str) -> &str {
    s.trim().trim_matches(|c: char| {
        matches!(
            c,
            '`' | '"' | '\'' | '(' | ')' | '[' | ']' | ',' | '.' | ':' | ';' | '-' | '_' | '*'
        )
    })
}

fn strip_cjk_edge_fillers(mut s: &str) -> &str {
    const PREFIXES: &[&str] = &[
        "请问", "帮我", "关于", "目前", "现在", "我们", "这个", "那个", "该", "在", "把", "将",
        "的", "了", "是", "与", "和", "及", "对",
    ];
    const SUFFIXES: &[&str] = &[
        "是多少",
        "是什么",
        "在哪",
        "在哪里",
        "有哪些",
        "服务",
        "的",
        "了",
        "吗",
        "呢",
        "吧",
        "里",
        "中",
        "上",
        "下",
    ];
    loop {
        let mut changed = false;
        for p in PREFIXES {
            if let Some(rest) = s.strip_prefix(p) {
                if rest.chars().count() >= 2 {
                    s = rest;
                    changed = true;
                }
            }
        }
        for suf in SUFFIXES {
            if let Some(rest) = s.strip_suffix(suf) {
                if rest.chars().count() >= 2 {
                    s = rest;
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    s
}

fn is_cjk_char(ch: char) -> bool {
    matches!(ch as u32, 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF)
}

fn is_generic_anchor(low: &str) -> bool {
    matches!(
        low,
        "the"
            | "and"
            | "for"
            | "with"
            | "from"
            | "this"
            | "that"
            | "what"
            | "which"
            | "where"
            | "when"
            | "port"
            | "ports"
            | "host"
            | "service"
            | "server"
            | "config"
            | "memory"
            | "system"
            | "production"
            | "default"
            | "端口"
            | "服务"
            | "系统"
            | "配置"
            | "问题"
            | "方案"
            | "多少"
            | "什么"
            | "哪里"
            | "现在"
            | "目前"
            | "已经"
            | "必须"
            | "需要"
            | "应该"
            | "不要"
            | "禁止"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_bilingual_dependency_and_port_triples_for_multihop_bridging() {
        let t1 = extract_memory_triples("`billing-api` 依赖 `pg-primary` 数据库集群");
        assert!(
            t1.iter().any(|t| t.subject == "billing-api"
                && t.predicate == "depends_on"
                && t.object == "pg-primary"),
            "unexpected triples: {t1:?}"
        );

        let t2 = extract_memory_triples("`pg-primary` listens on 5439 in staging");
        assert!(
            t2.iter().any(|t| t.subject == "pg-primary"
                && t.predicate == "listens_on"
                && t.object == "5439"),
            "unexpected triples: {t2:?}"
        );
    }
}
