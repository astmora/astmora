import { useEffect, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { FolderPlus, X } from "lucide-react";
import { apiClient } from "@/lib/apiClient";
import { useWorkbenchStore } from "@/stores/workbenchStore";

export function NewProjectModal() {
  const qc = useQueryClient();
  const open = useWorkbenchStore((s) => s.newProjectOpen);
  const setOpen = useWorkbenchStore((s) => s.setNewProjectOpen);
  const setSelectedProjectId = useWorkbenchStore((s) => s.setSelectedProjectId);
  const setActiveSection = useWorkbenchStore((s) => s.setActiveSection);

  const [name, setName] = useState("");
  const [tagline, setTagline] = useState("");
  const [platform, setPlatform] = useState("mobile-h5");
  const [repoPath, setRepoPath] = useState("");
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open, setOpen]);

  if (!open) return null;

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!name.trim()) return;
    setSaving(true);
    setError(null);
    try {
      const res = await apiClient.createProject({
        name: name.trim(),
        tagline: tagline.trim(),
        platform,
        repoPath: repoPath.trim(),
      });
      await qc.invalidateQueries({ queryKey: ["projects"] });
      setSelectedProjectId(res.workspace.project.id);
      setActiveSection("canvas");
      setName("");
      setTagline("");
      setRepoPath("");
      setOpen(false);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setSaving(false);
    }
  };

  return (
    <div
      className="fixed inset-0 z-50 bg-black/45 flex items-center justify-center p-4"
      onClick={() => setOpen(false)}
    >
      <form
        onSubmit={submit}
        onClick={(e) => e.stopPropagation()}
        className="w-full max-w-md rounded-2xl border border-[var(--line)] bg-[var(--panel)] shadow-2xl overflow-hidden"
      >
        <div className="px-5 py-3.5 border-b border-[var(--line)] flex items-center justify-between">
          <div className="flex items-center gap-2 font-bold text-sm">
            <FolderPlus className="w-4 h-4 text-[var(--accent)]" />
            新建项目空间
          </div>
          <button type="button" onClick={() => setOpen(false)} className="p-1 text-[var(--muted)]">
            <X className="w-4 h-4" />
          </button>
        </div>

        <div className="p-5 space-y-3 text-xs">
          {error && <div className="p-2 rounded bg-red-500/10 text-red-600">{error}</div>}
          <div>
            <label className="block font-medium mb-1">项目名称 *</label>
            <input
              autoFocus
              required
              value={name}
              onChange={(e) => setName(e.target.value)}
              placeholder="例如：供应链智能排产平台"
              className="w-full border border-[var(--line)] rounded-lg px-3 py-1.5 bg-[var(--panel)]"
            />
          </div>
          <div>
            <label className="block font-medium mb-1">一句话定位</label>
            <input
              value={tagline}
              onChange={(e) => setTagline(e.target.value)}
              placeholder="需求-原型-研发-测试-发布一体化协同"
              className="w-full border border-[var(--line)] rounded-lg px-3 py-1.5 bg-[var(--panel)]"
            />
          </div>
          <div>
            <label className="block font-medium mb-1">目标终端形态</label>
            <select
              value={platform}
              onChange={(e) => setPlatform(e.target.value)}
              className="w-full border border-[var(--line)] rounded-lg px-3 py-1.5 bg-[var(--panel)]"
            >
              <option value="mobile-h5">Mobile H5 / App</option>
              <option value="web-saas">Web SaaS 控制台</option>
              <option value="miniapp">微信小程序</option>
              <option value="desktop">桌面端应用</option>
              <option value="cli">CLI 命令行工具（无 UI）</option>
              <option value="backend">后端服务 / API（无 UI）</option>
            </select>
          </div>
          <div>
            <label className="block font-medium mb-1">关联本地 Git 仓库路径 (可选，只读体检用)</label>
            <input
              value={repoPath}
              onChange={(e) => setRepoPath(e.target.value)}
              placeholder="/path/to/my-app 或 C:\code\my-app"
              className="w-full border border-[var(--line)] rounded-lg px-3 py-1.5 bg-[var(--panel)] font-mono"
            />
          </div>
        </div>

        <div className="px-5 py-3 border-t border-[var(--line)] flex justify-end gap-2 text-xs">
          <button
            type="button"
            onClick={() => setOpen(false)}
            className="px-3 py-1.5 rounded-lg border border-[var(--line)]"
          >
            取消
          </button>
          <button
            type="submit"
            disabled={saving}
            className="px-4 py-1.5 rounded-lg bg-[var(--accent)] text-white font-medium disabled:opacity-50"
          >
            {saving ? "创建中..." : "创建并进入"}
          </button>
        </div>
      </form>
    </div>
  );
}
