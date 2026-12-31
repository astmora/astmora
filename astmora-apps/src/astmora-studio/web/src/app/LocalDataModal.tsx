import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Database,
  Download,
  HardDriveDownload,
  Laptop,
  Upload,
  X,
} from "lucide-react";
import { apiClient } from "@/lib/apiClient";
import { useWorkbenchStore } from "@/stores/workbenchStore";

export function LocalDataModal() {
  const qc = useQueryClient();
  const open = useWorkbenchStore((s) => s.localDataModalOpen);
  const setOpen = useWorkbenchStore((s) => s.setLocalDataModalOpen);
  const projectId = useWorkbenchStore((s) => s.selectedProjectId);
  const setSelectedProjectId = useWorkbenchStore((s) => s.setSelectedProjectId);

  const [msg, setMsg] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const { data: runtime } = useQuery({
    queryKey: ["runtime"],
    queryFn: () => apiClient.runtime(),
    enabled: open,
  });

  if (!open) return null;

  return (
    <div
      className="fixed inset-0 z-50 bg-black/45 flex items-center justify-center p-4"
      onClick={() => setOpen(false)}
    >
      <div
        className="w-full max-w-xl rounded-2xl border border-[var(--line)] bg-[var(--panel)] shadow-2xl overflow-hidden flex flex-col"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="px-5 py-3.5 border-b border-[var(--line)] flex items-center justify-between">
          <div className="flex items-center gap-2">
            <Laptop className="w-4 h-4 text-[var(--accent)]" />
            <span className="font-bold text-sm">数据备份与归档</span>
            <span className="text-[11px] px-2 py-0.5 rounded-full bg-[var(--accent-soft)] text-[var(--accent)] font-medium">
              {runtime?.mode === "collab" ? "协作模式" : "本地模式"} · v{runtime?.version ?? "5.0.1"}
            </span>
          </div>
          <button
            type="button"
            onClick={() => setOpen(false)}
            className="p-1 rounded text-[var(--muted)] hover:text-[var(--text)]"
          >
            <X className="w-4 h-4" />
          </button>
        </div>

        <div className="p-5 space-y-4 text-xs">
          {msg && (
            <div className="px-3 py-2 rounded-lg bg-[var(--accent-soft)] text-[var(--accent)] border border-[var(--accent)]/25">
              {msg}
            </div>
          )}

          <div className="p-3.5 rounded-xl border border-[var(--line)] bg-[var(--canvas-bg)] space-y-1.5">
            <div className="font-semibold text-[var(--text)]">私有化存储与无损迁移</div>
            <div className="text-[var(--muted)] leading-relaxed">
              所有项目、PRD、画布原型、工作项、接口集合、QA 用例及附件均存储在工作区专属数据目录，支持热备份与跨环境无损导入导出。
            </div>
          </div>

          {projectId && (
            <div className="p-3.5 rounded-xl border border-[var(--line)] space-y-2.5">
              <div className="font-semibold">当前项目导入 / 导出 ({projectId})</div>
              <div className="flex flex-wrap gap-2">
                <a
                  href={apiClient.downloadBundleUrl(projectId)}
                  className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-[var(--accent)] text-white font-medium"
                >
                  <Download className="w-3.5 h-3.5" />
                  导出本地归档包 (.gz)
                </a>
                <a
                  href={apiClient.downloadReadableExportUrl(projectId)}
                  className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg border border-[var(--line)] font-medium hover:bg-black/5"
                >
                  <HardDriveDownload className="w-3.5 h-3.5" />
                  导出 Markdown 交付文档
                </a>
                <label className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg border border-[var(--line)] font-medium cursor-pointer hover:bg-black/5">
                  <Upload className="w-3.5 h-3.5" />
                  导入本地归档包
                  <input
                    type="file"
                    accept=".gz,.tar.gz,.tgz,.json"
                    className="hidden"
                    onChange={async (e) => {
                      const f = e.target.files?.[0];
                      if (!f) return;
                      setBusy(true);
                      try {
                        const res = await apiClient.importBundle(f);
                        await qc.invalidateQueries({ queryKey: ["projects"] });
                        setSelectedProjectId(res.project.id);
                        setMsg(`已成功导入项目: ${res.project.name} (${res.project.id})`);
                      } catch (err) {
                        setMsg(err instanceof Error ? err.message : String(err));
                      } finally {
                        setBusy(false);
                      }
                    }}
                  />
                </label>
              </div>
            </div>
          )}

          <div className="p-3.5 rounded-xl border border-[var(--line)] flex items-center justify-between gap-3">
            <div>
              <div className="font-semibold">全量数据原子热备份</div>
              <div className="text-[var(--muted)] mt-0.5">
                生成一致性数据库快照与附件目录备份，不影响当前在线读写
              </div>
            </div>
            <button
              type="button"
              disabled={busy}
              onClick={async () => {
                setBusy(true);
                try {
                  const res = await apiClient.systemBackup();
                  setMsg(`本地数据库备份完成: ${res.path}`);
                } catch (err) {
                  setMsg(err instanceof Error ? err.message : String(err));
                } finally {
                  setBusy(false);
                }
              }}
              className="shrink-0 inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg border border-[var(--line)] font-medium hover:bg-black/5"
            >
              <Database className="w-3.5 h-3.5 text-[var(--accent)]" />
              立即备份
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
