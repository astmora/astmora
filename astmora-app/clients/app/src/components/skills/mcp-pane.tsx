import { useMutation, useQueryClient } from '@tanstack/react-query'
import {
  ChevronDown,
  ChevronRight,
  Code2,
  ExternalLink,
  Globe,
  Pencil,
  Plus,
  Puzzle,
  Server,
  ShieldCheck,
  Sparkles,
  Terminal,
  Trash2,
  Wrench,
  X,
} from 'lucide-react'
import { useEffect, useMemo, useState, type FormEvent } from 'react'

import {
  deleteMcpServer,
  patchMcpServer,
  probeMcpServer,
  upsertMcpServer,
  type McpProbeToolSummary,
  type McpServerSummary,
} from '@/api'
import { AppTileIcon } from '@/components/apps/app-icon'
import type { PluginRecord } from '@/components/plugins/api'
import { DomainIconBadge, ToggleSwitch } from '@/components/plugins/plugin-visuals'
import { isWorkbenchAppPlugin } from '@/lib/plugin-kind'
import { inferPluginIconSpec } from '@/lib/sidebar-nav'

type ProbeRecord = {
  loading: boolean
  ok?: boolean
  toolsCount?: number
  tools?: McpProbeToolSummary[]
  protocolVersion?: string
  error?: string
  expanded?: boolean
}

function parseArgsLine(raw: string): string[] {
  const trimmed = raw.trim()
  if (!trimmed) return []
  if (trimmed.startsWith('[')) {
    try {
      const parsed = JSON.parse(trimmed)
      if (Array.isArray(parsed)) {
        return parsed.map((x) => String(x).trim()).filter(Boolean)
      }
    } catch {
      // fall through to line/whitespace split
    }
  }
  if (trimmed.includes('\n')) {
    return trimmed
      .split('\n')
      .map((s) => s.trim())
      .filter(Boolean)
  }
  return trimmed.split(/\s+/).filter(Boolean)
}

function parseMcpJsonSnippet(raw: string): {
  id: string
  transport: 'http' | 'stdio'
  url: string
  command: string
  args: string[]
  envKeys: string[]
  description: string
} | null {
  let parsed: unknown
  try {
    parsed = JSON.parse(raw)
  } catch {
    return null
  }
  if (!parsed || typeof parsed !== 'object') return null
  const root = parsed as Record<string, unknown>
  const container =
    root.mcpServers && typeof root.mcpServers === 'object'
      ? (root.mcpServers as Record<string, unknown>)
      : root.servers && typeof root.servers === 'object'
        ? (root.servers as Record<string, unknown>)
        : null
  let id = ''
  let cfg: Record<string, unknown> | null = null
  if (container) {
    const entries = Object.entries(container)
    if (entries.length === 0) return null
    const [k, v] = entries[0]
    if (!v || typeof v !== 'object') return null
    id = k.trim().toLowerCase().replace(/[^a-z0-9_-]+/g, '-').replace(/^-+|-+$/g, '')
    cfg = v as Record<string, unknown>
  } else if (typeof root.url === 'string' || typeof root.command === 'string') {
    id = typeof root.id === 'string' ? root.id.trim() : ''
    cfg = root
  }
  if (!cfg) return null
  const url = typeof cfg.url === 'string' ? cfg.url.trim() : ''
  const command = typeof cfg.command === 'string' ? cfg.command.trim() : ''
  const transport: 'http' | 'stdio' = url && !command ? 'http' : 'stdio'
  const args = Array.isArray(cfg.args) ? cfg.args.map((a) => String(a)) : []
  const envKeys = Array.isArray(cfg.env_keys)
    ? cfg.env_keys.map((k) => String(k).trim()).filter(Boolean)
    : cfg.env && typeof cfg.env === 'object'
      ? Object.keys(cfg.env as Record<string, unknown>)
      : []
  const description = typeof cfg.description === 'string' ? cfg.description.trim() : ''
  return { id, transport, url, command, args, envKeys, description }
}

function McpServerModal({
  open,
  editing,
  onClose,
  onSaved,
}: {
  open: boolean
  editing: McpServerSummary | null
  onClose: () => void
  onSaved: (savedId: string) => void
}) {
  const [mode, setMode] = useState<'form' | 'json'>('form')
  const [id, setId] = useState('')
  const [transport, setTransport] = useState<'http' | 'stdio'>('http')
  const [url, setUrl] = useState('')
  const [command, setCommand] = useState('')
  const [argsText, setArgsText] = useState('')
  const [envKeysText, setEnvKeysText] = useState('')
  const [description, setDescription] = useState('')
  const [jsonSnippet, setJsonSnippet] = useState('')
  const [error, setError] = useState('')

  useEffect(() => {
    if (!open) return
    setError('')
    setMode('form')
    setJsonSnippet('')
    if (editing) {
      setId(editing.id)
      setTransport(editing.transport === 'stdio' ? 'stdio' : 'http')
      setUrl(editing.url || '')
      setCommand(editing.rawCommand || '')
      setArgsText((editing.args ?? []).join(' '))
      setEnvKeysText((editing.envKeys ?? []).join(', '))
      setDescription(editing.description || '')
    } else {
      setId('')
      setTransport('http')
      setUrl('')
      setCommand('')
      setArgsText('')
      setEnvKeysText('')
      setDescription('')
    }
  }, [open, editing])

  const saveMutation = useMutation({
    mutationFn: async () => {
      const cleanId = id.trim()
      if (!cleanId) throw new Error('请填写 MCP 服务 ID（仅允许小写字母、数字、-、_）')
      const envKeys = envKeysText
        .split(/[,\n\s]+/)
        .map((s) => s.trim())
        .filter(Boolean)
      await upsertMcpServer({
        id: cleanId,
        transport,
        description: description.trim() || undefined,
        ...(transport === 'http'
          ? { url: url.trim() }
          : { command: command.trim(), args: parseArgsLine(argsText) }),
        env_keys: envKeys,
        enabled: editing ? editing.enabled : true,
      })
      return cleanId
    },
    onSuccess: (savedId) => {
      setError('')
      onSaved(savedId)
    },
    onError: (err: Error) => {
      setError(err.message)
    },
  })

  if (!open) return null

  const applyJsonImport = () => {
    const parsed = parseMcpJsonSnippet(jsonSnippet)
    if (!parsed) {
      setError('无法解析 JSON：请粘贴标准 mcpServers 配置片段（如 Claude Desktop / Cursor 格式）')
      return
    }
    setError('')
    if (!editing && parsed.id) setId(parsed.id)
    setTransport(parsed.transport)
    setUrl(parsed.url)
    setCommand(parsed.command)
    setArgsText(parsed.args.join(' '))
    setEnvKeysText(parsed.envKeys.join(', '))
    if (parsed.description) setDescription(parsed.description)
    setMode('form')
  }

  const handleSubmit = (e: FormEvent) => {
    e.preventDefault()
    saveMutation.mutate()
  }

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/55 p-4 backdrop-blur-[2px]"
      onClick={onClose}
    >
      <div
        className="w-full max-w-lg rounded-xl border border-border bg-background p-5 shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="mb-4 flex items-start justify-between gap-2">
          <div className="space-y-0.5">
            <h2 className="flex items-center gap-1.5 text-sm font-medium text-foreground">
              <Server size={14} className="text-brand dark:text-brand-bright" />
              <span>{editing ? `编辑 MCP 服务 · ${editing.id}` : '添加外部 / 本地 MCP 服务'}</span>
            </h2>
            <p className="text-[11.5px] text-muted-foreground">
              支持连接 Streamable HTTP/SSE 端点或本地 Stdio 命令型 MCP，供智能体直接调用工具。
            </p>
          </div>
          <button
            type="button"
            aria-label="关闭"
            onClick={onClose}
            className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground hover:bg-muted"
          >
            <X size={15} />
          </button>
        </div>

        {!editing && (
          <div className="mb-3.5 inline-flex rounded-lg border border-border bg-muted/40 p-0.5 text-xs">
            <button
              type="button"
              onClick={() => setMode('form')}
              className={`inline-flex h-7 items-center gap-1.5 rounded-md px-3 transition-colors ${
                mode === 'form'
                  ? 'bg-background font-medium text-foreground shadow-2xs'
                  : 'text-muted-foreground hover:text-foreground'
              }`}
            >
              <span>表单配置</span>
            </button>
            <button
              type="button"
              onClick={() => setMode('json')}
              className={`inline-flex h-7 items-center gap-1.5 rounded-md px-3 transition-colors ${
                mode === 'json'
                  ? 'bg-background font-medium text-foreground shadow-2xs'
                  : 'text-muted-foreground hover:text-foreground'
              }`}
            >
              <Code2 size={12} />
              <span>粘贴 JSON 导入</span>
            </button>
          </div>
        )}

        {mode === 'json' ? (
          <div className="space-y-3">
            <textarea
              rows={8}
              value={jsonSnippet}
              onChange={(e) => setJsonSnippet(e.target.value)}
              placeholder={`{\n  "mcpServers": {\n    "filesystem": {\n      "command": "npx",\n      "args": ["-y", "@modelcontextprotocol/server-filesystem", "/path"]\n    }\n  }\n}`}
              className="w-full rounded-lg border border-border bg-card p-3 font-mono text-xs text-foreground outline-none focus:border-border-accent"
            />
            {error && (
              <p className="rounded-lg border border-destructive/40 bg-destructive/10 px-3 py-2 text-xs text-destructive">
                {error}
              </p>
            )}
            <div className="flex justify-end gap-2">
              <button
                type="button"
                onClick={() => setMode('form')}
                className="h-8 rounded-lg border border-border px-3 text-xs text-foreground hover:bg-muted"
              >
                返回表单
              </button>
              <button
                type="button"
                onClick={applyJsonImport}
                disabled={!jsonSnippet.trim()}
                className="h-8 rounded-lg bg-brand px-3.5 text-xs font-medium text-on-brand hover:bg-brand/90 disabled:opacity-50"
              >
                解析并填入表单
              </button>
            </div>
          </div>
        ) : (
          <form onSubmit={handleSubmit} className="space-y-3.5">
            <div className="grid gap-3 sm:grid-cols-2">
              <label className="block space-y-1 text-xs text-muted-foreground">
                <span>服务 ID（唯一标识）</span>
                <input
                  required
                  disabled={Boolean(editing)}
                  value={id}
                  onChange={(e) => setId(e.target.value)}
                  placeholder="例如：github-mcp / postgres-ro"
                  className="h-8.5 w-full rounded-lg border border-border bg-card px-2.5 font-mono text-xs text-foreground outline-none focus:border-border-accent disabled:opacity-60"
                />
              </label>

              <div className="space-y-1 text-xs text-muted-foreground">
                <span>传输协议</span>
                <div className="grid grid-cols-2 gap-1.5">
                  <button
                    type="button"
                    disabled={Boolean(editing)}
                    onClick={() => setTransport('http')}
                    className={`inline-flex h-8.5 items-center justify-center gap-1.5 rounded-lg border text-xs transition-colors ${
                      transport === 'http'
                        ? 'border-brand bg-brand/12 font-medium text-brand dark:text-brand-bright'
                        : 'border-border bg-card text-muted-foreground hover:text-foreground'
                    }`}
                  >
                    <Globe size={12.5} />
                    <span>HTTP / SSE</span>
                  </button>
                  <button
                    type="button"
                    disabled={Boolean(editing)}
                    onClick={() => setTransport('stdio')}
                    className={`inline-flex h-8.5 items-center justify-center gap-1.5 rounded-lg border text-xs transition-colors ${
                      transport === 'stdio'
                        ? 'border-brand bg-brand/12 font-medium text-brand dark:text-brand-bright'
                        : 'border-border bg-card text-muted-foreground hover:text-foreground'
                    }`}
                  >
                    <Terminal size={12.5} />
                    <span>Stdio 命令</span>
                  </button>
                </div>
              </div>
            </div>

            {transport === 'http' ? (
              <label className="block space-y-1 text-xs text-muted-foreground">
                <span>MCP 端点 URL（本机支持 http://127.0.0.1，远程须使用 https://）</span>
                <input
                  required
                  value={url}
                  onChange={(e) => setUrl(e.target.value)}
                  placeholder="https://mcp.example.com/mcp 或 http://127.0.0.1:8080/mcp"
                  className="h-8.5 w-full rounded-lg border border-border bg-card px-2.5 font-mono text-xs text-foreground outline-none focus:border-border-accent"
                />
              </label>
            ) : (
              <div className="space-y-3">
                <label className="block space-y-1 text-xs text-muted-foreground">
                  <span>可执行命令（如 npx / uvx / python3 / node，禁止直接套壳 sh -c）</span>
                  <input
                    required
                    value={command}
                    onChange={(e) => setCommand(e.target.value)}
                    placeholder="npx"
                    className="h-8.5 w-full rounded-lg border border-border bg-card px-2.5 font-mono text-xs text-foreground outline-none focus:border-border-accent"
                  />
                </label>
                <label className="block space-y-1 text-xs text-muted-foreground">
                  <span>启动参数（空格分隔、每行一个，或 JSON 数组）</span>
                  <input
                    value={argsText}
                    onChange={(e) => setArgsText(e.target.value)}
                    placeholder="-y @modelcontextprotocol/server-github"
                    className="h-8.5 w-full rounded-lg border border-border bg-card px-2.5 font-mono text-xs text-foreground outline-none focus:border-border-accent"
                  />
                </label>
              </div>
            )}

            <label className="block space-y-1 text-xs text-muted-foreground">
              <span>服务说明（可选）</span>
              <input
                value={description}
                onChange={(e) => setDescription(e.target.value)}
                placeholder="例如：GitHub 仓库查询与 PR 管理工具"
                className="h-8.5 w-full rounded-lg border border-border bg-card px-2.5 text-xs text-foreground outline-none focus:border-border-accent"
              />
            </label>

            <label className="block space-y-1 text-xs text-muted-foreground">
              <span>需要透传的环境变量名（可选，逗号分隔，仅写变量名勿填明文密钥）</span>
              <input
                value={envKeysText}
                onChange={(e) => setEnvKeysText(e.target.value)}
                placeholder="GITHUB_TOKEN, OPENAI_API_KEY"
                className="h-8.5 w-full rounded-lg border border-border bg-card px-2.5 font-mono text-xs text-foreground outline-none focus:border-border-accent"
              />
            </label>

            <div className="flex items-start gap-2 rounded-lg border border-border/80 bg-muted/25 px-3 py-2 text-[11px] leading-4.5 text-muted-foreground">
              <ShieldCheck size={13} className="mt-0.5 shrink-0 text-status-online" />
              <span>
                零信任安全校验：仅透传 Vault / 环境变量中已配置的变量名，不落盘明文密钥；禁止云元数据 SSRF 与 Shell 管道注入。
              </span>
            </div>

            {error && (
              <p className="rounded-lg border border-destructive/40 bg-destructive/10 px-3 py-2 text-xs text-destructive">
                {error}
              </p>
            )}

            <div className="flex justify-end gap-2 pt-1">
              <button
                type="button"
                onClick={onClose}
                className="h-8 rounded-lg border border-border px-3 text-xs text-foreground hover:bg-muted"
              >
                取消
              </button>
              <button
                type="submit"
                disabled={saveMutation.isPending}
                className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-brand px-3.5 text-xs font-medium text-on-brand shadow-xs hover:bg-brand/90 disabled:opacity-50"
              >
                <Plus size={12} />
                <span>{saveMutation.isPending ? '保存中…' : editing ? '保存修改' : '添加并连接'}</span>
              </button>
            </div>
          </form>
        )}
      </div>
    </div>
  )
}

function ProbeResultBlock({
  status,
  onToggleExpand,
}: {
  status?: ProbeRecord
  onToggleExpand: () => void
}) {
  if (!status || status.loading) return null
  if (!status.ok) {
    return <p className="text-xs text-destructive">探针失败：{status.error || '无法连接'}</p>
  }
  const tools = status.tools ?? []
  const count = status.toolsCount ?? tools.length
  return (
    <div className="space-y-1.5 pt-0.5">
      <div className="flex flex-wrap items-center gap-2 text-xs text-emerald-600 dark:text-emerald-400">
        <span>
          连通正常 · 发现 {count} 个工具
          {status.protocolVersion ? `（MCP ${status.protocolVersion}）` : ''}
        </span>
        {tools.length > 0 && (
          <button
            type="button"
            onClick={onToggleExpand}
            className="inline-flex items-center gap-0.5 rounded px-1.5 py-0.5 text-[11px] text-muted-foreground hover:bg-muted hover:text-foreground"
          >
            {status.expanded ? <ChevronDown size={11} /> : <ChevronRight size={11} />}
            <span>{status.expanded ? '收起工具' : '查看工具列表'}</span>
          </button>
        )}
      </div>
      {status.expanded && tools.length > 0 && (
        <div className="flex flex-wrap gap-1.5 rounded-lg border border-border/70 bg-muted/25 p-2.5">
          {tools.map((tool) => (
            <span
              key={tool.name}
              title={tool.description || tool.name}
              className="inline-flex items-center gap-1 rounded-md border border-border/80 bg-background px-2 py-0.5 font-mono text-[11px] text-foreground"
            >
              <Wrench size={10} className="text-muted-foreground" />
              <span>{tool.name}</span>
            </span>
          ))}
        </div>
      )}
    </div>
  )
}

export function McpPane({
  servers,
  appProvidedMcp = [],
  allPlugins = [],
  addModalOpen = false,
  onCloseAddModal,
  onOpenAddModal,
  onOpenApp,
  onOpenPlugin,
}: {
  servers: McpServerSummary[]
  appProvidedMcp?: PluginRecord[]
  allPlugins?: PluginRecord[]
  addModalOpen?: boolean
  onCloseAddModal?: () => void
  onOpenAddModal?: () => void
  onOpenApp?: (appId: string) => void
  onOpenPlugin?: (pluginId: string) => void
}) {
  const queryClient = useQueryClient()
  const [probeState, setProbeState] = useState<Record<string, ProbeRecord>>({})
  const [editingServer, setEditingServer] = useState<McpServerSummary | null>(null)
  const [confirmDeleteId, setConfirmDeleteId] = useState<string>('')
  const [actionError, setActionError] = useState('')

  const pluginById = useMemo(() => {
    const map = new Map<string, PluginRecord>()
    for (const p of allPlugins) map.set(p.manifest.id, p)
    for (const a of appProvidedMcp) map.set(a.manifest.id, a)
    return map
  }, [allPlugins, appProvidedMcp])

  // Split MCP servers into 3 non-overlapping, crystal-clear buckets (zero duplication!):
  // 1. Standalone user-configured MCPs (`!srv.pluginId`)
  // 2. App-managed MCPs (`srv.pluginId` -> Workbench App)
  // 3. Skill/Extension-managed MCPs (`srv.pluginId` -> Skill or Extension)
  const { standaloneServers, appMcpRows, skillMcpRows } = useMemo(() => {
    const standalone: McpServerSummary[] = []
    const appRows: Array<{
      key: string
      app: PluginRecord
      mcp?: McpServerSummary
    }> = []
    const skillRows: Array<{
      key: string
      skill?: PluginRecord
      mcp: McpServerSummary
    }> = []
    const seenAppIds = new Set<string>()

    for (const srv of servers) {
      if (!srv.pluginId) {
        standalone.push(srv)
        continue
      }
      const owner = pluginById.get(srv.pluginId)
      if (owner && isWorkbenchAppPlugin(owner)) {
        seenAppIds.add(owner.manifest.id)
        appRows.push({ key: srv.id, app: owner, mcp: srv })
      } else {
        skillRows.push({ key: srv.id, skill: owner, mcp: srv })
      }
    }

    // Include any enabled Workbench App that declares MCP even if its runtime hasn't registered in hub yet
    for (const app of appProvidedMcp) {
      if (!seenAppIds.has(app.manifest.id)) {
        appRows.push({ key: `app:${app.manifest.id}`, app })
      }
    }

    return { standaloneServers: standalone, appMcpRows: appRows, skillMcpRows: skillRows }
  }, [appProvidedMcp, pluginById, servers])

  const refreshMcp = async () => {
    await queryClient.invalidateQueries({ queryKey: ['capability-catalog'] })
  }

  async function runProbe(id: string) {
    setActionError('')
    setProbeState((prev) => ({ ...prev, [id]: { ...prev[id], loading: true } }))
    const res = await probeMcpServer(id)
    setProbeState((prev) => ({
      ...prev,
      [id]: {
        loading: false,
        ok: res.ok,
        toolsCount: res.toolsCount,
        tools: res.tools,
        protocolVersion: res.protocolVersion,
        error: res.error,
        expanded: prev[id]?.expanded ?? false,
      },
    }))
  }

  const toggleExpand = (id: string) => {
    setProbeState((prev) => ({
      ...prev,
      [id]: { ...prev[id], loading: false, expanded: !prev[id]?.expanded },
    }))
  }

  const toggleMutation = useMutation({
    mutationFn: ({ id, enabled }: { id: string; enabled: boolean }) =>
      patchMcpServer(id, { enabled }),
    onSuccess: async () => {
      setActionError('')
      await refreshMcp()
    },
    onError: (err: Error) => setActionError(err.message),
  })

  const deleteMutation = useMutation({
    mutationFn: (id: string) => deleteMcpServer(id),
    onSuccess: async () => {
      setActionError('')
      setConfirmDeleteId('')
      await refreshMcp()
    },
    onError: (err: Error) => {
      setConfirmDeleteId('')
      setActionError(err.message)
    },
  })

  const modalVisible = addModalOpen || Boolean(editingServer)
  const closeModal = () => {
    setEditingServer(null)
    onCloseAddModal?.()
  }

  return (
    <div className="min-h-0 flex-1 overflow-y-auto px-4 py-5 md:px-6 md:py-6">
      <div className="w-full max-w-5xl space-y-6">
        {actionError && (
          <div
            role="alert"
            className="flex items-center justify-between gap-2 rounded-lg border border-destructive/40 bg-destructive/10 px-3.5 py-2 text-xs text-destructive"
          >
            <span>{actionError}</span>
            <button type="button" onClick={() => setActionError('')}>
              <X size={13} />
            </button>
          </div>
        )}

        {/* Section 1: User-added Standalone MCP Servers */}
        <section className="space-y-2.5">
          <div className="flex items-center justify-between gap-2">
            <div className="flex items-center gap-1.5 text-xs font-medium text-muted-foreground">
              <Server size={12.5} />
              <span>自定义 / 独立 MCP 服务 ({standaloneServers.length})</span>
            </div>
            {onOpenAddModal && standaloneServers.length > 0 && (
              <button
                type="button"
                onClick={onOpenAddModal}
                className="inline-flex h-6.5 items-center gap-1 rounded-md border border-border-accent bg-card px-2 text-[11.5px] font-medium text-foreground transition-colors hover:bg-muted"
              >
                <Plus size={11.5} />
                <span>添加 MCP 服务</span>
              </button>
            )}
          </div>

          {standaloneServers.length === 0 ? (
            <div className="flex flex-col items-start justify-between gap-3 rounded-xl border border-dashed border-border bg-card/45 px-5 py-4 sm:flex-row sm:items-center">
              <div className="space-y-0.5">
                <p className="text-[13px] font-medium text-foreground">暂未手动接入独立 MCP 服务</p>
                <p className="text-xs text-muted-foreground">
                  可以添加外部 HTTP/SSE 端点或本地 Stdio 命令（如 GitHub、Filesystem、数据库只读 MCP），也支持直接粘贴 JSON 配置导入。
                </p>
              </div>
              {onOpenAddModal && (
                <button
                  type="button"
                  onClick={onOpenAddModal}
                  className="inline-flex h-8 shrink-0 items-center gap-1.5 rounded-lg bg-brand px-3 text-xs font-medium text-on-brand shadow-xs hover:bg-brand/90"
                >
                  <Plus size={13} />
                  <span>添加 MCP 服务</span>
                </button>
              )}
            </div>
          ) : (
            <ul className="divide-y divide-border overflow-hidden rounded-xl border border-border bg-card">
              {standaloneServers.map((srv) => {
                const status = probeState[srv.id]
                const isConfirmingDel = confirmDeleteId === srv.id
                return (
                  <li key={srv.id} className="flex items-start justify-between gap-3 px-4 py-3">
                    <div className="min-w-0 flex-1 space-y-1">
                      <div className="flex flex-wrap items-center gap-2">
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
                      {srv.description && (
                        <p className="truncate text-xs text-muted-foreground">{srv.description}</p>
                      )}
                      {(srv.url || srv.command) && (
                        <p className="truncate font-mono text-[11.5px] text-muted-foreground/85">
                          {srv.url || srv.command}
                        </p>
                      )}
                      <ProbeResultBlock status={status} onToggleExpand={() => toggleExpand(srv.id)} />
                    </div>
                    <div className="flex shrink-0 items-center gap-1.5">
                      <ToggleSwitch
                        checked={srv.enabled}
                        disabled={toggleMutation.isPending}
                        onChange={() =>
                          toggleMutation.mutate({ id: srv.id, enabled: !srv.enabled })
                        }
                        label={srv.enabled ? `停用 ${srv.id}` : `启用 ${srv.id}`}
                      />
                      <button
                        type="button"
                        disabled={status?.loading}
                        onClick={() => void runProbe(srv.id)}
                        className="h-7 rounded-md border border-border px-2.5 text-xs text-foreground transition-colors hover:bg-muted disabled:opacity-50"
                      >
                        {status?.loading ? '探测中…' : '测试连通'}
                      </button>
                      <button
                        type="button"
                        title="编辑 MCP 配置"
                        onClick={() => setEditingServer(srv)}
                        className="inline-flex size-7 items-center justify-center rounded-md border border-border text-muted-foreground hover:bg-muted hover:text-foreground"
                      >
                        <Pencil size={12} />
                      </button>
                      {isConfirmingDel ? (
                        <div className="inline-flex items-center gap-1">
                          <button
                            type="button"
                            disabled={deleteMutation.isPending}
                            onClick={() => deleteMutation.mutate(srv.id)}
                            className="h-7 rounded-md bg-destructive px-2 text-xs text-white"
                          >
                            确认
                          </button>
                          <button
                            type="button"
                            onClick={() => setConfirmDeleteId('')}
                            className="h-7 rounded-md border border-border px-2 text-xs text-muted-foreground"
                          >
                            取消
                          </button>
                        </div>
                      ) : (
                        <button
                          type="button"
                          title="删除 MCP 服务"
                          onClick={() => setConfirmDeleteId(srv.id)}
                          className="inline-flex size-7 items-center justify-center rounded-md border border-border text-muted-foreground hover:border-destructive/50 hover:text-destructive"
                        >
                          <Trash2 size={12} />
                        </button>
                      )}
                    </div>
                  </li>
                )
              })}
            </ul>
          )}
        </section>

        {/* Section 2: App-Managed MCPs (deduplicated! Shows app icon + probe + jump to App Center) */}
        {appMcpRows.length > 0 && (
          <section className="space-y-2.5">
            <div className="flex items-center gap-1.5 text-xs font-medium text-muted-foreground">
              <Sparkles size={12.5} className="text-brand dark:text-brand-bright" />
              <span>由工作台应用自动托管的 MCP ({appMcpRows.length})</span>
              <span className="text-[11px] font-normal opacity-80">
                · 随应用启停自动注册，无需手工配置
              </span>
            </div>
            <ul className="divide-y divide-border overflow-hidden rounded-xl border border-border bg-card">
              {appMcpRows.map(({ key, app, mcp }) => {
                const probeId = mcp?.id
                const status = probeId ? probeState[probeId] : undefined
                const nav = app.status.nav_entry
                const iconSpec = inferPluginIconSpec(
                  app.manifest.icon_url || nav?.icon || app.manifest.icon,
                )
                return (
                  <li key={key} className="flex items-start justify-between gap-3 px-4 py-3">
                    <div className="flex min-w-0 flex-1 items-start gap-3">
                      {iconSpec.iconKind !== 'auto' ? (
                        <AppTileIcon
                          size="sm"
                          item={{
                            title: nav?.title || app.manifest.name,
                            kind: 'web',
                            target: nav?.url || '',
                            lan_url: nav?.lan_url || '',
                            icon_kind: iconSpec.iconKind,
                            icon_value: iconSpec.iconValue,
                            accent_color: nav?.accent_color || '',
                          }}
                        />
                      ) : (
                        <DomainIconBadge category={app.manifest.category} size="sm" />
                      )}
                      <div className="min-w-0 flex-1 space-y-1">
                        <div className="flex flex-wrap items-center gap-2">
                          <span className="text-sm font-medium text-foreground">
                            {app.manifest.name}
                          </span>
                          <span className="rounded bg-brand/10 px-1.5 py-0.5 text-[11px] font-medium text-brand dark:text-brand-bright">
                            来自应用
                          </span>
                          {mcp?.transport && (
                            <span className="rounded bg-muted px-1.5 py-0.5 font-mono text-[11px] text-muted-foreground">
                              {mcp.transport}
                            </span>
                          )}
                          {app.status.runtime?.state && (
                            <span className="rounded bg-muted px-1.5 py-0.5 text-[11px] text-muted-foreground">
                              {app.status.runtime.state}
                            </span>
                          )}
                        </div>
                        {(mcp?.url || app.status.runtime?.mcp_url) && (
                          <p className="truncate font-mono text-[11.5px] text-muted-foreground">
                            {mcp?.url || app.status.runtime?.mcp_url}
                          </p>
                        )}
                        {probeId && (
                          <ProbeResultBlock
                            status={status}
                            onToggleExpand={() => toggleExpand(probeId)}
                          />
                        )}
                      </div>
                    </div>
                    <div className="flex shrink-0 items-center gap-1.5">
                      {probeId && (
                        <button
                          type="button"
                          disabled={status?.loading}
                          onClick={() => void runProbe(probeId)}
                          className="h-7 rounded-md border border-border px-2.5 text-xs text-foreground transition-colors hover:bg-muted disabled:opacity-50"
                        >
                          {status?.loading ? '探测中…' : '测试连通'}
                        </button>
                      )}
                      {onOpenApp && (
                        <button
                          type="button"
                          onClick={() => onOpenApp(app.manifest.id)}
                          className="inline-flex h-7 items-center gap-1 rounded-md border border-border px-2.5 text-xs text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                        >
                          <span>应用中心</span>
                          <ExternalLink size={11} />
                        </button>
                      )}
                    </div>
                  </li>
                )
              })}
            </ul>
          </section>
        )}

        {/* Section 3: Skill/Extension-Managed MCPs (e.g. headless services like product-selector) */}
        {skillMcpRows.length > 0 && (
          <section className="space-y-2.5">
            <div className="flex items-center gap-1.5 text-xs font-medium text-muted-foreground">
              <Puzzle size={12.5} />
              <span>由智能体技能托管的 MCP ({skillMcpRows.length})</span>
              <span className="text-[11px] font-normal opacity-80">
                · 随对应技能启用自动运行
              </span>
            </div>
            <ul className="divide-y divide-border overflow-hidden rounded-xl border border-border bg-card">
              {skillMcpRows.map(({ key, skill, mcp }) => {
                const status = probeState[mcp.id]
                const title = skill?.manifest.name || mcp.name
                return (
                  <li key={key} className="flex items-start justify-between gap-3 px-4 py-3">
                    <div className="min-w-0 flex-1 space-y-1">
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="text-sm font-medium text-foreground">{title}</span>
                        <span className="rounded bg-muted px-1.5 py-0.5 text-[11px] text-muted-foreground">
                          来自技能
                        </span>
                        <span className="rounded bg-muted px-1.5 py-0.5 font-mono text-[11px] text-muted-foreground">
                          {mcp.transport}
                        </span>
                        {!mcp.enabled && (
                          <span className="rounded bg-muted px-1.5 py-0.5 text-[11px] text-muted-foreground">
                            已停用
                          </span>
                        )}
                      </div>
                      {(mcp.url || mcp.command) && (
                        <p className="truncate font-mono text-[11.5px] text-muted-foreground">
                          {mcp.url || mcp.command}
                        </p>
                      )}
                      <ProbeResultBlock status={status} onToggleExpand={() => toggleExpand(mcp.id)} />
                    </div>
                    <div className="flex shrink-0 items-center gap-1.5">
                      <button
                        type="button"
                        disabled={status?.loading}
                        onClick={() => void runProbe(mcp.id)}
                        className="h-7 rounded-md border border-border px-2.5 text-xs text-foreground transition-colors hover:bg-muted disabled:opacity-50"
                      >
                        {status?.loading ? '探测中…' : '测试连通'}
                      </button>
                      {skill && onOpenPlugin && (
                        <button
                          type="button"
                          onClick={() => onOpenPlugin(skill.manifest.id)}
                          className="inline-flex h-7 items-center gap-1 rounded-md border border-border px-2.5 text-xs text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                        >
                          <span>查看技能</span>
                          <ExternalLink size={11} />
                        </button>
                      )}
                    </div>
                  </li>
                )
              })}
            </ul>
          </section>
        )}
        {/* Note: Workbench Apps now use Skill + CLI (`astmora app call`) instead of auto-injecting MCPs */}
        {appMcpRows.length === 0 && (
          <div className="flex items-center gap-2 rounded-xl border border-border/70 bg-muted/20 px-4 py-2.5 text-xs text-muted-foreground">
            <Terminal size={13.5} className="shrink-0 text-brand dark:text-brand-bright" />
            <span>
              工作台应用已采用更轻量的 <strong className="font-medium text-foreground">Skill + CLI</strong> 协同模式（
              <code className="rounded bg-muted px-1 py-0.5 font-mono text-[11px] text-foreground">
                astmora app call &lt;app-id&gt; &lt;method&gt;
              </code>
              ），按需加载手册，不再自动占用此处的 MCP 列表。
            </span>
          </div>
        )}
      </div>

      <McpServerModal
        open={modalVisible}
        editing={editingServer}
        onClose={closeModal}
        onSaved={async (savedId) => {
          closeModal()
          await refreshMcp()
          void runProbe(savedId)
        }}
      />
    </div>
  )
}
