//! Controlled agent→agent `@` relay for collaboration groups (工单 #81).
//!
//! Experience officers and other group agents frequently hand off the final leg of a
//! coordination loop by writing an explicit `@<another agent>` in their group reply.
//! Historically the server hardcoded `mentions: Vec::new()` when posting agent group
//! replies, so the receiving agent's `mention:@me` rule never fired and the loop
//! stalled. This module extracts the relay decision into a pure, unit-testable
//! state machine that reuses the existing `trigger_chain_depth` /
//! `trigger_chain_actors` loop fuses from [`crate::group_logic`].

use std::collections::HashSet;

use astmora_mesh::proto::{GroupAgentView, GroupMention};

use crate::group_logic::actor_key;

/// Default maximum relay hop budget. The chain-depth fuse in `group_logic` still has
/// the final say; this constant only mirrors the default `max_chain_depth` = 3 and
/// guarantees at least one agent→agent hop (1 → 2) is allowed.
pub const DEFAULT_MAX_AGENT_CHAIN_DEPTH: u32 = 3;

/// Strips fenced code blocks and inline code spans so `@xxx` inside examples,
/// snippets or logs never triggers a relay.
pub fn strip_code_blocks(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut lines = text.lines().peekable();
    // 1) fenced blocks ``` / ~~~
    let mut in_fence = false;
    while let Some(line) = lines.next() {
        let trimmed = line.trim_start();
        let opens_fence = trimmed.starts_with("```") || trimmed.starts_with("~~~");
        if in_fence {
            if opens_fence {
                in_fence = false;
            }
            out.push('\n');
            continue;
        }
        if opens_fence {
            in_fence = true;
            out.push('\n');
            continue;
        }
        // 2) inline `code` spans on the same line (non-greedy pairs)
        let mut rest = line;
        let mut inline_out = String::new();
        loop {
            match rest.find('`') {
                Some(open) => {
                    let (before, after_open) = rest.split_at(open);
                    inline_out.push_str(before);
                    let close_rel = after_open[1..].find('`');
                    match close_rel {
                        Some(c) => {
                            rest = &after_open[1 + c + 1..];
                        }
                        None => {
                            // Unclosed backtick: drop the remainder of the line.
                            rest = "";
                        }
                    }
                }
                None => {
                    inline_out.push_str(rest);
                    break;
                }
            }
        }
        out.push_str(&inline_out);
        out.push('\n');
    }
    out
}

/// One roster alias with the agent it belongs to, kept in original case.
#[derive(Clone)]
struct RosterAlias {
    /// Lowercased alias used for case-insensitive matching.
    lower: String,
    /// Alias ends with an ASCII identifier char (`a-zA-Z0-9_-`) and therefore
    /// requires an identifier boundary right after it.
    needs_ident_boundary: bool,
    node_id: String,
    agent_id: String,
}

/// Builds the alias candidate table for a roster:
/// `actor_key(node:agent)`, `display_name`, `nickname`, `agent_name`, `agent_id`
/// (non-empty, deduplicated), sorted by character length descending so the
/// longest match always wins.
fn build_roster_aliases(agents: &[GroupAgentView]) -> Vec<RosterAlias> {
    let mut aliases: Vec<(String, String, String)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut push = |raw: &str, node_id: &str, agent_id: &str, seen: &mut HashSet<String>| {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }
        let lower = trimmed.to_lowercase();
        if seen.insert(lower.clone()) {
            aliases.push((lower, node_id.to_owned(), agent_id.to_owned()));
        }
    };
    for a in agents {
        let actor = actor_key(&a.node_id, &a.agent_id);
        push(&actor, &a.node_id, &a.agent_id, &mut seen);
        push(&a.display_name(), &a.node_id, &a.agent_id, &mut seen);
        if let Some(nick) = a.nickname.as_deref() {
            push(nick, &a.node_id, &a.agent_id, &mut seen);
        }
        push(&a.agent_name, &a.node_id, &a.agent_id, &mut seen);
        push(&a.agent_id, &a.node_id, &a.agent_id, &mut seen);
    }
    aliases.sort_by(|x, y| y.0.chars().count().cmp(&x.0.chars().count()));
    aliases
        .into_iter()
        .map(|(lower, node_id, agent_id)| {
            let needs_ident_boundary = lower
                .chars()
                .last()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
            RosterAlias {
                lower,
                needs_ident_boundary,
                node_id,
                agent_id,
            }
        })
        .collect()
}

fn is_ascii_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-' || c == '_'
}

/// Extracts `@`-mention positions that are legal mention starts:
/// the `@` must be preceded by neither `@` nor an ASCII alphanumeric char,
/// which keeps emails (`git@codeup.aliyun.com`) and Git refs out of the scan.
fn mention_positions(text: &str) -> Vec<usize> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    for i in 0..bytes.len() {
        if bytes[i] != b'@' {
            continue;
        }
        let prev_ok = if i == 0 {
            true
        } else {
            let prev = bytes[i - 1];
            prev != b'@' && !(prev.is_ascii_alphanumeric())
        };
        let next_ok = i + 1 < bytes.len() && !text[i + 1..].starts_with(char::is_whitespace);
        if prev_ok && next_ok {
            out.push(i);
        }
    }
    out
}

/// Resolves the `@`-mentions in `text` against `agents` using the roster alias
/// table (longest-match-first, case-insensitive, code blocks removed).
///
/// Boundary rules:
/// - aliases ending in an ASCII identifier char (`a-zA-Z0-9-_`, e.g. agent_id
///   `proj-astmora`) must be followed by a non-identifier char or end of text —
///   `@proj-astmora: 请收口`, `@proj-astmora.`, `@proj-astmora请收口` all hit,
///   while `@dev` no longer matches an agent id `devops`;
/// - aliases containing spaces or ending in CJK (display names like
///   `Astmora 项目负责人`, `测试商城项目负责人`) longest-prefix-match directly,
///   so `@Astmora 项目负责人 请推进` and `@测试商城项目负责人请收口` both hit.
pub fn resolve_mentions(text: &str, agents: &[GroupAgentView]) -> Vec<(String, String)> {
    let visible = crate::group_logic::strip_invisible_controls(text);
    let cleaned = strip_code_blocks(&visible);
    let lower = cleaned.to_lowercase();
    let aliases = build_roster_aliases(agents);
    let mut out: Vec<(String, String)> = Vec::new();
    'positions: for pos in mention_positions(&lower) {
        let tail = &lower[pos + 1..];
        for alias in &aliases {
            if !tail.starts_with(&alias.lower) {
                continue;
            }
            let after = &lower[pos + 1 + alias.lower.len()..];
            if alias.needs_ident_boundary {
                if after.chars().next().is_some_and(is_ascii_ident_char) {
                    // `@dev` must not match an agent id `devops`.
                    continue;
                }
            }
            if !out
                .iter()
                .any(|(n, a)| n == &alias.node_id && a == &alias.agent_id)
            {
                out.push((alias.node_id.clone(), alias.agent_id.clone()));
            }
            continue 'positions;
        }
    }
    out
}

/// Pure relay decision for one outgoing agent group reply.
///
/// Guards (all required, all strict):
/// 1. `chain_depth < max_depth` — the existing chain-depth fuse keeps the final say;
/// 2. the mentioned agent must not be the replying agent itself (`self_mention`);
/// 3. the mentioned agent must not already appear in `chain_actors` — this blocks the
///    A ↔ B mutual-`@` ping-pong loop, because actor keys accumulate hop by hop.
pub fn build_relay_mentions(
    reply_text: &str,
    self_node_id: &str,
    self_agent_id: &str,
    chain_depth: u32,
    chain_actors: &[String],
    agents: &[GroupAgentView],
    max_depth: u32,
) -> Vec<GroupMention> {
    if chain_depth >= max_depth {
        return Vec::new();
    }
    let resolved = resolve_mentions(reply_text, agents);
    if resolved.is_empty() {
        return Vec::new();
    }
    let self_actor = actor_key(self_node_id, self_agent_id);
    let actor_set: HashSet<&String> = chain_actors.iter().collect();
    let mut out: Vec<GroupMention> = Vec::new();
    for (node_id, agent_id) in resolved {
        // Never relay to self.
        if node_id == self_node_id && agent_id == self_agent_id {
            continue;
        }
        // Never relay back into an actor that already spoke in this chain.
        let target_actor = actor_key(&node_id, &agent_id);
        if actor_set.contains(&target_actor) || target_actor == self_actor {
            continue;
        }
        if out
            .iter()
            .any(|m| m.node_id == node_id && m.agent_id.as_deref() == Some(agent_id.as_str()))
        {
            continue;
        }
        out.push(GroupMention {
            node_id,
            agent_id: Some(agent_id),
        });
    }
    out
}

/// Resolves human `@`-mentions from message text when structured `mentions` were omitted
/// (e.g., CLI, launcher, or free-typed `@name`). Also supports broadcast mentions
/// (`@全部智能体`, `@all-agents`, `@所有人`, `@all`) outside code blocks.
pub fn resolve_human_mentions(text: &str, agents: &[GroupAgentView]) -> Vec<GroupMention> {
    if agents.is_empty() || text.trim().is_empty() {
        return Vec::new();
    }
    let visible = crate::group_logic::strip_invisible_controls(text);
    let cleaned = strip_code_blocks(&visible);
    let lower = cleaned.to_lowercase();
    let broadcast_all = mention_positions(&lower).into_iter().any(|pos| {
        let tail = &lower[pos + 1..];
        let ascii_match = |kw: &str| {
            tail.starts_with(kw)
                && !tail[kw.len()..]
                    .chars()
                    .next()
                    .is_some_and(is_ascii_ident_char)
        };
        tail.starts_with("全部智能体")
            || tail.starts_with("所有智能体")
            || tail.starts_with("所有人")
            || ascii_match("all-agents")
            || ascii_match("all_agents")
            || ascii_match("all")
    });
    if broadcast_all {
        let mut out = Vec::with_capacity(agents.len());
        for a in agents {
            if !out
                .iter()
                .any(|m: &GroupMention| m.node_id == a.node_id && m.agent_id.as_deref() == Some(a.agent_id.as_str()))
            {
                out.push(GroupMention {
                    node_id: a.node_id.clone(),
                    agent_id: Some(a.agent_id.clone()),
                });
            }
        }
        return out;
    }
    resolve_mentions(text, agents)
        .into_iter()
        .map(|(node_id, agent_id)| GroupMention {
            node_id,
            agent_id: Some(agent_id),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use astmora_mesh::proto::GroupAgentView;

    fn agent(node_id: &str, agent_id: &str, name: &str, nick: Option<&str>) -> GroupAgentView {
        GroupAgentView {
            group_id: "lgrp_test".to_owned(),
            node_id: node_id.to_owned(),
            agent_id: agent_id.to_owned(),
            agent_name: name.to_owned(),
            nickname: nick.map(str::to_owned),
            role: String::new(),
            device_name: "Dev".to_owned(),
            online: true,
            added_by_node_id: node_id.to_owned(),
            created_at: "2026-12-07T09:00:00Z".to_owned(),
        }
    }

    fn roster() -> Vec<GroupAgentView> {
        vec![
            agent(
                "local",
                "product-experience-officer",
                "产品体验官",
                Some("测试商城产品体验官"),
            ),
            agent("local", "proj-astmora", "Astmora 项目负责人", None),
            agent("local", "software-lead", "研发总监", Some("老王")),
        ]
    }

    #[test]
    fn officer_reply_mentioning_owner_relays_one_hop() {
        // 场景①：体验官回复结尾手写 @项目负责人（depth 1 → 2），负责人被唤醒接力。
        let reply =
            "验收结论：M1 六大核心页 P0/P1 阻断为 0。\n@proj-astmora M1 可按验收结论推进收口";
        let mentions = build_relay_mentions(
            reply,
            "local",
            "product-experience-officer",
            1,
            &["local:product-experience-officer".to_owned()],
            &roster(),
            DEFAULT_MAX_AGENT_CHAIN_DEPTH,
        );
        assert_eq!(mentions.len(), 1);
        assert_eq!(mentions[0].node_id, "local");
        assert_eq!(mentions[0].agent_id.as_deref(), Some("proj-astmora"));
    }

    #[test]
    fn owner_reply_mentioning_officer_back_is_blocked_by_chain_actors() {
        // 场景②：负责人（depth 2）再 @体验官 → 体验官已在 chain_actors 中，防 A↔B 互 @ 死循环。
        let reply = "收到，已收口。@产品体验官 请知悉最终状态";
        let mentions = build_relay_mentions(
            reply,
            "local",
            "proj-astmora",
            2,
            &[
                "local:product-experience-officer".to_owned(),
                "local:proj-astmora".to_owned(),
            ],
            &roster(),
            DEFAULT_MAX_AGENT_CHAIN_DEPTH,
        );
        assert!(mentions.is_empty());
    }

    #[test]
    fn mentions_inside_code_blocks_never_trigger() {
        // 场景③：代码块内的 @xxx 不误触发（围栏块 + 行内 code）。
        let reply = "接单。示例：\n```bash\nastmora group post --mention @software-lead\n```\n另外 `@研发总监` 只是文档引用。";
        let mentions = build_relay_mentions(
            reply,
            "local",
            "product-experience-officer",
            1,
            &["local:product-experience-officer".to_owned()],
            &roster(),
            DEFAULT_MAX_AGENT_CHAIN_DEPTH,
        );
        assert!(mentions.is_empty());
    }

    #[test]
    fn chain_depth_fuse_blocks_relay_at_max_depth() {
        let reply = "@software-lead 请跟进";
        let mentions = build_relay_mentions(
            reply,
            "local",
            "proj-astmora",
            3,
            &["local:proj-astmora".to_owned()],
            &roster(),
            DEFAULT_MAX_AGENT_CHAIN_DEPTH,
        );
        assert!(mentions.is_empty(), "depth 3 >= max 3 must fuse");
    }

    #[test]
    fn self_mention_and_unknown_token_are_ignored() {
        let reply = "@proj-astmora 我自己 @我自己 @不存在的人";
        let mentions = build_relay_mentions(
            reply,
            "local",
            "proj-astmora",
            1,
            &["local:proj-astmora".to_owned()],
            &roster(),
            DEFAULT_MAX_AGENT_CHAIN_DEPTH,
        );
        assert!(mentions.is_empty());
    }

    #[test]
    fn nickname_and_display_name_tokens_resolve() {
        // @测试商城产品体验官（昵称）与 @研发总监（agent_name）均可解析。
        let reply = "@测试商城产品体验官 与 @研发总监 请各自确认";
        let mentions = build_relay_mentions(
            reply,
            "local",
            "proj-astmora",
            1,
            &["local:proj-astmora".to_owned()],
            &roster(),
            DEFAULT_MAX_AGENT_CHAIN_DEPTH,
        );
        assert_eq!(mentions.len(), 2);
        let ids: Vec<&str> = mentions
            .iter()
            .filter_map(|m| m.agent_id.as_deref())
            .collect();
        assert!(ids.contains(&"product-experience-officer"));
        assert!(ids.contains(&"software-lead"));
    }

    #[test]
    fn strip_code_blocks_handles_fences_inline_and_unclosed() {
        let stripped = strip_code_blocks("a ```x @a y``` b\n`@c` d");
        assert!(stripped.starts_with("a  b"));
        assert!(!stripped.contains("@a"));
        assert!(!stripped.contains("@c"));
        assert!(stripped.contains("d"));
        assert!(strip_code_blocks("``` \n@hidden\n```").trim().is_empty());
        // 未闭合围栏：其后内容全部视为代码块。
        assert!(strip_code_blocks("keep\n```\n@hidden1\n@hidden2").starts_with("keep"));
        assert!(!strip_code_blocks("keep\n```\n@hidden1").contains("@hidden1"));
    }

    #[test]
    fn display_name_with_space_relays() {
        // 语料 a)：@胶囊插入的含空格展示名。
        let reply = "已出报告。\n@Astmora 项目负责人 请推进收口";
        let mentions = build_relay_mentions(
            reply,
            "local",
            "product-experience-officer",
            1,
            &["local:product-experience-officer".to_owned()],
            &roster(),
            DEFAULT_MAX_AGENT_CHAIN_DEPTH,
        );
        assert_eq!(mentions.len(), 1);
        assert_eq!(mentions[0].agent_id.as_deref(), Some("proj-astmora"));
    }

    #[test]
    fn cjk_name_glued_to_verb_relays() {
        // 语料 b)：中文无空格紧接动词。
        let roster = vec![
            agent(
                "local",
                "product-experience-officer",
                "产品体验官",
                Some("Astmora 产品体验官"),
            ),
            agent("local-host", "proj-test-mall", "测试商城项目负责人", None),
        ];
        let reply = "验收完成。@测试商城项目负责人请确认收口，辛苦复测";
        let mentions = build_relay_mentions(
            reply,
            "local",
            "product-experience-officer",
            1,
            &["local:product-experience-officer".to_owned()],
            &roster,
            DEFAULT_MAX_AGENT_CHAIN_DEPTH,
        );
        assert_eq!(mentions.len(), 1);
        assert_eq!(mentions[0].node_id, "local-host");
        assert_eq!(mentions[0].agent_id.as_deref(), Some("proj-test-mall"));
    }

    #[test]
    fn trailing_punctuation_colon_and_dot_still_hit() {
        // 语料 c)：句尾 : / . 标点不阻断 agent_id 类别名。
        for tail in [": 请收口", ". 请收口", "请收口"] {
            let reply = format!("@proj-astmora{tail}");
            let mentions = build_relay_mentions(
                &reply,
                "local",
                "product-experience-officer",
                1,
                &["local:product-experience-officer".to_owned()],
                &roster(),
                DEFAULT_MAX_AGENT_CHAIN_DEPTH,
            );
            assert_eq!(
                mentions.len(),
                1,
                "tail `{tail}` must still resolve proj-astmora"
            );
        }
    }

    #[test]
    fn emails_and_git_refs_do_not_fire() {
        // 语料 d)：邮箱 / Git 地址中的 @ 不误触发（@ 前紧邻 ASCII 字母数字）。
        let reply = "代码在 git@codeup.aliyun.com:a/b.git，反馈邮件 user@dev.local，含 @@ 双符。\n@software-lead 请跟进";
        let mentions = build_relay_mentions(
            reply,
            "local",
            "proj-astmora",
            1,
            &["local:proj-astmora".to_owned()],
            &roster(),
            DEFAULT_MAX_AGENT_CHAIN_DEPTH,
        );
        // 只有显式的 @software-lead 触发；@codeup / @dev 不存在名册别名，也不会被前缀误吞。
        assert_eq!(mentions.len(), 1);
        assert_eq!(mentions[0].agent_id.as_deref(), Some("software-lead"));
    }

    #[test]
    fn identifier_boundary_prevents_short_alias_swallowing_suffix() {
        // 防御：@dev 不得误命中 agent_id `devops`（最长匹配 + 标识符边界）。
        let roster = vec![agent("local", "devops", "运维值班", None)];
        assert!(resolve_mentions("@dev 请处理", &roster).is_empty());
        assert_eq!(resolve_mentions("@devops 请处理", &roster).len(), 1);
    }

    #[test]
    fn longest_alias_wins_over_shorter_prefix() {
        // 「测试商城产品体验官」（昵称，10 字）长于「产品体验官」（名称，5 字）。
        let resolved = resolve_mentions("@测试商城产品体验官辛苦复测", &roster());
        assert_eq!(resolved.len(), 1);
        assert_eq!(
            resolved[0].1, "product-experience-officer",
            "longest roster alias must win"
        );
    }

    #[test]
    fn relay_mentions_evaluate_agent_trigger_full_loop() {
        // 端到端纯函数链路：体验官回复带 @项目负责人 → mentions 填充 →
        // evaluate_agent_trigger 对负责人按 mention:@me 触发（depth 1→2）。
        use crate::group_logic::evaluate_agent_trigger;
        use crate::group_store::{GroupAgentCursor, GroupAgentSettings};
        use crate::groups::LocalGroupPolicy;

        let mentions = build_relay_mentions(
            "@proj-astmora M1 可按验收结论推进收口",
            "local",
            "product-experience-officer",
            1,
            &["local:product-experience-officer".to_owned()],
            &roster(),
            DEFAULT_MAX_AGENT_CHAIN_DEPTH,
        );
        let ev = crate::group_logic::tests::make_event_pub(
            9,
            "local",
            "Dev",
            "@proj-astmora M1 可按验收结论推进收口",
            serde_json::json!({
                "sender_type": "agent",
                "sender_agent_id": "product-experience-officer",
                "trigger_chain_depth": 1,
                "trigger_chain_actors": ["local:product-experience-officer"],
            }),
            mentions,
        );
        let settings = GroupAgentSettings::default_for("lgrp_test", "proj-astmora");
        let eval = evaluate_agent_trigger(
            &ev,
            "local",
            "proj-astmora",
            &settings,
            &GroupAgentCursor::default(),
            &LocalGroupPolicy::default(),
            false,
            chrono::Utc::now(),
        );
        assert!(eval.should_trigger, "owner must be woken by the relay");
        assert!(eval.must_reply);
        assert_eq!(eval.next_chain_depth, 2);

        // 反向：负责人回复 @体验官（actors 含双方）被 chain_actor_loop 拦截。
        let back_ev = crate::group_logic::tests::make_event_pub(
            10,
            "local",
            "Dev",
            "@产品体验官 请知悉最终状态",
            serde_json::json!({
                "sender_type": "agent",
                "sender_agent_id": "proj-astmora",
                "trigger_chain_depth": 2,
                "trigger_chain_actors": [
                    "local:product-experience-officer",
                    "local:proj-astmora",
                ],
            }),
            vec![],
        );
        let back_eval = evaluate_agent_trigger(
            &back_ev,
            "local",
            "product-experience-officer",
            &GroupAgentSettings::default_for("lgrp_test", "product-experience-officer"),
            &GroupAgentCursor::default(),
            &LocalGroupPolicy::default(),
            false,
            chrono::Utc::now(),
        );
        assert!(!back_eval.should_trigger);
        assert_eq!(back_eval.block_reason.as_deref(), Some("chain_actor_loop"));
    }

    #[test]
    fn resolve_mentions_ignores_zero_width_and_bidi_controls() {
        let r = roster();
        let text = "请 @\u{200b}proj-astmora 和 @proj-\u{200b}astmora 还有 @\u{202e}产品体验官 看下";
        let resolved = resolve_mentions(text, &r);
        assert_eq!(resolved.len(), 2);
        assert!(resolved.iter().any(|(_, id)| id == "proj-astmora"));
        assert!(resolved
            .iter()
            .any(|(_, id)| id == "product-experience-officer"));
    }

    #[test]
    fn resolve_human_mentions_supports_broadcast_and_ignores_code() {
        let r = roster();
        let all = resolve_human_mentions("@全部智能体 请同步进度", &r);
        assert_eq!(all.len(), r.len());

        let all_en = resolve_human_mentions("hi @all-agents check this", &r);
        assert_eq!(all_en.len(), r.len());

        let ignored_code = resolve_human_mentions("示例：`@全部智能体` 和 `@proj-astmora`", &r);
        assert!(ignored_code.is_empty());

        let direct = resolve_human_mentions("@产品体验官 看下这个页面", &r);
        assert_eq!(direct.len(), 1);
        assert_eq!(
            direct[0].agent_id.as_deref(),
            Some("product-experience-officer")
        );
    }
}
