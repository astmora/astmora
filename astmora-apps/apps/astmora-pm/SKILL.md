---
name: Astmora 项目管理
description: "官方统一 AI 协同项目管理系统（多项目看板、甘特图、里程碑、QA 测试用例）。通过 `astmora app call astmora-pm <method>` CLI 调用。"
tools:
  - read
  - bash
---

# Skill: astmora-pm（统一 AI 协同项目管理 · Skill + CLI）

当用户需要规划项目、拆分需求/任务/Bug、查看里程碑进度、更新工单状态、记录 QA 测试用例或汇总研发交付状态时，通过 `astmora app call astmora-pm <method>` 操作，用户可在左侧导航栏或右侧工作台「项目管理」面板实时看到同步更新。

```bash
astmora app methods astmora-pm
astmora app call astmora-pm pm_list_projects
astmora app call astmora-pm pm_list_items --json '{"project_id":"<id>"}'
```

## 可用方法

1. **项目与概览**：`pm_list_projects`、`pm_create_project`、`pm_project_summary`
2. **工作项（Epic / Story / Task / Bug）**：`pm_list_items`、`pm_get_item`、`pm_create_item`、`pm_update_item`、`pm_add_comment`
3. **里程碑与 QA 测试用例**：`pm_list_milestones`、`pm_create_milestone`、`pm_list_testcases`、`pm_upsert_testcase`

## 协作规范
- 接手研发工单时先 `pm_get_item` 确认验收标准，再将状态更新为 `in_progress`。
- 完成开发与验证后先 `pm_add_comment` 记录修改文件与测试结果，再流转至 `in_review` 或 `done`。
- 禁止编造项目 ID 或工单 ID，先通过 `pm_list_projects` / `pm_list_items` 查询确认。
