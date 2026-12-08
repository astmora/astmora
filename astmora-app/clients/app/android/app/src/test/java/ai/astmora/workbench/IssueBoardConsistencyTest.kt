package ai.astmora.workbench

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * 工单 #4（Android 问题看板）回归测试：
 * - 项目胶囊按展示名去重（`projects/astmora` 与 `astmora` 合并）
 * - Tab 计数与列表同源，`duplicate` / `blocked` / `fixed` 必须能在某个 Tab 找到
 * - 种类标签全中文，`bug` 显示「缺陷」，种类筛选每个选项都能命中
 */
class IssueBoardConsistencyTest {

    private fun issue(
        id: Int,
        kind: String = "bug",
        status: String = "open",
        project: String = "astmora",
        title: String = "标题 $id",
        detail: String = "详情 $id",
    ) = WorkIssueItem(
        id = id,
        kind = kind,
        status = status,
        title = title,
        detail = detail,
        project = project,
        source = "product-experience-officer",
        windowId = "",
        handler = "",
        note = "",
        blockedBy = null,
        duplicateOf = null,
        createdAt = "2026-12-06T00:00:00Z",
    )

    @Test
    fun `project chips dedupe by display name`() {
        val chips = issueProjectChips(
            listOf(
                issue(1, project = "projects/astmora"),
                issue(2, project = "astmora"),
                issue(3, project = " astmora "),
                issue(4, project = "projects/other"),
            ),
        )
        assertEquals(listOf("astmora", "other"), chips.map { it.label })
        assertEquals(listOf("astmora", "other"), chips.map { it.key })
    }

    @Test
    fun `project filter matches both raw project values`() {
        val issues = listOf(
            issue(1, project = "projects/astmora"),
            issue(2, project = "astmora"),
            issue(3, project = "projects/other"),
        )
        val snapshot = issueBoardSnapshot(
            issues = issues,
            statusFilter = IssueViewFilter.All,
            kindFilter = "",
            projectFilter = normalizeProjectKey("projects/astmora"),
            needle = "",
        )
        assertEquals(2, snapshot.allCount)
        // 工单 #84（要点 2）：「全部」Tab 同桶内新单优先（id 降序）。
        assertEquals(listOf(2, 1), snapshot.visible.map { it.id })
    }

    @Test
    fun `tab counts come from the same source as the list`() {
        val issues = listOf(
            issue(1, status = "open"),
            issue(2, status = "handling"),
            issue(3, status = "duplicate"),
            issue(4, status = "blocked"),
            issue(5, status = "fixed"),
        )
        val all = issueBoardSnapshot(issues, IssueViewFilter.All, "", "", "")
        assertEquals(5, all.allCount)
        assertEquals(1, all.openCount)
        assertEquals(1, all.handlingCount)
        assertEquals(3, all.closedCount)
        assertEquals(all.openCount + all.handlingCount + all.closedCount, all.allCount)

        // 任何状态都必须能在某个 Tab 里找到
        val closed = issueBoardSnapshot(issues, IssueViewFilter.Closed, "", "", "")
        assertEquals(listOf(3, 4, 5), closed.visible.map { it.id })
        val queue = issueBoardSnapshot(issues, IssueViewFilter.Queue, "", "", "")
        assertEquals(listOf(1), queue.visible.map { it.id })
        val handling = issueBoardSnapshot(issues, IssueViewFilter.Handling, "", "", "")
        assertEquals(listOf(2), handling.visible.map { it.id })
    }

    @Test
    fun `counts follow kind project and search filters`() {
        val issues = listOf(
            issue(1, kind = "bug", project = "projects/astmora", status = "open"),
            issue(2, kind = "requirement", project = "astmora", status = "open"),
            issue(3, kind = "optimization", project = "projects/other", status = "open"),
        )
        val byKind = issueBoardSnapshot(issues, IssueViewFilter.All, "problem", "", "")
        assertEquals(listOf(1), byKind.visible.map { it.id })
        assertEquals(1, byKind.openCount)
        assertEquals(0, byKind.closedCount)
        assertEquals(1, byKind.allCount)

        val byProject = issueBoardSnapshot(issues, IssueViewFilter.All, "", "other", "")
        assertEquals(listOf(3), byProject.visible.map { it.id })

        val byNeedle = issueBoardSnapshot(issues, IssueViewFilter.All, "", "", "3")
        assertEquals(listOf(3), byNeedle.visible.map { it.id })
    }

    @Test
    fun `search by issue number works with and without hash`() {
        val issues = listOf(issue(11), issue(23))
        assertEquals(listOf(23), issueBoardSnapshot(issues, IssueViewFilter.All, "", "", "#23").visible.map { it.id })
        assertEquals(listOf(11), issueBoardSnapshot(issues, IssueViewFilter.All, "", "", "11").visible.map { it.id })
    }

    /**
     * 工单 #50：搜索 haystack 对齐 Web 端基准——搜关联编号（与 #1 重复 / 被 #3 挡住）、
     * 状态/种类中文名、跟进备注都能命中；空搜索与大小写不敏感保持不变。
     */
    @Test
    fun `search matches duplicate and blocked relations by linked number`() {
        val issues = listOf(
            issue(2, status = "duplicate", title = "体验走查 重复标记验证").copy(duplicateOf = 1),
            issue(5, status = "blocked", title = "上游未收口").copy(blockedBy = 3),
            issue(29, title = "界面 1 号位走查"),
        )
        // #2 与 #1 重复：标题不含 "1"，必须靠关联徽标命中（真机复现路径）
        // 工单 #84（要点 2）：「全部」Tab 活跃置顶 + 同桶新单优先 → #29（open）先于 #2（duplicate 已收口）。
        assertEquals(listOf(29, 2), issueBoardSnapshot(issues, IssueViewFilter.All, "", "", "1").visible.map { it.id })
        assertEquals(listOf(2), issueBoardSnapshot(issues, IssueViewFilter.All, "", "", "#1").visible.map { it.id })
        assertEquals(listOf(2), issueBoardSnapshot(issues, IssueViewFilter.All, "", "", "重复").visible.map { it.id })
        // #5 被 #3 挡住：搜 "3" / "#3" / 「阻挡」/「挡住」命中（覆盖 Android 与 Web 两种徽标写法）
        assertEquals(listOf(5), issueBoardSnapshot(issues, IssueViewFilter.All, "", "", "3").visible.map { it.id })
        assertEquals(listOf(5), issueBoardSnapshot(issues, IssueViewFilter.All, "", "", "#3").visible.map { it.id })
        assertEquals(listOf(5), issueBoardSnapshot(issues, IssueViewFilter.All, "", "", "阻挡").visible.map { it.id })
        assertEquals(listOf(5), issueBoardSnapshot(issues, IssueViewFilter.All, "", "", "挡住").visible.map { it.id })
    }

    @Test
    fun `search matches status kind and note in chinese`() {
        val issues = listOf(
            issue(2, kind = "requirement", status = "duplicate").copy(duplicateOf = 1),
            issue(3, kind = "requirement", status = "done", title = "两字随机"),
            issue(4, kind = "bug", status = "open", title = "概览图"),
            issue(6, kind = "optimization", status = "handling", title = "其他事项").copy(note = "等待上游排期"),
        )
        assertEquals(listOf(2), issueBoardSnapshot(issues, IssueViewFilter.All, "", "", "已重复").visible.map { it.id })
        assertEquals(listOf(3), issueBoardSnapshot(issues, IssueViewFilter.All, "", "", "已收口").visible.map { it.id })
        assertEquals(listOf(4), issueBoardSnapshot(issues, IssueViewFilter.All, "", "", "缺陷").visible.map { it.id })
        assertEquals(listOf(6), issueBoardSnapshot(issues, IssueViewFilter.All, "", "", "等待上游排期").visible.map { it.id })
    }

    @Test
    fun `search keeps blank needle full list and case insensitivity`() {
        val issues = listOf(
            issue(11, title = "Fix EN Layout"),
            issue(23, status = "duplicate").copy(duplicateOf = 1),
        )
        assertEquals(listOf(11, 23), issueBoardSnapshot(issues, IssueViewFilter.All, "", "", "").visible.map { it.id })
        assertEquals(listOf(11, 23), issueBoardSnapshot(issues, IssueViewFilter.All, "", "", "   ").visible.map { it.id })
        assertEquals(listOf(11), issueBoardSnapshot(issues, IssueViewFilter.All, "", "", "FIX").visible.map { it.id })
        assertEquals(listOf(23), issueBoardSnapshot(issues, IssueViewFilter.All, "", "", "已重复").visible.map { it.id })
    }

    @Test
    fun `kind labels are all chinese`() {
        assertEquals("缺陷", issueKindLabel("bug"))
        assertEquals("需求", issueKindLabel("requirement"))
        assertEquals("需求", issueKindLabel("feature"))
        assertEquals("问题", issueKindLabel("problem"))
        assertEquals("优化", issueKindLabel("optimization"))
        assertEquals("其他", issueKindLabel("mystery-kind"))
        assertTrue(issueKindLabel("BUG") == "缺陷")
    }

    @Test
    fun `status labels cover server side statuses`() {
        assertEquals("已重复", issueStatusLabel("duplicate"))
        assertEquals("被阻塞", issueStatusLabel("blocked"))
        assertEquals("已修复", issueStatusLabel("fixed"))
        assertEquals("已收口", issueStatusLabel("done"))
        assertEquals("其他", issueStatusLabel("whatever"))
    }

    @Test
    fun `kind chips are generated from real data and every chip hits`() {
        val issues = listOf(
            issue(1, kind = "bug"),
            issue(2, kind = "requirement"),
            issue(3, kind = "optimization"),
            issue(4, kind = "mystery"),
        )
        val chips = issueKindChips(issues)
        assertEquals(listOf("requirement", "problem", "optimization", "other"), chips.map { it.key })
        chips.forEach { chip ->
            val snapshot = issueBoardSnapshot(issues, IssueViewFilter.All, chip.key, "", "")
            assertTrue("chip ${chip.key} 必须能筛出条目", snapshot.visible.isNotEmpty())
        }
        // bug 归入「问题」组，因此「问题」胶囊必须能命中 bug
        val problem = issueBoardSnapshot(issues, IssueViewFilter.All, "problem", "", "")
        assertEquals(listOf(1), problem.visible.map { it.id })
    }

    @Test
    fun `status bucket keeps every status reachable`() {
        assertEquals("open", issueStatusBucket("open"))
        assertEquals("handling", issueStatusBucket("handling"))
        assertEquals("closed", issueStatusBucket("done"))
        assertEquals("closed", issueStatusBucket("dismissed"))
        assertEquals("closed", issueStatusBucket("duplicate"))
        assertEquals("closed", issueStatusBucket("blocked"))
        assertEquals("closed", issueStatusBucket("fixed"))
        assertEquals("closed", issueStatusBucket("weird-new-status"))
    }

    // ---- 工单 #84（要点 2）：活跃态归「处理中」+「全部」Tab 沉底排序 ----

    @Test
    fun `review and reviewing stay active in handling bucket like web active()`() {
        // Web 端 work-issues.ts active(): open/handling/review/reviewing 均为活跃流转中。
        assertEquals("handling", issueStatusBucket("review"))
        assertEquals("handling", issueStatusBucket("reviewing"))
        assertEquals("handling", issueStatusBucket(" REVIEWING "))
        // backlog 属规划池，与 Web 端 classifyFlowColumn 的 todo 列一致归「待分派」。
        assertEquals("open", issueStatusBucket("backlog"))
        assertEquals("待验收", issueStatusLabel("review"))
        assertEquals("待验收", issueStatusLabel("reviewing"))
        assertEquals("规划池", issueStatusLabel("backlog"))
    }

    @Test
    fun `reviewing issues appear in handling tab not closed`() {
        val issues = listOf(
            issue(1, status = "open"),
            issue(2, status = "handling"),
            issue(3, status = "reviewing"),
            issue(4, status = "done"),
        )
        val handling = issueBoardSnapshot(issues, IssueViewFilter.Handling, "", "", "")
        assertEquals(listOf(2, 3), handling.visible.map { it.id })
        assertEquals(2, handling.handlingCount)
        val closed = issueBoardSnapshot(issues, IssueViewFilter.Closed, "", "", "")
        assertEquals(listOf(4), closed.visible.map { it.id })
    }

    @Test
    fun `all tab sinks closed issues below active ones`() {
        val issues = listOf(
            issue(10, status = "done"),
            issue(11, status = "reviewing"),
            issue(12, status = "open"),
            issue(13, status = "dismissed"),
            issue(14, status = "handling"),
        )
        val all = issueBoardSnapshot(issues, IssueViewFilter.All, "", "", "")
        // 活跃态（待分派 12 → 处理中 14/11）置顶，已收口（13/10）沉底；同桶内新单（id 大）优先。
        assertEquals(listOf(12, 14, 11, 13, 10), all.visible.map { it.id })
        assertEquals(5, all.allCount)
    }

    @Test
    fun `statused tabs keep insertion order without reordering`() {
        val issues = listOf(
            issue(21, status = "done"),
            issue(22, status = "done"),
            issue(23, status = "done"),
        )
        val closed = issueBoardSnapshot(issues, IssueViewFilter.Closed, "", "", "")
        assertEquals(listOf(21, 22, 23), closed.visible.map { it.id })
    }
}
