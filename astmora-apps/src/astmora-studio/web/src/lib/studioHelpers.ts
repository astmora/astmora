import type {
  ApiRequest,
  DesignTokens,
  GateMetrics,
  PrdBlock,
  ProjectWorkspaceData,
  ScreenNodeData,
  StudioEpic,
} from "@/types";

export function escapeHtml(s: string | null | undefined): string {
  return String(s ?? "")
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB"];
  let val = bytes;
  let idx = 0;
  while (val >= 1024 && idx < units.length - 1) {
    val /= 1024;
    idx += 1;
  }
  return `${val < 10 && idx > 0 ? val.toFixed(1) : Math.round(val)} ${units[idx]}`;
}

export function formatShortTime(iso?: string | null): string {
  if (!iso) return "";
  try {
    const d = new Date(iso);
    if (Number.isNaN(d.getTime())) return iso.slice(0, 16);
    const mm = String(d.getMonth() + 1).padStart(2, "0");
    const dd = String(d.getDate()).padStart(2, "0");
    const hh = String(d.getHours()).padStart(2, "0");
    const min = String(d.getMinutes()).padStart(2, "0");
    return `${mm}-${dd} ${hh}:${min}`;
  } catch {
    return iso;
  }
}

export function computeEpicGateMetrics(epic: StudioEpic): GateMetrics {
  const prds = epic.prdBlocks ?? [];
  const stories = epic.stories ?? [];
  const cases = epic.testCases ?? [];
  const bugs = epic.bugs ?? [];

  const prdApproved = prds.filter((b) => b.status === "approved").length;
  const prdApprovedRatio = prds.length === 0 ? 100 : Math.round((prdApproved * 100) / prds.length);

  const storyDone = stories.filter((s) => s.status === "done").length;
  const storyDoneRatio = stories.length === 0 ? 100 : Math.round((storyDone * 100) / stories.length);

  const testPassed = cases.filter((t) => t.status === "passed").length;
  const testPassRatio = cases.length === 0 ? 100 : Math.round((testPassed * 100) / cases.length);

  // Aligned with backend server/src/logic.mjs: open bugs are non-closed, blocker includes blocker & critical
  const openBugs = bugs.filter((b) => b.status !== "closed");
  const openBlockerBugs = openBugs.filter(
    (b) => b.severity === "blocker" || b.severity === "critical"
  ).length;

  return {
    prdApprovedRatio,
    storyDoneRatio,
    testPassRatio,
    openBlockerBugs,
    openTotalBugs: openBugs.length,
  };
}

const HEADLESS_PLATFORMS = new Set(["cli", "api", "backend", "service", "worker", "library"]);

export function isHeadlessPlatform(platform?: string | null): boolean {
  return HEADLESS_PLATFORMS.has(String(platform || "").trim().toLowerCase());
}

export function lintPrdBlocksClient(
  blocks: PrdBlock[],
  screens: { linkedBlockIds?: string[] }[] = [],
  platform = ""
): { blockId: string; severity: string; message: string; suggestion: string }[] {
  const issues: { blockId: string; severity: string; message: string; suggestion: string }[] = [];
  const vagueRe = /美观|好看|流畅|快速|体验好|高可用|稳定|简洁大方|合适|酌情|尽量|大约|可能|尽快/;
  const givenRe = /Given/i;
  const whenRe = /When/i;
  const thenRe = /Then/i;
  const ruleRe = /权限|校验|超时|回滚|锁|幂等|重试|快照/;
  const edgeRe = /提示|Toast|弹窗|回滚|重试|置灰/;
  const isHeadless = isHeadlessPlatform(platform);
  const screenLinkedBlockIds = new Set<string>();
  for (const sc of screens) {
    for (const bid of sc?.linkedBlockIds || []) {
      if (bid) screenLinkedBlockIds.add(String(bid));
    }
  }

  for (const b of blocks) {
    const hasLinkedScreen =
      isHeadless ||
      (Array.isArray(b.screenIds) && b.screenIds.length > 0) ||
      screenLinkedBlockIds.has(String(b.id));
    const text = `${b.title || ""} ${b.content || ""}`;
    if (vagueRe.test(text)) {
      const matched = text.match(vagueRe)?.[0] || "模糊词";
      issues.push({
        blockId: b.id,
        severity: "medium",
        message: `检测到不可量化描述「${matched}」，研发与测试无法直接验收。`,
        suggestion: "改为可量化指标或明确交互约束（如首屏 LCP < 1.5s、标题最多 2 行省略）。",
      });
    } else if (!hasLinkedScreen) {
      issues.push({
        blockId: b.id,
        severity: "high",
        message: "该 PRD 条目未绑定任何画布页面，存在 UI 漏画或开发漏实现风险。",
        suggestion: "需在 PRD 块补 screenIds，或在画布屏 linkedBlockIds 中包含本块 id，后续修改将自动触发 Stale 提醒。",
      });
    } else if ((b.content || "").trim().length < 15) {
      issues.push({
        blockId: b.id,
        severity: "low",
        message: "规格描述过短（< 15 字），缺少足够上下文。",
        suggestion: "补充触发条件、边界异常与可验证的预期结果。",
      });
    } else if (
      b.kind === "acceptance" &&
      !(givenRe.test(b.content || "") && whenRe.test(b.content || "") && thenRe.test(b.content || ""))
    ) {
      issues.push({
        blockId: b.id,
        severity: "medium",
        message: "验收标准未使用标准 Given / When / Then 句式，不利于自动生成测试脚本。",
        suggestion: "补齐前置条件（Given）、动作（When）与可观测结果（Then）。",
      });
    } else if (b.kind === "rule" && !ruleRe.test(b.content || "")) {
      issues.push({
        blockId: b.id,
        severity: "high",
        message: "业务规则缺少异常边界或服务端强校验描述。",
        suggestion: "补充并发锁、权限校验、幂等或超时兜底逻辑。",
      });
    } else if (b.kind === "edge_case" && !edgeRe.test(b.content || "")) {
      issues.push({
        blockId: b.id,
        severity: "low",
        message: "异常场景未明确给用户的界面反馈文案或降级动作。",
        suggestion: "写明具体 Toast/弹窗提示文案与重试引导。",
      });
    } else if (b.status === "draft" && b.kind === "rule") {
      issues.push({
        blockId: b.id,
        severity: "medium",
        message: "该核心规则仍处于草稿态，尚未定稿确认。",
        suggestion: "评审确认后将状态切为「已定稿」，再通知研发推进。",
      });
    }
  }
  return issues;
}

export function buildFallbackLiveHtml(
  screen: Pick<
    ScreenNodeData,
    "id" | "title" | "route" | "summary" | "viewport" | "states" | "customSections"
  >,
  tokens: DesignTokens
): string {
  const isDesktop = screen.viewport === "desktop";
  const sectionsHtml = (screen.customSections ?? [])
    .map(
      (sec) => `
      <div data-inspect="section-${escapeHtml(sec.id)}" style="background:${escapeHtml(tokens.cardBg)};border-radius:${Number(tokens.radiusPx) || 12}px;padding:12px;margin-bottom:10px;border:1px solid #eceef2;">
        <div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:6px;">
          <strong style="font-size:13px;color:${escapeHtml(tokens.textPrimary)};">${escapeHtml(sec.title)}</strong>
          ${sec.badge ? `<span style="background:${escapeHtml(tokens.brandColor)}18;color:${escapeHtml(tokens.brandColor)};padding:2px 8px;border-radius:999px;font-size:11px;font-weight:600;">${escapeHtml(sec.badge)}</span>` : ""}
        </div>
        ${sec.subtitle ? `<p style="margin:0 0 6px;font-size:12px;color:${escapeHtml(tokens.textMuted)};">${escapeHtml(sec.subtitle)}</p>` : ""}
        ${
          sec.items?.length
            ? `<ul style="margin:0;padding-left:16px;font-size:12px;color:${escapeHtml(tokens.textPrimary)};">${sec.items.map((it) => `<li style="margin:3px 0;">${escapeHtml(it)}</li>`).join("")}</ul>`
            : ""
        }
      </div>`
    )
    .join("\n");

  return `<div data-inspect="screen-root" style="min-height:100vh;background:${escapeHtml(tokens.surfaceBg)};color:${escapeHtml(tokens.textPrimary)};font-family:system-ui,-apple-system,sans-serif;display:flex;flex-direction:column;">
  <header data-inspect="header" style="background:${escapeHtml(tokens.cardBg)};border-bottom:1px solid #e6e8ec;padding:${isDesktop ? "14px 20px" : "12px 14px"};display:flex;justify-content:space-between;align-items:center;">
    <div>
      <div style="font-size:14px;font-weight:700;">${escapeHtml(screen.title)}</div>
      <div style="font-size:11px;color:${escapeHtml(tokens.textMuted)};">${escapeHtml(screen.route || "/")}</div>
    </div>
    <span style="background:${escapeHtml(tokens.brandColor)};color:#fff;font-size:11px;padding:4px 10px;border-radius:999px;">${isDesktop ? "Web Console" : "Mobile H5"}</span>
  </header>
  <main style="flex:1;padding:${isDesktop ? "18px 20px" : "12px"};">
    <div data-inspect="summary-card" style="background:${escapeHtml(tokens.cardBg)};border-radius:${Number(tokens.radiusPx) || 12}px;padding:12px;margin-bottom:12px;border:1px solid #eceef2;">
      <div style="font-size:12px;font-weight:600;color:${escapeHtml(tokens.brandColor)};margin-bottom:4px;">页面设计摘要</div>
      <div style="font-size:12px;color:${escapeHtml(tokens.textMuted)};line-height:1.5;">${escapeHtml(screen.summary || screen.states?.normal || "交互原型页面")}</div>
    </div>
    ${sectionsHtml}
  </main>
  <footer data-inspect="primary-cta" style="background:${escapeHtml(tokens.cardBg)};border-top:1px solid #e6e8ec;padding:10px 14px ${tokens.safeAreaBottom && !isDesktop ? "20px" : "10px"};">
    <button type="button" style="width:100%;border:none;background:${escapeHtml(tokens.brandColor)};color:#fff;font-weight:600;font-size:13px;padding:10px 14px;border-radius:${Math.min(Number(tokens.radiusPx) || 12, 12)}px;cursor:pointer;">确认并提交</button>
  </footer>
</div>`;
}

export function exportEpicHandoffMarkdown(
  workspace: ProjectWorkspaceData,
  epic: StudioEpic,
  apiRequests?: ApiRequest[]
): string {
  const { project } = workspace;
  const apiLines =
    apiRequests && apiRequests.length > 0
      ? apiRequests.map((r) => `- \`${r.method} ${r.url}\` (${r.status}): ${r.name}${r.description ? ` — ${r.description}` : ""}`)
      : epic.apiSpecs.map((a) => `- \`${a.method} ${a.path}\`: ${a.summary}`);
  const lines: string[] = [
    `# ${project.name} — ${epic.name} 研发交付单`,
    "",
    `- 项目 ID: \`${project.id}\` | 迭代 ID: \`${epic.id}\``,
    `- 设计令牌: brand=${project.tokens.brandColor}, radius=${project.tokens.radiusPx}px, fontScale=${project.tokens.fontScale}`,
    "",
    "## 1. PRD 规格",
    ...epic.prdBlocks.map(
      (b) => `- [${b.status.toUpperCase()}] **${b.id}** (${b.priority} · ${b.kind}) ${b.title}\n  ${b.content}`
    ),
    "",
    "## 2. 画布页面与状态",
    ...epic.screens.map(
      (s) => `- **${s.title}** (\`${s.id}\`, ${s.route}) · 关联 PRD=[${s.linkedBlockIds.join(", ")}]${s.stale ? " ⚠️待同步" : ""}`
    ),
    "",
    "## 3. 接口定义",
    ...(apiLines.length ? apiLines : ["- 暂无接口定义"]),
    "",
    "## 4. 任务拆解 & 测试用例",
    ...epic.stories.map((st) => `- Story **${st.id}** [${st.status}] ${st.title} (${st.assignee}, ${st.estimateHours}h)`),
    ...epic.testCases.map((tc) => `- TC **${tc.id}** [${tc.status}] ${tc.title}`),
  ];
  return lines.join("\n");
}
