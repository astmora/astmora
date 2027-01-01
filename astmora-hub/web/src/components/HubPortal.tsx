import {
  ArrowRight,
  ArrowUpRight,
  Check,
  ClipboardPaste,
  Copy,
  Cpu,
  Globe,
  KeyRound,
  MonitorPlay,
  Moon,
  Network,
  Radio,
  ShieldCheck,
  Sparkles,
  Store,
  Sun,
  Terminal,
  Wifi,
} from 'lucide-react'
import { useEffect, useMemo, useState, type FormEvent } from 'react'

import { fetchPublicHubInfo, type PublicHubInfo } from '../api'
import { navigateSpa, normalizeRemoteCodeInput, useTheme } from '../lib/theme'
import { AstmoraLogo, Badge } from './ui'

const REGION_LABELS: Record<string, string> = {
  'hub-primary': '主控核心',
  'cn-sz': '中国深圳',
  'cn-sh': '中国上海',
  'cn-bj': '中国北京',
  'cn-hk': '中国香港',
  'us-lax': '美国洛杉矶',
  'us-kc': '美国堪萨斯',
  'us-east': '美东',
  'us-west': '美西',
  'eu-fra': '法兰克福',
  'ap-sg': '新加坡',
  'ap-tok': '东京',
}

function formatRegion(code?: string): string {
  if (!code) return '全球节点'
  return REGION_LABELS[code.toLowerCase()] || code
}

export function HubPortal() {
  const { dark, toggleTheme } = useTheme()
  const [hubInfo, setHubInfo] = useState<PublicHubInfo | null>(null)
  const [remoteCode, setRemoteCode] = useState('')
  const [copiedId, setCopiedId] = useState<string>('')

  useEffect(() => {
    void fetchPublicHubInfo()
      .then(setHubInfo)
      .catch(() => {})
  }, [])

  const hubOrigin =
    typeof window !== 'undefined' ? window.location.origin : 'https://hub.astmora.ai'
  const hubHost =
    typeof window !== 'undefined' ? window.location.host : 'hub.astmora.ai'

  const relayNodes = useMemo(() => {
    const list: Array<{ id: string; name: string; region: string; quic: boolean; primary?: boolean }> = [
      {
        id: 'hub-primary',
        name: 'Hub 主中继',
        region: 'hub-primary',
        quic: Boolean(hubInfo?.relay_quic_port),
        primary: true,
      },
    ]
    for (const r of hubInfo?.extra_relays ?? []) {
      list.push({
        id: r.node_id,
        name: r.name,
        region: r.region || 'global',
        quic: Boolean(r.quic_port),
      })
    }
    return list
  }, [hubInfo])

  const copyValue = async (id: string, value: string) => {
    try {
      await navigator.clipboard.writeText(value)
    } catch {
      const ta = document.createElement('textarea')
      ta.value = value
      document.body.appendChild(ta)
      ta.select()
      document.execCommand('copy')
      ta.remove()
    }
    setCopiedId(id)
    window.setTimeout(() => setCopiedId((cur) => (cur === id ? '' : cur)), 1600)
  }

  const handlePasteCode = async () => {
    try {
      const text = await navigator.clipboard.readText()
      const clean = normalizeRemoteCodeInput(text)
      if (clean) setRemoteCode(clean)
    } catch {
      // clipboard permission denied; user can paste directly
    }
  }

  const handleQuickRemoteSubmit = (e: FormEvent) => {
    e.preventDefault()
    const clean = normalizeRemoteCodeInput(remoteCode)
    if (clean) {
      navigateSpa(`/remote?code=${encodeURIComponent(clean)}`)
    } else {
      navigateSpa('/remote')
    }
  }

  const cliConnectCmd = `astmora login --hub ${hubOrigin}`

  return (
    <div className="relative flex min-h-screen flex-col overflow-x-hidden bg-bg text-fg">
      <div className="ambient-halo pointer-events-none fixed inset-0" />
      <div className="ambient-grid pointer-events-none fixed inset-0" />

      {/* Minimal Frosted Header */}
      <header className="nav-glass sticky top-0 z-20 border-b border-line">
        <div className="mx-auto flex h-14 max-w-[1120px] items-center justify-between gap-3 px-4 sm:px-6">
          <div className="flex min-w-0 items-center gap-2.5">
            <div className="flex size-8 shrink-0 items-center justify-center rounded-xl border border-line-strong bg-elevated text-brand shadow-xs">
              <AstmoraLogo className="size-4" />
            </div>
            <span className="whitespace-nowrap text-sm font-semibold tracking-tight text-fg">
              Astmora Hub
            </span>
            <span className="hidden sm:inline-flex">
              {hubInfo ? (
                <Badge tone="jade" dot="on">
                  v{hubInfo.version} · {relayNodes.length} 中继在线
                </Badge>
              ) : (
                <Badge tone="neutral">控制面</Badge>
              )}
            </span>
          </div>

          <nav className="flex shrink-0 items-center gap-1.5 sm:gap-2">
            <button
              type="button"
              onClick={() => navigateSpa('/remote')}
              className="hidden h-8 items-center gap-1.5 rounded-full px-3 text-xs font-medium whitespace-nowrap text-fg-secondary transition-colors hover:bg-subtle hover:text-fg sm:inline-flex"
            >
              <MonitorPlay className="size-3.5 text-brand" />
              <span>Web 远控</span>
            </button>
            <button
              type="button"
              onClick={() => navigateSpa('/admin')}
              className="inline-flex h-8 shrink-0 items-center gap-1.5 rounded-full border border-line-strong bg-elevated px-3 text-xs font-medium whitespace-nowrap text-fg transition-colors hover:bg-subtle sm:px-3.5"
            >
              <span className="sm:hidden">控制台</span>
              <span className="hidden sm:inline">管理控制台</span>
              <ArrowRight className="size-3" />
            </button>
            <a
              href="https://astmora.ai"
              target="_blank"
              rel="noreferrer"
              className="hidden h-8 items-center gap-1 rounded-full px-2.5 text-xs text-fg-muted transition-colors hover:text-fg md:inline-flex"
            >
              <span>官网</span>
              <ArrowUpRight className="size-3" />
            </a>
            <button
              type="button"
              onClick={toggleTheme}
              aria-label={dark ? '切换浅色外观' : '切换深色外观'}
              className="inline-flex size-8 items-center justify-center rounded-full border border-line bg-elevated text-fg-secondary transition-colors hover:border-line-strong hover:text-fg"
            >
              {dark ? <Sun className="size-3.5" /> : <Moon className="size-3.5" />}
            </button>
          </nav>
        </div>
      </header>

      {/* Main Content */}
      <main className="relative z-10 mx-auto flex w-full max-w-[1120px] flex-1 flex-col justify-center px-4 py-10 sm:px-6 sm:py-14">
        <div className="animate-tab-enter space-y-10">
          {/* Editorial Hero */}
          <section className="max-w-2xl space-y-4">
            <div className="inline-flex items-center gap-2 rounded-full border border-line bg-elevated/85 px-3 py-1 font-mono text-[10.5px] tracking-wider text-fg-secondary uppercase backdrop-blur-xs">
              <span className="size-1.5 rounded-full bg-brand animate-live-dot" />
              <span>{hubHost} · CONTROL PLANE</span>
            </div>
            <h1 className="font-[var(--font-display)] text-3xl font-semibold tracking-tight text-fg text-balance sm:text-[40px] sm:leading-[1.15]">
              主权加密组网与远程协同中枢
            </h1>
            <p className="max-w-2xl text-sm leading-relaxed text-fg-secondary text-balance sm:text-[15px]">
              统一调度全球中继打洞、浏览器 WebRTC P2P 远程桌控、内置 AI 模型网关与
              HubNet 私网泛域名路由，零侵入连接你的每一台设备。
            </p>
          </section>

          {/* Dual Flagship Bento Entry Cards */}
          <section className="grid grid-cols-1 gap-4 lg:grid-cols-12">
            {/* Left Primary Bento: Interactive Web Remote Control */}
            <div className="surface-card relative flex flex-col justify-between overflow-hidden p-6 lg:col-span-7">
              <div className="pointer-events-none absolute -top-24 -right-24 size-64 rounded-full bg-emerald-500/[0.07] blur-3xl" />

              <div className="relative space-y-4">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="flex items-center gap-2.5">
                    <div className="flex size-10 items-center justify-center rounded-2xl border border-emerald-500/25 bg-emerald-500/10 text-brand">
                      <MonitorPlay className="size-5" />
                    </div>
                    <div>
                      <div className="flex items-center gap-2">
                        <h2 className="text-base font-semibold tracking-tight text-fg">
                          Web 远程控制
                        </h2>
                        <Badge tone="jade">零客户端</Badge>
                      </div>
                      <p className="text-xs text-fg-muted">
                        输入 9 位或 12 位远控邀请码，浏览器直连目标电脑桌面
                      </p>
                    </div>
                  </div>
                </div>

                <form onSubmit={handleQuickRemoteSubmit} className="space-y-3 pt-1">
                  <div className="relative flex items-center">
                    <KeyRound className="pointer-events-none absolute left-3.5 size-4 text-brand" />
                    <input
                      type="text"
                      value={remoteCode}
                      onChange={(e) => setRemoteCode(normalizeRemoteCodeInput(e.target.value))}
                      placeholder="输入邀请码（RC1-…）或粘贴远控链接"
                      className="h-12 w-full rounded-2xl border border-line-strong bg-bg pr-20 pl-10 font-mono text-sm tracking-wide text-fg placeholder:font-sans placeholder:text-xs placeholder:tracking-normal placeholder:text-fg-muted outline-none transition-colors focus:border-brand"
                    />
                    <button
                      type="button"
                      onClick={() => void handlePasteCode()}
                      title="从剪贴板粘贴邀请码"
                      className="absolute right-2 inline-flex h-8 items-center gap-1 rounded-xl border border-line bg-elevated px-2.5 text-[11px] font-medium text-fg-secondary transition-colors hover:border-line-strong hover:text-fg"
                    >
                      <ClipboardPaste className="size-3.5" />
                      <span>粘贴</span>
                    </button>
                  </div>

                  <div className="flex flex-wrap items-center gap-2.5">
                    <button type="submit" className="pill-primary h-10 px-5 text-xs">
                      <span>{remoteCode.trim() ? '立即建立远程连接' : '进入 Web 远控'}</span>
                      <ArrowRight className="size-3.5" />
                    </button>
                    <span className="inline-flex items-center gap-1.5 text-[11.5px] text-fg-muted">
                      <Wifi className="size-3.5 text-brand" />
                      <span>优先 WebRTC P2P 加密直连，受限网络自动中继</span>
                    </span>
                  </div>
                </form>
              </div>

              <div className="relative mt-6 flex flex-wrap items-center gap-2 border-t border-line pt-4">
                {['WebCodecs 60fps H.264', 'RGB 4:4:4 文字锐化', '双向剪贴板与桌面音频', '零组网暴露'].map(
                  (tag) => (
                    <span
                      key={tag}
                      className="rounded-full border border-line bg-subtle/70 px-2.5 py-0.5 text-[11px] text-fg-secondary"
                    >
                      {tag}
                    </span>
                  ),
                )}
              </div>
            </div>

            {/* Right Secondary Bento: Admin Console Entry */}
            <div className="surface-card surface-card-interactive flex flex-col justify-between p-6 lg:col-span-5">
              <div className="space-y-4">
                <div className="flex items-center gap-2.5">
                  <div className="flex size-10 items-center justify-center rounded-2xl border border-line-strong bg-subtle text-fg">
                    <ShieldCheck className="size-5 text-brand" />
                  </div>
                  <div>
                    <h2 className="text-base font-semibold tracking-tight text-fg">
                      Hub 管理控制台
                    </h2>
                    <p className="text-xs text-fg-muted">
                      运维与管理员控制面 · Ed25519 会话鉴权
                    </p>
                  </div>
                </div>

                <div className="grid grid-cols-2 gap-2 pt-1">
                  {[
                    { icon: Radio, label: '全球中继与出口池' },
                    { icon: Cpu, label: '设备与虚拟 Mesh IP' },
                    { icon: Sparkles, label: 'AI 网关与额度计费' },
                    { icon: Store, label: '应用商店安全审核' },
                    { icon: Globe, label: '公网泛域名路由' },
                    { icon: Network, label: 'HubNet 全局私网' },
                  ].map((item) => {
                    const Icon = item.icon
                    return (
                      <div
                        key={item.label}
                        className="flex items-center gap-2 rounded-xl border border-line bg-subtle/55 px-2.5 py-2 text-[11.5px] text-fg-secondary"
                      >
                        <Icon className="size-3.5 shrink-0 text-brand" />
                        <span className="truncate">{item.label}</span>
                      </div>
                    )
                  })}
                </div>
              </div>

              <div className="mt-6 flex items-center justify-between gap-3 border-t border-line pt-4">
                <span className="text-[11px] text-fg-muted">支持管理员账号与管理密钥登录</span>
                <button
                  type="button"
                  onClick={() => navigateSpa('/admin')}
                  className="pill-ghost h-9 shrink-0 px-4 text-xs"
                >
                  <span>进入控制台</span>
                  <ArrowRight className="size-3.5" />
                </button>
              </div>
            </div>
          </section>

          {/* Architectural Rule + Live Public Infrastructure Telemetry */}
          <section className="space-y-4">
            <div className="space-y-2.5">
              <div className="editorial-rule" />
              <div className="flex flex-wrap items-center justify-between gap-2">
                <span className="font-mono text-[10.5px] font-medium tracking-wider text-fg-muted uppercase">
                  GLOBAL INFRASTRUCTURE TELEMETRY
                </span>
                {hubInfo && (
                  <span className="font-mono text-[11px] text-fg-muted">
                    心跳 TTL {hubInfo.addr_ttl_secs}s ·{' '}
                    {hubInfo.edition === 'enterprise' ? 'Enterprise' : 'Personal SaaS'}
                  </span>
                )}
              </div>
            </div>

            <div className="grid grid-cols-1 gap-3.5 md:grid-cols-3">
              {/* Telemetry 1: Global Relay Mesh */}
              <div className="surface-card p-4">
                <div className="flex items-center justify-between">
                  <span className="flex items-center gap-1.5 text-xs font-medium text-fg">
                    <Radio className="size-3.5 text-brand" />
                    <span>全球中继拓扑</span>
                  </span>
                  <Badge tone="jade" dot="on">
                    {relayNodes.length} 节点在线
                  </Badge>
                </div>
                <div className="mt-3 flex flex-wrap gap-1.5">
                  {relayNodes.map((node) => (
                    <span
                      key={node.id}
                      title={node.quic ? `${node.name} · 支持 QAD UDP 打洞` : node.name}
                      className="inline-flex items-center gap-1.5 rounded-lg border border-line bg-subtle/60 px-2 py-1 text-[11px] text-fg-secondary"
                    >
                      <span className="size-1.5 rounded-full bg-emerald-500" />
                      <span className="font-medium text-fg">{formatRegion(node.region)}</span>
                      {node.quic && (
                        <span className="font-mono text-[9.5px] text-fg-muted">QAD</span>
                      )}
                    </span>
                  ))}
                </div>
              </div>

              {/* Telemetry 2: HubNet & Network Capabilities */}
              <div className="surface-card p-4">
                <div className="flex items-center justify-between">
                  <span className="flex items-center gap-1.5 text-xs font-medium text-fg">
                    <Network className="size-3.5 text-sky-500" />
                    <span>网络与服务能力</span>
                  </span>
                  <Badge tone={hubInfo?.hubnet?.enabled ? 'jade' : 'neutral'}>
                    {hubInfo?.hubnet?.enabled
                      ? `HubNet .${hubInfo.hubnet.domain_suffix}`
                      : '标准组网'}
                  </Badge>
                </div>
                <dl className="mt-3 space-y-1.5 text-[11.5px]">
                  <div className="flex items-center justify-between">
                    <dt className="text-fg-muted">QAD NAT 探测</dt>
                    <dd className="font-mono text-fg">
                      {hubInfo?.relay_quic_port ? 'UDP 已启用' : '自动协商'}
                    </dd>
                  </div>
                  <div className="flex items-center justify-between">
                    <dt className="text-fg-muted">群文件对象存储</dt>
                    <dd className="font-mono text-fg uppercase">
                      {hubInfo?.blob_backend || 'local'}
                    </dd>
                  </div>
                  <div className="flex items-center justify-between">
                    <dt className="text-fg-muted">账号注册策略</dt>
                    <dd className="text-fg">
                      {hubInfo?.allow_register ? '开放注册' : '受邀准入'}
                    </dd>
                  </div>
                </dl>
              </div>

              {/* Telemetry 3: Quick Client Connect */}
              <div className="surface-card p-4">
                <div className="flex items-center justify-between">
                  <span className="flex items-center gap-1.5 text-xs font-medium text-fg">
                    <Terminal className="size-3.5 text-brand" />
                    <span>快速接入本 Hub</span>
                  </span>
                  <span className="font-mono text-[10px] text-fg-muted">CLI / Desktop</span>
                </div>
                <div className="mt-3 space-y-2">
                  <button
                    type="button"
                    onClick={() => void copyValue('url', hubOrigin)}
                    className="group flex w-full items-center justify-between gap-2 rounded-xl border border-line bg-bg/70 px-3 py-1.5 text-left font-mono text-[11px] text-fg transition-colors hover:border-line-strong"
                  >
                    <span className="truncate">{hubOrigin}</span>
                    {copiedId === 'url' ? (
                      <Check className="size-3.5 shrink-0 text-emerald-500" />
                    ) : (
                      <Copy className="size-3.5 shrink-0 text-fg-muted group-hover:text-fg" />
                    )}
                  </button>
                  <button
                    type="button"
                    onClick={() => void copyValue('cli', cliConnectCmd)}
                    className="group flex w-full items-center justify-between gap-2 rounded-xl border border-line bg-bg/70 px-3 py-1.5 text-left font-mono text-[11px] text-fg-secondary transition-colors hover:border-line-strong hover:text-fg"
                  >
                    <span className="truncate">$ {cliConnectCmd}</span>
                    {copiedId === 'cli' ? (
                      <Check className="size-3.5 shrink-0 text-emerald-500" />
                    ) : (
                      <Copy className="size-3.5 shrink-0 text-fg-muted group-hover:text-fg" />
                    )}
                  </button>
                </div>
              </div>
            </div>
          </section>
        </div>
      </main>

      {/* Clean Architectural Footer */}
      <footer className="relative z-10 border-t border-line py-4">
        <div className="mx-auto flex max-w-[1120px] flex-wrap items-center justify-between gap-3 px-4 text-[11.5px] text-fg-muted sm:px-6">
          <div className="flex items-center gap-2">
            <AstmoraLogo className="size-3.5 text-brand" />
            <span>Astmora Hub · Sovereign Mesh Control Plane</span>
          </div>
          <div className="flex items-center gap-4">
            <a
              href="https://astmora.ai"
              target="_blank"
              rel="noreferrer"
              className="transition-colors hover:text-fg"
            >
              astmora.ai
            </a>
            <button
              type="button"
              onClick={() => navigateSpa('/remote')}
              className="transition-colors hover:text-fg"
            >
              Web 远控
            </button>
            <button
              type="button"
              onClick={() => navigateSpa('/admin')}
              className="transition-colors hover:text-fg"
            >
              管理控制台
            </button>
          </div>
        </div>
      </footer>
    </div>
  )
}
