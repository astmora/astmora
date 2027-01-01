# Astmora Plugin (`PLUGIN.yaml` v2) & Agent Blueprint Spec Reference

Use this reference whenever building **headless capabilities for AI agents or the Astmora kernel**
(Skills/SOPs, Lifecycle Hooks/Guards, IM Channels, or Specialist Agent Blueprints).

> **Decision Rule**:
> - Needs a visual UI for humans (and optional AI CLI bridge) → build an **App** (`APP.yaml`, `_ai/apps/<id>/`, `astmora-apps/apps/<id>/`).
> - No standalone UI (teaches agents a workflow, adds a kernel Hook/Guard, connects an IM Channel, or defines a Specialist Agent) → build a **Plugin** (`PLUGIN.yaml`, `_ai/plugins/<id>/`, `astmora-plugins/plugins/<id>/`) or **Blueprint** (`_ai/blueprints/<id>.yaml`, `astmora-plugins/blueprints/<id>.yaml`).

---

## 1. Standard Plugin Layout (`_ai/plugins/<id>/`)

```text
<plugin-id>/
├── PLUGIN.yaml        # Required: schema_version: 2 manifest
├── SKILL.md           # Agent instructions / workflow (YAML frontmatter + concise steps)
├── references/        # Optional: deep specs loaded on demand
├── scripts/           # Optional: helper scripts (requires permissions.exec_scripts: true)
└── evals/             # Optional: automated evaluation suite (suite.yaml)
```

---

## 2. Canonical `PLUGIN.yaml` (schema_version: 2)

### A. Prompt / Tool Workflow Plugin (e.g. `feature-dev`, `excel-maker`, `astmora-app-dev`)

```yaml
schema_version: 2
id: my-workflow
name: 某领域研发规范插件
version: 1.0.0
category: engineering       # engineering | office | data | creative | research | ops | meta
tags: [workflow, automation]
license: Apache-2.0
authors: [your-handle]
description: 一句话精准描述本插件何时触发与解决什么问题。
capabilities:
  - prompt
  - tools
required_tools:
  - read
  - write
  - edit
  - bash
permissions:
  network_domains: []       # 仅访问本机宿主 API 声明 ["127.0.0.1"]；纯无网留 []
  filesystem_write: workspace_only   # none | plugin_data_only | workspace_only
  exec_scripts: false       # 仅当目录内有可运行脚本时设为 true
compatibility:
  min_core_version: 0.1.0
```

### B. Zero-Overhead Lifecycle Hook / Guard Plugin (e.g. `harness-coding-booster`, `harness-terminal-ops-guard`)

```yaml
schema_version: 2
id: my-safety-guard
name: 某安全守卫钩子
version: 1.0.0
category: engineering
tags: [harness, guard, hook]
license: Apache-2.0
authors: [your-handle]
description: 在工具执行前后做声明式拦截、参数检查或零 Token 提示注入。
auto_activate:
  enabled: true
  workspace_markers: [Cargo.toml, package.json, pyproject.toml]
  exclude_categories: [life, creative]
hooks:
  - event: before_tool      # before_turn | before_tool | after_tool | before_finish
    matcher: "bash|edit"
    action: builtin         # builtin | script
    builtin: diff_contract_guard
    mode: advisory          # advisory | enforce
    priority: 10
compatibility:
  min_core_version: "0.1.0"
```

---

## 3. Scaffold, Validate & Publish Commands (Plugins)

```bash
# 1. Scaffold a plugin skeleton
python3 scripts/astmora_plugin_tool.py init _ai/plugins/<id> --id <id> --name "<名称>" --tier l1 --lang python

# 2. Strict validation (MUST pass 0 error)
python3 scripts/astmora_plugin_tool.py validate _ai/plugins/<id> --strict

# 3. Publish into astmora-plugins marketplace & verify registry.json
python3 astmora-plugins/tools/build_registry.py
python3 astmora-plugins/tools/build_registry.py --check
```

**Plugin Zero-Trust Scanner Traps to Avoid**:
- Never include raw API token strings, PEM private-key headers, local home paths, or private RFC 1918 host IPs even inside Markdown examples in `references/`.
- If `scripts/` uses any HTTP/network library, you MUST declare exact `permissions.network_domains` (e.g. `["127.0.0.1"]`) and `permissions.exec_scripts: true` in `PLUGIN.yaml`.
- Pure prompt/spec plugins should set `exec_scripts: false` and keep zero `.py`/`.mjs` scripts inside the plugin folder so zero-trust static scan stays 100% clean.

---

## 4. Specialist Agent Blueprint (`blueprints/<id>.yaml`)

Place reusable specialist agent definitions in `astmora-plugins/blueprints/<id>.yaml` (marketplace)
and `<workspace>/_ai/blueprints/<id>.yaml` (immediately selectable in local Workbench):

```yaml
id: my-specialist
name: 某领域专职专家
version: "1.0.0"
category: engineering
description: 一句话说明该专家的职责边界与核心产出。
default_engine: api
permission_mode: workspace_write   # read_only | workspace_write
capability_packs:
  - coding
plugins:
  - my-workflow
extra_skills: []
trigger: event_only                # event_only | proactive_pulse
default_owned_projects: []
system_prompt: |
  清晰定义角色职责、硬约束、工具调用铁律与交付验收标准。
```
