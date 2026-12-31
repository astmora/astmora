import type { PrdBlockKind } from "@/types";

export interface DocTemplateItem {
  id: string;
  label: string;
  desc: string;
  kinds?: PrdBlockKind[];
  body: string;
}

export const DOC_TEMPLATES: DocTemplateItem[] = [
  {
    id: "feature_spec",
    label: "功能规格标准模板",
    desc: "背景目标、核心流程、规则约束与验收清单",
    kinds: ["feature"],
    body: `### 1. 背景与业务目标
说明本需求解决的核心痛点、目标用户群体与可量化成功指标。

### 2. 核心用户流程
1. 用户从入口触发操作，系统校验前置状态与权限。
2. 提交关键参数，完成状态流转并实时刷新视图。

### 3. 交互与字段规则
| 字段 / 控件 | 约束条件 | 默认值 / 兜底 |
| :--- | :--- | :--- |
| 名称 | 必填，1-64 字符 | 无 |
| 状态 | 仅允许合法状态机迁移 | 草稿 |

### 4. 验收清单
- [ ] 主流程正常提交并落库持久化
- [ ] 空态、加载态与弱网重试提示完整
- [ ] 权限越权访问返回 403 且前端隐藏写按钮`,
  },
  {
    id: "user_story",
    label: "用户故事 (User Story + AC)",
    desc: "标准角色-目标-价值 + Given/When/Then 验收",
    kinds: ["feature", "acceptance"],
    body: `**作为** <产品经理 / 研发 / 终端用户>
**我希望** <完成某项关键能力>
**以便** <获得明确的业务或效率收益>

### 验收条件 (Acceptance Criteria)
**Given** 前置条件与初始数据已就绪
**When** 用户执行关键动作
**Then** 系统完成状态更新并返回清晰反馈

- [ ] 正常路径验收通过
- [ ] 异常输入校验拦截并给出明确文案`,
  },
  {
    id: "business_rule",
    label: "业务规则与边界策略",
    desc: "状态流转表、并发幂等与异常处理",
    kinds: ["rule", "edge_case"],
    body: `### 规则矩阵
| 触发条件 | 系统动作 | 异常与兜底策略 |
| :--- | :--- | :--- |
| 重复提交同一请求 | 校验幂等键直接返回原结果 | 禁止重复扣减或建单 |
| 上游接口超时 (>5s) | 提示稍后重试并保留表单草稿 | 记录告警日志并支持手动重发 |

### 权限与并发要求
- 仅具备写权限的角色可触发变更，只读访客返回 \`403\`。
- 并发修改冲突时校验乐观锁版本号，提示刷新后合并。`,
  },
  {
    id: "rfc_adr",
    label: "技术方案 / ADR 评审",
    desc: "方案对比、数据模型、接口契约与回滚预案",
    kinds: ["rfc"],
    body: `### 1. 背景与约束
简述当前架构瓶颈、非功能性要求（延迟、吞吐、安全合规）。

### 2. 方案对比
| 方案 | 优点 | 缺点 / 风险 | 结论 |
| :--- | :--- | :--- | :--- |
| 方案 A（推荐） | 零外部依赖、部署简单 | 需做好本地索引优化 | 采用 |
| 方案 B | 水平扩展性强 | 运维复杂度高 | 暂不采用 |

### 3. 数据模型与接口变更
- 表结构新增字段与向前迁移策略
- 新增/变更 API 路径与兼容周期

### 4. 发布灰度与回滚预案
- [ ] 数据迁移脚本具备幂等性
- [ ] 异常发生时可在 5 分钟内无损回滚`,
  },
  {
    id: "bug_report",
    label: "缺陷复现报告",
    desc: "环境、复现步骤、预期 vs 实际表现",
    body: `### 运行环境
- 端/版本：Web / v5.0.0
- 账号角色：协作成员

### 前置条件
1. 已进入目标项目与迭代空间

### 复现步骤
1. 打开对应页面并输入测试数据
2. 点击提交按钮触发操作

### 预期结果
操作成功并给出 Toast 提示，状态正确同步。

### 实际结果
页面报错或状态未更新（请附关键日志/截图）。`,
  },
  {
    id: "gfm_table",
    label: "GFM 规则表格",
    desc: "快速插入 3 列结构化表格",
    body: `| 项目 | 说明 | 负责人 / 约束 |
| :--- | :--- | :--- |
| 示例条目 1 | 补充详细规则 | P0 必选 |
| 示例条目 2 | 边界兜底说明 | P1 可选 |`,
  },
];

export function defaultTemplateForPrdKind(kind: PrdBlockKind): string {
  if (kind === "rfc") return DOC_TEMPLATES.find((t) => t.id === "rfc_adr")?.body ?? "";
  if (kind === "rule" || kind === "edge_case") {
    return DOC_TEMPLATES.find((t) => t.id === "business_rule")?.body ?? "";
  }
  if (kind === "acceptance") return DOC_TEMPLATES.find((t) => t.id === "user_story")?.body ?? "";
  return DOC_TEMPLATES.find((t) => t.id === "feature_spec")?.body ?? "";
}
