//! 把 Codex 的 Responses 工具收成 Grok 能接受的形状。
//! Grok 只认 function 和一组托管工具。`custom` 这类带名字的工具改成 function，
//! 响应里再按原名改回 `custom_tool_call`，这样 Codex 仍按自定义工具执行。

use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashSet};

const HOSTED: &[&str] = &[
    "function",
    "web_search",
    "x_search",
    "image_generation",
    "collections_search",
    "file_search",
    "code_execution",
    "code_interpreter",
    "mcp",
    "shell",
    "tool_search",
];

/// 上游侧工具名与客户端侧身份的对应。
/// `custom`：由 custom 工具改扮的 function，响应里要还原成 custom_tool_call；
/// `renamed`：namespace 展平时改过名（裸名 -> 双下划线）的工具，响应/回放两个方向都要换名。
#[derive(Default)]
pub struct ToolAliases {
    custom: BTreeSet<String>,
    renamed: BTreeMap<String, String>,
}

impl ToolAliases {
    fn mark_custom(&mut self, name: &str) {
        self.custom.insert(name.to_string());
    }

    fn rename(&mut self, upstream: String, client: String) {
        self.renamed.insert(upstream, client);
    }

    fn is_custom(&self, name: &str) -> bool {
        self.custom.contains(name)
    }

    fn is_empty(&self) -> bool {
        self.custom.is_empty() && self.renamed.is_empty()
    }

    fn client_name(&self, upstream: &str) -> String {
        self.renamed
            .get(upstream)
            .cloned()
            .unwrap_or_else(|| upstream.to_string())
    }

    fn upstream_name(&self, client: &str) -> String {
        self.renamed
            .iter()
            .find(|(_, client_name)| client_name.as_str() == client)
            .map(|(upstream, _)| upstream.clone())
            .unwrap_or_else(|| client.to_string())
    }

    /// 展平 namespace 时判断裸名是否已被占用——占用则第二个工具退回点号形式区分。
    fn client_name_taken(&self, client: &str) -> bool {
        self.renamed.values().any(|name| name == client)
    }

    fn rekey(&mut self, old: &str, new: &str) {
        if let Some(client) = self.renamed.remove(old) {
            self.renamed.insert(new.to_string(), client);
        }
        if self.custom.remove(old) {
            self.custom.insert(new.to_string());
        }
    }
}

/// 解析、改写、重编码的公共骨架；解析失败时原样返回。
fn adapt_body(
    bytes: &[u8],
    adapt: impl FnOnce(&mut Value, &mut ToolAliases),
) -> (Vec<u8>, ToolAliases) {
    let Ok(mut value) = serde_json::from_slice::<Value>(bytes) else {
        return (bytes.to_vec(), ToolAliases::default());
    };
    let mut aliases = ToolAliases::default();
    adapt(&mut value, &mut aliases);
    let encoded = serde_json::to_vec(&value).unwrap_or_else(|_| bytes.to_vec());
    (encoded, aliases)
}

/// 把 codex 系客户端的工具声明压平成只认 function 工具的上游都能吃的形状，
/// 并记账以便响应侧还原。grok 线（adapt_grok_request）和 chat 翻译线（glm/minimax 等）共用。
pub fn flatten_client_tools(bytes: &[u8]) -> (Vec<u8>, ToolAliases) {
    adapt_body(bytes, |value, aliases| {
        let Some(root) = value.as_object_mut() else {
            return;
        };
        merge_declared_tools(root, aliases);
        rewrite_input_items(root, |item| flatten_input_item(item, aliases));
        finish_tool_choice(root, aliases);
    })
}

/// Responses 直传线用：按请求里的 namespace 声明给回放的 function_call 补 namespace 字段。
/// codex 系 harness 回放历史时按裸名发（它们执行也认裸名），但上游（GPT-6 后端）严格校验：
/// 经 additional_tools 声明进 namespace 的 function 工具，回放条目必须带 namespace 字段，
/// 裸名只按 default namespace 解析，缺失直接 400 "Missing namespace for function_call"。
/// 只补命中原声明、且缺字段的 function_call；custom_tool_call 上游不校验（实测 15 条裸名
/// exec 回放先于出错条目被放行），一律不动。
pub fn restore_call_namespaces(bytes: &[u8]) -> Vec<u8> {
    let Ok(mut value) = serde_json::from_slice::<Value>(bytes) else {
        return bytes.to_vec();
    };
    let Some(root) = value.as_object_mut() else {
        return bytes.to_vec();
    };
    let mut namespaces: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    collect_namespace_decls(root.get("tools"), &mut namespaces);
    if let Some(input) = root.get_mut("input").and_then(Value::as_array_mut) {
        for item in input.iter() {
            if item.get("type").and_then(Value::as_str) == Some("additional_tools") {
                collect_namespace_decls(item.get("tools"), &mut namespaces);
            }
        }
        for item in input.iter_mut() {
            if item.get("type").and_then(Value::as_str) != Some("function_call") {
                continue;
            }
            let Value::Object(entry) = item else {
                continue;
            };
            if entry
                .get("namespace")
                .and_then(Value::as_str)
                .map(|value| !value.trim().is_empty())
                .unwrap_or(false)
            {
                continue;
            }
            let Some(name) = entry
                .get("name")
                .and_then(Value::as_str)
                .map(str::to_string)
            else {
                continue;
            };
            // 点号形式 `clock.sleep` 拆成裸名 + namespace；前缀须是已声明的 namespace。
            if let Some((prefix, bare)) = name.split_once('.') {
                if !bare.contains('.') && namespaces.values().any(|value| value == prefix) {
                    entry.insert("name".into(), Value::String(bare.to_string()));
                    entry.insert("namespace".into(), Value::String(prefix.to_string()));
                }
                continue;
            }
            if let Some(namespace) = namespaces.get(&name) {
                entry.insert("namespace".into(), Value::String(namespace.clone()));
            }
        }
    }
    serde_json::to_vec(&value).unwrap_or_else(|_| bytes.to_vec())
}

/// 收集 namespace 声明：支持嵌套形（{"type":"namespace","name":X,"tools":[…]}）与
/// 扁平形（{"type":"function","name":y,"namespace":X}），根级 tools 与 additional_tools 共用。
fn collect_namespace_decls(
    tools: Option<&Value>,
    namespaces: &mut std::collections::HashMap<String, String>,
) {
    let Some(items) = tools.and_then(Value::as_array) else {
        return;
    };
    for tool in items {
        if tool.get("type").and_then(Value::as_str) == Some("namespace") {
            let Some(namespace) = tool.get("name").and_then(Value::as_str) else {
                continue;
            };
            if let Some(nested) = tool.get("tools").and_then(Value::as_array) {
                for inner in nested {
                    if let Some(name) = inner.get("name").and_then(Value::as_str) {
                        namespaces.insert(name.to_string(), namespace.to_string());
                    }
                }
            }
            continue;
        }
        if let (Some(name), Some(namespace)) = (
            tool.get("name").and_then(Value::as_str),
            tool.get("namespace").and_then(Value::as_str),
        ) {
            if !namespace.trim().is_empty() {
                namespaces.insert(name.to_string(), namespace.to_string());
            }
        }
    }
}

/// 压平线只处理三类回放条目：custom 工具调用改名、reasoning 密文剥离。
fn flatten_input_item(item: &mut Value, aliases: &ToolAliases) {
    match item.get("type").and_then(Value::as_str).unwrap_or("") {
        "custom_tool_call" | "custom_tool_call_output" => rewrite_custom_replay(item, aliases),
        "reasoning" => sanitize_reasoning(item),
        _ => {}
    }
}

/// 改写出站请求。返回体和需要在响应里还原的工具身份。
pub fn adapt_grok_request(bytes: &[u8]) -> (Vec<u8>, ToolAliases) {
    adapt_body(bytes, |value, aliases| {
        {
            let Some(root) = value.as_object_mut() else {
                return;
            };
            merge_declared_tools(root, aliases);
            rewrite_input_items(root, |item| normalize_input_item(item, aliases));
            cap_inline_images(root);
            alias_hosted_collisions(root, aliases);
            finish_tool_choice(root, aliases);
        }
        strip_key(value, "external_web_access");
    })
}

/// 收割 additional_tools、与根级 tools 合并后统一规范化，重名交给同一套去重。
fn merge_declared_tools(root: &mut serde_json::Map<String, Value>, aliases: &mut ToolAliases) {
    let mut extra_tools: Vec<Value> = Vec::new();
    rewrite_input_items(root, |item| {
        if item.get("type").and_then(Value::as_str) == Some("additional_tools") {
            if let Some(tools) = item.get_mut("tools").and_then(Value::as_array_mut) {
                extra_tools.append(std::mem::take(tools).as_mut());
            }
            *item = Value::Null;
        }
    });
    let mut all_tools = match root.remove("tools") {
        Some(Value::Array(items)) => items,
        _ => Vec::new(),
    };
    all_tools.extend(extra_tools);
    if !all_tools.is_empty() {
        let normalized = normalize_tool_list(all_tools, "", aliases);
        root.insert("tools".to_string(), Value::Array(normalized));
    }
}

/// 遍历 input 条目做改写，然后清掉被置空的条目。
fn rewrite_input_items<F: FnMut(&mut Value)>(
    root: &mut serde_json::Map<String, Value>,
    mut rewrite: F,
) {
    if let Some(input) = root.get_mut("input").and_then(Value::as_array_mut) {
        for item in input.iter_mut() {
            rewrite(item);
        }
        input.retain(|item| !item.is_null());
    }
}

/// 单请求内联图片（data URL）的总预算。实测单张 7.7M 字符 base64 仍按视觉正常计费
/// （~3900 tokens），但 vdisplay 截屏会话把十几张截图堆进一个对话后，上游把整包按
/// 文本计费，报 input_too_large（8,850,232 tokens > 500,000），会话直接卡死。
const MAX_INLINE_IMAGE_CHARS: usize = 8 * 1024 * 1024;

/// 超预算的内联图片换成占位文本。预算从最近的图开始倒序消耗——截屏工作流里新图
/// 才是当前画面，旧图先丢。远程 http(s) 图片不占请求体，不裁。
fn cap_inline_images(root: &mut serde_json::Map<String, Value>) {
    cap_inline_images_with(root, MAX_INLINE_IMAGE_CHARS);
}

fn cap_inline_images_with(root: &mut serde_json::Map<String, Value>, budget: usize) {
    let Some(input) = root.get_mut("input").and_then(Value::as_array_mut) else {
        return;
    };
    let mut remaining = budget;
    for item in input.iter_mut().rev() {
        let Some(parts) = item.get_mut("content").and_then(Value::as_array_mut) else {
            continue;
        };
        for part in parts.iter_mut().rev() {
            if part.get("type").and_then(Value::as_str) != Some("input_image") {
                continue;
            }
            let Some(url) = inline_image_url(part) else {
                continue;
            };
            if !url.starts_with("data:") || url.len() <= remaining {
                remaining = remaining.saturating_sub(url.len());
                continue;
            }
            *part = json!({
                "type": "input_text",
                "text": "[image omitted: total inline image size exceeded the budget]",
            });
        }
    }
}

/// input_image 的 image_url 兼容字符串和 {url} 对象两种写法。
fn inline_image_url(part: &Value) -> Option<&str> {
    match part.get("image_url") {
        Some(Value::String(url)) => Some(url.as_str()),
        Some(value) => value.get("url").and_then(Value::as_str),
        _ => None,
    }
}

/// 上游要求 tool_choice 必须伴随非空 tools；键缺失和被清空同样处理。
fn finish_tool_choice(root: &mut serde_json::Map<String, Value>, aliases: &ToolAliases) {
    let tools_present = root
        .get("tools")
        .and_then(Value::as_array)
        .is_some_and(|tools| !tools.is_empty());
    if tools_present {
        normalize_tool_choice(root, aliases);
    } else {
        root.remove("tools");
        root.remove("tool_choice");
    }
}

/// 把响应 JSON 里属于自定义工具的 function_call 改回 custom_tool_call，并把工具名换回客户端侧。
pub fn restore_grok_json(bytes: &[u8], aliases: &ToolAliases) -> Vec<u8> {
    if aliases.is_empty() {
        return bytes.to_vec();
    }
    let Ok(mut value) = serde_json::from_slice::<Value>(bytes) else {
        return bytes.to_vec();
    };
    restore_value(&mut value, aliases);
    serde_json::to_vec(&value).unwrap_or_else(|_| bytes.to_vec())
}

/// Codex 的工具参数把整数收成 usize。Grok 常写成 `4000.0`，客户端会直接拒绝这次调用。
/// 只改参数 JSON 里数值位置上的整数值浮点，字符串里的原文不动。
fn integerize_response_json(bytes: &[u8]) -> Vec<u8> {
    let Ok(mut value) = serde_json::from_slice::<Value>(bytes) else {
        return bytes.to_vec();
    };
    if !integerize_argument_fields(&mut value) {
        return bytes.to_vec();
    }
    serde_json::to_vec(&value).unwrap_or_else(|_| bytes.to_vec())
}

fn integerize_argument_fields(value: &mut Value) -> bool {
    match value {
        Value::Array(items) => {
            let mut changed = false;
            for item in items {
                changed |= integerize_argument_fields(item);
            }
            changed
        }
        Value::Object(object) => {
            let kind = object
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let mut changed = false;
            if kind == "function_call" || kind == "response.function_call_arguments.done" {
                changed |= integerize_string_field(object, "arguments");
            }
            if kind == "response.function_call_arguments.delta" {
                changed |= integerize_string_field(object, "delta");
            }
            let keys: Vec<String> = object.keys().cloned().collect();
            for key in keys {
                if let Some(child) = object.get_mut(&key) {
                    changed |= integerize_argument_fields(child);
                }
            }
            changed
        }
        _ => false,
    }
}

fn integerize_string_field(object: &mut serde_json::Map<String, Value>, key: &str) -> bool {
    let Some(Value::String(text)) = object.get(key) else {
        return false;
    };
    let next = integerize_json_numbers(text);
    if next == *text {
        return false;
    }
    object.insert(key.to_string(), Value::String(next));
    true
}

fn integerize_json_numbers(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    let mut in_string = false;
    let mut escape = false;
    while index < bytes.len() {
        let byte = bytes[index];
        if in_string {
            out.push(byte);
            if escape {
                escape = false;
            } else if byte == b'\\' {
                escape = true;
            } else if byte == b'"' {
                in_string = false;
            }
            index += 1;
            continue;
        }
        if byte == b'"' {
            in_string = true;
            out.push(byte);
            index += 1;
            continue;
        }
        if number_starts(bytes, index) {
            let end = number_end(bytes, index);
            let token = &input[index..end];
            if value_slot(bytes, index) {
                if let Some(rendered) = whole_float_literal(token) {
                    out.extend_from_slice(rendered.as_bytes());
                    index = end;
                    continue;
                }
            }
            out.extend_from_slice(token.as_bytes());
            index = end;
            continue;
        }
        out.push(byte);
        index += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| input.to_string())
}

fn number_starts(bytes: &[u8], index: usize) -> bool {
    let byte = bytes[index];
    if byte.is_ascii_digit() {
        return true;
    }
    byte == b'-' && index + 1 < bytes.len() && bytes[index + 1].is_ascii_digit()
}

fn number_end(bytes: &[u8], mut index: usize) -> usize {
    if bytes.get(index) == Some(&b'-') {
        index += 1;
    }
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        index += 1;
    }
    if bytes.get(index) == Some(&b'.') {
        let fraction = index + 1;
        let mut cursor = fraction;
        while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
            cursor += 1;
        }
        if cursor > fraction {
            index = cursor;
        }
    }
    if matches!(bytes.get(index), Some(b'e' | b'E')) {
        let mut cursor = index + 1;
        if matches!(bytes.get(cursor), Some(b'+' | b'-')) {
            cursor += 1;
        }
        let digits = cursor;
        while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
            cursor += 1;
        }
        if cursor > digits {
            index = cursor;
        }
    }
    index
}

fn value_slot(bytes: &[u8], index: usize) -> bool {
    let mut cursor = index;
    while cursor > 0 && bytes[cursor - 1].is_ascii_whitespace() {
        cursor -= 1;
    }
    cursor == 0 || matches!(bytes[cursor - 1], b':' | b',' | b'[')
}

fn whole_float_literal(token: &str) -> Option<String> {
    if token.contains(['e', 'E']) {
        return None;
    }
    let (sign, rest) = token
        .strip_prefix('-')
        .map(|rest| ("-", rest))
        .unwrap_or(("", token));
    let (integer, fraction) = rest.split_once('.')?;
    if integer.is_empty()
        || !integer.bytes().all(|byte| byte.is_ascii_digit())
        || fraction.is_empty()
        || !fraction.bytes().all(|byte| byte == b'0')
    {
        return None;
    }
    if integer.len() > 1 && integer.starts_with('0') {
        return None;
    }
    if sign == "-" && integer.bytes().all(|byte| byte == b'0') {
        return Some("0".to_string());
    }
    Some(format!("{sign}{integer}"))
}

/// 按行改写 SSE。不完整的一行留到下一块。
pub struct GrokRestore {
    pending: Vec<u8>,
    aliases: ToolAliases,
    json_mode: bool,
    fix_arguments: bool,
}

impl GrokRestore {
    pub fn new(aliases: ToolAliases, json_mode: bool) -> Self {
        Self {
            pending: Vec::new(),
            aliases,
            json_mode,
            fix_arguments: false,
        }
    }

    pub fn fix_arguments(mut self) -> Self {
        self.fix_arguments = true;
        self
    }

    fn active(&self) -> bool {
        self.fix_arguments || !self.aliases.is_empty()
    }

    pub fn push(&mut self, chunk: &[u8]) -> Vec<u8> {
        if !self.active() || chunk.is_empty() {
            return chunk.to_vec();
        }
        self.pending.extend_from_slice(chunk);
        if self.json_mode {
            return Vec::new();
        }
        self.drain_lines(false)
    }

    pub fn finish(&mut self) -> Vec<u8> {
        if !self.active() || self.pending.is_empty() {
            return Vec::new();
        }
        if self.json_mode {
            let body = std::mem::take(&mut self.pending);
            let restored = restore_grok_json(&body, &self.aliases);
            if self.fix_arguments {
                return integerize_response_json(&restored);
            }
            return restored;
        }
        if !self.pending.ends_with(b"\n") {
            self.pending.push(b'\n');
        }
        self.drain_lines(true)
    }

    fn drain_lines(&mut self, finish: bool) -> Vec<u8> {
        let mut out = Vec::new();
        while let Some(index) = self.pending.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = self.pending.drain(..=index).collect();
            out.extend(rewrite_sse_line(&line, &self.aliases, self.fix_arguments));
        }
        if finish && !self.pending.is_empty() {
            let line = std::mem::take(&mut self.pending);
            out.extend(rewrite_sse_line(&line, &self.aliases, self.fix_arguments));
        }
        out
    }
}

fn normalize_tool_list(
    tools: Vec<Value>,
    namespace: &str,
    aliases: &mut ToolAliases,
) -> Vec<Value> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for tool in tools {
        for item in expand_tool(&tool, namespace, aliases) {
            let name = item.get("name").and_then(Value::as_str).unwrap_or("");
            let seen_key = if name.is_empty() {
                format!(
                    "@{}",
                    item.get("type").and_then(Value::as_str).unwrap_or("")
                )
            } else {
                name.to_string()
            };
            if !seen_key.is_empty() && !seen.insert(seen_key) {
                continue;
            }
            out.push(item);
        }
    }
    out
}

fn expand_tool(tool: &Value, namespace: &str, aliases: &mut ToolAliases) -> Vec<Value> {
    let kind = tool
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if kind == "namespace" {
        let namespace_name = tool
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let Some(children) = tool.get("tools").and_then(Value::as_array) else {
            return Vec::new();
        };
        return normalize_tool_list(children.clone(), namespace_name, aliases);
    }
    let Some(normalized) = normalize_one_tool(tool, namespace, aliases) else {
        return Vec::new();
    };
    vec![normalized]
}

fn normalize_one_tool(tool: &Value, namespace: &str, aliases: &mut ToolAliases) -> Option<Value> {
    let mut kind = tool
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if kind.is_empty() {
        return None;
    }
    // 这个账号上 tool_search 能过反序列化，随后 403。丢掉它，请求里的其他工具还能用。
    if kind == "tool_search" {
        return None;
    }
    // Grok 的 shell 必须带 environment，而且只接受 local。local_shell 和容器环境都收成这一份。
    if kind == "local_shell" || kind == "shell" {
        return Some(json!({
            "type": "shell",
            "environment": { "type": "local" }
        }));
    }
    if kind == "web_search"
        || kind == "web_search_preview"
        || (kind.starts_with("web_search_") && kind != "web_search")
    {
        return Some(web_search_tool(tool));
    }
    if kind == "file_search" || kind == "collections_search" {
        return vector_store_tool(tool, &kind);
    }
    if kind == "mcp" {
        return mcp_tool(tool);
    }
    if HOSTED.contains(&kind.as_str()) && kind != "function" {
        let mut hosted = tool.clone();
        strip_client_only_fields(&mut hosted);
        return Some(hosted);
    }
    let name = tool
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if name.is_empty() {
        return None;
    }
    let (name, client_name) = qualify_name(namespace, name);
    if name.is_empty() {
        return None;
    }
    // 裸名被别的 namespace 占用时，退回点号形式保持两个工具可区分。
    let client_name = client_name.map(|bare| {
        if aliases.client_name_taken(&bare) {
            format!("{namespace}.{bare}")
        } else {
            bare
        }
    });
    if let Some(client_name) = client_name {
        aliases.rename(name.clone(), client_name);
    }
    let was_custom = kind == "custom";
    if was_custom {
        aliases.mark_custom(&name);
    }
    kind = "function".to_string();
    let parameters = tool
        .get("parameters")
        .filter(|value| value.is_object())
        .cloned()
        .unwrap_or_else(|| {
            if was_custom {
                // freeform 工具改扮 function 后，模型需要一个字符串参数放原始输入；响应侧再解包回 input。
                json!({
                    "type": "object",
                    "properties": {
                        "input": {
                            "type": "string",
                            "description": "The raw text input this tool expects; pass it directly as this string"
                        }
                    },
                    "required": ["input"]
                })
            } else {
                json!({ "type": "object", "properties": {} })
            }
        });
    let mut function = json!({
        "type": kind,
        "name": name,
        "parameters": parameters,
    });
    if let Some(description) = tool.get("description").and_then(Value::as_str) {
        if !description.is_empty() {
            function["description"] = json!(description);
        }
    }
    Some(function)
}

fn web_search_tool(tool: &Value) -> Value {
    // Grok 拒绝 external_web_access 和 search_context_size。filters 和 user_location 可以留。
    let mut out = json!({ "type": "web_search" });
    if let Some(object) = tool.as_object() {
        for key in ["filters", "user_location"] {
            if let Some(value) = object.get(key) {
                out[key] = value.clone();
            }
        }
    }
    out
}

fn vector_store_tool(tool: &Value, kind: &str) -> Option<Value> {
    if !non_empty_id_list(tool.get("vector_store_ids")) {
        return None;
    }
    let mut hosted = tool.clone();
    if let Some(object) = hosted.as_object_mut() {
        object.insert("type".to_string(), json!(kind));
    }
    strip_client_only_fields(&mut hosted);
    Some(hosted)
}

fn mcp_tool(tool: &Value) -> Option<Value> {
    let label = tool
        .get("server_label")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let url = tool
        .get("server_url")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let connector = tool
        .get("connector_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if label.is_empty() || (url.is_empty() && connector.is_empty()) {
        return None;
    }
    let mut hosted = tool.clone();
    strip_client_only_fields(&mut hosted);
    Some(hosted)
}

fn non_empty_id_list(value: Option<&Value>) -> bool {
    value.and_then(Value::as_array).is_some_and(|items| {
        items
            .iter()
            .any(|item| item.as_str().is_some_and(|id| !id.trim().is_empty()))
    })
}

fn strip_key(value: &mut Value, key: &str) {
    match value {
        Value::Object(object) => {
            object.remove(key);
            for child in object.values_mut() {
                strip_key(child, key);
            }
        }
        Value::Array(items) => {
            for item in items {
                strip_key(item, key);
            }
        }
        _ => {}
    }
}

fn strip_client_only_fields(tool: &mut Value) {
    if let Some(object) = tool.as_object_mut() {
        object.remove("defer_loading");
    }
}

/// namespace 展平成上游接受的双下划线名。第二项是客户端侧的裸名，只在真正拼接过时才有：
/// codex 对 namespace 内的工具按裸名注册/执行（实测点号形式会被判为
/// "unsupported custom tool call"），所以还原/回放一律用裸名，撞名时由调用方退回点号。
fn qualify_name(namespace: &str, name: &str) -> (String, Option<String>) {
    let namespace = namespace.trim();
    if namespace.is_empty() || name.starts_with("mcp__") {
        return (name.to_string(), None);
    }
    let prefix = if namespace.ends_with("__") {
        namespace.to_string()
    } else {
        format!("{namespace}__")
    };
    if name.starts_with(&prefix) {
        return (name.to_string(), None);
    }
    (format!("{prefix}{name}"), Some(name.to_string()))
}

fn normalize_input_item(item: &mut Value, aliases: &ToolAliases) {
    let kind = item.get("type").and_then(Value::as_str).unwrap_or("");
    match kind {
        "custom_tool_call" | "custom_tool_call_output" => rewrite_custom_replay(item, aliases),
        "reasoning" => sanitize_reasoning(item),
        "local_shell_call" => rewrite_local_shell_call(item),
        "local_shell_call_output" => rewrite_local_shell_output(item),
        _ => {}
    }
}

/// codex 系回放 custom 工具调用时，压平成 function 调用记录；namespace 展平过的名字同步换回上游侧。
fn rewrite_custom_replay(item: &mut Value, aliases: &ToolAliases) {
    let kind = item.get("type").and_then(Value::as_str).unwrap_or("");
    match kind {
        "custom_tool_call" => {
            let call_id = item
                .get("call_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if call_id.is_empty() || name.is_empty() {
                *item = Value::Null;
                return;
            }
            let name = aliases.upstream_name(&name);
            let arguments = arguments_from_custom(item.get("input"));
            *item = json!({
                "type": "function_call",
                "call_id": call_id,
                "name": name,
                "arguments": arguments,
            });
        }
        "custom_tool_call_output" => {
            let call_id = item
                .get("call_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if call_id.is_empty() {
                *item = Value::Null;
                return;
            }
            let output = match item
                .get("output")
                .cloned()
                .unwrap_or(Value::String(String::new()))
            {
                Value::String(text) => text,
                other => other.to_string(),
            };
            *item = json!({
                "type": "function_call_output",
                "call_id": call_id,
                "output": output,
            });
        }
        _ => {}
    }
}

/// 回放的 reasoning 要做两件事：
/// 1. `content: null` 会被 Grok 当成损坏的 compaction blob，从第二轮起直接拒绝——
///    空字段没有内容，删掉键。
/// 2. `encrypted_content` 只有签发它的那家上游能解密。多上游路由下同一个会话切换
///    模型（如 MiniMax 的会话换到 grok）后重放旧密文，上游报 400 "Could not
///    decrypt the provided encrypted_content"。无法判定密文归属，一律剥掉，
///    推理连续性由 summary/content 文本承担。
fn sanitize_reasoning(item: &mut Value) {
    let Some(object) = item.as_object_mut() else {
        return;
    };
    if object.get("content").is_some_and(Value::is_null) {
        object.remove("content");
    }
    object.remove("encrypted_content");
}

fn rewrite_local_shell_call(item: &mut Value) {
    let call_id = item
        .get("call_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if call_id.is_empty() {
        *item = Value::Null;
        return;
    }
    let action = item.get("action");
    let commands = shell_commands(action);
    let mut next = json!({
        "type": "shell_call",
        "call_id": call_id,
        "action": { "commands": commands },
    });
    if let Some(timeout) = action
        .and_then(|value| value.get("timeout_ms"))
        .filter(|value| value.is_number())
    {
        next["action"]["timeout_ms"] = timeout.clone();
    }
    if let Some(limit) = action
        .and_then(|value| value.get("max_output_length"))
        .filter(|value| value.is_number())
    {
        next["action"]["max_output_length"] = limit.clone();
    }
    *item = next;
}

fn rewrite_local_shell_output(item: &mut Value) {
    let call_id = item
        .get("call_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if call_id.is_empty() {
        *item = Value::Null;
        return;
    }
    let output = match item.get("output") {
        Some(Value::Array(items)) => Value::Array(items.clone()),
        Some(Value::String(text)) => json!([{
            "stdout": text,
            "stderr": "",
            "outcome": { "type": "exit", "exit_code": 0 }
        }]),
        Some(other) => json!([{
            "stdout": other.to_string(),
            "stderr": "",
            "outcome": { "type": "exit", "exit_code": 0 }
        }]),
        None => json!([]),
    };
    let mut next = json!({
        "type": "shell_call_output",
        "call_id": call_id,
        "output": output,
    });
    if let Some(limit) = item
        .get("max_output_length")
        .filter(|value| value.is_number())
    {
        next["max_output_length"] = limit.clone();
    }
    *item = next;
}

fn shell_commands(action: Option<&Value>) -> Vec<String> {
    if let Some(commands) = action
        .and_then(|value| value.get("commands"))
        .and_then(Value::as_array)
    {
        let texts: Vec<String> = commands
            .iter()
            .filter_map(|item| item.as_str().map(str::trim).filter(|text| !text.is_empty()))
            .map(str::to_string)
            .collect();
        if !texts.is_empty() {
            return texts;
        }
    }
    match action.and_then(|value| value.get("command")) {
        Some(Value::String(text)) if !text.trim().is_empty() => vec![text.trim().to_string()],
        Some(Value::Array(parts)) => {
            let joined = parts
                .iter()
                .filter_map(Value::as_str)
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            if joined.is_empty() {
                Vec::new()
            } else {
                vec![joined]
            }
        }
        _ => Vec::new(),
    }
}

fn arguments_from_custom(input: Option<&Value>) -> String {
    match input {
        None | Some(Value::Null) => "{}".to_string(),
        Some(Value::String(text)) => {
            if serde_json::from_str::<Value>(text).is_ok() {
                text.clone()
            } else {
                serde_json::to_string(text).unwrap_or_else(|_| "{}".to_string())
            }
        }
        Some(other) => other.to_string(),
    }
}

fn alias_hosted_collisions(root: &mut serde_json::Map<String, Value>, aliases: &mut ToolAliases) {
    let hosted = hosted_tool_names(root.get("tools"));
    if hosted.is_empty() {
        return;
    }
    let rename = |name: &str| -> Option<String> {
        if hosted.contains(name) {
            Some(format!("clientfn_{name}"))
        } else {
            None
        }
    };
    if let Some(tools) = root.get_mut("tools").and_then(Value::as_array_mut) {
        for tool in tools {
            let Some(name) = tool.get("name").and_then(Value::as_str).map(str::to_string) else {
                continue;
            };
            let Some(aliased) = rename(&name) else {
                continue;
            };
            aliases.rekey(&name, &aliased);
            tool["name"] = json!(aliased);
        }
    }
    if let Some(input) = root.get_mut("input").and_then(Value::as_array_mut) {
        for item in input {
            let kind = item.get("type").and_then(Value::as_str).unwrap_or("");
            if !matches!(kind, "function_call" | "function_call_output") {
                continue;
            }
            let Some(name) = item.get("name").and_then(Value::as_str).map(str::to_string) else {
                continue;
            };
            if let Some(aliased) = rename(&name) {
                item["name"] = json!(aliased);
            }
        }
    }
    if let Some(choice) = root.get_mut("tool_choice") {
        rename_choice(choice, &rename);
    }
}

fn hosted_tool_names(tools: Option<&Value>) -> HashSet<String> {
    let mut names = HashSet::new();
    let Some(tools) = tools.and_then(Value::as_array) else {
        return names;
    };
    for tool in tools {
        let kind = tool.get("type").and_then(Value::as_str).unwrap_or("");
        if kind != "function" && HOSTED.contains(&kind) {
            names.insert(kind.to_string());
        }
    }
    names
}

fn normalize_tool_choice(root: &mut serde_json::Map<String, Value>, aliases: &ToolAliases) {
    let Some(choice) = root.get_mut("tool_choice") else {
        return;
    };
    let kind = choice.get("type").and_then(Value::as_str).unwrap_or("");
    if kind == "tool_search" {
        root.remove("tool_choice");
        return;
    }
    if matches!(kind, "custom" | "command" | "namespace") {
        let name = choice
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if name.is_empty() {
            root.remove("tool_choice");
        } else {
            // namespace 展平过的工具，选择器同样要换成上游侧名字。
            let name = aliases.upstream_name(&name);
            *choice = json!({ "type": "function", "name": name });
        }
    }
}

fn rename_choice(choice: &mut Value, rename: &impl Fn(&str) -> Option<String>) {
    let Some(name) = choice
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_string)
    else {
        return;
    };
    if let Some(aliased) = rename(&name) {
        choice["name"] = json!(aliased);
    }
}

fn restore_value(value: &mut Value, aliases: &ToolAliases) {
    match value {
        Value::Array(items) => {
            for item in items {
                restore_value(item, aliases);
            }
        }
        Value::Object(object) => {
            if object.get("type").and_then(Value::as_str) == Some("function_call") {
                let name = object
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if !name.is_empty() {
                    let client_name = aliases.client_name(&name);
                    if aliases.is_custom(&name) {
                        let input = custom_input_from_arguments(object.get("arguments"));
                        object.insert("type".to_string(), json!("custom_tool_call"));
                        if client_name != name {
                            object.insert("name".to_string(), json!(client_name));
                        }
                        object.insert("input".to_string(), json!(input));
                        object.remove("arguments");
                    } else if client_name != name {
                        object.insert("name".to_string(), json!(client_name));
                    }
                }
            }
            let keys: Vec<String> = object.keys().cloned().collect();
            for key in keys {
                if let Some(child) = object.get_mut(&key) {
                    restore_value(child, aliases);
                }
            }
        }
        _ => {}
    }
}

/// freeform custom 工具改扮 function 时，我们合成的 schema 是单个 `input` 字符串参数；
/// 模型照着传就解包出原始文本。没按 schema 传（比如整串 JSON 字符串）就原样返回，兼容旧行为。
fn custom_input_from_arguments(arguments: Option<&Value>) -> String {
    let Some(Value::String(text)) = arguments else {
        return String::new();
    };
    let Ok(parsed) = serde_json::from_str::<Value>(text) else {
        return text.clone();
    };
    if let Some(fields) = parsed.as_object() {
        if fields.len() == 1 {
            if let Some(Value::String(inner)) = fields.get("input") {
                return inner.clone();
            }
        }
    }
    text.clone()
}

fn rewrite_sse_line(line: &[u8], aliases: &ToolAliases, fix_arguments: bool) -> Vec<u8> {
    let mut newline = false;
    let mut body = line;
    if let Some(stripped) = body.strip_suffix(b"\n") {
        body = stripped;
        newline = true;
    }
    if let Some(stripped) = body.strip_suffix(b"\r") {
        body = stripped;
    }
    let Some(payload) = body.strip_prefix(b"data:") else {
        return line.to_vec();
    };
    let payload = trim_ascii(payload);
    if payload.is_empty() || payload == b"[DONE]" {
        return line.to_vec();
    }
    let restored = restore_grok_json(payload, aliases);
    let restored = if fix_arguments {
        integerize_response_json(&restored)
    } else {
        restored
    };
    if restored == payload {
        return line.to_vec();
    }
    let mut out = Vec::with_capacity(restored.len() + 7);
    out.extend_from_slice(b"data: ");
    out.extend_from_slice(&restored);
    if newline {
        out.push(b'\n');
    }
    out
}

fn trim_ascii(bytes: &[u8]) -> &[u8] {
    let start = bytes
        .iter()
        .position(|byte| !byte.is_ascii_whitespace())
        .unwrap_or(bytes.len());
    let end = bytes
        .iter()
        .rposition(|byte| !byte.is_ascii_whitespace())
        .map(|index| index + 1)
        .unwrap_or(start);
    &bytes[start..end]
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn custom_and_similar_tools_become_grok_tools() {
        let body = json!({
            "model": "grok-4.7-build-fast",
            "external_web_access": false,
            "tools": [
                { "type": "custom", "name": "apply_patch", "description": "edit", "format": { "type": "text" } },
                { "type": "command", "name": "exec", "description": "run" },
                { "type": "tool_search" },
                { "type": "web_search_preview", "size": "medium", "defer_loading": true, "external_web_access": false, "search_context_size": "medium" },
                { "type": "local_shell" },
                { "type": "shell", "environment": { "type": "container_auto" } },
                { "type": "file_search" },
                { "type": "collections_search" },
                { "type": "mcp" },
                { "type": "file_search", "vector_store_ids": ["vs_docs"] },
                { "type": "mcp", "server_label": "docs", "server_url": "https://example.com/mcp" },
                { "type": "namespace", "name": "mcp__fs", "tools": [
                    { "type": "function", "name": "read", "parameters": { "type": "object", "properties": { "path": { "type": "string" } } } }
                ]},
                { "type": "mystery" },
                { "type": "computer" },
                { "type": "function", "name": "web_search", "parameters": { "type": "object" } }
            ],
            "tool_choice": { "type": "custom", "name": "apply_patch" },
            "input": [
                { "type": "custom_tool_call", "call_id": "call_1", "name": "apply_patch", "input": "diff" },
                { "type": "custom_tool_call_output", "call_id": "call_1", "output": "ok" },
                { "type": "local_shell_call", "call_id": "call_sh", "action": { "type": "exec", "command": ["ls", "-l"], "timeout_ms": 1000 } },
                { "type": "local_shell_call_output", "call_id": "call_sh", "output": "listed" },
                { "type": "additional_tools", "tools": [ { "type": "custom", "name": "notes" }, { "type": "tool_search" } ] }
            ]
        });
        let (encoded, custom) = adapt_grok_request(&serde_json::to_vec(&body).unwrap());
        let value: Value = serde_json::from_slice(&encoded).unwrap();
        let tools = value["tools"].as_array().unwrap();
        assert_eq!(tools[0]["type"], "function");
        assert_eq!(tools[0]["name"], "apply_patch");
        assert!(tools[0].get("format").is_none());
        assert_eq!(tools[0]["parameters"]["type"], "object");
        assert_eq!(tools[1]["name"], "exec");
        assert_eq!(tools[2], json!({ "type": "web_search" }));
        assert_eq!(
            tools[3],
            json!({ "type": "shell", "environment": { "type": "local" } })
        );
        assert_eq!(tools[4]["type"], "file_search");
        assert_eq!(tools[4]["vector_store_ids"][0], "vs_docs");
        assert_eq!(tools[5]["type"], "mcp");
        assert_eq!(tools[5]["server_label"], "docs");
        assert_eq!(tools[6]["name"], "mcp__fs__read");
        assert_eq!(tools[7]["name"], "clientfn_web_search");
        assert!(tools.iter().all(|tool| {
            tool["type"] != "mystery"
                && tool["type"] != "namespace"
                && tool["type"] != "tool_search"
                && tool["type"] != "computer"
                && tool.get("defer_loading").is_none()
        }));
        assert_eq!(
            tools.iter().filter(|tool| tool["type"] == "shell").count(),
            1
        );
        assert_eq!(
            value["tool_choice"],
            json!({ "type": "function", "name": "apply_patch" })
        );
        assert_eq!(value["input"][0]["type"], "function_call");
        assert_eq!(value["input"][0]["arguments"], "\"diff\"");
        assert_eq!(value["input"][1]["type"], "function_call_output");
        assert_eq!(value["input"][2]["type"], "shell_call");
        assert_eq!(value["input"][2]["action"]["commands"][0], "ls -l");
        assert_eq!(value["input"][2]["action"]["timeout_ms"], 1000);
        assert_eq!(value["input"][3]["type"], "shell_call_output");
        assert_eq!(value["input"][3]["output"][0]["stdout"], "listed");
        assert_eq!(value["input"].as_array().unwrap().len(), 4);
        assert_eq!(tools[8]["type"], "function");
        assert_eq!(tools[8]["name"], "notes");
        assert!(value.get("external_web_access").is_none());
        assert!(custom.is_custom("apply_patch"));
        assert!(custom.is_custom("notes"));
        assert!(!custom.is_custom("exec"));
        assert_eq!(
            tools[0]["parameters"]["properties"]["input"]["type"],
            "string"
        );
    }

    #[test]
    fn namespaced_custom_tool_round_trips() {
        // Paseo 注入的形状：namespace functions 里一个 freeform custom 工具 exec。
        let body = json!({
            "model": "grok-4.7-build-fast",
            "input": [
                { "type": "additional_tools", "tools": [
                    { "type": "namespace", "name": "functions", "tools": [
                        { "type": "custom", "name": "exec", "description": "Run JavaScript", "format": { "type": "text" } }
                    ]}
                ]},
                { "type": "message", "role": "user", "content": "go" }
            ]
        });
        let (encoded, aliases) = adapt_grok_request(&serde_json::to_vec(&body).unwrap());
        let value: Value = serde_json::from_slice(&encoded).unwrap();
        let tools = value["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0]["type"], "function");
        assert_eq!(tools[0]["name"], "functions__exec");
        assert_eq!(
            tools[0]["parameters"]["properties"]["input"]["type"],
            "string"
        );
        assert!(value["input"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["type"] != "additional_tools"));

        // 响应方向：function_call functions__exec -> custom_tool_call 裸名 exec，input 解包出原始文本。
        let raw = br#"{"output":[{"type":"function_call","name":"functions__exec","call_id":"c1","arguments":"{\"input\":\"await tools.exec_command({cmd:'pwd'})\"}"}]}"#;
        let restored: Value = serde_json::from_slice(&restore_grok_json(raw, &aliases)).unwrap();
        assert_eq!(restored["output"][0]["type"], "custom_tool_call");
        assert_eq!(restored["output"][0]["name"], "exec");
        assert_eq!(
            restored["output"][0]["input"],
            "await tools.exec_command({cmd:'pwd'})"
        );
        assert!(restored["output"][0].get("arguments").is_none());

        // 回放方向：codex 回放 custom_tool_call 裸名 exec -> function_call functions__exec。
        let replay = json!({
            "model": "grok-4.7-build-fast",
            "input": [
                { "type": "additional_tools", "tools": [
                    { "type": "namespace", "name": "functions", "tools": [
                        { "type": "custom", "name": "exec", "format": { "type": "text" } }
                    ]}
                ]},
                { "type": "custom_tool_call", "call_id": "c1", "name": "exec", "input": "await tools.x()" }
            ]
        });
        let (encoded2, _) = adapt_grok_request(&serde_json::to_vec(&replay).unwrap());
        let value2: Value = serde_json::from_slice(&encoded2).unwrap();
        assert_eq!(value2["input"][0]["type"], "function_call");
        assert_eq!(value2["input"][0]["name"], "functions__exec");
        assert_eq!(value2["input"][0]["arguments"], "\"await tools.x()\"");
    }

    #[test]
    fn restore_call_namespaces_fixes_replayed_function_calls() {
        // mcode 系形状：additional_tools 里声明多个 namespace，回放 function_call 按裸名发。
        let body = json!({
            "model": "gpt-6-astra",
            "input": [
                { "type": "additional_tools", "id": "at_1", "role": "developer", "tools": [
                    { "type": "namespace", "name": "functions", "tools": [
                        { "type": "custom", "name": "exec", "format": { "type": "text" } }
                    ]},
                    { "type": "namespace", "name": "clock", "tools": [
                        { "type": "function", "name": "sleep", "parameters": { "type": "object" } }
                    ]},
                    { "type": "namespace", "name": "collaboration", "tools": [
                        { "type": "function", "name": "spawn_agent", "parameters": { "type": "object" } }
                    ]}
                ]},
                { "type": "custom_tool_call", "call_id": "c1", "name": "exec", "input": "await tools.x()" },
                { "type": "function_call", "call_id": "c2", "name": "sleep", "arguments": "{\"duration_ms\":1000}" },
                { "type": "function_call_output", "call_id": "c2", "output": "slept" }
            ]
        });
        let encoded = restore_call_namespaces(&serde_json::to_vec(&body).unwrap());
        let value: Value = serde_json::from_slice(&encoded).unwrap();
        let input = value["input"].as_array().unwrap();
        // function_call 补上 namespace；custom_tool_call 上游不校验，保持裸名不动。
        assert_eq!(input[1]["type"], "custom_tool_call");
        assert_eq!(input[1]["name"], "exec");
        assert!(input[1].get("namespace").is_none());
        assert_eq!(input[2]["name"], "sleep");
        assert_eq!(input[2]["namespace"], "clock");

        // 已带 namespace 的条目原样保留；未知裸名不硬塞；点号名拆成裸名 + namespace。
        let mixed = json!({
            "model": "gpt-6-astra",
            "input": [
                { "type": "function_call", "call_id": "c2", "name": "sleep", "namespace": "clock", "arguments": "{}" },
                { "type": "function_call", "call_id": "c3", "name": "unknown_tool", "arguments": "{}" },
                { "type": "function_call", "call_id": "c4", "name": "collaboration.spawn_agent", "arguments": "{}" }
            ],
            "tools": [
                { "type": "namespace", "name": "collaboration", "tools": [
                    { "type": "function", "name": "spawn_agent", "parameters": { "type": "object" } }
                ]}
            ]
        });
        let encoded = restore_call_namespaces(&serde_json::to_vec(&mixed).unwrap());
        let value: Value = serde_json::from_slice(&encoded).unwrap();
        let input = value["input"].as_array().unwrap();
        assert_eq!(input[0]["namespace"], "clock");
        assert_eq!(input[1]["name"], "unknown_tool");
        assert!(input[1].get("namespace").is_none());
        assert_eq!(input[2]["name"], "spawn_agent");
        assert_eq!(input[2]["namespace"], "collaboration");

        // 根级 tools 的扁平声明形（name + namespace 字段）同样能查到。
        let flat = json!({
            "model": "gpt-6-astra",
            "input": [
                { "type": "function_call", "call_id": "c2", "name": "sleep", "arguments": "{}" }
            ],
            "tools": [
                { "type": "function", "name": "sleep", "namespace": "clock", "parameters": { "type": "object" } }
            ]
        });
        let encoded = restore_call_namespaces(&serde_json::to_vec(&flat).unwrap());
        let value: Value = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(value["input"][0]["namespace"], "clock");

        // 非 JSON 输入原样返回。
        assert_eq!(restore_call_namespaces(b"not json"), b"not json");
    }

    #[test]
    fn flatten_client_tools_prepares_chat_translation() {
        let body = json!({
            "model": "glm-5",
            "tool_choice": { "type": "custom", "name": "exec" },
            "input": [
                { "type": "additional_tools", "tools": [
                    { "type": "namespace", "name": "functions", "tools": [
                        { "type": "custom", "name": "exec", "description": "Run JavaScript", "format": { "type": "text" } }
                    ]}
                ]},
                { "type": "custom_tool_call", "call_id": "c1", "name": "exec", "input": "await tools.x()" },
                { "type": "custom_tool_call_output", "call_id": "c1", "output": "done" },
                { "type": "message", "role": "user", "content": "go" }
            ]
        });
        let (encoded, aliases) = flatten_client_tools(&serde_json::to_vec(&body).unwrap());
        let flat: Value = serde_json::from_slice(&encoded).unwrap();
        let tools = flat["tools"].as_array().unwrap();
        assert_eq!(tools[0]["type"], "function");
        assert_eq!(tools[0]["name"], "functions__exec");
        assert_eq!(
            flat["tool_choice"],
            json!({ "type": "function", "name": "functions__exec" })
        );
        assert_eq!(flat["input"][0]["type"], "function_call");
        assert_eq!(flat["input"][0]["name"], "functions__exec");
        assert_eq!(flat["input"][1]["type"], "function_call_output");

        // 翻译成 chat：工具/工具选择/回放全部落地。
        let chat = crate::gateway::responses::to_chat(&flat).unwrap();
        assert_eq!(chat["tools"][0]["type"], "function");
        assert_eq!(chat["tools"][0]["function"]["name"], "functions__exec");
        assert_eq!(
            chat["tool_choice"],
            json!({ "type": "function", "function": { "name": "functions__exec" } })
        );
        let messages = chat["messages"].as_array().unwrap();
        assert_eq!(
            messages[0]["tool_calls"][0]["function"]["name"],
            "functions__exec"
        );
        assert_eq!(messages[1]["role"], "tool");

        // chat 响应带 tool_calls 时还原回 custom_tool_call + 裸名 + 原始输入。
        let chat_resp = json!({
            "id": "chatcmpl-1",
            "model": "glm-5",
            "choices": [{
                "index": 0,
                "finish_reason": "tool_calls",
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "c2",
                        "type": "function",
                        "function": { "name": "functions__exec", "arguments": "{\"input\":\"await tools.y()\"}" }
                    }]
                }
            }]
        });
        let responses = crate::gateway::responses::chat_to_response(&chat_resp, "glm-5");
        let mut restore = GrokRestore::new(aliases, true);
        let mut out = Vec::new();
        out.extend(restore.push(&serde_json::to_vec(&responses).unwrap()));
        out.extend(restore.finish());
        let restored: Value = serde_json::from_slice(&out).unwrap();
        let call = &restored["output"][0];
        assert_eq!(call["type"], "custom_tool_call");
        assert_eq!(call["name"], "exec");
        assert_eq!(call["input"], "await tools.y()");
    }

    #[test]
    fn namespaced_colliding_bare_names_fall_back_to_dotted() {
        // 两个 namespace 里各有一个 exec：第一个用裸名，第二个退回点号，上游侧仍然互不冲突。
        let body = json!({
            "model": "grok-4.7-build-fast",
            "input": [
                { "type": "additional_tools", "tools": [
                    { "type": "namespace", "name": "functions", "tools": [
                        { "type": "custom", "name": "exec", "format": { "type": "text" } }
                    ]},
                    { "type": "namespace", "name": "utils", "tools": [
                        { "type": "custom", "name": "exec", "format": { "type": "text" } }
                    ]}
                ]},
                { "type": "message", "role": "user", "content": "go" }
            ]
        });
        let (encoded, aliases) = adapt_grok_request(&serde_json::to_vec(&body).unwrap());
        let value: Value = serde_json::from_slice(&encoded).unwrap();
        let tools = value["tools"].as_array().unwrap();
        assert_eq!(tools[0]["name"], "functions__exec");
        assert_eq!(tools[1]["name"], "utils__exec");
        assert_eq!(aliases.client_name("functions__exec"), "exec");
        assert_eq!(aliases.client_name("utils__exec"), "utils.exec");
    }

    #[test]
    fn tool_choice_without_tools_is_stripped() {
        let body = json!({
            "model": "grok-4.7-build-fast",
            "tool_choice": "auto",
            "input": [{ "type": "message", "role": "user", "content": "hi" }]
        });
        let (encoded, _) = adapt_grok_request(&serde_json::to_vec(&body).unwrap());
        let value: Value = serde_json::from_slice(&encoded).unwrap();
        assert!(value.get("tool_choice").is_none());
        assert!(value.get("tools").is_none());

        // 声明了工具但全被丢弃（tool_search）时同样剥掉。
        let body = json!({
            "model": "grok-4.7-build-fast",
            "tool_choice": { "type": "tool_search" },
            "input": [
                { "type": "additional_tools", "tools": [{ "type": "tool_search" }] },
                { "type": "message", "role": "user", "content": "hi" }
            ]
        });
        let (encoded, _) = adapt_grok_request(&serde_json::to_vec(&body).unwrap());
        let value: Value = serde_json::from_slice(&encoded).unwrap();
        assert!(value.get("tool_choice").is_none());
        assert!(value.get("tools").is_none());
        assert_eq!(value["input"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn replayed_reasoning_drops_null_content_and_foreign_encrypted_content() {
        let body = json!({
            "model": "grok-4.7-build-fast",
            "input": [
                {
                    "type": "reasoning",
                    "id": "rs_1",
                    "summary": [{ "type": "summary_text", "text": "thought" }],
                    "content": null,
                    "encrypted_content": "blob-drop"
                },
                {
                    "type": "reasoning",
                    "id": "rs_2",
                    "content": [{ "type": "reasoning_text", "text": "keep" }],
                    "encrypted_content": "QW5vdGhlci1wcm92aWRlci1ibG9i"
                },
                { "type": "message", "role": "user", "content": "下一句" }
            ]
        });
        let (encoded, _) = adapt_grok_request(&serde_json::to_vec(&body).unwrap());
        let value: Value = serde_json::from_slice(&encoded).unwrap();
        let replayed = &value["input"][0];
        assert!(replayed.get("content").is_none());
        assert!(replayed.get("encrypted_content").is_none());
        assert_eq!(replayed["summary"][0]["text"], "thought");
        assert_eq!(value["input"][1]["content"][0]["text"], "keep");
        assert!(value["input"][1].get("encrypted_content").is_none());
        assert_eq!(value["input"][2]["content"], "下一句");

        // 压平线（chat 翻译）同样剥密文。
        let (flat, _) = flatten_client_tools(&serde_json::to_vec(&body).unwrap());
        let flat: Value = serde_json::from_slice(&flat).unwrap();
        assert!(flat["input"][0].get("encrypted_content").is_none());
        assert!(flat["input"][1].get("encrypted_content").is_none());
        assert_eq!(flat["input"][1]["content"][0]["text"], "keep");
    }

    #[test]
    fn inline_image_budget_trims_oldest_first() {
        let mut root = serde_json::Map::new();
        root.insert(
            "input".to_string(),
            json!([
                {
                    "type": "message",
                    "role": "user",
                    "content": [
                        { "type": "input_text", "text": "看看这两张" },
                        { "type": "input_image", "image_url": format!("data:image/png;base64,{}", "a".repeat(60)) },
                    ]
                },
                {
                    "type": "message",
                    "role": "user",
                    "content": [
                        { "type": "input_image", "image_url": { "url": format!("data:image/png;base64,{}", "b".repeat(20)) } },
                        { "type": "input_text", "text": "这张最新" },
                    ]
                },
            ]),
        );
        cap_inline_images_with(&mut root, 50);
        let input = root.get("input").unwrap().as_array().unwrap();
        // 倒序消耗：最近的 20 字符图先入账（剩 30），旧图 60 > 30 被换成占位文本。
        assert_eq!(input[0]["content"][0]["text"], "看看这两张");
        assert_eq!(input[0]["content"][1]["type"], "input_text");
        assert!(input[0]["content"][1]["text"]
            .as_str()
            .unwrap()
            .contains("image omitted"));
        assert_eq!(
            input[1]["content"][0]["image_url"]["url"]
                .as_str()
                .unwrap()
                .len(),
            20 + "data:image/png;base64,".len()
        );
        assert_eq!(input[1]["content"][1]["text"], "这张最新");
    }

    #[test]
    fn adapt_grok_request_caps_inline_images() {
        let body = json!({
            "model": "grok-4.7-build-fast",
            "input": [
                {
                    "type": "message",
                    "role": "user",
                    "content": [
                        { "type": "input_image", "image_url": format!("data:image/png;base64,{}", "A".repeat(MAX_INLINE_IMAGE_CHARS + 1)) },
                    ]
                },
                {
                    "type": "message",
                    "role": "user",
                    "content": [
                        { "type": "input_image", "image_url": "data:image/png;base64,iVBOR" },
                        { "type": "input_text", "text": "画完了吗" },
                    ]
                },
            ]
        });
        let (encoded, _) = adapt_grok_request(&serde_json::to_vec(&body).unwrap());
        let value: Value = serde_json::from_slice(&encoded).unwrap();
        let input = value["input"].as_array().unwrap();
        // 超预算的旧图被换成占位文本，最近的小图原样保留。
        assert_eq!(input[0]["content"][0]["type"], "input_text");
        assert!(input[0]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("image omitted"));
        assert_eq!(
            input[1]["content"][0]["image_url"],
            "data:image/png;base64,iVBOR"
        );
        assert_eq!(input[1]["content"][1]["text"], "画完了吗");
    }

    #[test]
    fn whole_float_tool_arguments_become_integers() {
        let raw = br#"{"output":[{"type":"function_call","name":"exec_command","arguments":"{\"cmd\":\"echo 4000.0\",\"max_output_tokens\":4000.0,\"ratio\":1.5}"},{"type":"message","content":"4000.0"}]}"#;
        let fixed: Value = serde_json::from_slice(&integerize_response_json(raw)).unwrap();
        assert_eq!(
            fixed["output"][0]["arguments"],
            "{\"cmd\":\"echo 4000.0\",\"max_output_tokens\":4000,\"ratio\":1.5}"
        );
        assert_eq!(fixed["output"][1]["content"], "4000.0");
        let mut restore = GrokRestore::new(ToolAliases::default(), false).fix_arguments();
        let chunk = restore.push(
            b"data: {\"type\":\"response.function_call_arguments.delta\",\"delta\":\",\\\"max_output_tokens\\\":4000.0}\"}\n",
        );
        let text = String::from_utf8(chunk).unwrap();
        assert!(text.contains("4000}"));
        assert!(!text.contains("4000.0"));
    }

    #[test]
    fn function_calls_for_custom_tools_are_restored() {
        let mut custom = ToolAliases::default();
        custom.mark_custom("apply_patch");
        let raw = br#"{"output":[{"type":"function_call","name":"apply_patch","call_id":"c1","arguments":"{\"path\":\"a\"}"},{"type":"function_call","name":"exec","arguments":"{}"}]}"#;
        let restored: Value = serde_json::from_slice(&restore_grok_json(raw, &custom)).unwrap();
        assert_eq!(restored["output"][0]["type"], "custom_tool_call");
        assert_eq!(restored["output"][0]["input"], "{\"path\":\"a\"}");
        assert!(restored["output"][0].get("arguments").is_none());
        assert_eq!(restored["output"][1]["type"], "function_call");
        let mut sse = GrokRestore::new(custom, false);
        let chunk = sse.push(b"data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"function_call\",\"name\":\"apply_patch\",\"arguments\":\"x\"}}\n\n");
        let text = String::from_utf8(chunk).unwrap();
        assert!(text.contains("\"type\":\"custom_tool_call\""));
        assert!(text.contains("\"input\":\"x\""));
        assert!(!text.contains("\"arguments\""));
    }
}
