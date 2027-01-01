---
name: knowledge-curator
description: >
  Project Knowledge, Experience & Memory Curation SOP for Astmora's per-project
  `.astmora/{docs,experiences,memory.md}` architecture. Activate when organizing
  project documentation, syncing deployment/environment references after infra
  changes, distilling troubleshooting experiences, or running idle `brain-ops`
  vault curation.
---

# Knowledge Curator — 项目资料 / 经验 / 记忆三层维护规范

## 1. 目录真源（每项目一个 `<project>/.astmora/`）

每个代码仓项目拥有独立、自动写入 `.git/info/exclude`（0 污染业务 Git）的知识空间：

```text
projects/<slug>/
├── README.md · PROJECT.md · docs/** · deploy/**   ← 业务仓文档（只读聚合，禁止顺手改脏）
└── .astmora/
    ├── docs/                                      ← 可读写私有文档（部署/环境/架构速查）
    ├── experiences/                               ← 本项目实战经验 & 避坑卡（.md 真源）
    └── memory.md                                  ← 本项目 AI 核心记忆（domain:<slug>）
```

跨项目通用资产留在 `_ai/experiences/{global,skills}/` 与 `_ai/memory/{user.md,agents/*.md}`。

## 2. 三层严格分流铁律（禁止串层与流水账）

| 内容形态 | 唯一正确落点 | 写入方式 | 反例（严禁） |
|---|---|---|---|
| **稳定结构化参考**：部署拓扑、主机/端口、库号、启动与联调命令、账号角色表、架构概览 | `projects/<slug>/.astmora/docs/`（如 `deploy.md`、`env.md`、`architecture.md`） | **覆盖更新**最新状态（写清 `# H1` 标题，不追加按日期堆叠的日志） | 塞进 `memory.md` 当几十条碎记忆 |
| **可复用避坑 / 排障套路**：明确报错症状 → 根因 → 验证过的修复步骤 | `projects/<slug>/.astmora/experiences/` | 调用 `experience_write`（必填触发场景、根因、做法，先 `experience_recall` 防重复） | 写一次性临时文件名或未验证猜想 |
| **一句话硬约束 / 偏好 / 禁忌**：如「严禁自动 push」「ID 必走字符串」 | `projects/<slug>/.astmora/memory.md` | 调用 `memory_write`（短小精悍、高信号） | 记录某天某个工单的流水账战报 |

## 3. 安全与质量红线

1. **绝不写入明文凭据**：密码、Token、AK/SK、私钥证书一律禁止落盘 `.md`；只写环境变量名、Vault 凭据名或引用路径（`harness-project-knowledge` 插件会在 `before_tool` 硬拦截违规写入）。
2. **先查后写、覆盖而非堆叠**：更新部署或环境信息时，直接覆盖更新 `.astmora/docs/deploy.md` 或 `env.md` 对应小节，不要新建 `deploy-20270101.md` 制造碎片。
3. **不污染业务 Git 仓**：私密运维备忘与 AI 沉淀全部写进 `.astmora/docs/`，不要写进业务仓的 `docs/` 或 `README.md`（除非用户明确要求提交进业务仓）。
4. **空闲 `brain-ops` 定期提纯**：发现 `memory.md` 中混入大段部署/环境清单时，提炼汇总到 `.astmora/docs/deploy.md` 或 `env.md`，再将冗余零碎记忆归档/替代，保持 `memory.md` 精炼。
