import { useNavigate } from '@tanstack/react-router'
import {
  Activity,
  Check,
  ChevronsUpDown,
  Laptop,
  Link2,
  Plus,
  RefreshCw,
  Server,
  Settings,
} from 'lucide-react'
import { useCallback, useEffect, useRef, useState } from 'react'
import { createPortal } from 'react-dom'

import { Tooltip, TooltipContent, TooltipTrigger } from '@/components/ui/tooltip'
import {
  activeSpaceSummary,
  exchangePairingUri,
  fetchMeshStatus,
  HOSTS_UPDATED_EVENT,
  isTauriDesktop,
  listMeshNodes,
  listSavedHosts,
  OPEN_SPACE_SWITCHER_EVENT,
  probeBestEndpoint,
  saveHostProfile,
  SPACE_SWITCHED_EVENT,
  switchToLocalSpace,
  switchToMeshNode,
  switchToSavedHost,
  type ActiveSpaceSummary,
  type MeshNodeSummary,
  type MeshStatusView,
  type SavedHostProfile,
} from '@/server-base'

function hostMonogram(name: string): string {
  const clean = name.trim()
  if (!clean) return 'DM'
  const chars = Array.from(clean)
  return chars.slice(0, 2).join('').toUpperCase()
}

export function RemoteSpaceBanner() {
  const [space, setSpace] = useState<ActiveSpaceSummary>(() => activeSpaceSummary())
  const [switchingBack, setSwitchingBack] = useState(false)

  useEffect(() => {
    const sync = () => setSpace(activeSpaceSummary())
    window.addEventListener(SPACE_SWITCHED_EVENT, sync)
    window.addEventListener(HOSTS_UPDATED_EVENT, sync)
    return () => {
      window.removeEventListener(SPACE_SWITCHED_EVENT, sync)
      window.removeEventListener(HOSTS_UPDATED_EVENT, sync)
    }
  }, [])

  if (!space.isRemote) return null

  return (
    <div
      className="flex h-7 shrink-0 items-center justify-between gap-2 border-b border-brand/25 bg-brand/10 px-3 text-xs text-foreground"
      role="status"
      aria-label="当前接入模式主机"
    >
      <div className="flex min-w-0 items-center gap-2">
        <span className="size-1.5 shrink-0 rounded-full bg-status-online" />
        <span className="truncate font-medium">
          接入模式 · 已连入主机：{space.name}（本机全盘与 ACP 已挂载）
        </span>
        {space.url && (
          <span className="hidden truncate font-mono text-[11px] text-muted-foreground sm:inline">
            {space.url}
          </span>
        )}
      </div>
      <div className="flex shrink-0 items-center gap-1.5">
        <button
          type="button"
          onClick={() => window.dispatchEvent(new CustomEvent(OPEN_SPACE_SWITCHER_EVENT))}
          className="rounded border border-border bg-background/80 px-2 py-0.5 text-[11px] text-foreground transition-colors hover:bg-background"
        >
          切换主机
        </button>
        <button
          type="button"
          disabled={switchingBack}
          onClick={() => {
            setSwitchingBack(true)
            void switchToLocalSpace()
              .catch(() => {
                window.dispatchEvent(new CustomEvent(OPEN_SPACE_SWITCHER_EVENT))
              })
              .finally(() => setSwitchingBack(false))
          }}
          className="rounded border border-brand/40 bg-brand/15 px-2 py-0.5 text-[11px] font-medium text-brand transition-colors hover:bg-brand/25 disabled:opacity-50"
        >
          {switchingBack ? '切换中…' : '切回主机模式'}
        </button>
      </div>
    </div>
  )
}

export function HostSpaceSwitcher({
  variant,
  onAfterSelect,
}: {
  variant: 'rail' | 'drawer' | 'statusbar'
  onAfterSelect?: () => void
}) {
  const navigate = useNavigate()
  const [open, setOpen] = useState(false)
  const [hosts, setHosts] = useState<SavedHostProfile[]>(() => listSavedHosts())
  const [space, setSpace] = useState<ActiveSpaceSummary>(() => activeSpaceSummary())
  const [probingAll, setProbingAll] = useState(false)
  const [switchingKey, setSwitchingKey] = useState('')
  const [pasteOpen, setPasteOpen] = useState(false)
  const [pairUriDraft, setPairUriDraft] = useState('')
  const [aliasDraft, setAliasDraft] = useState('')
  const [pairing, setPairing] = useState(false)
  const [error, setError] = useState('')
  const [meshStatus, setMeshStatus] = useState<MeshStatusView | null>(null)
  const [meshNodes, setMeshNodes] = useState<MeshNodeSummary[]>([])

  const triggerRef = useRef<HTMLButtonElement | null>(null)
  const panelRef = useRef<HTMLDivElement | null>(null)

  const syncFromStore = useCallback(() => {
    setHosts(listSavedHosts())
    setSpace(activeSpaceSummary())
  }, [])

  useEffect(() => {
    window.addEventListener(HOSTS_UPDATED_EVENT, syncFromStore)
    window.addEventListener(SPACE_SWITCHED_EVENT, syncFromStore)
    const onOpen = () => {
      syncFromStore()
      setError('')
      setOpen(true)
    }
    window.addEventListener(OPEN_SPACE_SWITCHER_EVENT, onOpen)
    return () => {
      window.removeEventListener(HOSTS_UPDATED_EVENT, syncFromStore)
      window.removeEventListener(SPACE_SWITCHED_EVENT, syncFromStore)
      window.removeEventListener(OPEN_SPACE_SWITCHER_EVENT, onOpen)
    }
  }, [syncFromStore])

  const probeAllHosts = useCallback(async () => {
    const current = listSavedHosts()
    setProbingAll(true)
    try {
      const [status, nodes] = await Promise.all([
        fetchMeshStatus().catch(() => null),
        listMeshNodes().catch(() => []),
      ])
      if (status) setMeshStatus(status)
      setMeshNodes(nodes)

      const directHosts = current.filter((h) => h.transport !== 'mesh' && h.endpoints.length > 0)
      await Promise.all(
        directHosts.map(async (host) => {
          const probed = await probeBestEndpoint(host.endpoints, 1800, host.daemonId)
          if (probed.best) {
            saveHostProfile({
              ...host,
              activeUrl: probed.best.endpoint.url,
              lastLatencyMs: probed.best.latencyMs,
              updatedAt: new Date().toISOString(),
            })
          }
        }),
      )
      setHosts(listSavedHosts())
      setSpace(activeSpaceSummary())
    } finally {
      setProbingAll(false)
    }
  }, [])

  useEffect(() => {
    if (!open) return
    void probeAllHosts()

    const onPointerDown = (event: MouseEvent) => {
      const target = event.target as Node | null
      if (!target) return
      if (panelRef.current?.contains(target) || triggerRef.current?.contains(target)) {
        return
      }
      setOpen(false)
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        setOpen(false)
      }
    }
    window.addEventListener('mousedown', onPointerDown)
    window.addEventListener('keydown', onKeyDown)
    return () => {
      window.removeEventListener('mousedown', onPointerDown)
      window.removeEventListener('keydown', onKeyDown)
    }
  }, [open, probeAllHosts])

  const handleSelectLocal = async () => {
    setSwitchingKey('__local__')
    setError('')
    try {
      await switchToLocalSpace()
      setOpen(false)
      onAfterSelect?.()
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setSwitchingKey('')
    }
  }

  const handleSelectHost = async (host: SavedHostProfile) => {
    setSwitchingKey(host.daemonId)
    setError('')
    try {
      await switchToSavedHost(host)
      setOpen(false)
      onAfterSelect?.()
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setSwitchingKey('')
    }
  }

  const handleSelectMeshNode = async (node: MeshNodeSummary) => {
    setSwitchingKey(node.node_id)
    setError('')
    try {
      await switchToMeshNode({
        nodeId: node.node_id,
        name: node.name,
        hubUrl: meshStatus?.hub_url,
      })
      setOpen(false)
      onAfterSelect?.()
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setSwitchingKey('')
    }
  }

  const savedNodeIds = new Set(hosts.map((h) => h.nodeId).filter(Boolean))
  const unpinnedMeshNodes = meshNodes.filter(
    (n) =>
      n.node_id !== meshStatus?.node_id &&
      !savedNodeIds.has(n.node_id) &&
      (n.relation === 'self' || n.scopes.includes('workbench')),
  )

  const handlePairAndSwitch = async () => {
    const raw = pairUriDraft.trim()
    if (!raw) return
    setPairing(true)
    setError('')
    try {
      const saved = await exchangePairingUri(raw, { alias: aliasDraft })
      await switchToSavedHost(saved)
      setPairUriDraft('')
      setAliasDraft('')
      setPasteOpen(false)
      setOpen(false)
      onAfterSelect?.()
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setPairing(false)
    }
  }

  const popover =
    open && typeof document !== 'undefined'
      ? createPortal(
          <div
            ref={panelRef}
            role="dialog"
            aria-label="主机空间切换器"
            className={
              variant === 'statusbar'
                ? 'fixed bottom-8 left-2 z-50 w-80 max-w-[calc(100vw-1rem)] rounded-lg border border-border bg-card shadow-xl'
                : 'fixed left-3 right-3 top-14 z-50 w-auto rounded-lg border border-border bg-card shadow-lg sm:left-16 sm:right-auto sm:top-2 sm:w-80'
            }
          >
            <div className="flex items-center justify-between border-b border-border px-3 py-2.5">
              <div className="min-w-0">
                <p className="text-xs font-medium text-foreground">主机模式 / 接入模式</p>
                <p className="truncate text-[11px] text-muted-foreground">
                  选本机作为中枢，或接入远程主机并挂载本机全盘与 ACP
                </p>
              </div>
              <button
                type="button"
                disabled={probingAll || hosts.length === 0}
                onClick={() => void probeAllHosts()}
                title="检测全部主机连通性与延迟"
                className="inline-flex size-6 shrink-0 items-center justify-center rounded border border-border bg-background text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-40"
              >
                <RefreshCw size={12} className={probingAll ? 'animate-spin' : ''} />
              </button>
            </div>

            <div className="max-h-72 space-y-1 overflow-y-auto p-2">
              <button
                type="button"
                disabled={Boolean(switchingKey)}
                onClick={() => void handleSelectLocal()}
                className={`flex w-full items-center gap-2.5 rounded-md px-2.5 py-2 text-left text-xs transition-colors ${
                  !space.isRemote
                    ? 'bg-brand/12 text-foreground'
                    : 'text-foreground hover:bg-muted'
                }`}
              >
                <span className="inline-flex size-7 shrink-0 items-center justify-center rounded-md border border-border bg-background text-foreground">
                  <Laptop size={14} strokeWidth={1.6} />
                </span>
                <div className="min-w-0 flex-1">
                  <div className="flex items-center gap-1.5">
                    <span className="truncate font-medium">主机模式（本机中枢）</span>
                    <span className="rounded bg-muted px-1 py-0.5 text-[10px] text-muted-foreground">
                      主机
                    </span>
                  </div>
                  <p className="truncate font-mono text-[11px] text-muted-foreground">
                    {isTauriDesktop()
                      ? '127.0.0.1 本机 Daemon'
                      : typeof window !== 'undefined' && window.location?.host
                        ? `${window.location.host}（当前站点主机）`
                        : '当前站点主机'}
                  </p>
                </div>
                {switchingKey === '__local__' ? (
                  <RefreshCw size={13} className="shrink-0 animate-spin text-muted-foreground" />
                ) : !space.isRemote ? (
                  <Check size={14} className="shrink-0 text-brand" />
                ) : null}
              </button>

              {hosts.length > 0 && (
                <div className="px-1 pt-1.5 text-[10px] font-medium text-muted-foreground">
                  接入远程主机（{hosts.length}）
                </div>
              )}

              {hosts.map((host) => {
                const isActive =
                  space.isRemote &&
                  (space.daemonId === host.daemonId ||
                    (Boolean(host.nodeId) && space.host?.nodeId === host.nodeId) ||
                    (Boolean(host.activeUrl) && space.url === host.activeUrl))
                const isMesh = host.transport === 'mesh' || Boolean(host.nodeId)
                return (
                  <button
                    key={host.daemonId}
                    type="button"
                    disabled={Boolean(switchingKey)}
                    onClick={() => void handleSelectHost(host)}
                    className={`flex w-full items-center gap-2.5 rounded-md px-2.5 py-2 text-left text-xs transition-colors ${
                      isActive ? 'bg-brand/12 text-foreground' : 'text-foreground hover:bg-muted'
                    }`}
                  >
                    <span
                      className={`inline-flex size-7 shrink-0 items-center justify-center rounded-md border text-[11px] font-semibold ${
                        isActive
                          ? 'border-brand/40 bg-brand text-white'
                          : 'border-border bg-background text-foreground'
                      }`}
                    >
                      {hostMonogram(host.name)}
                    </span>
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-1.5">
                        <span className="truncate font-medium">{host.name}</span>
                        {isMesh && (
                          <span className="rounded border border-emerald-500/30 bg-emerald-500/10 px-1 py-0.5 text-[9px] text-emerald-500">
                            Mesh
                          </span>
                        )}
                        {typeof host.lastLatencyMs === 'number' && (
                          <span className="inline-flex items-center gap-0.5 rounded bg-muted px-1 py-0.5 text-[10px] tabular-nums text-muted-foreground">
                            <Activity size={9} />
                            {host.lastLatencyMs}ms
                          </span>
                        )}
                      </div>
                      <p className="truncate font-mono text-[11px] text-muted-foreground">
                        {host.activeUrl || (host.nodeId ? `mesh:${host.nodeId.slice(0, 14)}…` : '')}
                      </p>
                    </div>
                    {switchingKey === host.daemonId ? (
                      <RefreshCw size={13} className="shrink-0 animate-spin text-muted-foreground" />
                    ) : isActive ? (
                      <Check size={14} className="shrink-0 text-brand" />
                    ) : null}
                  </button>
                )
              })}

              {unpinnedMeshNodes.length > 0 && (
                <div className="px-1 pt-1.5 text-[10px] font-medium text-muted-foreground">
                  Astmora Mesh 自动发现（{unpinnedMeshNodes.length}）
                </div>
              )}

              {unpinnedMeshNodes.map((node) => {
                const isActive = space.isRemote && space.host?.nodeId === node.node_id
                return (
                  <button
                    key={node.node_id}
                    type="button"
                    disabled={Boolean(switchingKey)}
                    onClick={() => void handleSelectMeshNode(node)}
                    className={`flex w-full items-center gap-2.5 rounded-md px-2.5 py-2 text-left text-xs transition-colors ${
                      isActive ? 'bg-brand/12 text-foreground' : 'text-foreground hover:bg-muted'
                    }`}
                  >
                    <span
                      className={`inline-flex size-7 shrink-0 items-center justify-center rounded-md border text-[11px] font-semibold ${
                        isActive
                          ? 'border-brand/40 bg-brand text-white'
                          : 'border-border bg-background text-foreground'
                      }`}
                    >
                      {hostMonogram(node.name)}
                    </span>
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-1.5">
                        <span className="truncate font-medium">{node.name}</span>
                        <span className="rounded border border-emerald-500/30 bg-emerald-500/10 px-1 py-0.5 text-[9px] text-emerald-500">
                          {node.relation === 'self'
                            ? '同账号'
                            : node.relation === 'group_peer'
                              ? '协作群'
                              : 'Mesh'}
                        </span>
                      </div>
                      <p className="truncate font-mono text-[11px] text-muted-foreground">
                        {node.node_id.slice(0, 16)}… · {node.online ? '在线' : '离线'}
                      </p>
                    </div>
                    {switchingKey === node.node_id ? (
                      <RefreshCw size={13} className="shrink-0 animate-spin text-muted-foreground" />
                    ) : isActive ? (
                      <Check size={14} className="shrink-0 text-brand" />
                    ) : null}
                  </button>
                )
              })}

              {hosts.length === 0 && unpinnedMeshNodes.length === 0 && (
                <p className="px-2 py-2 text-[11px] text-muted-foreground">
                  暂无已配对主机。在主机电脑 A 运行 <span className="font-mono">astmora pair</span>
                  ，再粘贴配对码即可接入。
                </p>
              )}
            </div>

            <div className="border-t border-border p-2">
              <button
                type="button"
                onClick={() => {
                  setPasteOpen((v) => !v)
                  setError('')
                }}
                className="flex w-full items-center gap-1.5 rounded-md px-2 py-1.5 text-xs text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
              >
                <Plus size={13} />
                <span>粘贴配对码接入主机</span>
              </button>

              {pasteOpen && (
                <div className="mt-1.5 space-y-1.5 rounded-md border border-border bg-background p-2">
                  <textarea
                    rows={2}
                    value={pairUriDraft}
                    onChange={(e) => setPairUriDraft(e.target.value)}
                    placeholder="astmora://mesh-pair?hub=...&node=...&code=... 或 astmora://pair?..."
                    className="w-full rounded border border-border bg-card px-2 py-1 font-mono text-[11px] text-foreground outline-none focus:border-brand"
                  />
                  <div className="flex gap-1.5">
                    <input
                      type="text"
                      value={aliasDraft}
                      onChange={(e) => setAliasDraft(e.target.value)}
                      placeholder="主机别名（可选）"
                      className="h-7 min-w-0 flex-1 rounded border border-border bg-card px-2 text-xs text-foreground outline-none focus:border-brand"
                    />
                    <button
                      type="button"
                      disabled={pairing || !pairUriDraft.trim()}
                      onClick={() => void handlePairAndSwitch()}
                      className="inline-flex h-7 shrink-0 items-center gap-1 rounded bg-brand px-2.5 text-[11px] font-medium text-white transition-colors hover:bg-brand/90 disabled:opacity-50"
                    >
                      {pairing ? <RefreshCw size={11} className="animate-spin" /> : <Link2 size={11} />}
                      <span>{pairing ? '配对中' : '配对并接入'}</span>
                    </button>
                  </div>
                </div>
              )}

              {error && <p className="mt-1.5 px-1 text-[11px] text-destructive">{error}</p>}

              <button
                type="button"
                onClick={() => {
                  setOpen(false)
                  onAfterSelect?.()
                  void navigate({ to: '/settings', search: { tab: 'devices' } })
                }}
                className="mt-1 flex w-full items-center gap-1.5 rounded-md px-2 py-1.5 text-xs text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
              >
                <Settings size={13} />
                <span>设备管理与主机配对</span>
              </button>
            </div>
          </div>,
          document.body,
        )
      : null

  if (variant === 'statusbar') {
    return (
      <>
        <button
          ref={triggerRef}
          type="button"
          onClick={() => setOpen((v) => !v)}
          aria-expanded={open}
          aria-label={`当前空间：${space.name || '本机'}（点击切换主机）`}
          title={
            space.isRemote
              ? `当前已连入远端主机：${space.name}${space.url ? ` (${space.url})` : ''}，点击切换主机`
              : `当前主机：${space.name || '本机'}，点击切换或添加主机`
          }
          className={`inline-flex h-5 max-w-[190px] items-center gap-1.5 rounded px-1.5 text-[11px] leading-none transition-colors ${
            space.isRemote
              ? 'bg-brand/15 font-medium text-brand hover:bg-brand/25'
              : 'text-foreground/85 hover:bg-sidebar-accent hover:text-foreground'
          }`}
        >
          <span
            className={`size-1.5 shrink-0 rounded-full ${
              space.isRemote ? 'bg-brand' : 'bg-status-online'
            }`}
            aria-hidden
          />
          {space.isRemote || hosts.length > 0 ? (
            <Server size={11} strokeWidth={1.7} className="shrink-0 opacity-80" />
          ) : (
            <Laptop size={11} strokeWidth={1.7} className="shrink-0 opacity-80" />
          )}
          <span className="truncate">
            {space.isRemote ? `接入 · ${space.name}` : space.name || '本机'}
          </span>
        </button>
        {popover}
      </>
    )
  }

  if (variant === 'drawer') {
    return (
      <>
        <div className="border-b border-sidebar-border px-2 py-2">
          <button
            ref={triggerRef}
            type="button"
            onClick={() => setOpen((v) => !v)}
            className="flex w-full items-center gap-2 rounded-md border border-sidebar-border bg-background/70 px-2.5 py-1.5 text-left text-xs transition-colors hover:bg-sidebar-accent"
          >
            <span
              className={`inline-flex size-6 shrink-0 items-center justify-center rounded text-[11px] font-semibold ${
                space.isRemote
                  ? 'bg-brand text-white'
                  : 'border border-border bg-card text-foreground'
              }`}
            >
              {space.isRemote ? hostMonogram(space.name) : <Laptop size={13} />}
            </span>
            <div className="min-w-0 flex-1">
              <div className="flex items-center gap-1.5">
                <span className="truncate font-medium text-foreground">{space.name}</span>
                <span
                  className={`size-1.5 shrink-0 rounded-full ${
                    space.isRemote ? 'bg-status-online' : 'bg-muted-foreground/60'
                  }`}
                />
              </div>
              <p className="truncate font-mono text-[10px] text-muted-foreground">
                {space.isRemote
                  ? space.url
                  : isTauriDesktop()
                    ? '主机模式 · 127.0.0.1 · 点击切换'
                    : `主机模式 · ${typeof window !== 'undefined' && window.location?.host ? window.location.host : '当前站点'} · 点击切换`}
              </p>
            </div>
            <ChevronsUpDown size={13} className="shrink-0 text-muted-foreground" />
          </button>
        </div>
        {popover}
      </>
    )
  }

  return (
    <>
      <Tooltip>
        <TooltipTrigger asChild>
          <button
            ref={triggerRef}
            type="button"
            aria-label={`当前空间：${space.name}（点击切换）`}
            onClick={() => setOpen((v) => !v)}
            className={`relative mt-1 inline-flex size-9 items-center justify-center rounded-lg border text-xs font-semibold transition-colors ${
              space.isRemote
                ? 'border-brand/50 bg-brand/15 text-brand hover:bg-brand/25'
                : 'border-sidebar-border bg-background/60 text-muted-foreground hover:bg-sidebar-accent hover:text-foreground'
            }`}
          >
            {space.isRemote ? (
              <span>{hostMonogram(space.name)}</span>
            ) : hosts.length > 0 ? (
              <Server size={16} strokeWidth={1.6} />
            ) : (
              <Laptop size={16} strokeWidth={1.6} />
            )}
            <span
              className={`absolute bottom-1 end-1 size-1.5 rounded-full ${
                space.isRemote ? 'bg-status-online' : 'bg-muted-foreground/55'
              }`}
            />
          </button>
        </TooltipTrigger>
        <TooltipContent side="right" sideOffset={8}>
          {space.isRemote ? `当前空间：${space.name}（${space.url}）` : '当前空间：本机（点击切换远程主机）'}
        </TooltipContent>
      </Tooltip>
      {popover}
    </>
  )
}
