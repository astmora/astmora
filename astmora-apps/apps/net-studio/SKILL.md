# Astmora 抓包工作台 (`net-studio`) · 智能体协同手册

`net-studio` 是依托 **Astmora Mesh** 的跨设备零依赖网络抓包与接口调试工作台：
- **手机抓包电脑看**：电脑端开启 Mesh 手机流量接管后，Android 手机无需配 Wi-Fi 代理、无需同一局域网（4G/5G 跨公网可用），经由 Astmora Mesh QUIC 隧道将流量实时送回电脑工作台解密分析；
- **全协议本地抓包**：同端口支持 HTTP/1.1、HTTPS (本地调试 CA)、SOCKS5、WebSocket、SSE、Raw TCP；
- **AI 原生与开发调试**：内置 SQLite FTS5 正文全文检索、LLM 流式 SSE 重组（TTFT / Token / Thinking / Tool Call）、Schemaless Protobuf 解析、语义 Diff、Rewrite / Mock / Map Remote / 实时断点 / JS 脚本钩子与 Composer 重放。

## CLI 调用方式

```bash
astmora app call net-studio <method> --json '<params>'
```

## 常用方法速查

### 1. 状态与抓包控制
- `status`：查看代理状态、Mesh 手机接管状态、在线设备、流量统计与 CA 指纹。
- `proxy.start`：`{"port": 18888, "bindHost": "127.0.0.1"}` 启动或切换抓包端口。
- `proxy.stop`：停止抓包代理并自动解除 Mesh 引流挂载。
- `mesh.sync`：`{"enabled": true, "autoAdvertiseExit": true}` 一键开启/关闭 Mesh 手机抓包引流并刷新在线节点。
- `settings.update`：更新 `mitmMode`（`all_except_bypass` / `whitelist` / `passthrough_only`）、`upstreamMode`（`direct` / `mesh_exit` / `custom_proxy`）、`customUpstreamProxy` 等配置。

### 2. 查询、检索与分析流量
- `flows.list`：`{"limit": 50, "sourceKind": "mesh_peer", "statusClass": "err", "protocol": "ai"}` 按来源、设备、协议、状态筛选流量。
- `flows.search`：`{"q": "order_id timeout", "limit": 30}` 使用 SQLite FTS5 毫秒级全文检索 URL、Headers 与请求/响应正文。
- `flows.get`：`{"id": "fl_xxx"}` 获取完整流量详情（含解压后正文、Headers、Hex、Schemaless Protobuf、AI SSE 重组、WebSocket 帧与 cURL 命令）。
- `flows.diff`：`{"leftId": "fl_a", "rightId": "fl_b"}` 语义级对比两条流量的状态、Headers 和 JSON 字段差异（自动隔离时间戳、TraceID 等易变噪声）。
- `flows.star`：`{"id": "fl_xxx", "starred": true}` 标星收藏重要请求。
- `flows.clear`：`{"keepStarred": true}` 清空历史抓包。

### 3. 重放、构造与规则控制
- `flows.replay`：`{"id": "fl_xxx"}` 原样重放或覆盖 method/url/headers/body 重发请求。
- `composer.send`：`{"method": "POST", "url": "https://api.example.com/v1/test", "headers": {}, "body": "{}"}` 直接发起测试请求并落库。
- `rules.list` / `rules.upsert` / `rules.delete`：管理 `mock`、`rewrite`、`map_remote`、`breakpoint`、`decrypt_allow`、`decrypt_bypass` 规则。
- `scripts.list` / `scripts.upsert` / `scripts.delete`：管理 `onRequest(ctx)` / `onResponse(ctx)` JS 拦截脚本。
- `breakpoints.list` / `breakpoints.resolve`：查看和放行/修改被断点暂停的实时请求。
- `ca.info`：获取本机调试 CA 证书指纹与手机安装入口信息。
- `export.har`：`{"limit": 100}` 导出标准 HAR 1.2 数据。

## 排查建议流程
1. 先调用 `status` 确认抓包代理与 Mesh 手机引流是否就绪；
2. 用 `flows.list`（可按 `sourceKind: "mesh_peer"` 或 `statusClass: "err"` 过滤）或 `flows.search` 定位目标请求；
3. 对关键请求调用 `flows.get` 查看完整 Header / Body / AI 元数据 / 耗时，必要时用 `flows.diff` 对比正常与异常请求；
4. 需要验证修复或隔离前端问题时，可用 `rules.upsert` 创建临时 Mock/Rewrite 规则或用 `flows.replay` 复现。
