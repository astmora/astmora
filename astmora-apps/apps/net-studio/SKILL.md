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
- `flows.repeat`：`{"id": "fl_xxx", "count": 5, "intervalMs": 150, "concurrency": 1}` 批量/并发重放请求并返回成功数及最快/最慢/均值耗时统计（上限 30 次、5 并发）。
- `composer.send`：`{"method": "POST", "url": "https://api.example.com/v1/test", "headers": {}, "body": "{}"}` 直接发起测试请求并落库。
- `rules.list` / `rules.upsert` / `rules.delete`：管理 `mock`、`rewrite`、`map_remote`、`breakpoint`、`decrypt_allow`、`decrypt_bypass` 规则。
- `scripts.list` / `scripts.upsert` / `scripts.delete`：管理 `onRequest(ctx)` / `onResponse(ctx)` JS 拦截脚本。
- `breakpoints.list` / `breakpoints.resolve`：查看和放行/修改被断点暂停的实时请求。
- `ca.info`：获取本机调试 CA 证书指纹（含 Android 系统信任库 `subjectHashOld`）与手机安装入口信息。
- `export.har`：`{"limit": 100}` 导出标准 HAR 1.2 数据。

### 4. Android ADB 与 Root 抓包就绪联动
- `adb.devices`：列出 USB/无线 ADB 设备，并自动探测 Root 状态、`astmora_ca_trust` 系统 CA 覆盖状态及 `astmora_unpin` 白名单。
- `adb.start` / `adb.stop`：`{"serial": "...", "mode": "proxy|transparent", "packageName": "可选包名", "ports": [80, 443, 8080]}` 一键开启/停止抓包。`proxy` 模式配置 `adb reverse` + 全局代理；`transparent`（Root 透明模式）通过 `iptables REDIRECT` 转发流量，**不设 `http_proxy` 也不起 VPN**，支持按 `packageName` 精准限定只抓单个 App。
- `adb.rescueNetwork`：`{"serial": "..."}` 手机网络一键急救还原（清空全局代理、移除失效 `adb reverse` 与清理残留 `ASTMORA_NS_CAP` 透明链，防止手机断网）。
- `adb.meshStatus` / `adb.configureMeshCapture`：`{"serial": "...", "action": "enable|restore"}` 查看手机 Mesh 状态，或一键将手机 Mesh 出口切至本机开启 TUN 抓包（自动备份原配置并避让共存 VPN 如 `easytier` 防止 DNS 冲突），测完可一键 `restore` 还原原出口。
- `adb.pushCa`：`{"serial": "..."}` 推送用户 CA 到 `/sdcard/Download/astmora-net-studio-ca.crt`（无 Root 流程）。
- `adb.installSystemCa` / `adb.removeSystemCa`：`{"serial": "..."}` 通过 `astmora_capture` 合集模块或 `astmora_ca_trust` 独立模块将当前 `net-studio` CA 一键热注入/移出 Android 系统信任库（Root 流程；注入后自动清空会话透传缓存）。
- `adb.unpin`：`{"serial": "...", "action": "status|add|remove|clear", "target": "com.example.app", "forceStop": true}` 管理 `astmora_capture` / `astmora_unpin` 平台层白名单（默认拒绝，仅对已授权目标使用）。
- `modules.list` / `adb.pushModule` / `adb.installModule`：`{"serial": "...", "kind": "capture|ca-trust|unpin"}` 列出、推送至 `/sdcard/Download/` 或通过 Root 一键部署合集模块 `astmora-capture.zip`（系统 CA + 白名单 Unpin 二合一）及独立版模块，并支持通过 `GET /modules/astmora-capture.zip` 下载。
- `adb.inspectApp`：`{"serial": "...", "packageName": "com.example.app"}` 检查目标 App 的 `targetSdk`、系统 CA 就绪度与 Unpin 状态并给出 HTTPS 排障归因。

### 5. 无 Root 抓包（测试 APK 一键 CA 注入 · Logcat · SDK 直推）
- `apk.status` / `apk.inspect` / `apk.patch`：`{"apkPath": "/path/to/app.apk"}` 或 `{"serial": "...", "packageName": "com.example.app", "embedCa": true, "allowCleartext": true, "makeDebuggable": false, "install": true, "reinstallClean": false}`。在宿主机直接对自有/已授权测试 APK（自动兼容 Split APK）注入信任 `system` + `user` + 当前 `net-studio` CA 的 `network_security_config`（同时清理原 `<pin-set>`），并完成 16KB 页对齐与持久化调试密钥重签名；安装到任意无 Root Android 7–17 手机即可原生解密 HTTPS，无需手动安装用户证书。
- `adb.logcatStart` / `adb.logcatStop` / `adb.logcatStatus`：`{"serial": "...", "packageName": "可选包名", "tags": ["okhttp", "OkHttp", "okhttp.OkHttpClient"], "customPatterns": {"reqRegex": "", "resRegex": "", "errRegex": "", "resBodyPrefix": ""}, "backfillLines": 200}` 直接实时解析手机 `adb logcat` 中的 OkHttp 或自定义格式请求/响应明文入库（`sourceKind: "adb_logcat"`），**无需 Root、不设 `http_proxy`、不装 CA 证书、不触发防代理闪退**。
- `flows.ingest` / `POST http://127.0.0.1:18888/_net_studio/ingest`：供任意端（Android/iOS/Web Debug SDK）直推明文流量入库（`sourceKind: "app_sdk"`），支持单条与批量 `{items: [...]}`。
- `sdk.snippet`：获取即插即用的 Android Kotlin `NetStudioIngestInterceptor` 接入代码与上报地址。

### 6. 应用抓包配置档（App Capture Profiles · 动态配置无需改代码）
- `profiles.list`：列出已持久化的各应用抓包配置档（按 `updatedAt` 降序）。
- `profiles.upsert`：`{"name": "密友测试包", "packageName": "com.datalink.miyi", "mode": "logcat|transparent|proxy", "logcatTags": ["okhttp"], "customPatterns": {"reqRegex": "", "resRegex": "", "errRegex": "", "resBodyPrefix": ""}, "ports": [80, 443, 8080], "autoUnpin": false}` 新增或更新某应用的抓包模式、Logcat 标签、非 OkHttp 自定义日志正则、透明拦截端口与 Unpin 选项。
- `profiles.delete`：`{"id": "prof_xxx"}` 删除指定应用抓包配置档。
- `adb.startProfile`：`{"serial": "...", "profileId": "prof_xxx"}` 按指定应用配置档一键启动对应模式的抓包（自动按配置档的 `mode`、`packageName`、`logcatTags` / `customPatterns` / `ports` / `autoUnpin` 下发，切换应用时无需重改代码）。

## 排查建议流程
1. 先调用 `status` 确认抓包代理与 Mesh 手机引流是否就绪；
2. 用 `flows.list`（可按 `sourceKind: "mesh_peer"` 或 `statusClass: "err"` 过滤）或 `flows.search` 定位目标请求；
3. 对关键请求调用 `flows.get` 查看完整 Header / Body / AI 元数据 / 耗时，必要时用 `flows.diff` 对比正常与异常请求；
4. 需要验证修复或隔离前端问题时，可用 `rules.upsert` 创建临时 Mock/Rewrite 规则或用 `flows.replay` 复现。
