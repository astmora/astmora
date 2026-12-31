import { useEffect, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Crown, Eye, Laptop, Shield, Users, X } from "lucide-react";
import { apiClient } from "@/lib/apiClient";
import { formatShortTime } from "@/lib/studioHelpers";
import { useWorkbenchStore } from "@/stores/workbenchStore";
import type { StudioMember } from "@/types";

const ROLE_META: Record<
  string,
  { label: string; cls: string }
> = {
  owner: {
    label: "空间所有者",
    cls: "bg-[var(--accent-soft)] text-[var(--accent)] border-[var(--accent)]/30",
  },
  admin: {
    label: "管理员",
    cls: "bg-sky-500/12 text-sky-600 dark:text-sky-400 border-sky-500/30",
  },
  member: {
    label: "协作成员",
    cls: "bg-emerald-500/12 text-emerald-600 dark:text-emerald-400 border-emerald-500/30",
  },
  viewer: {
    label: "只读访客",
    cls: "bg-amber-500/12 text-amber-700 dark:text-amber-300 border-amber-500/30",
  },
};

function initialsOf(name: string): string {
  const s = (name || "?").trim();
  if (!s) return "?";
  return s.slice(0, 2).toUpperCase();
}

export function TeamMembersModal() {
  const qc = useQueryClient();
  const open = useWorkbenchStore((s) => s.teamModalOpen);
  const setOpen = useWorkbenchStore((s) => s.setTeamModalOpen);
  const [busyId, setBusyId] = useState("");
  const [error, setError] = useState("");

  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open, setOpen]);

  const { data: meData } = useQuery({
    queryKey: ["authMe"],
    queryFn: () => apiClient.me(),
    enabled: open,
  });

  const { data: membersData } = useQuery({
    queryKey: ["members"],
    queryFn: () => apiClient.listMembers(),
    enabled: open,
  });

  if (!open) return null;

  const actor = meData?.actor;
  const canAdmin = Boolean(meData?.canAdmin ?? actor?.canAdmin);
  const ssoAuthenticated = Boolean(meData?.ssoAuthenticated ?? actor?.ssoAuthenticated);
  const members: StudioMember[] = membersData?.members ?? [];

  const handleRoleChange = async (m: StudioMember, role: "admin" | "member" | "viewer") => {
    if (m.role === role) return;
    setBusyId(m.id);
    setError("");
    try {
      await apiClient.updateMemberRole(m.id, role);
      await qc.invalidateQueries({ queryKey: ["members"] });
      await qc.invalidateQueries({ queryKey: ["authMe"] });
    } catch (err) {
      setError(err instanceof Error ? err.message : "修改成员角色失败");
    } finally {
      setBusyId("");
    }
  };

  return (
    <div
      className="fixed inset-0 z-50 bg-black/45 flex items-center justify-center p-4"
      onClick={() => setOpen(false)}
    >
      <div
        className="w-full max-w-xl rounded-2xl border border-[var(--line)] bg-[var(--panel)] shadow-2xl overflow-hidden flex flex-col max-h-[85vh]"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="px-5 py-3.5 border-b border-[var(--line)] flex items-center justify-between">
          <div className="flex items-center gap-2">
            <Users className="w-4 h-4 text-[var(--accent)]" />
            <span className="font-bold text-sm">协作成员与 Astmora 免登</span>
            <span className="text-[11px] px-2 py-0.5 rounded-full bg-[var(--accent-soft)] text-[var(--accent)] font-medium">
              {members.length} 人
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

        <div className="p-5 space-y-4 text-xs overflow-y-auto">
          {/* Current Signed-In Identity Card */}
          {actor && (
            <div className="p-3.5 rounded-xl border border-[var(--line)] bg-[var(--canvas-bg)] flex items-center justify-between gap-3">
              <div className="flex items-center gap-3 min-w-0">
                <div className="w-9 h-9 rounded-full bg-[var(--accent)] text-white font-bold text-xs flex items-center justify-center shrink-0">
                  {initialsOf(actor.actorName)}
                </div>
                <div className="min-w-0">
                  <div className="flex items-center gap-2">
                    <span className="font-semibold text-[13px] text-[var(--text)] truncate">
                      {actor.actorName}
                    </span>
                    <span
                      className={`px-2 py-0.5 rounded-full border text-[10.5px] font-medium ${
                        (ROLE_META[actor.role] ?? ROLE_META.member).cls
                      }`}
                    >
                      {(ROLE_META[actor.role] ?? ROLE_META.member).label}
                    </span>
                  </div>
                  <div className="text-[11px] text-[var(--muted)] mt-0.5 flex items-center gap-2 truncate">
                    <span>
                      {ssoAuthenticated
                        ? `已通过 Astmora 账号免登 (${actor.handle || actor.actorId})`
                        : "本机工作台直接访问"}
                    </span>
                    {actor.lastDevice && (
                      <span className="inline-flex items-center gap-1">
                        · <Laptop className="w-3 h-3" /> {actor.lastDevice}
                      </span>
                    )}
                  </div>
                </div>
              </div>
            </div>
          )}

          <div className="px-3 py-2.5 rounded-xl border border-[var(--line)] bg-[var(--surface-subtle)] text-[11.5px] text-[var(--muted)] leading-relaxed">
            团队成员无需注册或输入密码，在 Astmora「在线应用」中打开本工作台即可通过 Astmora 账号自动免登并加入成员列表；所有工作项、PRD、原型画布与评论均通过实时推送自动同步。
          </div>

          {error && (
            <div className="px-3 py-2 rounded-lg bg-rose-500/10 border border-rose-500/30 text-rose-600 dark:text-rose-400">
              {error}
            </div>
          )}

          {/* Members List */}
          <div className="space-y-2">
            <div className="flex items-center justify-between">
              <span className="font-semibold text-[var(--text)]">已加入的协作成员</span>
              <span className="text-[11px] text-[var(--muted)]">
                {canAdmin ? "管理员可调整成员读写权限" : "如需调整权限请联系空间管理员"}
              </span>
            </div>

            {members.length === 0 ? (
              <div className="py-8 text-center rounded-xl border border-dashed border-[var(--line)] text-[var(--muted)]">
                暂无通过 Astmora 账号访问的成员记录，开放为在线应用后成员打开即自动出现在此处。
              </div>
            ) : (
              <div className="divide-y divide-[var(--line)] rounded-xl border border-[var(--line)] overflow-hidden">
                {members.map((m) => {
                  const rm = ROLE_META[m.role] ?? ROLE_META.member;
                  const isOwner = m.role === "owner" || m.relation === "owner";
                  const isSelf = actor?.actorId === m.id;
                  return (
                    <div
                      key={m.id}
                      className="px-3.5 py-2.5 flex items-center justify-between gap-3 bg-[var(--panel)]"
                    >
                      <div className="flex items-center gap-2.5 min-w-0">
                        <div className="w-8 h-8 rounded-full bg-[var(--surface-subtle)] border border-[var(--line)] text-[var(--text)] font-semibold text-[11px] flex items-center justify-center shrink-0">
                          {initialsOf(m.displayName || m.handle)}
                        </div>
                        <div className="min-w-0">
                          <div className="flex items-center gap-1.5">
                            <span className="font-medium text-[12.5px] text-[var(--text)] truncate">
                              {m.displayName || m.handle}
                            </span>
                            {isSelf && (
                              <span className="text-[10px] px-1.5 py-0.2 rounded bg-black/5 dark:bg-white/10 text-[var(--muted)]">
                                我
                              </span>
                            )}
                            {isOwner && <Crown className="w-3 h-3 text-amber-500 shrink-0" />}
                          </div>
                          <div className="text-[11px] text-[var(--muted)] truncate">
                            @{m.handle}
                            {m.lastDevice ? ` · ${m.lastDevice}` : ""}
                            {m.lastSeenAt ? ` · 最近活跃 ${formatShortTime(m.lastSeenAt)}` : ""}
                          </div>
                        </div>
                      </div>

                      <div className="shrink-0">
                        {canAdmin && !isOwner && !isSelf ? (
                          <select
                            disabled={busyId === m.id}
                            value={m.role}
                            onChange={(e) =>
                              void handleRoleChange(
                                m,
                                e.target.value as "admin" | "member" | "viewer"
                              )
                            }
                            className="studio-select !h-7 !text-[11.5px]"
                          >
                            <option value="admin">管理员</option>
                            <option value="member">协作成员</option>
                            <option value="viewer">只读访客</option>
                          </select>
                        ) : (
                          <span
                            className={`inline-flex items-center gap-1 px-2 py-0.5 rounded-full border text-[10.5px] font-medium ${rm.cls}`}
                          >
                            {m.role === "viewer" ? (
                              <Eye className="w-3 h-3" />
                            ) : (
                              <Shield className="w-3 h-3" />
                            )}
                            {rm.label}
                          </span>
                        )}
                      </div>
                    </div>
                  );
                })}
              </div>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
