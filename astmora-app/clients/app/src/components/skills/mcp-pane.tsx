import { Server } from 'lucide-react'
import { useState } from 'react'

import { probeMcpServer, type McpServerSummary } from '@/api'

export function McpPane({ servers }: { servers: McpServerSummary[] }) {
  const [probeState, setProbeState] = useState<
    Record<string, { loading: boolean; ok?: boolean; toolsCount?: number; error?: string }>
  >({})

  async function runProbe(id: string) {
    setProbeState((prev) => ({ ...prev, [id]: { loading: true } }))
    const res = await probeMcpServer(id)
    setProbeState((prev) => ({
      ...prev,
      [id]: { loading: false, ok: res.ok, toolsCount: res.toolsCount, error: res.error },
    }))
  }

  if (servers.length === 0) {
    return (
      <div className="flex min-h-0 flex-1 flex-col items-center justify-center p-6 text-center">
        <div className="flex max-w-md flex-col items-center gap-3 rounded-xl border border-dashed border-border bg-card/40 px-8 py-9">
          <span className="inline-flex size-10 items-center justify-center rounded-xl border border-border bg-muted/50 text-muted-foreground">
            <Server size={18} strokeWidth={1.6} />
          </span>
          <div className="space-y-1">
            <p className="text-sm font-medium text-foreground">暂未接入本地 MCP 工具服务</p>
            <p className="text-xs leading-5 text-muted-foreground">
              可在 <code className="rounded bg-muted px-1.5 py-0.5 font-mono text-[11px] text-foreground">capabilities/mcp/*.yaml</code> 声明本地 MCP，或在「已安装插件」接入外部服务插件自动挂载。
            </p>
          </div>
        </div>
      </div>
    )
  }

  return (
    <div className="min-h-0 flex-1 overflow-y-auto px-4 py-5 md:px-6 md:py-6">
      <div className="w-full max-w-5xl space-y-3">
        <ul className="divide-y divide-border overflow-hidden rounded-lg border border-border bg-card">
              {servers.map((srv) => {
                const status = probeState[srv.id]
                return (
                  <li key={srv.id} className="flex items-start justify-between gap-3 px-4 py-3">
                    <div className="min-w-0 flex-1 space-y-1">
                      <div className="flex items-center gap-2">
                        <span className="text-sm font-medium text-foreground">{srv.name}</span>
                        <span className="rounded bg-muted px-1.5 py-0.5 font-mono text-[11px] text-muted-foreground">
                          {srv.transport}
                        </span>
                        {!srv.enabled && (
                          <span className="rounded bg-muted px-1.5 py-0.5 text-[11px] text-muted-foreground">
                            已停用
                          </span>
                        )}
                      </div>
                      {(srv.url || srv.command) && (
                        <p className="truncate font-mono text-xs text-muted-foreground">
                          {srv.url || srv.command}
                        </p>
                      )}
                      {status && !status.loading && (
                        <p className={`text-xs ${status.ok ? 'text-emerald-600 dark:text-emerald-400' : 'text-destructive'}`}>
                          {status.ok ? `连通正常 · 发现 ${status.toolsCount ?? 0} 个工具` : `探针失败：${status.error}`}
                        </p>
                      )}
                    </div>
                    <button
                      type="button"
                      disabled={status?.loading}
                      onClick={() => void runProbe(srv.id)}
                      className="h-7 shrink-0 rounded-md border border-border px-2.5 text-xs text-foreground transition-colors hover:bg-muted disabled:opacity-50"
                    >
                      {status?.loading ? '探测中…' : '测试连通'}
                    </button>
                  </li>
                )
              })}
        </ul>
      </div>
    </div>
  )
}
