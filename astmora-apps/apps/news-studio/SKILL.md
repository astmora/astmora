---
name: news-studio
description: 集大成 AI 情报资讯工作台（热榜 · RSS/Atom/JSON Feed/RSSHub/网页监控 · Readability 全文 · 跨源共振聚类 · 主题雷达 · 每日简报 · 摘录库）
---

# Astmora 情报资讯台 (`news-studio`) 智能体协作指南

`news-studio` 是 Astmora 官方内置的纯本地、零依赖 AI 情报与资讯工作台（Node.js 22 + 内置 SQLite WAL/FTS5）。你与用户在界面中共享同一份本地 SQLite 数据库：你可以直接刷新信源、检索历史库、提取全文、创建主题雷达、撰写深度每日/专题简报并持久化到「AI 简报」页面。

## 推荐调用方式

优先使用托管应用 CLI（或在支持 MCP 时直接调用同名 MCP 工具）：

```bash
astmora app call news-studio <method> --json '{...}'
```

## 核心方法速查

| 场景 | 方法 | 关键参数 |
| :--- | :--- | :--- |
| 态势总览（KPI、全球行情、地缘热点、7天专题、24h脉搏、预警、热榜） | `news_overview` | `{ "hours": 48, "max_tier": 0 }` |
| 全球 12 项基准市场实时行情 | `news_markets` | `{ "force": false }` |
| 并发刷新全部已启用信源 | `news_fetch_all` | `{ "force": true }` 或 `{ "source_ids": ["hn-top"] }` |
| 列出资讯条目（支持语义去重与 T1/T2 权威过滤） | `news_list_items` | `{ "view": "all|unread|high_signal|starred|today", "category": "world|finance|ai|dev|hot|tech|security", "radar_id": "", "dedupe": true, "max_tier": 0, "sort": "published|signal", "hours": 24, "limit": 40 }` |
| 7 天大事件专题追踪（查询 / 新建 / 删除） | `news_list_storylines` / `news_upsert_storyline` / `news_delete_storyline` | `{ "title": "...", "keywords": ["..."], "description": "..." }` |
| 高信号预警中心（查询历史 / 标记已读 / 测试 Webhook 外推） | `news_list_alerts` / `news_mark_alerts_read` / `news_test_webhook` | `{ "limit": 40 }` / `{ "id": "" }` / `{ "webhook_type": "feishu", "webhook_url": "..." }` |
| 实体情报关系图谱与情绪档案（国家/机构/资产/技术共现网） | `news_entities` | `{ "hours": 168, "type": "all|geo|org|asset|tech", "query": "" }` |
| 8 大战略板块情绪热力矩阵（声量环比 × 情绪 × 行情联动） | `news_sector_matrix` | `{ "hours": 48 }` |
| 任意网站首页/博客/GitHub 仓库一键 RSS 自动嗅探 | `news_discover_feed` | `{ "url": "https://blog.rust-lang.org" }` |
| 将简报转换为 3 分钟口语播客电台播报稿 | `news_podcast_script` | `{ "brief_id": "brief_xxx" }` |
| 导出收藏与划词摘录为带 YAML 元数据的 Markdown 研究档案包 | `news_export_dossier` | `{ "tag": "", "title": "" }` |
| 英文标题批量双语译文与静音降噪词 | `news_translate_titles` / `news_mute_term` | `{ "ids": ["it_xxx"] }` / `{ "term": "广告", "remove": false }` |
| FTS5 + 中文全文检索 | `news_search` | `{ "query": "DeepSeek", "limit": 30 }` |
| 获取单篇完整详情与摘录 | `news_get_item` | `{ "id": "it_xxx" }` |
| Readability 抓取并缓存完整正文 | `news_fetch_fulltext` | `{ "id": "it_xxx" }` |
| 跨源共振热点聚类 | `news_get_clusters` | `{ "hours": 48, "min_sources": 2 }` |
| 查看/新增/修改订阅源（含 RSSHub 与网页监控） | `news_list_sources` / `news_upsert_source` | `{ "name": "...", "url": "https://...", "kind": "rss|json_feed|web_watch", "category": "ai", "fetch_now": true }` |
| 查看/创建/更新情报雷达规则 | `news_list_radars` / `news_upsert_radar` | `{ "name": "...", "include_keywords": [...], "boost_keywords": [...], "exclude_keywords": [...], "min_score": 45, "alert_enabled": true }` |
| 离线秒出本地结构化简报 | `news_generate_brief` | `{ "hours": 24, "category": "" }` |
| **保存 AI 撰写的深度简报（前端立即可见）** | `news_save_brief` | `{ "title": "...", "brief_type": "daily|topic|cluster", "period_label": "2026-12-30", "summary_md": "# ...", "item_ids": [...] }` |
| 标星 / 已读 / 保存个人批注与标签 | `news_mark_item` | `{ "id": "it_xxx", "is_starred": true, "tags": ["AI"], "notes": "..." }` |
| 保存划词精华摘录 | `news_save_snippet` | `{ "item_id": "it_xxx", "quote": "...", "note": "..." }` |
| OPML 批量导入 / 导出 | `news_import_opml` / `news_export_opml` | `{ "opml": "<opml>...</opml>" }` |

## 黄金工作流

1. **回答「今天有什么大事 / 帮我出早报」**：
   - 先调 `news_overview`；若今日条目为 0 或上次拉取超过 2 小时，先调 `news_fetch_all`。
   - 结合 `clusters`（跨源共振事件）与 `high_signal`（雷达命中），必要时对关键文章调 `news_get_item` / `news_fetch_fulltext` 核验细节。
   - 用高信噪比结构输出回复（顶部核心结论 + 跨源大事 + 领域精选 + 原始链接），并调用 `news_save_brief` 写入简报中心方便用户归档与导出。
2. **用户说「帮我盯紧某个主题 / 竞品 / 漏洞」**：
   - 调用 `news_upsert_radar` 创建或更新雷达规则（它会自动对全库历史资讯重新打分），然后返回立即命中的重点条目。
3. **用户说「帮我订阅某个博客 / GitHub 仓库 / 网页更新」**：
   - 有 RSS/Atom 地址直接 `news_upsert_source({ kind: "rss", fetch_now: true })`；
   - 无 RSS 的官方 Changelog/公告页使用 `kind: "web_watch"` 开启内容哈希变化监控。
