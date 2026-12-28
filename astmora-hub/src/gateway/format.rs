//! 协议转换里那些不能按字段改名处理的规则。
//! 新的模型家族把差异加在这里，转换器只负责消息骨架。

use serde_json::{json, Value};
use std::collections::HashSet;

/// Anthropic 开启思考时预算不能低于这个值。
const MIN_THINKING_BUDGET: u64 = 1024;

/// 思考请求怎么写进 Anthropic。`Omit` 表示这次不写 `thinking` 字段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThinkingChoice {
    Omit,
    Disabled,
    Budget(u64),
}

/// 把 OpenAI `reasoning_effort` 收成 Anthropic 能接受的预算。
/// 预算至少 1024，并且必须小于 `max_tokens`，给回答留出空间。装不下就省略，避免上游 400。
pub fn thinking_for_effort(effort: &str, max_tokens: u64) -> ThinkingChoice {
    let requested = match effort.trim().to_ascii_lowercase().as_str() {
        "none" | "off" | "disabled" => return ThinkingChoice::Disabled,
        "minimal" | "low" => 1024,
        "medium" => 8192,
        "high" => 24576,
        "xhigh" | "x-high" | "extra-high" => 32768,
        _ => return ThinkingChoice::Omit,
    };
    if max_tokens <= MIN_THINKING_BUDGET {
        return ThinkingChoice::Omit;
    }
    let room = 1024.min(max_tokens / 4).max(1);
    let ceiling = max_tokens.saturating_sub(room);
    if ceiling < MIN_THINKING_BUDGET || ceiling >= max_tokens {
        return ThinkingChoice::Omit;
    }
    let budget = requested.min(ceiling);
    if budget < MIN_THINKING_BUDGET {
        ThinkingChoice::Omit
    } else {
        ThinkingChoice::Budget(budget)
    }
}

/// 把 Anthropic 的思考设置收成 OpenAI `reasoning_effort`。
pub fn effort_for_thinking(thinking: Option<&Value>) -> Option<&'static str> {
    let thinking = thinking?;
    match thinking.get("type").and_then(Value::as_str)? {
        "disabled" => Some("none"),
        "enabled" => {
            let budget = thinking.get("budget_tokens").and_then(number).unwrap_or(0);
            if budget == 0 {
                None
            } else {
                Some(effort_for_budget(budget))
            }
        }
        _ => None,
    }
}

fn effort_for_budget(budget: u64) -> &'static str {
    match budget {
        0 => "none",
        1..=1024 => "low",
        1025..=8192 => "medium",
        8193..=24576 => "high",
        _ => "xhigh",
    }
}

/// 助手消息上的思考正文。只认助手侧字段，空串和纯空白不算。
pub fn reasoning_text(message: &Value) -> Option<String> {
    let raw = message
        .get("reasoning_content")
        .or_else(|| message.get("reasoning"))?;
    let text = raw.as_str()?.trim();
    if text.is_empty() {
        None
    } else {
        Some(text.to_string())
    }
}

pub fn thinking_block(text: &str) -> Value {
    json!({ "type": "thinking", "thinking": text })
}

/// 把 Anthropic 内容块里的思考拼回一段文字。`redacted_thinking` 不外传。
pub fn joined_thinking(blocks: &[Value]) -> Option<String> {
    let mut text = String::new();
    for block in blocks {
        if block.get("type").and_then(Value::as_str) != Some("thinking") {
            continue;
        }
        let part = block
            .get("thinking")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if part.is_empty() {
            continue;
        }
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(part);
    }
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

/// 整理 Anthropic 消息：思考放在文本前面，丢掉对不上的工具结果和空消息。
pub fn tidy_anthropic_messages(messages: Vec<Value>) -> Vec<Value> {
    let mut seen_tools = HashSet::new();
    let mut tidy = Vec::new();
    for message in messages {
        let role = message.get("role").and_then(Value::as_str).unwrap_or("");
        let Some(blocks) = message.get("content").and_then(Value::as_array) else {
            continue;
        };
        if role == "assistant" {
            let blocks = tidy_assistant(blocks, &mut seen_tools);
            if blocks.is_empty() {
                continue;
            }
            tidy.push(json!({ "role": "assistant", "content": blocks }));
        } else if role == "user" {
            let blocks = tidy_user(blocks, &seen_tools);
            if blocks.is_empty() {
                continue;
            }
            tidy.push(json!({ "role": "user", "content": blocks }));
        }
    }
    tidy
}

fn tidy_assistant(blocks: &[Value], seen_tools: &mut HashSet<String>) -> Vec<Value> {
    let mut thinking = Vec::new();
    let mut rest = Vec::new();
    for block in blocks {
        match block.get("type").and_then(Value::as_str) {
            Some("thinking") => {
                if reasoning_text(&json!({ "reasoning_content": block.get("thinking") })).is_some()
                {
                    thinking.push(block.clone());
                }
            }
            Some("redacted_thinking") => {}
            Some("text")
                if block
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .is_empty() => {}
            Some("tool_use") => {
                if let Some(id) = block.get("id").and_then(Value::as_str) {
                    if !id.is_empty() {
                        seen_tools.insert(id.to_string());
                    }
                }
                rest.push(block.clone());
            }
            _ => rest.push(block.clone()),
        }
    }
    thinking.append(&mut rest);
    thinking
}

fn tidy_user(blocks: &[Value], seen_tools: &HashSet<String>) -> Vec<Value> {
    let mut results = Vec::new();
    let mut rest = Vec::new();
    for block in blocks {
        if block.get("type").and_then(Value::as_str) == Some("tool_result") {
            let id = block
                .get("tool_use_id")
                .and_then(Value::as_str)
                .unwrap_or("");
            if seen_tools.contains(id) {
                results.push(block.clone());
            }
            continue;
        }
        if block.get("type").and_then(Value::as_str) == Some("text")
            && block
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .is_empty()
        {
            continue;
        }
        rest.push(block.clone());
    }
    results.append(&mut rest);
    results
}

fn number(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_f64().map(|item| item as u64))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn high_effort_shrinks_to_leave_room_for_the_answer() {
        assert_eq!(
            thinking_for_effort("high", 4096),
            ThinkingChoice::Budget(3072)
        );
        assert_eq!(thinking_for_effort("none", 32), ThinkingChoice::Disabled);
        assert_eq!(thinking_for_effort("high", 32), ThinkingChoice::Omit);
    }

    #[test]
    fn budget_maps_back_to_an_effort_level() {
        let thinking = json!({ "type": "enabled", "budget_tokens": 3072 });
        assert_eq!(effort_for_thinking(Some(&thinking)), Some("medium"));
        assert_eq!(
            effort_for_thinking(Some(&json!({ "type": "disabled" }))),
            Some("none")
        );
    }

    #[test]
    fn orphan_tool_results_are_dropped_and_thinking_stays_first() {
        let messages = tidy_anthropic_messages(vec![
            json!({
                "role": "assistant",
                "content": [
                    { "type": "text", "text": "ok" },
                    { "type": "thinking", "thinking": "because" },
                    { "type": "tool_use", "id": "call_1", "name": "lookup", "input": {} }
                ]
            }),
            json!({
                "role": "user",
                "content": [
                    { "type": "tool_result", "tool_use_id": "missing", "content": "no" },
                    { "type": "tool_result", "tool_use_id": "call_1", "content": "yes" }
                ]
            }),
        ]);
        assert_eq!(messages[0]["content"][0]["type"], "thinking");
        assert_eq!(messages[0]["content"][1]["type"], "text");
        assert_eq!(messages[1]["content"].as_array().unwrap().len(), 1);
        assert_eq!(messages[1]["content"][0]["tool_use_id"], "call_1");
    }
}
