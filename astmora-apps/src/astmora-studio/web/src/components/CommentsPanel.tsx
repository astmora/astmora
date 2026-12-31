import { useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { AtSign, Bot, ImagePlus, MessageSquare, Send, User } from "lucide-react";
import { apiClient } from "@/lib/apiClient";
import { extractPastedImageFile, uploadImageAsMarkdown } from "@/lib/markdownMedia";
import { formatShortTime } from "@/lib/studioHelpers";
import { notifyToast } from "@/stores/feedbackStore";
import { useWorkbenchStore } from "@/stores/workbenchStore";
import { MarkdownView } from "./MarkdownView";

export function CommentsPanel({
  projectId,
  entityType,
  entityId,
}: {
  projectId: string;
  entityType: string;
  entityId: string;
}) {
  const qc = useQueryClient();
  const canWrite = useWorkbenchStore((s) => s.canWrite);
  const [body, setBody] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [uploading, setUploading] = useState(false);
  const imgRef = useRef<HTMLInputElement>(null);

  const attachImg = async (file: File) => {
    setUploading(true);
    try {
      const md = await uploadImageAsMarkdown(projectId, file);
      setBody((prev) => `${prev}${prev ? "\n" : ""}${md}\n`);
      notifyToast("图片已插入评论", "success");
    } catch (err) {
      notifyToast(err instanceof Error ? err.message : "上传图片失败", "error");
    } finally {
      setUploading(false);
    }
  };

  const { data } = useQuery({
    queryKey: ["comments", projectId, entityType, entityId],
    queryFn: () => apiClient.listComments(projectId, entityType, entityId),
    enabled: Boolean(projectId && entityType && entityId),
  });

  const { data: membersData } = useQuery({
    queryKey: ["members"],
    queryFn: () => apiClient.listMembers(),
    enabled: canWrite,
  });

  const comments = data?.comments ?? [];
  const members = membersData?.members ?? [];

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!canWrite || !body.trim() || submitting) return;
    setSubmitting(true);
    try {
      await apiClient.createComment(projectId, {
        entityType,
        entityId,
        body: body.trim(),
      });
      setBody("");
      await qc.invalidateQueries({ queryKey: ["comments", projectId, entityType, entityId] });
      await qc.invalidateQueries({ queryKey: ["activity", projectId] });
    } catch (err) {
      notifyToast(err instanceof Error ? err.message : "发布评论失败", "error");
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div className="space-y-3">
      <div className="flex items-center justify-between text-[12.5px] font-semibold">
        <span className="flex items-center gap-1.5">
          <MessageSquare className="w-3.5 h-3.5 text-[var(--accent)]" />
          协作评论讨论 ({comments.length})
        </span>
      </div>

      {comments.length === 0 ? (
        <div className="py-5 px-3 rounded-xl border border-dashed border-[var(--line)] text-center text-[12px] text-[var(--muted)]">
          暂无评论，发送一条评审意见或输入 <code className="font-mono">#编号</code> 关联上下文。
        </div>
      ) : (
        <div className="space-y-2.5">
          {comments.map((c) => (
            <div
              key={c.id}
              className="p-3 rounded-xl border border-[var(--line)] bg-[var(--surface-subtle)] space-y-1.5"
            >
              <div className="flex items-center justify-between text-[11.5px]">
                <span className="font-semibold flex items-center gap-1.5 text-[var(--text)]">
                  {c.authorType === "agent" ? (
                    <Bot className="w-3.5 h-3.5 text-[var(--accent)]" />
                  ) : (
                    <User className="w-3.5 h-3.5 text-[var(--muted)]" />
                  )}
                  {c.authorName}
                </span>
                <span className="text-[var(--muted)]">{formatShortTime(c.createdAt)}</span>
              </div>
              <MarkdownView content={c.body} />
            </div>
          ))}
        </div>
      )}

      {canWrite ? (
        <form onSubmit={submit} className="space-y-2 pt-1">
          {members.length > 0 && (
            <div className="flex flex-wrap items-center gap-1 text-[11px]">
              <span className="inline-flex items-center gap-0.5 text-[var(--muted)] mr-0.5">
                <AtSign className="w-3 h-3" />
                提及：
              </span>
              {members.slice(0, 6).map((m) => {
                const label = m.displayName || m.handle;
                return (
                  <button
                    key={m.id}
                    type="button"
                    onClick={() =>
                      setBody((prev) => `${prev}${prev && !prev.endsWith(" ") ? " " : ""}@${label} `)
                    }
                    className="px-1.5 py-0.5 rounded-md border border-[var(--line)] bg-[var(--surface-subtle)] hover:border-[var(--accent)] hover:text-[var(--accent)] transition"
                  >
                    @{label}
                  </button>
                );
              })}
            </div>
          )}
          <textarea
            rows={2}
            value={body}
            onChange={(e) => setBody(e.target.value)}
            onPaste={(e) => {
              const img = extractPastedImageFile(e);
              if (img) {
                e.preventDefault();
                void attachImg(img);
              }
            }}
            onKeyDown={(e) => {
              if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
                void submit(e);
              }
            }}
            placeholder="写下讨论意见、@提及成员或 Ctrl+V 粘贴截图 (支持 Markdown / ⌘+Enter 发送)..."
            className="studio-textarea text-[12.5px]"
          />
          <div className="flex items-center justify-between gap-2">
            <div>
              <button
                type="button"
                disabled={uploading}
                onClick={() => imgRef.current?.click()}
                className="studio-btn-ghost !h-7 !px-2 !text-[11.5px]"
              >
                <ImagePlus className="w-3.5 h-3.5" />
                {uploading ? "上传中..." : "插图 / 贴截图"}
              </button>
              <input
                ref={imgRef}
                type="file"
                accept="image/*"
                className="hidden"
                onChange={(e) => {
                  const f = e.target.files?.[0];
                  e.target.value = "";
                  if (f) void attachImg(f);
                }}
              />
            </div>
            <button
              type="submit"
              disabled={!body.trim() || submitting}
              className="studio-btn-primary !h-8"
            >
              <Send className="w-3 h-3" />
              {submitting ? "发送中..." : "发布评论"}
            </button>
          </div>
        </form>
      ) : (
        <div className="text-[11.5px] text-[var(--muted)] px-3 py-2 rounded-lg bg-[var(--surface-subtle)] border border-[var(--line)]">
          当前账号为只读访客，仅可浏览讨论记录。
        </div>
      )}
    </div>
  );
}
