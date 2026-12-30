import { ChevronDown, Cloud, Laptop, RefreshCw, Shield, Zap } from 'lucide-react'
import { useEffect, useState } from 'react'

import {
  fetchDesktopConnectionState,
  fetchMeshStatus,
  getConnectionProfile,
  isLoopbackUrl,
  isTauriDesktop,
  listMeshNodes,
  notifySpaceSwitched,
  SPACE_SWITCHED_EVENT,
  switchDesktopConnectionMode,
  switchToMeshNode,
  type ConnectionMode,
  type DesktopConnectionState,
  type MeshNodeSummary,
} from '@/server-base'

export function ConnectionModeCard() {
  const desktop = isTauriDesktop()
  const stored = getConnectionProfile()
  const [mode, setMode] = useState<ConnectionMode>(stored?.mode ?? 'local')
  const [localUrl, setLocalUrl] = useState(
    stored?.localUrl ?? (desktop ? 'http://127.0.0.1:8000' : ''),
  )
  const [serverUrl, setServerUrl] = useState(stored?.serverUrl ?? '')
  const [workspace, setWorkspace] = useState(stored?.workspace ?? '')
  const [readOnly, setReadOnly] = useState(stored?.readOnly ?? false)
  const [desktopState, setDesktopState] = useState<DesktopConnectionState | null>(null)
  const [showAdvanced, setShowAdvanced] = useState(false)
  const [saving, setSaving] = useState(false)
  const [message, setMessage] = useState('')
  const [error, setError] = useState('')
  const [meshNodes, setMeshNodes] = useState<MeshNodeSummary[]>([])
  const [meshSelfId, setMeshSelfId] = useState('')

  useEffect(() => {
    const syncState = () => {
      const nextStored = getConnectionProfile()
      setMode(nextStored?.mode ?? 'local')
      setLocalUrl(nextStored?.localUrl ?? (desktop ? 'http://127.0.0.1:8000' : ''))
      setServerUrl(nextStored?.serverUrl ?? '')
      setWorkspace(nextStored?.workspace ?? '')
      setReadOnly(nextStored?.readOnly ?? false)
      void fetchMeshStatus()
        .then((status) => {
          setMeshSelfId(status.node_id)
          if (status.status === 'ready') {
            return listMeshNodes().then((nodes) =>
              setMeshNodes(nodes.filter((n) => n.node_id !== status.node_id)),
            )
          }
          setMeshNodes([])
          return undefined
        })
        .catch(() => undefined)
      if (!desktop) return
      void fetchDesktopConnectionState().then((state) => {
        if (!state) return
        setDesktopState(state)
        setMode(state.mode)
        setLocalUrl(state.local_url)
        setServerUrl(state.server_url)
        setWorkspace(state.workspace ?? '')
        setReadOnly(state.read_only)
      })
    }
    syncState()
    window.addEventListener(SPACE_SWITCHED_EVENT, syncState)
    return () => window.removeEventListener(SPACE_SWITCHED_EVENT, syncState)
  }, [desktop])

  const apply = async (nextMode: ConnectionMode) => {
    const trimmedServerUrl = serverUrl.trim()
    const trimmedLocalUrl = localUrl.trim()
    if (
      nextMode === 'server' &&
      (!trimmedServerUrl ||
        (!trimmedServerUrl.startsWith('http://') && !trimmedServerUrl.startsWith('https://')))
    ) {
      setShowAdvanced(true)
      setMessage('')
      setError('请先填写有效的目标主机地址（以 http:// 或 https:// 开头），或通过配对码接入主机')
      return
    }
    setSaving(true)
    setError('')
    setMessage('')
    try {
      const keepMeshIdentity =
        nextMode === 'server' &&
        Boolean(trimmedServerUrl) &&
        isLoopbackUrl(trimmedServerUrl) &&
        trimmedServerUrl !== trimmedLocalUrl
      const updated = await switchDesktopConnectionMode({
        mode: nextMode,
        server_url: trimmedServerUrl,
        local_url: trimmedLocalUrl,
        workspace: workspace.trim(),
        read_only: readOnly,
        ...(keepMeshIdentity ? {} : { mesh_node_id: '', mesh_hub_url: '' }),
      })
      setMode(nextMode)
      if (updated) {
        setDesktopState(updated)
      }
      setMessage(
        nextMode === 'local'
          ? '已切回「主机模式（本机中枢）」'
          : '已进入「接入模式」（已挂载本机全盘与 ACP 到目标主机）',
      )
      notifySpaceSwitched()
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setSaving(false)
    }
  }

  const availableLocalAcps = (desktopState?.local_acp_agents ?? []).filter((a) => a.available)
  const originLabel =
    typeof window !== 'undefined' && window.location?.origin
      ? `${window.location.origin}（当前站点）`
      : '当前站点'
  const activeAddress =
    mode === 'local' ? localUrl || originLabel : serverUrl || '未填写目标主机地址'

  return (
    <section className="space-y-3" aria-label="运行模式与本地 ACP 节点">
      <div className="flex flex-col gap-1">
        <h2 className="text-sm font-medium text-foreground">运行模式</h2>
        <p className="text-xs text-muted-foreground">
          「主机模式」在本机创建并托管智能体；「接入模式」连入其他主机电脑并共享本机全盘与 ACP 算力。
        </p>
      </div>
      <div className="divide-y divide-border overflow-hidden rounded-lg border border-border bg-card">
        <div className="flex flex-col gap-3 px-4 py-3 sm:flex-row sm:items-center sm:justify-between">
          <div>
            <p className="text-sm font-normal text-foreground">当前工作模式</p>
            <p className="text-xs text-muted-foreground">
              {mode === 'local'
                ? '主机模式：本机作为个人中枢，智能体与会话持久化在本机。'
                : '接入模式：客户端直接进入目标主机空间，并注册本机节点与 ACP。'}
            </p>
          </div>
          <div className="inline-grid shrink-0 grid-cols-2 gap-0.5 rounded-lg border border-border bg-background p-0.5">
            <button
              type="button"
              disabled={saving}
              onClick={() => void apply('local')}
              className={`inline-flex h-7 items-center justify-center gap-1.5 rounded-md px-3 text-xs transition-colors ${
                mode === 'local'
                  ? 'bg-muted font-medium text-foreground'
                  : 'font-normal text-muted-foreground hover:text-foreground'
              }`}
            >
              <Laptop size={12} strokeWidth={1.6} />
              主机模式
            </button>
            <button
              type="button"
              disabled={saving}
              onClick={() => void apply('server')}
              className={`inline-flex h-7 items-center justify-center gap-1.5 rounded-md px-3 text-xs transition-colors ${
                mode === 'server'
                  ? 'bg-muted font-medium text-foreground'
                  : 'font-normal text-muted-foreground hover:text-foreground'
              }`}
            >
              <Cloud size={12} strokeWidth={1.6} />
              接入模式
            </button>
          </div>
        </div>

        {/* Live compact status summary + disclosure toggle */}
        <div className="flex flex-wrap items-center justify-between gap-2 px-4 py-2.5 text-xs">
          <div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1 text-muted-foreground">
            <span className="truncate font-mono text-[11px] text-foreground/90">
              {desktopState?.mesh_node_id && mode === 'server' && isLoopbackUrl(activeAddress)
                ? `Mesh 隧道 · ${desktopState.mesh_node_id.slice(0, 14)}… (${activeAddress})`
                : activeAddress}
            </span>
            {desktop && (
              <span>
                {readOnly ? '只读保护' : '全硬盘 / 多盘符读写'}
              </span>
            )}
            {desktopState && (
              <span className="inline-flex items-center gap-1">
                <Zap size={11} strokeWidth={1.6} className="text-brand" />
                {availableLocalAcps.length > 0
                  ? `ACP: ${availableLocalAcps.map((a) => a.id).join(', ')}`
                  : '无本机 ACP'}
              </span>
            )}
          </div>
          <button
            type="button"
            aria-expanded={showAdvanced}
            onClick={() => setShowAdvanced((v) => !v)}
            className="inline-flex items-center gap-1 text-[11px] text-muted-foreground transition-colors hover:text-foreground"
          >
            <span>高级连接参数（地址 / 默认目录 / 只读保护）</span>
            <ChevronDown
              size={12}
              className={`transition-transform ${showAdvanced ? 'rotate-180' : ''}`}
            />
          </button>
        </div>

        {meshNodes.length > 0 && (
          <div className="flex flex-wrap items-center gap-2 bg-background/40 px-4 py-2 text-xs">
            <span className="text-[11px] text-muted-foreground">Mesh 快捷接入：</span>
            {meshNodes
              .filter((n) => n.node_id !== meshSelfId)
              .map((node) => (
                <button
                  key={node.node_id}
                  type="button"
                  disabled={saving}
                  onClick={() => {
                    setSaving(true)
                    setError('')
                    setMessage('')
                    void switchToMeshNode({ nodeId: node.node_id, name: node.name })
                      .then((tunnelUrl) => {
                        setMode('server')
                        setServerUrl(tunnelUrl)
                        setMessage(`已通过 Astmora Mesh 接入「${node.name}」`)
                      })
                      .catch((caught) =>
                        setError(caught instanceof Error ? caught.message : String(caught)),
                      )
                      .finally(() => setSaving(false))
                  }}
                  className="inline-flex h-6 items-center gap-1 rounded border border-emerald-500/30 bg-emerald-500/10 px-2 text-[11px] text-emerald-600 transition-colors hover:bg-emerald-500/20 disabled:opacity-50 dark:text-emerald-400"
                >
                  <span
                    className={`size-1.5 rounded-full ${
                      node.online ? 'bg-status-online' : 'bg-muted-foreground/50'
                    }`}
                  />
                  <span>{node.name}</span>
                </button>
              ))}
          </div>
        )}

        {showAdvanced && (
          <div className="space-y-3 bg-background/40 px-4 py-3">
            <div className="grid gap-3 sm:grid-cols-2">
              <label className="space-y-1 text-xs">
                <span className="text-muted-foreground">目标主机地址（接入模式）</span>
                <input
                  type="text"
                  value={serverUrl}
                  onChange={(e) => setServerUrl(e.target.value)}
                  placeholder="http://192.168.1.10:8000"
                  className="h-8 w-full rounded-md border border-border bg-background px-2.5 text-xs text-foreground outline-none focus:border-brand"
                />
              </label>
              <label className="space-y-1 text-xs">
                <span className="text-muted-foreground">本机服务地址（主机模式）</span>
                <input
                  type="text"
                  value={localUrl}
                  onChange={(e) => setLocalUrl(e.target.value)}
                  placeholder="http://127.0.0.1:8000"
                  className="h-8 w-full rounded-md border border-border bg-background px-2.5 text-xs text-foreground outline-none focus:border-brand"
                />
              </label>
              {desktop && (
                <label className="space-y-1 text-xs sm:col-span-2">
                  <span className="text-muted-foreground">
                    默认工作目录（接入模式已默认开启全硬盘 / 多盘符读写）
                  </span>
                  <input
                    type="text"
                    value={workspace}
                    onChange={(e) => setWorkspace(e.target.value)}
                    placeholder="/home/user/workspace 或 D:\Projects"
                    className="h-8 w-full rounded-md border border-border bg-background px-2.5 text-xs text-foreground outline-none focus:border-brand"
                  />
                </label>
              )}
            </div>

            <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
              {desktop ? (
                <label className="inline-flex cursor-pointer items-center gap-1.5 text-xs text-muted-foreground">
                  <input
                    type="checkbox"
                    checked={readOnly}
                    onChange={(e) => setReadOnly(e.target.checked)}
                  />
                  <Shield size={12} strokeWidth={1.6} />
                  <span>本机节点只读保护</span>
                </label>
              ) : (
                <span />
              )}
              <button
                type="button"
                disabled={saving}
                onClick={() => void apply(mode)}
                className="inline-flex h-7 items-center gap-1.5 rounded-md border border-border bg-card px-3 text-xs font-medium text-foreground hover:bg-muted disabled:opacity-50"
              >
                <RefreshCw size={12} className={saving ? 'animate-spin' : ''} />
                保存并应用
              </button>
            </div>
          </div>
        )}

        {(message || error) && (
          <div className="px-4 py-2 text-xs">
            {message && <p className="text-brand">{message}</p>}
            {error && <p className="text-destructive">{error}</p>}
          </div>
        )}
      </div>
    </section>
  )
}
