import {
  Cpu,
  Network,
  Pencil,
  Plus,
  RefreshCw,
  RotateCcw,
  Search,
  ShieldAlert,
  Sparkles,
  Trash2,
  UserMinus,
  UserPlus,
} from 'lucide-react'
import { useEffect, useMemo, useState } from 'react'

import {
  fmtTime,
  relTime,
  shortId,
  type AdminDevice,
  type AdminMeshGroup,
} from '../api'
import { Badge, CopyPill, EmptyState, PaginationBar } from './ui'

type DeviceFilter = 'all' | 'online' | 'exit' | 'relay' | 'revoked'
const DEVICE_PAGE_SIZE = 25

export function DevicesPanel({
  devices,
  hubnetSuffix,
  onCopy,
  onRename,
  onEditIp,
  onEditDomain,
  onCompactIps,
  onRevoke,
  onRestore,
  onDelete,
}: {
  devices: AdminDevice[]
  hubnetSuffix: string
  onCopy: (label: string, value: string) => void
  onRename: (device: AdminDevice) => void
  onEditIp: (device: AdminDevice) => void
  onEditDomain: (device: AdminDevice) => void
  onCompactIps: () => void
  onRevoke: (device: AdminDevice) => void
  onRestore: (device: AdminDevice) => void
  onDelete: (device: AdminDevice) => void
}) {
  const [filter, setFilter] = useState<DeviceFilter>('all')
  const [query, setQuery] = useState('')
  const [page, setPage] = useState(1)

  const counts = useMemo(
    () => ({
      all: devices.length,
      online: devices.filter((d) => d.online).length,
      exit: devices.filter((d) => d.advertise_exit).length,
      relay: devices.filter((d) => d.is_relay).length,
      revoked: devices.filter((d) => Boolean(d.revoked_at)).length,
    }),
    [devices],
  )

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase()
    return devices.filter((d) => {
      if (filter === 'online' && !d.online) return false
      if (filter === 'exit' && !d.advertise_exit) return false
      if (filter === 'relay' && !d.is_relay) return false
      if (filter === 'revoked' && !d.revoked_at) return false
      if (q) {
        const hay = [
          d.name,
          d.node_id,
          d.mesh_ip,
          d.mesh_domain,
          d.account_handle,
          d.account_id,
          d.os,
          d.arch,
          ...(d.direct_addrs || []),
        ]
          .join(' ')
          .toLowerCase()
        if (!hay.includes(q)) return false
      }
      return true
    })
  }, [devices, filter, query])

  useEffect(() => {
    setPage(1)
  }, [filter, query])

  const paged = useMemo(
    () => filtered.slice((page - 1) * DEVICE_PAGE_SIZE, page * DEVICE_PAGE_SIZE),
    [filtered, page],
  )

  const chips: Array<{ id: DeviceFilter; label: string; count: number }> = [
    { id: 'all', label: '全部', count: counts.all },
    { id: 'online', label: '在线', count: counts.online },
    { id: 'exit', label: '出口节点', count: counts.exit },
    { id: 'relay', label: '中继节点', count: counts.relay },
    { id: 'revoked', label: '已吊销', count: counts.revoked },
  ]

  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex flex-wrap items-center gap-1.5">
          {chips.map((c) => (
            <button
              key={c.id}
              type="button"
              onClick={() => setFilter(c.id)}
              className={`inline-flex h-8 items-center gap-1.5 rounded-full border px-3 text-xs font-medium transition-colors ${
                filter === c.id
                  ? 'border-brand/40 bg-emerald-500/12 text-brand-text'
                  : 'border-line bg-elevated text-fg-secondary hover:border-line-strong hover:text-fg'
              }`}
            >
              <span>{c.label}</span>
              <span className="font-mono text-[10.5px] opacity-75 tabular-nums">{c.count}</span>
            </button>
          ))}
        </div>

        <div className="flex flex-wrap items-center gap-2">
          <div className="relative">
            <Search className="pointer-events-none absolute top-1/2 left-3 size-3.5 -translate-y-1/2 text-fg-muted" />
            <input
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder="搜索设备名 / IP / 账号 / Node ID…"
              className="h-8 w-60 rounded-xl border border-line bg-elevated pr-3 pl-8 text-xs text-fg outline-none focus:border-brand"
            />
          </div>
          <button
            type="button"
            onClick={onCompactIps}
            className="inline-flex h-8 items-center gap-1.5 rounded-xl border border-line bg-elevated px-3 text-xs font-medium text-fg transition-colors hover:border-line-strong hover:bg-subtle"
          >
            <Sparkles className="size-3.5 text-brand" />
            <span>一键连号整理 IP</span>
          </button>
        </div>
      </div>

      <div className="overflow-hidden rounded-2xl border border-line bg-elevated shadow-[var(--shadow-card)]">
        {filtered.length === 0 ? (
          <EmptyState
            icon={<Cpu className="size-5" />}
            title="没有匹配的设备"
            description="调整筛选条件或等待设备登录接入本 Hub。"
          />
        ) : (
          <>
          <div className="overflow-x-auto">
            <table className="w-full min-w-[920px] border-collapse text-left">
              <thead>
                <tr className="border-b border-line bg-subtle/50 text-[11px] font-medium text-fg-muted">
                  <th className="px-4 py-3">设备 / Node ID</th>
                  <th className="px-4 py-3">状态</th>
                  <th className="px-4 py-3">虚拟 Mesh IP / 私网域名</th>
                  <th className="px-4 py-3">归属账号 &amp; 分组</th>
                  <th className="px-4 py-3">角色能力</th>
                  <th className="px-4 py-3">地址 / 中继</th>
                  <th className="px-4 py-3">最近活跃</th>
                  <th className="px-4 py-3 text-right">操作</th>
                </tr>
              </thead>
              <tbody className="divide-y divide-line text-xs">
                {paged.map((d) => (
                  <tr key={d.node_id} className="transition-colors hover:bg-subtle/35">
                    <td className="px-4 py-3">
                      <div className="font-medium text-fg">{d.name}</div>
                      <div className="mt-1 flex items-center gap-1.5">
                        <CopyPill
                          value={d.node_id}
                          display={shortId(d.node_id)}
                          onCopied={(v) => onCopy('Node ID', v)}
                        />
                        <span className="text-[11px] text-fg-muted">
                          {d.os}
                          {d.arch ? `/${d.arch}` : ''}
                        </span>
                      </div>
                    </td>
                    <td className="px-4 py-3">
                      {d.revoked_at ? (
                        <Badge tone="rose" dot="danger">
                          已吊销
                        </Badge>
                      ) : d.online ? (
                        <Badge tone="jade" dot="on">
                          在线
                        </Badge>
                      ) : (
                        <Badge tone="neutral" dot="off">
                          离线
                        </Badge>
                      )}
                    </td>
                    <td className="px-4 py-3">
                      <div className="space-y-1">
                        {d.mesh_ip ? (
                          <CopyPill
                            value={d.mesh_ip}
                            accent
                            onCopied={(v) => onCopy('Mesh IP', v)}
                          />
                        ) : (
                          <span className="text-fg-muted">-</span>
                        )}
                        {d.mesh_domain && (
                          <div>
                            <CopyPill
                              value={`${d.mesh_domain}.${hubnetSuffix}`}
                              onCopied={(v) => onCopy('私网域名', v)}
                            />
                          </div>
                        )}
                      </div>
                    </td>
                    <td className="px-4 py-3">
                      <div>
                        {d.account_auth_kind === 'password' ? (
                          <Badge tone="jade">@{d.account_handle}</Badge>
                        ) : (
                          <span className="font-mono text-[11px] text-fg-muted">
                            {shortId(d.account_id)}
                          </span>
                        )}
                      </div>
                      {d.groups.length > 0 && (
                        <div className="mt-1.5 flex flex-wrap gap-1">
                          {d.groups.map((g) => (
                            <Badge key={g.id} tone="neutral">
                              {g.name}
                            </Badge>
                          ))}
                        </div>
                      )}
                    </td>
                    <td className="px-4 py-3">
                      <div className="flex flex-wrap gap-1">
                        {d.advertise_exit && <Badge tone="violet">出口 Exit</Badge>}
                        {d.hubnet_allow_inbound && <Badge tone="jade">全局入站</Badge>}
                        {d.is_relay && (
                          <Badge tone="sky">中继 {d.relay_scope || ''}</Badge>
                        )}
                        {d.advertise_routes?.length > 0 && (
                          <Badge tone="amber">子网 {d.advertise_routes.length}</Badge>
                        )}
                        {!d.advertise_exit &&
                          !d.hubnet_allow_inbound &&
                          !d.is_relay &&
                          (!d.advertise_routes || d.advertise_routes.length === 0) && (
                            <span className="text-[11px] text-fg-muted">普通节点</span>
                          )}
                      </div>
                    </td>
                    <td className="px-4 py-3 font-mono text-[11px] text-fg-muted">
                      {(d.direct_addrs || []).slice(0, 2).map((a) => (
                        <div key={a}>{a}</div>
                      ))}
                      {(d.direct_addrs || []).length > 2 && (
                        <div>+{d.direct_addrs.length - 2} 地址</div>
                      )}
                      {d.relay_url && (
                        <div className="max-w-[200px] truncate text-[10.5px]">
                          Relay: {d.relay_url}
                        </div>
                      )}
                    </td>
                    <td className="px-4 py-3">
                      <div className="text-fg">{relTime(d.last_seen_at)}</div>
                      <div className="text-[11px] text-fg-muted">{fmtTime(d.last_seen_at)}</div>
                    </td>
                    <td className="px-4 py-3">
                      <div className="flex justify-end gap-1.5">
                        {d.revoked_at ? (
                          <button
                            type="button"
                            onClick={() => onRestore(d)}
                            className="inline-flex h-7 items-center gap-1 rounded-lg border border-line bg-subtle px-2.5 text-[11px] font-medium text-fg hover:border-line-strong"
                          >
                            <RotateCcw className="size-3" />
                            <span>恢复</span>
                          </button>
                        ) : (
                          <>
                            <button
                              type="button"
                              onClick={() => onRename(d)}
                              className="inline-flex h-7 items-center gap-1 rounded-lg border border-line bg-subtle px-2.5 text-[11px] font-medium text-fg hover:border-line-strong"
                            >
                              <Pencil className="size-3" />
                              <span>改名</span>
                            </button>
                            <button
                              type="button"
                              onClick={() => onEditIp(d)}
                              className="inline-flex h-7 items-center gap-1 rounded-lg border border-line bg-subtle px-2.5 text-[11px] font-medium text-fg hover:border-line-strong"
                            >
                              <Pencil className="size-3" />
                              <span>改 IP</span>
                            </button>
                            <button
                              type="button"
                              onClick={() => onEditDomain(d)}
                              className="inline-flex h-7 items-center gap-1 rounded-lg border border-line bg-subtle px-2.5 text-[11px] font-medium text-fg hover:border-line-strong"
                            >
                              <Pencil className="size-3" />
                              <span>改域名</span>
                            </button>
                            <button
                              type="button"
                              onClick={() => onRevoke(d)}
                              className="inline-flex h-7 items-center gap-1 rounded-lg border border-amber-500/25 bg-amber-500/10 px-2.5 text-[11px] font-medium text-amber-700 hover:bg-amber-500/20 dark:text-amber-300"
                            >
                              <ShieldAlert className="size-3" />
                              <span>吊销</span>
                            </button>
                          </>
                        )}
                        <button
                          type="button"
                          onClick={() => onDelete(d)}
                          className="inline-flex h-7 items-center gap-1 rounded-lg border border-rose-500/25 bg-rose-500/10 px-2 text-[11px] font-medium text-rose-600 hover:bg-rose-500/20 dark:text-rose-300"
                          title="彻底删除设备"
                        >
                          <Trash2 className="size-3" />
                        </button>
                      </div>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
          <PaginationBar
            total={filtered.length}
            page={page}
            pageSize={DEVICE_PAGE_SIZE}
            onPageChange={setPage}
          />
          </>
        )}
      </div>
    </div>
  )
}

export function GroupsPanel({
  groups,
  devices,
  onCopy,
  onCreateGroup,
  onRotateInvite,
  onAddMember,
  onRemoveMember,
  onDeleteGroup,
}: {
  groups: AdminMeshGroup[]
  devices: AdminDevice[]
  onCopy: (label: string, value: string) => void
  onCreateGroup: () => void
  onRotateInvite: (group: AdminMeshGroup) => void
  onAddMember: (groupId: string, nodeId: string) => void
  onRemoveMember: (group: AdminMeshGroup, nodeId: string, memberName: string) => void
  onDeleteGroup: (group: AdminMeshGroup) => void
}) {
  const [selectedAdd, setSelectedAdd] = useState<Record<string, string>>({})
  const activeDevices = useMemo(() => devices.filter((d) => !d.revoked_at), [devices])

  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <p className="text-xs text-fg-secondary">
          每个注册账号自动拥有专属默认组网分组；管理员也可创建自定义分组或刷新固定邀请码。
        </p>
        <button
          type="button"
          onClick={onCreateGroup}
          className="inline-flex h-8 items-center gap-1.5 rounded-xl bg-cta px-3.5 text-xs font-semibold text-cta-fg transition-opacity hover:opacity-90"
        >
          <Plus className="size-3.5" />
          <span>新建自定义分组</span>
        </button>
      </div>

      {groups.length === 0 ? (
        <div className="rounded-2xl border border-line bg-elevated shadow-[var(--shadow-card)]">
          <EmptyState
            icon={<Network className="size-5" />}
            title="暂无 Mesh 分组"
            description="用户注册账号或管理员创建自定义分组后将显示在此处。"
          />
        </div>
      ) : (
        <div className="space-y-4">
          {groups.map((g) => {
            const members = g.members || []
            const memberIds = new Set(members.map((m) => m.node_id))
            const onlineCnt = members.filter((m) => m.online).length
            const addable = activeDevices.filter((d) => !memberIds.has(d.node_id))
            const chosenNodeId = selectedAdd[g.id] || addable[0]?.node_id || ''

            return (
              <div
                key={g.id}
                className="rounded-2xl border border-line bg-elevated p-5 shadow-[var(--shadow-card)]"
              >
                <div className="flex flex-wrap items-start justify-between gap-3">
                  <div>
                    <div className="flex flex-wrap items-center gap-2">
                      <h3 className="text-sm font-semibold text-fg">{g.name}</h3>
                      {g.is_account_default ? (
                        <Badge tone="jade">账号专属组</Badge>
                      ) : (
                        <Badge tone="sky">自定义组</Badge>
                      )}
                      <Badge tone="neutral">
                        在线 {onlineCnt} / {members.length}
                      </Badge>
                    </div>
                    <div className="mt-1 font-mono text-[11px] text-fg-muted">
                      {g.id}
                      {g.description ? ` · ${g.description}` : ''}
                    </div>
                  </div>
                  <div className="flex items-center gap-2">
                    <button
                      type="button"
                      onClick={() => onRotateInvite(g)}
                      className="inline-flex h-7 items-center gap-1.5 rounded-lg border border-line bg-subtle px-2.5 text-[11px] font-medium text-fg hover:border-line-strong"
                    >
                      <RefreshCw className="size-3" />
                      <span>刷新邀请码</span>
                    </button>
                    {!g.is_account_default && (
                      <button
                        type="button"
                        onClick={() => onDeleteGroup(g)}
                        className="inline-flex h-7 items-center gap-1 rounded-lg border border-rose-500/25 bg-rose-500/10 px-2.5 text-[11px] font-medium text-rose-600 hover:bg-rose-500/20 dark:text-rose-300"
                      >
                        <Trash2 className="size-3" />
                        <span>解散</span>
                      </button>
                    )}
                  </div>
                </div>

                <div className="mt-3.5 flex flex-wrap items-center gap-2.5 rounded-xl border border-line bg-subtle/50 px-3.5 py-2.5 text-xs">
                  <span className="text-fg-secondary">固定邀请码</span>
                  {g.active_invite?.code ? (
                    <CopyPill
                      value={g.active_invite.code}
                      accent
                      onCopied={(v) => onCopy('固定邀请码', v)}
                    />
                  ) : (
                    <span className="text-fg-muted">暂无明文固定邀请码（可点击刷新生成）</span>
                  )}
                  {g.active_invite && (
                    <span className="text-[11px] text-fg-muted">
                      已使用 {g.active_invite.used_count ?? 0} 次
                    </span>
                  )}
                </div>

                {members.length > 0 ? (
                  <div className="mt-3.5 grid grid-cols-1 gap-2 sm:grid-cols-2 lg:grid-cols-3">
                    {members.map((m) => {
                      const display = m.device_name || m.name || shortId(m.node_id)
                      return (
                        <div
                          key={m.node_id}
                          className="flex items-center justify-between gap-2 rounded-xl border border-line bg-bg/60 px-3 py-2.5"
                        >
                          <div className="min-w-0">
                            <div className="flex items-center gap-1.5">
                              <span
                                className={`size-1.5 shrink-0 rounded-full ${
                                  m.online
                                    ? 'bg-emerald-500 shadow-[0_0_6px_rgba(16,185,129,0.75)]'
                                    : 'bg-fg-muted/50'
                                }`}
                              />
                              <span className="truncate text-xs font-medium text-fg">
                                {display}
                              </span>
                              <Badge tone="neutral">{m.role}</Badge>
                            </div>
                            <div className="mt-0.5 truncate font-mono text-[11px] text-fg-muted">
                              {m.mesh_ip || '-'} · {shortId(m.node_id)}
                            </div>
                          </div>
                          <button
                            type="button"
                            onClick={() => onRemoveMember(g, m.node_id, display)}
                            title="移出分组"
                            className="inline-flex size-7 shrink-0 items-center justify-center rounded-lg border border-transparent text-fg-muted transition-colors hover:border-rose-500/25 hover:bg-rose-500/10 hover:text-rose-500"
                          >
                            <UserMinus className="size-3.5" />
                          </button>
                        </div>
                      )
                    })}
                  </div>
                ) : (
                  <div className="mt-3 text-xs text-fg-muted">暂无成员</div>
                )}

                {addable.length > 0 && (
                  <div className="mt-4 flex flex-wrap items-center gap-2 border-t border-dashed border-line pt-3.5">
                    <select
                      value={chosenNodeId}
                      onChange={(e) =>
                        setSelectedAdd((prev) => ({ ...prev, [g.id]: e.target.value }))
                      }
                      className="h-8 max-w-xs rounded-lg border border-line bg-bg px-2.5 text-xs text-fg outline-none focus:border-brand"
                    >
                      {addable.map((d) => (
                        <option key={d.node_id} value={d.node_id}>
                          {d.name} ({d.mesh_ip || shortId(d.node_id)})
                        </option>
                      ))}
                    </select>
                    <button
                      type="button"
                      disabled={!chosenNodeId}
                      onClick={() => chosenNodeId && onAddMember(g.id, chosenNodeId)}
                      className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-line-strong bg-subtle px-3 text-xs font-medium text-fg hover:bg-elevated disabled:opacity-50"
                    >
                      <UserPlus className="size-3.5 text-brand" />
                      <span>加入分组</span>
                    </button>
                  </div>
                )}
              </div>
            )
          })}
        </div>
      )}
    </div>
  )
}
