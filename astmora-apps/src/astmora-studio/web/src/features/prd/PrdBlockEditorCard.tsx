import { useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  Bold,
  CheckCircle2,
  CheckSquare,
  Code,
  Columns2,
  Eye,
  FileCode2,
  GitBranch,
  Hash,
  Heading3,
  ImagePlus,
  Italic,
  Layers,
  List,
  Monitor,
  Pencil,
  Quote,
  Smartphone,
  Sparkles,
  Table2,
  Trash2,
  Wand2,
} from "lucide-react";
import { CommentsPanel } from "@/components/CommentsPanel";
import { MarkdownView } from "@/components/MarkdownView";
import { PriorityBadge, StatusBadge } from "@/components/ui";
import { DOC_TEMPLATES } from "@/lib/docTemplates";
import { extractPastedImageFile, uploadImageAsMarkdown } from "@/lib/markdownMedia";
import { formatShortTime } from "@/lib/studioHelpers";
import { notifyToast } from "@/stores/feedbackStore";
import type { PrdBlock, PrdBlockKind, PrdBlockStatus, ScreenNodeData } from "@/types";

type EditorMode = "split" | "edit" | "preview";

const KIND_LABELS: Record<PrdBlockKind, string> = {
  feature: "功能规格",
  rule: "业务规则",
  edge_case: "边界异常",
  acceptance: "验收条件",
  rfc: "技术方案 / ADR",
};

export function PrdBlockEditorCard({
  projectId,
  block,
  canWrite,
  screens,
  linkedWorkItemCount,
  refCandidates,
  issues,
  onDirtyChange,
  onSave,
  onTransition,
  onDelete,
  onGeneratePrototype,
  onJumpCanvas,
  onInspectScreen,
}: {
  projectId: string;
  block: PrdBlock;
  canWrite: boolean;
  screens: ScreenNodeData[];
  linkedWorkItemCount: number;
  refCandidates: { id: string; label: string; group: string }[];
  issues: { severity: string; message: string; suggestion: string }[];
  onDirtyChange: (dirty: boolean) => void;
  onSave: (b: PrdBlock) => Promise<void>;
  onTransition: (status: PrdBlockStatus) => Promise<void>;
  onDelete: () => Promise<void>;
  onGeneratePrototype: () => Promise<void>;
  onJumpCanvas: (screenIds: string[]) => void;
  onInspectScreen: (screenId: string) => void;
}) {
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const imgInputRef = useRef<HTMLInputElement>(null);
  const [title, setTitle] = useState(block.title);
  const [content, setContent] = useState(block.content);
  const [priority, setPriority] = useState(block.priority);
  const [screenIds, setScreenIds] = useState<string[]>(block.screenIds);
  const [editorMode, setEditorMode] = useState<EditorMode>("split");
  const [saving, setSaving] = useState(false);
  const [uploadingImg, setUploadingImg] = useState(false);
  const [tplOpen, setTplOpen] = useState(false);
  const [refOpen, setRefOpen] = useState(false);
  const [refQuery, setRefQuery] = useState("");

  const [lastKey, setLastKey] = useState(`${block.id}:${block.version}`);
  const curKey = `${block.id}:${block.version}`;
  if (curKey !== lastKey) {
    setLastKey(curKey);
    setTitle(block.title);
    setContent(block.content);
    setPriority(block.priority);
    setScreenIds(block.screenIds);
  }

  const isDirty =
    title !== block.title ||
    content !== block.content ||
    priority !== block.priority ||
    JSON.stringify(screenIds) !== JSON.stringify(block.screenIds);

  useEffect(() => {
    onDirtyChange(isDirty);
  }, [isDirty, onDirtyChange]);

  const triggerSave = async () => {
    if (!canWrite || saving) return;
    setSaving(true);
    try {
      await onSave({ ...block, title, content, priority, screenIds });
    } finally {
      setSaving(false);
    }
  };

  const triggerSaveRef = useRef(triggerSave);
  triggerSaveRef.current = triggerSave;

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "s") {
        e.preventDefault();
        void triggerSaveRef.current();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  const insertSyntax = (prefix: string, suffix = "", placeholder = "") => {
    const el = textareaRef.current;
    if (!el) {
      setContent((prev) => `${prev}${prev ? "\n" : ""}${prefix}${placeholder}${suffix}`);
      return;
    }
    const start = el.selectionStart ?? content.length;
    const end = el.selectionEnd ?? content.length;
    const selected = content.slice(start, end) || placeholder;
    const next = `${content.slice(0, start)}${prefix}${selected}${suffix}${content.slice(end)}`;
    setContent(next);
    requestAnimationFrame(() => {
      el.focus();
      const cursor = start + prefix.length + selected.length;
      el.setSelectionRange(cursor, cursor);
    });
  };

  const handleToggleCheckbox = (lineIndex: number, checked: boolean) => {
    const lines = content.split("\n");
    if (lineIndex < 0 || lineIndex >= lines.length) return;
    lines[lineIndex] = checked
      ? lines[lineIndex].replace(/-\s*\[\s*\]/, "- [x]")
      : lines[lineIndex].replace(/-\s*\[[xX]\]/, "- [ ]");
    setContent(lines.join("\n"));
  };

  const handleImageUpload = async (file: File) => {
    if (!canWrite || uploadingImg) return;
    setUploadingImg(true);
    try {
      const md = await uploadImageAsMarkdown(projectId, file);
      insertSyntax(`\n${md}\n`, "", "");
      notifyToast("图片已上传并插入 PRD 正文", "success");
    } catch (err) {
      notifyToast(err instanceof Error ? err.message : "上传图片失败", "error");
    } finally {
      setUploadingImg(false);
    }
  };

  const checklistStats = useMemo(() => {
    const matches = content.match(/^\s*[-*]\s+\[( |x|X)\]/gm) ?? [];
    const done = matches.filter((m) => /\[[xX]\]/.test(m)).length;
    return { total: matches.length, done };
  }, [content]);

  const linkedScreens = screens.filter((s) => screenIds.includes(s.id));

  return (
    <div className="space-y-5">
      <div className="rounded-xl border border-[var(--line)] bg-[var(--panel)] p-6 space-y-5">
        {/* Header + View Switcher + Approval Stepper */}
        <div className="flex flex-wrap items-center justify-between gap-3 pb-4 border-b border-[var(--line)]">
          <div className="flex items-center gap-2.5 flex-wrap">
            <span className="font-mono font-bold text-[14px]">{block.id}</span>
            <span className="px-2 py-0.5 rounded-md bg-[var(--surface-subtle)] border border-[var(--line)] text-[11.5px]">
              {KIND_LABELS[block.kind]}
            </span>
            <StatusBadge status={block.status} />
            <PriorityBadge priority={block.priority} />
            <span className="text-[11.5px] text-[var(--muted)]">v{block.version}</span>
          </div>

          <div className="flex flex-wrap items-center gap-2">
            {/* Split / Edit / Preview Mode Switcher */}
            <div className="flex items-center rounded-lg border border-[var(--line)] bg-[var(--surface-subtle)] p-0.5 text-[11.5px]">
              <button
                type="button"
                onClick={() => setEditorMode("split")}
                className={`px-2.5 py-1 rounded-md inline-flex items-center gap-1 transition ${
                  editorMode === "split"
                    ? "bg-[var(--panel)] text-[var(--accent)] font-semibold shadow-2xs"
                    : "text-[var(--muted)] hover:text-[var(--text)]"
                }`}
              >
                <Columns2 className="w-3.5 h-3.5" />
                分屏预览
              </button>
              <button
                type="button"
                onClick={() => setEditorMode("edit")}
                className={`px-2.5 py-1 rounded-md inline-flex items-center gap-1 transition ${
                  editorMode === "edit"
                    ? "bg-[var(--panel)] text-[var(--accent)] font-semibold shadow-2xs"
                    : "text-[var(--muted)] hover:text-[var(--text)]"
                }`}
              >
                <Pencil className="w-3.5 h-3.5" />
                纯编辑
              </button>
              <button
                type="button"
                onClick={() => setEditorMode("preview")}
                className={`px-2.5 py-1 rounded-md inline-flex items-center gap-1 transition ${
                  editorMode === "preview"
                    ? "bg-[var(--panel)] text-[var(--accent)] font-semibold shadow-2xs"
                    : "text-[var(--muted)] hover:text-[var(--text)]"
                }`}
              >
                <Eye className="w-3.5 h-3.5" />
                纯阅读
              </button>
            </div>

            {canWrite && block.status !== "in_review" && block.status !== "approved" && (
              <button
                type="button"
                onClick={() => onTransition("in_review")}
                className="studio-btn-secondary !h-8 text-amber-700 dark:text-amber-300"
              >
                提交评审
              </button>
            )}
            {canWrite && block.status !== "approved" && (
              <button
                type="button"
                onClick={() => onTransition("approved")}
                className="studio-btn-primary !h-8"
              >
                <CheckCircle2 className="w-3.5 h-3.5" />
                批准生效
              </button>
            )}
            {canWrite && block.status === "approved" && (
              <button
                type="button"
                onClick={() => onTransition("superseded")}
                className="studio-btn-secondary !h-8"
              >
                标记废弃
              </button>
            )}
            {canWrite && (
              <button
                type="button"
                onClick={onDelete}
                title="移入回收站"
                className="studio-btn-ghost !h-8 text-rose-600 dark:text-rose-400 hover:!bg-rose-500/10"
              >
                <Trash2 className="w-3.5 h-3.5" />
              </button>
            )}
          </div>
        </div>

        {/* Approval Audit Info + AC Checklist Progress Strip */}
        {(block.approvedBy || block.reviewNote || checklistStats.total > 0) && (
          <div className="flex flex-wrap items-center justify-between gap-3 px-3.5 py-2 rounded-xl border border-[var(--line)] bg-[var(--surface-subtle)] text-[11.5px]">
            <div className="flex items-center gap-2 min-w-0 flex-wrap">
              {block.approvedBy && (
                <span className="inline-flex items-center gap-1 text-emerald-700 dark:text-emerald-300 font-medium">
                  <CheckCircle2 className="w-3.5 h-3.5" />
                  批准人：{block.approvedBy}
                  {block.approvedAt ? ` (${formatShortTime(block.approvedAt)})` : ""}
                </span>
              )}
              {block.reviewNote && (
                <span className="text-[var(--muted)] truncate">
                  · 评审备注：{block.reviewNote}
                </span>
              )}
            </div>
            {checklistStats.total > 0 && (
              <div className="flex items-center gap-2 shrink-0">
                <span className="text-[var(--muted)]">验收清单</span>
                <div className="w-20 h-1.5 rounded-full bg-[var(--panel)] overflow-hidden border border-[var(--line)]">
                  <div
                    className="h-full bg-[var(--accent)] transition-all"
                    style={{
                      width: `${Math.round((checklistStats.done * 100) / checklistStats.total)}%`,
                    }}
                  />
                </div>
                <span className="font-mono font-semibold text-[var(--text)]">
                  {checklistStats.done}/{checklistStats.total}
                </span>
              </div>
            )}
          </div>
        )}

        <div className="grid grid-cols-1 md:grid-cols-5 gap-3">
          <input
            value={title}
            onChange={(e) => setTitle(e.target.value)}
            className="md:col-span-4 studio-input font-semibold"
          />
          <select
            value={priority}
            onChange={(e) => setPriority(e.target.value)}
            className="studio-select"
          >
            <option value="P0">P0</option>
            <option value="P1">P1</option>
            <option value="P2">P2</option>
          </select>
        </div>

        {/* Markdown Formatting Toolbar (visible in Edit or Split mode) */}
        {editorMode !== "preview" && (
          <div className="flex flex-wrap items-center gap-1 px-2.5 py-1.5 rounded-lg border border-[var(--line)] bg-[var(--sidebar-bg)]">
            <button
              type="button"
              onClick={() => insertSyntax("### ", "", "子章节标题")}
              title="小标题"
              className="p-1.5 rounded hover:bg-black/5 text-[var(--muted)] hover:text-[var(--text)]"
            >
              <Heading3 className="w-3.5 h-3.5" />
            </button>
            <button
              type="button"
              onClick={() => insertSyntax("**", "**", "关键规则")}
              title="加粗"
              className="p-1.5 rounded hover:bg-black/5 text-[var(--muted)] hover:text-[var(--text)]"
            >
              <Bold className="w-3.5 h-3.5" />
            </button>
            <button
              type="button"
              onClick={() => insertSyntax("*", "*", "补充说明")}
              title="斜体"
              className="p-1.5 rounded hover:bg-black/5 text-[var(--muted)] hover:text-[var(--text)]"
            >
              <Italic className="w-3.5 h-3.5" />
            </button>
            <button
              type="button"
              onClick={() => insertSyntax("- ", "", "列表要点")}
              title="无序列表"
              className="p-1.5 rounded hover:bg-black/5 text-[var(--muted)] hover:text-[var(--text)]"
            >
              <List className="w-3.5 h-3.5" />
            </button>
            <button
              type="button"
              onClick={() => insertSyntax("- [ ] ", "", "验收检查项")}
              title="插入验收复选框"
              className="p-1.5 rounded hover:bg-black/5 text-[var(--muted)] hover:text-[var(--text)]"
            >
              <CheckSquare className="w-3.5 h-3.5" />
            </button>
            <button
              type="button"
              onClick={() => insertSyntax("`", "`", "fieldName")}
              title="行内代码"
              className="p-1.5 rounded hover:bg-black/5 dark:hover:bg-white/10 text-[var(--muted)] hover:text-[var(--text)]"
            >
              <Code className="w-3.5 h-3.5" />
            </button>
            <button
              type="button"
              onClick={() => insertSyntax("\n```json\n", "\n```\n", '{\n  "key": "value"\n}')}
              title="代码块"
              className="p-1.5 rounded hover:bg-black/5 dark:hover:bg-white/10 text-[var(--muted)] hover:text-[var(--text)]"
            >
              <FileCode2 className="w-3.5 h-3.5" />
            </button>
            <button
              type="button"
              onClick={() => insertSyntax("\n> ", "\n", "重要约束或设计说明")}
              title="引用/提示块"
              className="p-1.5 rounded hover:bg-black/5 dark:hover:bg-white/10 text-[var(--muted)] hover:text-[var(--text)]"
            >
              <Quote className="w-3.5 h-3.5" />
            </button>
            <button
              type="button"
              onClick={() =>
                insertSyntax(
                  "\n| 字段 | 约束 | 默认值 |\n| :--- | :--- | :--- |\n| ",
                  " | 必填 | 无 |\n",
                  "名称"
                )
              }
              title="插入 GFM 表格"
              className="p-1.5 rounded hover:bg-black/5 dark:hover:bg-white/10 text-[var(--muted)] hover:text-[var(--text)]"
            >
              <Table2 className="w-3.5 h-3.5" />
            </button>
            <button
              type="button"
              onClick={() =>
                insertSyntax(
                  "\n```mermaid\nflowchart LR\n  A[发起请求] --> B{权限校验}\n  B -->|通过| C[状态流转并落库]\n  B -->|拒绝| D[返回 403 提示]\n```\n",
                  "",
                  ""
                )
              }
              title="插入 Mermaid 流程图（右侧实时渲染 SVG）"
              className="px-2 py-1 rounded text-[11.5px] font-medium text-[var(--muted)] hover:text-[var(--accent)] hover:bg-[var(--surface-subtle)] inline-flex items-center gap-1"
            >
              <GitBranch className="w-3 h-3" />
              流程图
            </button>
            {canWrite && (
              <>
                <button
                  type="button"
                  disabled={uploadingImg}
                  onClick={() => imgInputRef.current?.click()}
                  title="上传或直接 Ctrl+V 粘贴截图"
                  className="px-2 py-1 rounded text-[11.5px] font-medium text-[var(--muted)] hover:text-[var(--accent)] hover:bg-[var(--surface-subtle)] inline-flex items-center gap-1"
                >
                  <ImagePlus className="w-3.5 h-3.5" />
                  {uploadingImg ? "上传中..." : "插图"}
                </button>
                <input
                  ref={imgInputRef}
                  type="file"
                  accept="image/*"
                  className="hidden"
                  onChange={(e) => {
                    const f = e.target.files?.[0];
                    e.target.value = "";
                    if (f) void handleImageUpload(f);
                  }}
                />
              </>
            )}
            <span className="h-4 w-px bg-[var(--line)] mx-1" />

            {/* Structured Template Picker */}
            <div className="relative">
              <button
                type="button"
                onClick={() => {
                  setTplOpen((v) => !v);
                  setRefOpen(false);
                }}
                className="px-2 py-1 rounded text-[11.5px] font-medium text-[var(--accent)] hover:bg-[var(--accent-soft)] inline-flex items-center gap-1"
              >
                <Sparkles className="w-3 h-3" />
                插入结构化模板 ▾
              </button>
              {tplOpen && (
                <div className="absolute left-0 top-8 z-30 w-72 rounded-xl border border-[var(--line-strong)] bg-[var(--panel)] shadow-2xl p-1.5 space-y-0.5">
                  {DOC_TEMPLATES.map((tpl) => (
                    <button
                      key={tpl.id}
                      type="button"
                      onClick={() => {
                        insertSyntax(content.trim() ? `\n\n${tpl.body}` : tpl.body, "", "");
                        setTplOpen(false);
                      }}
                      className="w-full text-left px-2.5 py-2 rounded-lg hover:bg-[var(--surface-subtle)] transition"
                    >
                      <div className="text-[12px] font-semibold text-[var(--text)]">{tpl.label}</div>
                      <div className="text-[10.5px] text-[var(--muted)]">{tpl.desc}</div>
                    </button>
                  ))}
                </div>
              )}
            </div>

            {/* Entity #Reference Picker */}
            <div className="relative">
              <button
                type="button"
                onClick={() => {
                  setRefOpen((v) => !v);
                  setTplOpen(false);
                  setRefQuery("");
                }}
                className="px-2 py-1 rounded text-[11.5px] font-medium text-[var(--muted)] hover:text-[var(--text)] hover:bg-[var(--surface-subtle)] inline-flex items-center gap-1"
              >
                <Hash className="w-3 h-3" />
                引用 #工单/画布
              </button>
              {refOpen && (
                <div className="absolute left-0 top-8 z-30 w-72 rounded-xl border border-[var(--line-strong)] bg-[var(--panel)] shadow-2xl p-2 space-y-2">
                  <input
                    autoFocus
                    value={refQuery}
                    onChange={(e) => setRefQuery(e.target.value)}
                    placeholder="搜索 PRD / 画布 / 工单 / 接口..."
                    className="studio-input !h-7 w-full !text-[11.5px]"
                  />
                  <div className="max-h-48 overflow-y-auto space-y-0.5">
                    {refCandidates
                      .filter(
                        (c) =>
                          !refQuery.trim() ||
                          c.id.toLowerCase().includes(refQuery.toLowerCase()) ||
                          c.label.toLowerCase().includes(refQuery.toLowerCase())
                      )
                      .slice(0, 14)
                      .map((c) => (
                        <button
                          key={`${c.group}-${c.id}`}
                          type="button"
                          onClick={() => {
                            insertSyntax(`#${c.id} `, "", "");
                            setRefOpen(false);
                          }}
                          className="w-full text-left px-2 py-1.5 rounded-lg hover:bg-[var(--surface-subtle)] flex items-center justify-between gap-2 text-[11.5px]"
                        >
                          <span className="truncate">
                            <span className="font-mono text-[var(--accent)] font-semibold mr-1.5">
                              #{c.id}
                            </span>
                            {c.label}
                          </span>
                          <span className="text-[10px] px-1.5 py-0.2 rounded bg-[var(--surface-subtle)] text-[var(--muted)] shrink-0">
                            {c.group}
                          </span>
                        </button>
                      ))}
                  </div>
                </div>
              )}
            </div>
          </div>
        )}

        {/* Split / Edit / Preview Canvas */}
        <div
          className={
            editorMode === "split"
              ? "grid grid-cols-1 lg:grid-cols-2 gap-4 items-stretch"
              : "space-y-2"
          }
        >
          {editorMode !== "preview" && (
            <textarea
              ref={textareaRef}
              rows={11}
              value={content}
              onChange={(e) => setContent(e.target.value)}
              onPaste={(e) => {
                const img = extractPastedImageFile(e);
                if (img && canWrite) {
                  e.preventDefault();
                  void handleImageUpload(img);
                }
              }}
              placeholder="编写受控 PRD 规格内容，支持 Markdown、GFM 表格、```mermaid 流程图、Ctrl+V 贴截图、#工单引用及 - [ ] 验收清单..."
              className="studio-textarea bg-[var(--surface-subtle)] leading-relaxed font-mono text-[12.5px] min-h-[260px]"
            />
          )}

          {editorMode !== "edit" && (
            <div className="rounded-xl border border-[var(--line)] bg-[var(--canvas-bg)] p-4 min-h-[260px] overflow-y-auto">
              <div className="text-[11px] font-semibold uppercase tracking-wider text-[var(--muted)] pb-2 mb-2 border-b border-[var(--line)] flex items-center justify-between">
                <span>实时渲染预览（支持直接勾选验收清单）</span>
                <span className="font-mono">#ID 自动高亮</span>
              </div>
              {content.trim() ? (
                <MarkdownView content={content} onToggleCheckbox={handleToggleCheckbox} />
              ) : (
                <div className="py-12 text-center text-[12px] text-[var(--muted)]">
                  暂无规格正文内容
                </div>
              )}
            </div>
          )}
        </div>

        {issues.length > 0 && (
          <div className="space-y-2">
            {issues.map((is, idx) => (
              <div
                key={idx}
                className="p-3 rounded-xl bg-amber-500/10 border border-amber-500/25 flex items-start gap-2.5"
              >
                <AlertTriangle className="w-4 h-4 text-amber-600 shrink-0 mt-0.5" />
                <div>
                  <div className="font-semibold text-[12.5px] text-amber-800 dark:text-amber-200">
                    {is.message}
                  </div>
                  <div className="text-[12px] text-[var(--muted)] mt-0.5">{is.suggestion}</div>
                </div>
              </div>
            ))}
          </div>
        )}

        {/* Linked Canvas Screen Cards + Screen Toggle Chips */}
        <div className="space-y-3 pt-2 border-t border-[var(--line)]">
          <div className="text-[12.5px] font-semibold flex items-center justify-between">
            <span>关联画布界面 ({screenIds.length})</span>
            {screenIds.length > 0 && (
              <button
                type="button"
                onClick={() => onJumpCanvas(screenIds)}
                className="inline-flex items-center gap-1 text-[var(--accent)] hover:underline font-medium"
              >
                <Layers className="w-3.5 h-3.5" />
                在画布中定位全部关联画面
              </button>
            )}
          </div>

          {/* Visual Linked Screen Cards */}
          {linkedScreens.length > 0 && (
            <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 gap-2.5">
              {linkedScreens.map((scr) => (
                <button
                  key={scr.id}
                  type="button"
                  onClick={() => onInspectScreen(scr.id)}
                  className="text-left p-3 rounded-xl border border-[var(--line)] bg-[var(--surface-subtle)] hover:border-[var(--accent)] transition group"
                >
                  <div className="flex items-center justify-between gap-2">
                    <span className="inline-flex items-center gap-1 text-[11px] font-mono text-[var(--accent)]">
                      {scr.viewport === "mobile" ? (
                        <Smartphone className="w-3.5 h-3.5" />
                      ) : (
                        <Monitor className="w-3.5 h-3.5" />
                      )}
                      {scr.viewport}
                    </span>
                    {scr.stale && (
                      <span className="px-1.5 py-0.5 rounded bg-amber-500/15 text-amber-700 text-[10px]">
                        需同步
                      </span>
                    )}
                  </div>
                  <div className="font-semibold text-[13px] mt-1 group-hover:text-[var(--accent)] truncate">
                    {scr.title}
                  </div>
                  <div className="text-[11px] font-mono text-[var(--muted)] truncate mt-0.5">
                    {scr.route || scr.template}
                  </div>
                  {scr.summary && (
                    <div className="text-[11.5px] text-[var(--muted)] line-clamp-1 mt-1">
                      {scr.summary}
                    </div>
                  )}
                </button>
              ))}
            </div>
          )}

          {/* Toggle Chips for all epic screens */}
          <div className="flex flex-wrap gap-1.5">
            {screens.map((scr) => {
              const linked = screenIds.includes(scr.id);
              return (
                <button
                  key={scr.id}
                  type="button"
                  onClick={() =>
                    setScreenIds((prev) =>
                      prev.includes(scr.id) ? prev.filter((x) => x !== scr.id) : [...prev, scr.id]
                    )
                  }
                  className={`px-2.5 py-1 rounded-lg border text-[12px] transition ${
                    linked
                      ? "border-[var(--accent)] bg-[var(--accent-soft)] text-[var(--accent)] font-medium"
                      : "border-[var(--line)] text-[var(--muted)] hover:bg-[var(--surface-subtle)]"
                  }`}
                >
                  {linked ? "✓ " : "+ "}
                  {scr.title}
                </button>
              );
            })}
          </div>
        </div>

        {/* Downstream Change Impact Preview when dirty */}
        {canWrite &&
          isDirty &&
          (content !== block.content || title !== block.title) &&
          (linkedScreens.length > 0 || linkedWorkItemCount > 0) && (
            <div className="px-3.5 py-2 rounded-xl border border-amber-500/35 bg-amber-500/10 text-[12px] text-amber-800 dark:text-amber-200 flex items-center gap-2">
              <AlertTriangle className="w-4 h-4 text-amber-600 shrink-0" />
              <span>
                变更影响预警：保存本次 PRD 修改后，系统将自动标脏下游{" "}
                <strong>{linkedScreens.length} 个画布原型</strong> 与{" "}
                <strong>{linkedWorkItemCount} 个关联工作项</strong> 并推送实时同步通知。
              </span>
            </div>
          )}

        <div className="pt-4 border-t border-[var(--line)] flex flex-wrap items-center justify-between gap-2">
          <div className="flex flex-wrap gap-2">
            {canWrite && (
              <button
                type="button"
                onClick={() => void onGeneratePrototype()}
                className="studio-btn-secondary !border-[var(--accent)]/40 !text-[var(--accent)]"
              >
                <Wand2 className="w-3.5 h-3.5" />
                一键生成交互原型
              </button>
            )}
          </div>

          {canWrite && (
            <div className="flex items-center gap-2.5">
              {isDirty && (
                <span className="text-[11.5px] text-amber-600 dark:text-amber-300 font-medium">
                  有未保存修改 (⌘S)
                </span>
              )}
              <button
                type="button"
                disabled={saving}
                onClick={() => void triggerSave()}
                className="studio-btn-primary"
              >
                {saving ? "保存中..." : isDirty ? "保存修改 *" : "保存修改"}
              </button>
            </div>
          )}
        </div>
      </div>

      {/* Block Discussion Comments */}
      <div className="rounded-xl border border-[var(--line)] bg-[var(--panel)] p-5">
        <CommentsPanel projectId={projectId} entityType="prd_block" entityId={block.id} />
      </div>
    </div>
  );
}
