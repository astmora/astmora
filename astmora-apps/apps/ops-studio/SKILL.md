---
name: ops-studio
description: "一体化运维与数据工作台（SSH / SFTP / MySQL / PostgreSQL / SQLite / Redis / Elasticsearch）：通过 Astmora 加密凭证库统一管理服务器与数据资产，使用 `astmora app call ops-studio <method>` 安全排查。"
tools:
  - read
  - bash
---

# Skill: ops-studio（运维工作台 · Skill + CLI）

本应用由 Astmora 自动托管并通过安全 RPC 网关对外提供 `astmora app call ops-studio <method>` 命令行能力。所有连接均来自 **Astmora 全局加密凭证库（Vault）**，凭据解密仅在服务端受控完成并写入审计日志，明文密码与私钥永不暴露给 AI 上下文。

## 快速上手

```bash
# 查看可用方法与参数说明
astmora app methods ops-studio

# 1. 列出所有已配置资产（零明文凭据，含 read_only 与标签）
astmora app call ops-studio ops_list_assets

# 2. SSH 只读巡检 / SFTP 浏览
astmora app call ops-studio ssh_exec --json '{"credential_id":"<id>","command":"uptime && df -h"}'
astmora app call ops-studio sftp_list --json '{"credential_id":"<id>","path":"/var/log"}'
astmora app call ops-studio sftp_read --json '{"credential_id":"<id>","path":"/etc/hostname"}'

# 3. 数据库表结构、SQL 查询、执行计划与只读影响行数预估（Dry-run）
astmora app call ops-studio db_list_tables --json '{"credential_id":"<id>"}'
astmora app call ops-studio db_query --json '{"credential_id":"<id>","sql":"SELECT 1","limit":50}'
astmora app call ops-studio db_explain --json '{"credential_id":"<id>","sql":"SELECT * FROM users WHERE id = 1"}'
astmora app call ops-studio db_preview_impact --json '{"credential_id":"<id>","sql":"UPDATE users SET status = 0 WHERE id = 1"}'

# 4. Redis 安全扫描、BigKey 内存分析与 Elasticsearch 查询
astmora app call ops-studio redis_scan --json '{"credential_id":"<id>","pattern":"*","count":50}'
astmora app call ops-studio redis_bigkeys --json '{"credential_id":"<id>","pattern":"*","maxScan":2000}'
astmora app call ops-studio es_search --json '{"credential_id":"<id>","index":"logs-*","body":{"size":10}}'

# 5. Fleet 全局并发健康体检 & 查看持久化人机运维审计时间线
astmora app call ops-studio ops_fleet_probe --json '{"timeoutMs":5000}'
astmora app call ops-studio ops_audit_log --json '{"limit":30}'
```

## 可用 CLI 方法（`astmora app call ops-studio <method>`）
- `ops_list_assets`：列出所有已配置的 SSH、MySQL、PostgreSQL、SQLite、Redis 与 Elasticsearch 资产及分组/标签/只读标志（零明文凭据）。
- `ops_fleet_probe`：并发体检全部或指定资产健康状态（SSH CPU/内存/磁盘/异常 Docker 容器、SQL/Redis/ES 延迟与集群红黄绿水位）。
- `ssh_exec` / `sftp_list` / `sftp_read`：对 SSH 主机执行只读巡检、目录浏览与日志/配置读取（支持 SSH 只读保护与 TOFU 主机指纹校验）。
- `db_list_tables` / `db_query` / `db_explain` / `db_preview_impact`：查看 SQL 数据库列表、PostgreSQL 多 Schema、表结构、执行 SQL 查询、`EXPLAIN` 执行计划以及高危变更 SQL 只读影响行数预估（Dry-run）；开启只读保护时在数据库引擎事务层强制只读，并流式限制最大行数防 OOM。
- `redis_scan` / `redis_bigkeys` / `redis_exec`：安全扫描 Redis 键空间、抽样分析 BigKey 与前缀内存占用、执行缓存排查命令（服务端硬拦截 `MONITOR` / `DEBUG` / 阻塞命令与只读写入）。
- `es_search`：检索 Elasticsearch 集群索引与文档。
- `ops_audit_log`：查询持久化脱敏人机运维审计记录（区分人工与 AI Agent 来源，并保留行内修改自动生成的反向回滚 SQL）。

## 安全红线
1. 始终先执行 `astmora app call ops-studio ops_list_assets` 确认目标 `credential_id`、只读标志与标签（如 `prod` / `readonly`）。
2. 默认只执行只读排查命令；对任何 `UPDATE`/`DELETE`/`ALTER` 变更前先运行 `db_preview_impact` 预估影响行数；对 `prod` 环境的任何写入、删除或停服操作，必须先向用户明示影响、给出回滚方案并获得明确确认。
