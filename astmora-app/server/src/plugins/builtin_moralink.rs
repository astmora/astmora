use std::{collections::BTreeMap, sync::Arc};

use async_trait::async_trait;
use serde_json::{json, Value};

use crate::{
    config::{ConfigStore, UpsertConfigItem},
    domain::{AgentConfig, SessionKind},
    moralink::{
        is_cli_missing_error, MoraLinkBridge, MoraLinkStatus, CREDENTIAL_ID_MORALINK,
        MORALINK_CLI_MISSING_MSG,
    },
    runtime::RuntimeHook,
};

use super::protocol::{
    PluginBadge, PluginBadgeTone, PluginCapability, PluginConfigField, PluginExternalLink,
    PluginFieldType, PluginManifest, PluginRecord, PluginStatusSnapshot, PluginTone,
    UpdatePluginConfigRequest, PLUGIN_PROTOCOL_SCHEMA_VERSION,
};

pub const PLUGIN_ID_MORALINK_DEVICE: &str = "moralink-device";
pub const PLUGIN_ID_MORALINK_OPS: &str = "moralink-ops";
pub const BUILTIN_MORALINK_PROMPT_HOOK_ID: &str = "astmora_app.builtin_moralink_prompt";

pub const CONFIG_KEY_MORALINK_DEVICE_ENABLED: &str = "ASTMORA_PLUGIN_MORALINK_DEVICE_ENABLED";
pub const CONFIG_KEY_MORALINK_OPS_ENABLED: &str = "ASTMORA_PLUGIN_MORALINK_OPS_ENABLED";

const MORALINK_DEVICE_SKILL_MD: &str = r#"## 0. CLI 可用性检查（强制）

调用任何跨端设备命令前，如不确定本机 CLI 是否可用，先检查：
```bash
command -v moralink >/dev/null 2>&1 || { echo "未检测到 moralink CLI，当前跨端设备操控功能不支持，请先安装 MoraLink"; exit 1; }
```
若 `moralink` 命令不存在或返回缺失提示，**必须立即停止并告知用户**「未检测到 moralink CLI，当前跨端设备操控功能不支持，请先安装 MoraLink」，不得编造不存在的子命令或替代脚本。

# MoraLink Device Control (`moralink-device`)

Every device with `moralink` or `astmora-node` acts as a zero-trust **P2P control center** (`PeerLink` Noise IK encrypted, LAN/NAT-punched direct P2P with Relay failover). All subcommands work identically via `moralink <cmd>` or `astmora-node <cmd>`.

## 1. Quick Readiness & Device Discovery

Always discover online personal devices first:

```bash
moralink list assets --type phone --pretty
moralink list assets --type desktop --pretty
moralink list assets --online --pretty
```

If credentials are missing on a new machine, configure once (stored globally in `~/.local/share/astmora-link/node/profile.json` and `~/.moralink/profile.json`, or pass `ASTMORA_SERVER` / `ASTMORA_KEY`):

```bash
moralink auth --server http://<server>:16880 --key <personal_access_key>
```

## 2. Linux & Windows Desktop GUI Control (`desktop`)

Always pass `--ai` when acting as an AI Agent so target nodes enforce local sovereignty guardrails (`--allow-ai`, human takeover priority):

```bash
# Inspect displays & human-takeover lock
moralink desktop <device> status --ai --pretty

# Capture screenshot (prefer `--save /tmp/screen.jpg` to keep stdout low-token)
moralink desktop <device> screen --save /tmp/screen.jpg --ai --pretty

# Windows UI Automation semantic tree & actions (prefer over raw coordinates!)
moralink desktop <win_device> ui snapshot --ai --pretty
moralink desktop <win_device> ui click "搜索" --ai

# Keyboard / Unicode text / mouse input
moralink desktop <device> input text "hello" --submit --ai
moralink desktop <device> input hotkey "ctrl+s" --ai
moralink desktop <device> input click 640 400 --ai

# Clipboard read / write
moralink desktop <device> clipboard get --ai
moralink desktop <device> clipboard set "copied from agent" --ai

# Raw node command or declarative Action fallback (IoT / custom node plugins)
moralink exec <device> --type node --ai -- uname -a
moralink invoke <device> node.status --ai --pretty
```

## 3. Android Phone Automation (`phone`)

Use `moralink phone <phone> ...` (also accepts `-d <phone>`; always pass `--ai`). On phones with `agentVirtualOnly: true`, always open an isolated virtual display first and pass `--display <id>` to actions:

```bash
# Check ShellHost / Accessibility / VirtualDisplay / PiP status
moralink phone <phone> status --ai --pretty

# Inspect UI (prefer `screen --omit-image` for low-token OCR + targets, or `--save /tmp/screen.jpg`)
moralink phone <phone> screen --display <id> --omit-image --ai --pretty
moralink phone <phone> screen --display <id> --save /tmp/screen.jpg --ai --pretty
moralink phone <phone> snapshot --display <id> --ai --pretty

# Execute UI actions (click by shortId or visible text, tap x y, type Unicode, scroll, key) or batches
moralink phone <phone> action click n12 --display <id> --ai
moralink phone <phone> action click "搜索" --display <id> --ai
moralink phone <phone> action tap 540 960 --display <id> --ai
moralink phone <phone> action type "蓝牙" --submit --display <id> --ai
moralink phone <phone> action scroll down --display <id> --ai
moralink phone <phone> action key back --display <id> --ai
moralink phone <phone> steps --display <id> --ai --json '[{"operation":"click","text":"搜索"},{"operation":"type","text":"咖啡","submit":true}]'

# Background isolated virtual display (auto-shows floating PiP & mutes app audio by default)
moralink phone <phone> virtual open <package_name> --ai --pretty
moralink phone <phone> virtual mute off --display <id> --ai
moralink phone <phone> virtual list --ai --pretty
moralink phone <phone> virtual close --display <id> --ai

# System utilities
moralink phone <phone> apps --ai
moralink phone <phone> app open <package_name_or_label> --ai
moralink phone <phone> url "https://example.com" --ai
moralink phone <phone> notify --title "Task Done" --body "Completed" --ai
```

## 4. Zero-Trust P2P Port Forwarding (No TUN Required)

Reach internal SSH / MySQL / Redis / RDP / HTTP ports on any remote device or Connector over encrypted `PeerLink`:

```bash
# Ephemeral local port forward (prints bound 127.0.0.1:<port>)
moralink connect <asset_or_node> --port 3306 --listen 127.0.0.1:13306

# Managed persistent forwards on the running local `astmora-node`
moralink forward list --pretty
moralink forward add tcp:13306:<asset>:3306 --persist
moralink forward rm <forward_id>
```

## 5. High-Speed Multi-Step Sessions (`repl`)

For multi-step automation loops, run `moralink repl` (NDJSON on stdin/stdout) to reuse a single authenticated P2P `ControllerSession` across actions without reconnect overhead.

## 6. Safety & Human Takeover Rules

1. **Always pass `--ai`** on automated `desktop`, `phone`, `invoke`, and `exec` calls.
2. **Never bypass CAPTCHA, login 2FA, biometric prompts, or payment confirmations.** On Android, run `moralink phone <phone> stream-url` and ask the user to take over; on Desktop, stop and notify the user.
3. **Respect human takeover**: if `desktop status` or `input` reports a human is actively streaming/controlling the desktop, pause until released.
4. **Install/Update Skills on any device**: run `moralink skill install` (installs both `moralink-device` and `moralink-ops`)."#;

const MORALINK_OPS_SKILL_MD: &str = r#"## 0. CLI 可用性检查（强制）

调用任何运维或数据库命令前，如不确定本机 CLI 是否可用，先检查：
```bash
command -v moralink >/dev/null 2>&1 || { echo "未检测到 moralink CLI，当前运维功能不支持，请先安装 MoraLink"; exit 1; }
```
若 `moralink` 命令不存在或返回缺失提示，**必须立即停止并告知用户**「未检测到 moralink CLI，当前运维功能不支持，请先安装 MoraLink」，不得绕过策略或编造替代工具。

# MoraLink Infrastructure Ops (`moralink-ops`)

`moralink` provides unified, policy-guarded, audited infrastructure operations directly over the MoraLink control plane and `PeerLink` encrypted tunnels — sharing the same asset catalog, reusable credential vault (including TOTP/MFA), jump hosts, SFTP session reuse, S3 object storage, and audit logs.

## 1. Discovery & Context Efficiency

Always inspect minimal data first and check driver/asset contracts when needed:

```bash
moralink list assets [--type ssh|mysql|postgres|sqlite|redis|docker|s3|server|...] [--tag <tag>] [--online] --pretty
moralink get asset <asset_id_or_name> --pretty         # metadata + non-secret ops config only
moralink list credentials --pretty                     # metadata only — zero secrets exposed
moralink list audit [--asset <asset>] [--limit 20] --pretty
moralink help <ssh|mysql|postgres|sqlite|redis|docker|s3|drivers|node|cp|batch|policy|asset_name> --pretty
```

## 2. Type-Asserted Unified Execution (`exec`)

Always pass **`--ai`** and **`--type <kind>`** when you know the asset type so mismatches fail before policy checks or dialing:

```bash
# SSH / Server host
moralink exec web-01 --type ssh --ai -- "uptime && df -h"
moralink exec web-01 --type ssh --ai -- "tail -n 100 /var/log/nginx/error.log"

# MySQL / MariaDB
moralink exec prod-mysql --type mysql --db app_db --ai -- "SELECT COUNT(*) FROM orders"
moralink exec prod-mysql --type mysql --ai -- "SHOW DATABASES"

# PostgreSQL
moralink exec prod-pg --type postgres --ai -- "SELECT datname FROM pg_database WHERE datistemplate = false"
moralink exec prod-pg --type postgres --db app_db --ai -- "SELECT COUNT(*) FROM users"

# SQLite (local file OR SSH Remote SQLite — auto-pulls via SFTP & syncs back on authorized writes)
moralink exec edge-db --type sqlite --ai -- "SELECT name FROM sqlite_master WHERE type='table'"
moralink exec edge-db --type sqlite --ai -- "SELECT * FROM settings LIMIT 20"

# Redis (pooled MultiplexedConnection reuse)
moralink exec cache-01 --type redis --ai -- "INFO server"
moralink exec cache-01 --type redis --db 0 --ai -- "SCAN 0 MATCH session:* COUNT 50"
moralink exec cache-01 --type redis --ai -- "GET app:feature_flags"

# Docker Engine (Unix socket / TCP / PeerLink / SSH-delegated)
moralink exec prod-docker --type docker --ai -- "ps -a"
moralink exec prod-docker --type docker --ai -- "logs --tail 100 api"
moralink exec prod-docker --type docker --ai -- "images"

# S3-Compatible Object Storage (AWS S3 / MinIO / Cloudflare R2 / OSS / COS / TOS)
moralink exec s3-backup --type s3 --ai -- "buckets"
moralink exec s3-backup --type s3 --ai -- "ls my-bucket/backups/"
moralink exec s3-backup --type s3 --ai -- "cat my-bucket/backups/manifest.json"
moralink exec s3-backup --type s3 --ai -- "presign my-bucket/backups/db.tar.gz 900"

# Custom / Generic HTTP API (host-side `authtmpl` secret injection + multi-hop `proxy_chain`)
moralink list drivers --pretty                                   # includes user-defined custom HTTP types
moralink help <custom_slug> --pretty                             # shows custom type docs, fields, and examples
moralink exec grafana-ops --type grafana-api --ai -- "GET /api/health"
moralink exec internal-api --type http --ai -- "GET /v1/status"

# Online Link Node (direct PeerLink sys.exec)
moralink exec dev-pc --type node --ai -- uname -a
```

> Interactive shell login (`moralink ssh <asset>`) requires a human TTY; AI Agents must always use `moralink exec <asset> --type ssh --ai -- "<cmd>"`.

## 3. Parallel Multi-Asset Diagnostics (`batch`)

Prefer `moralink batch` over sequential `exec` calls when checking multiple assets — runs policy checks and executes concurrently, returning structured JSON:

```bash
# Positional syntax: <type>:<asset>:<command>
moralink batch --ai --pretty \
  'ssh:web-01:uptime && free -h' \
  'postgres:prod-pg:SELECT 1' \
  'redis:cache-01:DBSIZE' \
  'docker:prod-docker:ps'

# JSON stdin syntax (ideal for scripts & AI agents)
echo '{"items":[
  {"asset":"web-01","type":"ssh","command":"df -h"},
  {"asset":"prod-mysql","type":"mysql","database":"app_db","command":"SHOW TABLES"},
  {"asset":"cache-01","type":"redis","database":"0","command":"INFO memory"}
]}' | moralink batch --ai --pretty
```

## 4. File Transfer (`cp`)

Copy files between local disk, SSH hosts (cached SFTP), and S3-compatible object storage (`<s3-asset>:/<bucket>/<key>` or `/<key>` if a default bucket is configured), including direct SSH ↔ S3 and S3 ↔ S3 relays:

```bash
moralink cp web-01:/var/log/nginx/error.log ./error.log --ai
moralink cp ./app.conf web-01:/etc/myapp/app.conf --ai
moralink cp staging:/tmp/dump.sql prod:/tmp/dump.sql --ai
moralink cp s3-backup:/my-bucket/path/file.gz ./file.gz --ai
moralink cp ./dump.sql.gz s3-backup:/my-bucket/db/dump.sql.gz --ai
moralink cp web-01:/tmp/dump.sql.gz s3-backup:/bucket/dump.sql.gz --ai
```

File transfer uses an isolated policy surface (`cp:read:<glob>` and `cp:write:<glob>`): shell allow rules (even `*`) never authorize file copies, and `cp:` rules never authorize shell commands.

## 5. Policy Inspection, Cross-Device Live Approvals & Exit Code Contract (Critical for AI Agents)

Read-only inspection commands are allowed by default unless explicitly denied:
- **SSH**: `uptime`, `df`, `ps`, `cat`, `tail`, `grep`, `systemctl status`, `docker ps`, etc.
- **SQL (MySQL/PostgreSQL/SQLite)**: `SELECT`, `SHOW`, `DESCRIBE`, `EXPLAIN`, read-only `PRAGMA`.
- **Redis**: `PING`, `GET`, `MGET`, `HGETALL`, `SCAN`, `TYPE`, `TTL`, `DBSIZE`, `INFO`, `CONFIG GET`.
- **Docker**: `ps`, `images`, `logs`, `stats`, `inspect`, `info`, `version`, `top`.
- **S3 Object Storage**: `buckets`, `ls`, `stat`, `head`, `cat` (hard guard unconditionally blocks `rm *` and whole-bucket wildcard deletes; `put`/`rm`/`presign` require an Allow rule or live approval).
- **Custom / Generic HTTP**: `GET`, `HEAD`, `OPTIONS` with relative `/` paths only (`POST`/`PUT`/`PATCH`/`DELETE` require an explicit Allow rule; secrets are injected strictly on the host and redacted from responses and audit logs).

Catastrophic commands are unconditionally blocked by hard guards (`rm -rf /`, `mkfs`, `DROP DATABASE`, `TRUNCATE`, `DELETE`/`UPDATE` without `WHERE`, `FLUSHALL`/`FLUSHDB`/`SHUTDOWN`/`EVAL`/`KEYS *` for AI, `docker system prune`, `s3 rm *`, obfuscated `base64 -d | sh`).

### Cross-Device Live Approval Cards, 24h Session Grants & UI-Only Approval Modes

- **Live Approval Cards & 24h Session Grants**: When a mutating command under `--ai` needs approval and a human has the MoraLink Web or Desktop Console open, the server automatically pushes a real-time cross-device approval card and waits (up to 60s) for the human to choose **Allow Once**, **Allow 24h** (caches a 24h Session Grant so matching commands run automatically without re-prompting), or **Deny** (returns exit code `4` + `USER DENIED`).
- **UI-Only `approvalMode` Security Boundary**: Asset-level `approvalMode` (`default` / `assisted` / `autopilot`) and `modelReviewer` settings can **only** be configured by a human inside the Web/Desktop Console UI — they are **never** toggleable via CLI or AI (`moralink` always sends `X-MoraLink-Client: cli` and `X-MoraLink-AI: 1` when `--ai` is set, and the server rejects any non-UI mutation or self-approval attempt).

Under `--ai`, mutating/write operations require an existing `allow` rule (inspectable read-only via `moralink policy show <asset>`), a 24h Session Grant, or live approval. **There is NO `--yes` or auto-approve bypass.** When no Console approver is online and no human TTY is attached (set `MORALINK_NON_INTERACTIVE=1` if running inside a PTY-allocated agent shell), `moralink` exits with **exit code `3`** and prints a fixed ASCII marker on line 1 of `stderr`:

1. **`NEEDS AUTHORIZATION` (exit code 3)**
   - The command needs an `allow` rule and no human TTY or online Console approver approved it.
   - **Action**: STOP immediately. Relay the exact `moralink policy allow ...` command printed on stderr to the user verbatim. Do **NOT** try to run `moralink policy allow` yourself (it requires a human TTY and will fail with `NEEDS TTY`). Only retry after the user confirms authorization.
2. **`NEEDS TTY` (exit code 3)**
   - Either you attempted a rule-writing command (`policy allow/deny/rm`), interactive `ssh`, or the command has unparseable syntax (e.g. unclosed quote).
   - **Action**: STOP immediately. Fix syntax errors if applicable, or ask the user to run rule changes in their own terminal.
3. **`POLICY_BLOCKED` / `USER DENIED` (exit code 1 or 4)**
   - Blocked by a hard safety guard, explicit `deny` rule, or explicit human rejection (`USER DENIED`, exit code `4`).
   - **Action**: STOP and report the reason to the user. Never attempt to circumvent a `deny` rule or obfuscate commands (e.g. via base64/eval)."#;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuiltinMoraLinkKind {
    Device,
    Ops,
}

impl BuiltinMoraLinkKind {
    pub const ALL: [Self; 2] = [Self::Device, Self::Ops];

    pub fn from_id(id: &str) -> Option<Self> {
        match id.trim() {
            PLUGIN_ID_MORALINK_DEVICE => Some(Self::Device),
            PLUGIN_ID_MORALINK_OPS => Some(Self::Ops),
            _ => None,
        }
    }

    fn sibling(self) -> Self {
        match self {
            Self::Device => Self::Ops,
            Self::Ops => Self::Device,
        }
    }
}

struct BuiltinSpec {
    id: &'static str,
    name: &'static str,
    category: &'static str,
    icon: &'static str,
    description: &'static str,
    capabilities: &'static [PluginCapability],
    tools: &'static [&'static str],
    config_key_enabled: &'static str,
    config_description: &'static str,
    skill_md: &'static str,
    missing_summary: &'static str,
    ready_subtitle: &'static str,
}

fn spec_for(kind: BuiltinMoraLinkKind) -> BuiltinSpec {
    match kind {
        BuiltinMoraLinkKind::Device => BuiltinSpec {
            id: PLUGIN_ID_MORALINK_DEVICE,
            name: "MoraLink 跨端互联与设备操控",
            category: "life",
            icon: "smartphone",
            description: "基于零信任 P2P（PeerLink Noise IK）操控个人跨端设备：Android 虚拟屏/画中画/OCR/UI 操作、Linux & Windows 桌面截屏/UIA/键鼠/剪贴板与安全端口转发。",
            capabilities: &[PluginCapability::Prompt, PluginCapability::Tools],
            tools: &["read", "bash"],
            config_key_enabled: CONFIG_KEY_MORALINK_DEVICE_ENABLED,
            config_description: "是否启用内置插件「MoraLink 跨端互联与设备操控」",
            skill_md: MORALINK_DEVICE_SKILL_MD,
            missing_summary: "未检测到 moralink CLI，当前跨端设备操控功能不支持（请先安装 MoraLink）",
            ready_subtitle: "P2P 跨端设备与桌面/手机控制 · moralink-device",
        },
        BuiltinMoraLinkKind::Ops => BuiltinSpec {
            id: PLUGIN_ID_MORALINK_OPS,
            name: "MoraLink 运维与数据库助手",
            category: "operations",
            icon: "server",
            description: "通过统一 moralink CLI 执行 SSH 排障、SFTP/S3 文件传输（cp）、MySQL/PostgreSQL/SQLite 查询、Redis 诊断、Docker 容器管理、多资产并行体检（batch）与作用域策略/审计管理。",
            capabilities: &[
                PluginCapability::Prompt,
                PluginCapability::Tools,
                PluginCapability::Guard,
            ],
            tools: &["read", "bash"],
            config_key_enabled: CONFIG_KEY_MORALINK_OPS_ENABLED,
            config_description: "是否启用内置插件「MoraLink 运维与数据库助手」",
            skill_md: MORALINK_OPS_SKILL_MD,
            missing_summary: "未检测到 moralink CLI，当前基础设施运维功能不支持（请先安装 MoraLink）",
            ready_subtitle: "SSH / SQL / Redis / Docker / S3 / 策略与审计 · moralink-ops",
        },
    }
}

fn shared_config_schema() -> Vec<PluginConfigField> {
    vec![
        PluginConfigField {
            key: "server_url".to_owned(),
            label: "MoraLink 服务端地址".to_owned(),
            field_type: PluginFieldType::Url,
            required: true,
            secret: false,
            placeholder: Some("http://127.0.0.1:16880".to_owned()),
            help: Some(
                "两个内置 MoraLink 插件共享同一条服务端连接配置与 Vault 加密凭据（credential_id = moralink）".to_owned(),
            ),
            default_value: None,
            options: Vec::new(),
        },
        PluginConfigField {
            key: "access_key".to_owned(),
            label: "个人访问码（Access Key）".to_owned(),
            field_type: PluginFieldType::Secret,
            required: false,
            secret: true,
            placeholder: Some("留空保持 Vault 中现有访问码".to_owned()),
            help: Some("加密存入 Astmora Vault，不会在状态快照中明文回显".to_owned()),
            default_value: None,
            options: Vec::new(),
        },
        PluginConfigField {
            key: "releases_url".to_owned(),
            label: "客户端下载页（可选）".to_owned(),
            field_type: PluginFieldType::Url,
            required: false,
            secret: false,
            placeholder: Some("https://...".to_owned()),
            help: Some("用于本机未安装 moralink CLI 时展示安装/下载地址".to_owned()),
            default_value: None,
            options: Vec::new(),
        },
    ]
}

fn parse_bool_flag(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "on" | "yes" => Some(true),
        "0" | "false" | "off" | "no" => Some(false),
        _ => None,
    }
}

fn trimmed_non_empty(map: &BTreeMap<String, Value>, key: &str) -> Option<String> {
    map.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

#[derive(Clone)]
pub struct BuiltinMoraLinkPluginManager {
    config: ConfigStore,
    bridge: MoraLinkBridge,
}

impl BuiltinMoraLinkPluginManager {
    pub fn new(config: ConfigStore, bridge: MoraLinkBridge) -> Self {
        Self { config, bridge }
    }

    pub fn contains(&self, id: &str) -> bool {
        BuiltinMoraLinkKind::from_id(id).is_some()
    }

    pub fn prompt_hook(&self) -> Arc<BuiltinMoraLinkPromptHook> {
        Arc::new(BuiltinMoraLinkPromptHook {
            manager: self.clone(),
        })
    }

    fn explicit_plugin_enabled(&self, kind: BuiltinMoraLinkKind) -> Option<bool> {
        let key = spec_for(kind).config_key_enabled;
        let Ok((views, _)) = self.config.list_views(None) else {
            return None;
        };
        views
            .into_iter()
            .find(|item| item.key == key && item.enabled)
            .and_then(|item| parse_bool_flag(&item.value))
    }

    pub fn is_plugin_enabled(&self, kind: BuiltinMoraLinkKind) -> bool {
        self.explicit_plugin_enabled(kind)
            .unwrap_or_else(|| self.bridge.is_enabled())
    }

    fn set_plugin_enabled(&self, kind: BuiltinMoraLinkKind, enabled: bool) -> Result<(), String> {
        let spec = spec_for(kind);
        self.config
            .upsert_item(UpsertConfigItem {
                key: spec.config_key_enabled.to_owned(),
                value: if enabled { "true" } else { "false" }.to_owned(),
                category: Some("plugins".to_owned()),
                description: Some(spec.config_description.to_owned()),
                is_secret: Some(false),
                inject_env: Some(false),
                enabled: Some(true),
                preserve_secret_if_empty: false,
            })
            .map(|_| ())
            .map_err(|e| format!("保存内置插件开关状态失败: {e}"))
    }

    pub async fn list_records(&self) -> Vec<PluginRecord> {
        let status = self.bridge.status().await;
        BuiltinMoraLinkKind::ALL
            .into_iter()
            .map(|kind| self.record_from_status(kind, &status, false))
            .collect()
    }

    pub async fn get_record(&self, id: &str, include_body: bool) -> Result<PluginRecord, String> {
        let kind =
            BuiltinMoraLinkKind::from_id(id).ok_or_else(|| format!("未找到内置插件 `{id}`"))?;
        let status = self.bridge.status().await;
        Ok(self.record_from_status(kind, &status, include_body))
    }

    pub async fn update_config(
        &self,
        id: &str,
        req: UpdatePluginConfigRequest,
    ) -> Result<PluginRecord, String> {
        let kind =
            BuiltinMoraLinkKind::from_id(id).ok_or_else(|| format!("未找到内置插件 `{id}`"))?;

        let cli_available = self.bridge.is_cli_available();
        if !cli_available {
            let disabling_only = req.enabled == Some(false) && req.values.is_empty();
            if !disabling_only {
                return Err(MORALINK_CLI_MISSING_MSG.to_owned());
            }
            self.set_plugin_enabled(kind, false)?;
            let status = self.bridge.status().await;
            return Ok(self.record_from_status(kind, &status, true));
        }

        let sibling = kind.sibling();
        let was_bridge_enabled = self.bridge.is_enabled();

        let server_url_opt = trimmed_non_empty(&req.values, "server_url");
        let access_key_opt = trimmed_non_empty(&req.values, "access_key");
        let releases_url_opt = trimmed_non_empty(&req.values, "releases_url");
        let saving_connection = server_url_opt.is_some()
            || access_key_opt.is_some()
            || releases_url_opt.is_some()
            || req.values.contains_key("server_url");

        if saving_connection {
            let resolved_server = if let Some(s) = server_url_opt {
                s
            } else if req.values.contains_key("server_url") {
                return Err("请填写 MoraLink 服务端地址（server_url）".to_owned());
            } else {
                let st = self.bridge.status().await;
                st.server_url
                    .ok_or_else(|| "请先填写 MoraLink 服务端地址（server_url）".to_owned())?
            };

            if !was_bridge_enabled
                && req.enabled != Some(false)
                && self.explicit_plugin_enabled(sibling).is_none()
            {
                self.set_plugin_enabled(sibling, false)?;
            }

            self.bridge.save_credential(
                &resolved_server,
                access_key_opt.as_deref(),
                releases_url_opt.as_deref(),
            )?;
            if req.enabled != Some(false) {
                self.set_plugin_enabled(kind, true)?;
            }
        }

        if let Some(enabled) = req.enabled {
            if enabled {
                if !self.bridge.is_enabled() && self.explicit_plugin_enabled(sibling).is_none() {
                    self.set_plugin_enabled(sibling, false)?;
                }
                self.set_plugin_enabled(kind, true)?;
                if !self.bridge.is_enabled() {
                    self.bridge.set_enabled(true)?;
                }
            } else {
                self.set_plugin_enabled(kind, false)?;
            }
        }

        let status = self.bridge.status().await;
        Ok(self.record_from_status(kind, &status, true))
    }

    pub fn remove(&self, id: &str) -> Result<(), String> {
        let spec = BuiltinMoraLinkKind::from_id(id)
            .map(spec_for)
            .ok_or_else(|| format!("未找到内置插件 `{id}`"))?;
        Err(format!(
            "内置官方插件 `{}` 不支持删除，可通过开关停用",
            spec.id
        ))
    }

    fn record_from_status(
        &self,
        kind: BuiltinMoraLinkKind,
        st: &MoraLinkStatus,
        include_body: bool,
    ) -> PluginRecord {
        let spec = spec_for(kind);
        let manifest = PluginManifest {
            schema_version: PLUGIN_PROTOCOL_SCHEMA_VERSION,
            id: spec.id.to_owned(),
            name: spec.name.to_owned(),
            version: "1.0.0".to_owned(),
            category: spec.category.to_owned(),
            icon: spec.icon.to_owned(),
            description: spec.description.to_owned(),
            capabilities: spec.capabilities.to_vec(),
            credential_id: Some(CREDENTIAL_ID_MORALINK.to_owned()),
            removable: false,
            config_schema: shared_config_schema(),
            origin: "builtin".to_owned(),
            tools: spec.tools.iter().map(|s| (*s).to_owned()).collect(),
            scripts: Vec::new(),
            has_skill_doc: true,
            has_remote_service: false,
            has_bundled_ui: false,
        };

        let mut config_values = BTreeMap::new();
        if let Some(ref server) = st.server_url {
            config_values.insert("server_url".to_owned(), json!(server));
        }
        if let Some(ref rel) = st.releases_url {
            config_values.insert("releases_url".to_owned(), json!(rel));
        }

        let mut external_links = Vec::new();
        if !st.supported {
            if let Some(ref rel) = st.releases_url {
                if rel.starts_with("http://") || rel.starts_with("https://") {
                    external_links.push(PluginExternalLink {
                        label: "下载 MoraLink CLI".to_owned(),
                        url: rel.clone(),
                    });
                }
            }
            let err_msg = st
                .error
                .as_deref()
                .filter(|e| !is_cli_missing_error(e))
                .map(str::to_owned)
                .unwrap_or_else(|| MORALINK_CLI_MISSING_MSG.to_owned());

            return PluginRecord {
                manifest,
                status: PluginStatusSnapshot {
                    enabled: false,
                    configured: st.configured,
                    credential_saved: st.credential_saved,
                    connected: false,
                    detected: false,
                    tone: PluginTone::Warning,
                    summary: spec.missing_summary.to_owned(),
                    subtitle: Some("请在本机安装 `moralink` CLI 后刷新状态即可启用".to_owned()),
                    badges: vec![
                        PluginBadge {
                            label: "CLI 缺失".to_owned(),
                            tone: PluginBadgeTone::Warning,
                        },
                        PluginBadge {
                            label: "功能不支持".to_owned(),
                            tone: PluginBadgeTone::Warning,
                        },
                    ],
                    attention_count: 1,
                    quick_enable_supported: false,
                    external_links,
                    nav_entry: None,
                    config_values,
                    error: Some(err_msg),
                },
                skill_body: include_body.then(|| spec.skill_md.to_owned()),
                html_body: None,
            };
        }

        if let Some(ref server) = st.server_url {
            if server.starts_with("http://") || server.starts_with("https://") {
                external_links.push(PluginExternalLink {
                    label: "MoraLink 控制台".to_owned(),
                    url: server.clone(),
                });
            }
        }

        let enabled = self.is_plugin_enabled(kind);
        let mut badges = vec![PluginBadge {
            label: "CLI 已就绪".to_owned(),
            tone: PluginBadgeTone::Info,
        }];
        if st.local_node_running {
            badges.push(PluginBadge {
                label: "本机节点在线".to_owned(),
                tone: PluginBadgeTone::Success,
            });
        }

        if !enabled {
            let tone = if st.configured || st.local_profile_detected {
                PluginTone::Detected
            } else {
                PluginTone::Idle
            };
            badges.push(PluginBadge {
                label: "未启用".to_owned(),
                tone: PluginBadgeTone::Muted,
            });
            let summary = if st.local_profile_detected {
                "检测到本机 moralink CLI 与登录凭据（当前已停用）".to_owned()
            } else if st.configured {
                "已检测到 moralink CLI 与服务端配置（当前已停用）".to_owned()
            } else {
                "已检测到 moralink CLI（开启开关即可使用）".to_owned()
            };
            return PluginRecord {
                manifest,
                status: PluginStatusSnapshot {
                    enabled: false,
                    configured: st.configured,
                    credential_saved: st.credential_saved,
                    connected: false,
                    detected: true,
                    tone,
                    summary,
                    subtitle: Some(spec.ready_subtitle.to_owned()),
                    badges,
                    attention_count: 0,
                    quick_enable_supported: true,
                    external_links,
                    nav_entry: None,
                    config_values,
                    error: None,
                },
                skill_body: include_body.then(|| spec.skill_md.to_owned()),
                html_body: None,
            };
        }

        let connected = st.connected;
        let (tone, summary, attention_count) = if connected {
            badges.push(PluginBadge {
                label: "已连接".to_owned(),
                tone: PluginBadgeTone::Success,
            });
            match kind {
                BuiltinMoraLinkKind::Device => {
                    badges.push(PluginBadge {
                        label: format!("{} 台在线设备", st.online_assets),
                        tone: if st.online_assets > 0 {
                            PluginBadgeTone::Success
                        } else {
                            PluginBadgeTone::Muted
                        },
                    });
                    (
                        PluginTone::Online,
                        format!(
                            "已连接 MoraLink · {} 台在线设备 / 共 {} 台资产",
                            st.online_assets, st.total_assets
                        ),
                        0,
                    )
                }
                BuiltinMoraLinkKind::Ops => {
                    badges.push(PluginBadge {
                        label: format!("{} 台可执行节点", st.hands_assets),
                        tone: if st.hands_assets > 0 {
                            PluginBadgeTone::Success
                        } else {
                            PluginBadgeTone::Muted
                        },
                    });
                    (
                        PluginTone::Online,
                        format!(
                            "运维通道已就绪 · {} 台可执行节点 / 共 {} 台资产",
                            st.hands_assets, st.total_assets
                        ),
                        0,
                    )
                }
            }
        } else if !st.configured {
            badges.push(PluginBadge {
                label: "待配置".to_owned(),
                tone: PluginBadgeTone::Warning,
            });
            (
                PluginTone::Warning,
                "已启用，但尚未配置 MoraLink 服务端地址或访问码".to_owned(),
                1,
            )
        } else {
            badges.push(PluginBadge {
                label: "连接异常".to_owned(),
                tone: PluginBadgeTone::Warning,
            });
            (
                PluginTone::Warning,
                st.error
                    .clone()
                    .unwrap_or_else(|| "无法通过 moralink CLI 连接到控制面".to_owned()),
                1,
            )
        };

        PluginRecord {
            manifest,
            status: PluginStatusSnapshot {
                enabled: true,
                configured: st.configured,
                credential_saved: st.credential_saved,
                connected,
                detected: true,
                tone,
                summary,
                subtitle: Some(spec.ready_subtitle.to_owned()),
                badges,
                attention_count,
                quick_enable_supported: true,
                external_links,
                nav_entry: None,
                config_values,
                error: st.error.clone(),
            },
            skill_body: include_body.then(|| spec.skill_md.to_owned()),
            html_body: None,
        }
    }
}

pub struct BuiltinMoraLinkPromptHook {
    manager: BuiltinMoraLinkPluginManager,
}

#[async_trait]
impl RuntimeHook for BuiltinMoraLinkPromptHook {
    fn id(&self) -> &str {
        BUILTIN_MORALINK_PROMPT_HOOK_ID
    }

    fn extra_system_prompt(&self, agent: &AgentConfig, kind: SessionKind) -> Option<String> {
        if matches!(kind, SessionKind::Compact | SessionKind::Review) {
            return None;
        }
        if !self.manager.bridge.is_cli_available() {
            return None;
        }

        let sections: Vec<String> = BuiltinMoraLinkKind::ALL
            .into_iter()
            .filter_map(|plugin_kind| {
                let spec = spec_for(plugin_kind);
                if self.manager.is_plugin_enabled(plugin_kind) && agent.has_plugin(spec.id) {
                    Some(format!(
                        "# 内置官方插件：{} (`{}`)\n\n{}",
                        spec.name, spec.id, spec.skill_md
                    ))
                } else {
                    None
                }
            })
            .collect();

        if sections.is_empty() {
            None
        } else {
            Some(sections.join("\n\n---\n\n"))
        }
    }
}
