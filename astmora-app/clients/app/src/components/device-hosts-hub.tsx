import { Laptop, Loader2, RefreshCw, Shield, X } from 'lucide-react'
import { useCallback, useEffect, useRef, useState } from 'react'

import { MeshGroupsPanel } from '@/components/mesh-groups-panel'
import {
  activeSpaceSummary,
  ApiHttpError,
  connectMeshAnonymous,
  DEFAULT_MESH_HUB_URL,
  fetchMeshStatus,
  HOSTS_UPDATED_EVENT,
  isDeviceControlAllowedInContext,
  listMeshGroups,
  SPACE_SWITCHED_EVENT,
  switchToLocalSpace,
  type ActiveSpaceSummary,
  type MeshStatusView,
} from '@/server-base'

export function DeviceHostsHub() {
  // 受限 Tauri 面板子 webview 短路控制请求；普通同源 Web 浏览器由后端 web_access.rs 判定权限（本机/内网同源与口令登录放行，未授权公网返回 403）。
  const controlAllowedInContext = isDeviceControlAllowedInContext()
  const [controlForbiddenByServer, setControlForbiddenByServer] = useState(false)
  const [space, setSpace] = useState<ActiveSpaceSummary>(() => activeSpaceSummary())
  const [meshStatus, setMeshStatus] = useState<MeshStatusView | null>(null)
  const [loading, setLoading] = useState(false)
  const [switchingLocal, setSwitchingLocal] = useState(false)
  const [refreshTick, setRefreshTick] = useState(0)
  const [notice, setNotice] = useState('')
  const [error, setError] = useState('')

  const autoMeshTriedRef = useRef(false)

  const refreshAll = useCallback(
    async (allowAutoConnect = false) => {
      setLoading(true)
      try {
        setSpace(activeSpaceSummary())
        let sawControlForbidden = false
        let activeMesh = await fetchMeshStatus().catch(() => null)

        const configuredHubUrl = (activeMesh?.hub_url || DEFAULT_MESH_HUB_URL).trim()
        if (
          allowAutoConnect &&
          !autoMeshTriedRef.current &&
          activeMesh &&
          activeMesh.status !== 'ready' &&
          configuredHubUrl
        ) {
          autoMeshTriedRef.current = true
          try {
            activeMesh = await connectMeshAnonymous({ hub_url: configuredHubUrl })
          } catch {
            // Keep current status; user can retry with refresh.
          }
        }

        if (activeMesh) {
          setMeshStatus(activeMesh)
          if (controlAllowedInContext && activeMesh.status === 'ready') {
            await listMeshGroups().catch((err: unknown) => {
              if (err instanceof ApiHttpError && err.status === 403) {
                sawControlForbidden = true
              }
            })
          }
        }
        setControlForbiddenByServer(sawControlForbidden)
        setRefreshTick((n) => n + 1)
      } finally {
        setLoading(false)
      }
    },
    [controlAllowedInContext],
  )

  useEffect(() => {
    void refreshAll(true)
    const onSync = () => {
      setSpace(activeSpaceSummary())
      void refreshAll(false)
    }
    window.addEventListener(SPACE_SWITCHED_EVENT, onSync)
    window.addEventListener(HOSTS_UPDATED_EVENT, onSync)
    return () => {
      window.removeEventListener(SPACE_SWITCHED_EVENT, onSync)
      window.removeEventListener(HOSTS_UPDATED_EVENT, onSync)
    }
  }, [refreshAll])

  const handleSwitchToLocal = async () => {
    setSwitchingLocal(true)
    setError('')
    setNotice('')
    try {
      await switchToLocalSpace()
      setSpace(activeSpaceSummary())
      setNotice('已切回本地设备接入')
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setSwitchingLocal(false)
    }
  }

  const localActive = !space.isRemote
  const meshReady = meshStatus?.status === 'ready'

  return (
    <section className="space-y-3.5" aria-label="设备组网与主机接入">
      {/* 仅在受限面板子 webview 或服务端明确返回 403（如未登录公网来源）时显示降级提示 */}
      {(!controlAllowedInContext || controlForbiddenByServer) && (
        <div className="flex items-start gap-2.5 rounded-lg bg-muted/30 px-4 py-3 text-xs text-muted-foreground">
          <Shield size={14} className="mt-0.5 shrink-0 text-amber-500" />
          <div className="space-y-0.5">
            <p className="font-medium text-foreground">当前浏览器会话暂无法控制设备与组网节点</p>
            <p>
              请通过宿主机器本机/内网同源访问、开启 Web 访问口令并登录后管理 Mesh
              账号分组与设备接入，或使用宿主机器的原生桌面客户端与本机 CLI。
            </p>
          </div>
        </div>
      )}

      {/* Header row */}
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="min-w-0 space-y-0.5">
          <div className="flex items-center gap-2">
            <h2 className="text-sm font-medium text-foreground">多设备组网与主机接入</h2>
            <span
              className={`inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-[11px] ${
                meshReady
                  ? 'bg-emerald-500/12 text-emerald-500'
                  : 'bg-muted text-muted-foreground'
              }`}
            >
              <span
                className={`size-1.5 rounded-full ${
                  meshReady ? 'bg-emerald-500' : 'bg-muted-foreground/60'
                }`}
              />
              {meshReady ? '内置组网在线' : '组网未连接'}
            </span>
          </div>
          <p className="text-xs text-muted-foreground">
            每个注册账号即一个专属组网分组；同账号设备自动入组，其他设备/服务器支持固定邀请码或扫码加入。
          </p>
        </div>

        <div className="flex shrink-0 items-center gap-2">
          {!localActive && (
            <button
              type="button"
              disabled={switchingLocal}
              onClick={() => void handleSwitchToLocal()}
              className="inline-flex h-8 items-center gap-1.5 rounded-md border border-border bg-background px-2.5 text-xs font-medium text-foreground transition-colors hover:bg-muted disabled:opacity-50"
            >
              {switchingLocal ? (
                <Loader2 size={13} className="animate-spin" />
              ) : (
                <Laptop size={13} />
              )}
              <span>切回本机</span>
            </button>
          )}
          <button
            type="button"
            disabled={loading}
            onClick={() => void refreshAll(true)}
            title="刷新组网与设备状态"
            className="inline-flex h-8 items-center gap-1.5 rounded-md border border-border bg-background px-2.5 text-xs text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-50"
          >
            <RefreshCw size={13} className={loading ? 'animate-spin' : ''} />
            <span>刷新</span>
          </button>
        </div>
      </div>

      {/* Notices */}
      {error && (
        <div className="flex items-center justify-between gap-2 rounded-lg border border-destructive/40 bg-destructive/10 px-3 py-2 text-xs text-destructive">
          <span className="min-w-0 break-all">{error}</span>
          <button
            type="button"
            onClick={() => setError('')}
            className="shrink-0 opacity-75 hover:opacity-100"
          >
            <X size={13} />
          </button>
        </div>
      )}
      {notice && (
        <div className="flex items-center justify-between gap-2 rounded-lg border border-emerald-500/30 bg-emerald-500/10 px-3 py-2 text-xs text-emerald-600 dark:text-emerald-400">
          <span className="min-w-0">{notice}</span>
          <button
            type="button"
            onClick={() => setNotice('')}
            className="shrink-0 opacity-75 hover:opacity-100"
          >
            <X size={13} />
          </button>
        </div>
      )}

      {/* Account-Equals-Group Mesh Panel */}
      <MeshGroupsPanel
        meshStatus={meshStatus}
        controlAllowed={controlAllowedInContext && !controlForbiddenByServer}
        localActive={localActive}
        refreshSignal={refreshTick}
        onSwitchLocal={handleSwitchToLocal}
        onAfterChange={() => refreshAll(false)}
      />
    </section>
  )
}
