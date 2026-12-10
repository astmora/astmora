# Astmora Web 端 Playwright e2e 套件（M3-E1 · 工单 #77）

首批 5 条核心链路回归 + #104 voice/ASR-TTS/浏览器协作波次 5 条，夜间 systemd timer 调度，
失败自动提 `[e2e 回归]` 工单。Android/桌面桥接为二期 Non-Goal。

## 运行

```bash
cd astmora-app/clients/app
pnpm run test:e2e              # 一条命令：起独立 fixture server → 跑 5 条 → 聚合报告 → 收尾清理
pnpm run test:e2e -- --keep    # 保留 fixture 目录与日志便于排查（默认自动清理）
```

依赖：Python 3.10+ `playwright`（chromium 走系统 `/usr/bin/chromium`，无需
`playwright install`）、Rust toolchain（首次会编译 dev profile 二进制，之后增量）。

**staleness 守卫（看板 #6）**：每次运行前扫描参与构建的全部源码树
（server/cli/hands/core/mesh/hub/acp 的 `src/**.rs` + 各 `Cargo.toml` + e2e
harness 顶层 `*.py`），任一文件晚于 `target/debug/astmora` 的 mtime 即先
`cargo build` 再跑用例——杜绝「在途迁移中间态的陈旧二进制」让夜间回归
假红（曾造成 KeyError 'seq' / HTTP 405 三连红误报）。判定逻辑单测见
`e2e/test_server_proc_staleness.py`（pytest，不触发真实构建）。

## 隔离设计（零污染 dev 环境）

- 独立 `--home e2e/.fixture/home`：`custom_home=true` → **不加载**
  `~/.config/astmora/server.env`（真实 LLM/embed 环境变量零读取）；
- 独立 data dir（`astmora.db` 等全部落在 fixture home 下）+ 独立工作区
  （`workspace/`，预置 `projects/e2e-demo/ROADMAP.md` + `ROADMAP.md`）；
- 独立 API 端口（默认 18100）+ 独立 Web 端口（默认 13000），绝不碰运行中的
  dev `:8000/:3000`；跑前探测端口占用，占用即失败（防误连 dev 实例）。

## 用例清单（断言用户可见结果，不断言内部实现）

| # | 链路 | 口径 |
|---|------|------|
| 1 | 工单→看板双向同步（#36/#29） | HTTP 建工单→关联任务卡→勾完成→工单 ≤10s 内 done（轮询） |
| 2 | 看板新建任务→promote→工单 linked（#46） | 建任务（owner）→convert→工单出现且反向 linked |
| 3 | 干净环境开箱（#30） | 无 LLM 配置 fixture：首页渲染 + LLM 引导横幅可见 |
| 4 | 路线图呈现（#45） | 项目 roadmap 视图渲染 M1 ✅ 收口 + Epic done/total |
| 5 | 工单搜索 haystack（#4） | 搜关联编号命中「与 #X 重复」条目 |
| 6 | 项目群 Dock 零残留（#79） | 跨项目切换 20 次零旧群内容泄漏 |
| 7 | ASR/TTS 端点契约（#104 · 17bdd02） | 未配置 503 拒绝 / SSRF 拒绝（169.254.169.254、metadata.google.internal）/ 配置后 status(probe)+speech+transcriptions 全链路 / 空文本与超长 400 |
| 8 | 浏览器协作 lease 生命周期（#104 · 17bdd02） | 授予→列表→回收→幂等二次回收；TTL 60s 下限钳制；非法 mode/空 grantee/未知 approval 400/404 |
| 9 | 语音会话 WS 契约（#104 · abe9b82/17bdd02） | /api/voice/session ready 帧字段（agent/session/asr_configured/tts_configured/voice）+ idle 初始态 |
| 10 | E2EE 群聊本地解密搜索（#104 · 3ca9e63 · #25） | 本地群发消息→Dock 搜索面板→关键词命中 + `<mark>` 高亮 + 已扫描/命中统计 + 本地解密标识 |
| 11 | voice/collab/process feed UI 入口（#104 · 3ca9e63） | /（Messages 屏幕）语音对话按钮+弹窗+结束链路、状态面板入口；/apps 点启动台卡片打开 web 标签后「问 Agent 协作」入口（ghost HUD 宿主） |

## #104 覆盖矩阵（4 笔 land × API/Web/Android）

| 提交 | API 级 | Web 级 | Android |
|------|--------|--------|---------|
| `17bdd02` server：ASR/TTS + leases/approvals | ✅ case 7/8（含拒绝路径与 SSRF 防护） | ✅ case 11 入口（lease 横幅由 case 8 API 契约兜底） | 降级：voice/collab API 契约由服务端单测（browser/mod.rs lease 生命周期 + await_high_risk_approval 单测）+ 本套件 API 级覆盖 |
| `3ca9e63` web：E2EE 群搜/voice UI/ghost HUD/process feed | ✅ case 10 依赖的群消息 API | ✅ case 10（搜索+高亮）/ case 11（语音+协作+过程面板入口） | 降级：见下行人工口径 |
| `a936e3b` android：voice call sheet/流式 voice/overlay/browser viewport | ✅ 共享服务端契约（case 7/8/9） | —（Android UI 不在本套件范围） | 🤚 人工验收口径：小米 12S Pro（唯一指定测试机）冷启动 → 消息页语音通话入口 → voice call sheet 拉起、流式语音 overlay 渲染、浏览器 viewport 可见；配合 #90 既有 PinnedHubChatTest 套件 |
| `abe9b82` core：clean session titles + voice direct-reply | ✅ case 9 WS 契约面 | ✅ case 11 弹窗挂载 | core 逻辑单测在 astmora-core/src/domain/session.rs（derive_session_title_*）+ voice.rs（speech_chunker/streams_asr_to_hub）已覆盖 |

### 负向变异探针（防 #100 假阴性复发）

`test_voice_collab_negative_probe.py`（pytest -q，不依赖 astmora 二进制）：
绿色 stub（契约一致）→ lease 用例必须绿；三种变异（A 路由消失 / B 响应形状退化 /
C TTL 钳制丢失）→ 用例必须红。红→绿双向证明用例对特性面回归具备真实检出能力。

红/绿双向：任何一条断言失败即整包红，报告写入 `e2e/.reports/e2e-report.md`。

## 夜间调度（systemd user timer）

`e2e/systemd/` 提供单元文件，安装一次：

```bash
bash e2e/systemd/install.sh        # 生成 astmora-e2e-{service,timer} 并 enable
systemctl --user start astmora-e2e.service   # 手动模拟夜间触发
```

- `OnCalendar=*-*-* 03:00:30` 每夜一次（随机延迟 10 分钟防整点拥挤）；
- 退出码分级（#92 假红修复后）：0=全绿（OnFailure 零触发）；3=用例红
  （报告已写）→ `OnFailure=astmora-e2e-file.service` 触发
  `e2e/systemd/file_failure_issue.py` 自动提单（kind=bug、source=e2e-nightly、
  标题 `[e2e 回归] <N/M 绿> <日期>`，正文含逐条失败明细）；2=环境级故障
  （端口占用/构建失败/起服失败——发生在写报告之前）→ filer 读 systemd 注入的
  `$EXIT_STATUS` 判明非用例红，**只留痕不提单**（旧版把 16h 前的旧绿报告 +
  硬编码退出码 3 拼成「结果：**6/6 绿**」的假红提单，即 #92）；
- filer 另有报告新鲜度兜底：报告 mtime 落后触发时刻 >30 分钟即判陈旧
  （运行没跑到写报告 ⇒ 必非用例红）；env-fault 时 runner 落
  `.reports/last-run.txt` 生命周期标记供溯源（成功写报告后自动清除）；
- #100 假阴性防线（三判据）：exit≠3 且 last-run.txt **缺失** ⇒ 未知故障
  （如真红后 write_report 抛异常裸退出），filer **必须提单兜底**，标题降级
  「[e2e 回归] 未知故障（exit=<码>，报告不可用）」且绝不引用历史报告内容；
  runner 侧 write_report 已包 try/except，失败落 `report_fault` 标记后
  exit 2，源头消灭「无单/无报告/无标记」三无状态；
- #102 低风险残留收口：`--only` 过滤为空（0/0）时 runner 同样补落
  `empty_run` 标记到 `last-run.txt` 后 exit 2，避免 filer 误走 C 分支提噪音单；
  filer 入口捕获参数/启动异常，落 `filer_error` 标记并明确 exit 2（且不掩盖
  后续未知故障）；`install.sh` 末尾（及 `--check` 只读模式）校验已安装 systemd
  单元与生成版一致性，有漂移即告警；
- 成功零副作用（已实测：成功运行 file 单元零触发，失败运行自动提单 + 同日
  去重追加评论，环境故障不提单只留 journal 痕迹）。
- 提单复用既有安全派发（服务端终态守卫 + 样本识别，#69 防线），只对
  `open/handling/review` 候选生效，不会复活已归档单。

## 文件结构

```
e2e/
  run_e2e.py            # 入口：server 生命周期 + 用例调度 + 聚合报告 + 退出码契约
  cases.py              # 5 条用例实现（纯函数，每条返回 CaseResult）
  cases_api.py          # 用例 HTTP 客户端（issue/project/task 封装）
  server_proc.py        # astmora serve 子进程管理（起/健康探测/日志/停止）
  report.py             # e2e-report.md 生成
  test_server_proc_staleness.py  # staleness 守卫单测（pytest -q）
  test_filer_false_alarm.py      # e2e-filer 假红/假阴性防线单测（#92/#100，pytest -q）

  systemd/
    install.sh          # 安装 user timer
    uninstall.sh
    astmora-e2e.service.template
    astmora-e2e.timer
    file_failure_issue.py  # 失败自动提单（退出码 3 时由 ExecStartPost 调用）
```

## Non-Goals（工单 #77 明确边界）

- 不做 Android 真机/虚拟屏接入（二期，需 MoraLink 稳定性）；
- 不做桌面 Tauri 桥接（二期）；
- 不做性能基准、不做并行分片——单线程 5 条 ≤5 分钟。
