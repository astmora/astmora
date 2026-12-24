import { Select } from '@/components/ui/select'
import { useQuery, useQueryClient } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import {
  Bot,
  Check,
  Copy,
  Globe,
  Loader2,
  MessageSquare,
  MessagesSquare,
  Plus,
  QrCode,
  RefreshCw,
  Send,
  Settings2,
  Trash2,
  Unplug,
  Webhook,
} from 'lucide-react'
import { useEffect, useMemo, useState } from 'react'

import { listAgents, type Agent } from '@/api'
import {
  createChannel,
  createWeComAiBot,
  deleteChannel,
  deleteChannelBinding,
  deleteWeComAiBot,
  fetchChannelBindings,
  fetchChannels,
  fetchWeComAiBotStatus,
  logoutWechatChannel,
  pollWechatQrLogin,
  reconnectWeComAiBotById,
  restartChannel,
  startWechatQrLogin,
  testChannel,
  toggleChannel,
  updateChannel,
  updateWeComAiBot,
  upsertChannelBinding,
  type ChannelKind,
  type ChannelRecord,
  type QrLoginStatusView,
  type SessionMode,
  type WeComAiBotStatus,
} from '@/components/channels/api'
import { copyTextToClipboard } from '@/components/markdown-code'
import { Button } from '@/components/ui/button'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import { SectionHeading, SettingsCard, SettingsGroup, SettingsRow } from '@/components/ui/settings-rows'

type KindMeta = {
  kind: ChannelKind
  label: string
  badge: string
  summary: string
  transportHint: string
}

const CHANNEL_KINDS: KindMeta[] = [
  {
    kind: 'wechat_ilink',
    label: '个人微信',
    badge: 'OpeniLink 扫码',
    summary: '手机微信扫码即连，长轮询收发私信，无需公网 IP',
    transportHint: '长轮询 (ilinkai.weixin.qq.com)',
  },
  {
    kind: 'wecom',
    label: '企业微信应用',
    badge: '自建应用回调',
    summary: '企业微信自建应用加密回调 + 主动消息推送 / 群机器人',
    transportHint: 'Webhook 回调',
  },
  {
    kind: 'feishu',
    label: '飞书 / Lark',
    badge: '事件订阅 v2',
    summary: '支持挑战校验、可选事件加密与回复原消息线程',
    transportHint: 'Webhook 回调',
  },
  {
    kind: 'telegram',
    label: 'Telegram Bot',
    badge: '长轮询',
    summary: '填入 Bot Token 即可通过 getUpdates 自动收发，无需公网 IP',
    transportHint: '长轮询 (api.telegram.org)',
  },
  {
    kind: 'webhook',
    label: '通用 Webhook',
    badge: '钉钉 / QQ / 自定义',
    summary: '支持 HMAC-SHA256 / Bearer 鉴权，同步返回或异步回调推送',
    transportHint: 'HTTP Webhook',
  },
]

function kindMeta(kind: ChannelKind): KindMeta {
  return CHANNEL_KINDS.find((item) => item.kind === kind) ?? CHANNEL_KINDS[4]
}

function statusPill(state: string): { label: string; dotClass: string; badgeClass: string } {
  switch (state) {
    case 'connected':
      return {
        label: '已连接',
        dotClass: 'bg-emerald-500',
        badgeClass:
          'border-emerald-500/30 bg-emerald-500/12 text-emerald-700 dark:text-emerald-400',
      }
    case 'waiting_qr':
      return {
        label: '等待扫码',
        dotClass: 'bg-amber-500',
        badgeClass: 'border-amber-500/30 bg-amber-500/12 text-amber-700 dark:text-amber-400',
      }
    case 'starting':
      return {
        label: '连接中',
        dotClass: 'bg-sky-500',
        badgeClass: 'border-sky-500/30 bg-sky-500/12 text-sky-700 dark:text-sky-400',
      }
    case 'error':
      return {
        label: '异常',
        dotClass: 'bg-destructive',
        badgeClass: 'border-destructive/30 bg-destructive/12 text-destructive',
      }
    default:
      return {
        label: '已停用',
        dotClass: 'bg-muted-foreground/50',
        badgeClass: 'border-border bg-muted text-muted-foreground',
      }
  }
}

function hasSecretFlag(config: Record<string, unknown>, key: string): boolean {
  return config[`has_${key}`] === true
}

function secretPlaceholder(config: Record<string, unknown>, key: string, defaultHint: string): string {
  return hasSecretFlag(config, key) ? '已保存（留空保持不变，填 __CLEAR__ 清空）' : defaultHint
}

export function ChannelsManager() {
  const queryClient = useQueryClient()

  const channelsQuery = useQuery({
    queryKey: ['channels'],
    queryFn: fetchChannels,
    refetchInterval: 8_000,
    retry: false,
  })
  const bindingsQuery = useQuery({
    queryKey: ['channel-bindings'],
    queryFn: () => fetchChannelBindings(),
    staleTime: 10_000,
    retry: false,
  })
  const agentsQuery = useQuery({
    queryKey: ['agents-for-channels'],
    queryFn: listAgents,
    staleTime: 30_000,
    retry: false,
  })
  const wecomBotQuery = useQuery({
    queryKey: ['wecom-aibot-status'],
    queryFn: fetchWeComAiBotStatus,
    refetchInterval: 8_000,
    retry: false,
  })

  const channels = channelsQuery.data ?? []
  const bindings = bindingsQuery.data?.bindings ?? []
  const legacyBindings = bindingsQuery.data?.legacy_openilink_bindings ?? []
  const agents: Agent[] = agentsQuery.data ?? []

  const [notice, setNotice] = useState('')
  const [error, setError] = useState('')
  const [busyId, setBusyId] = useState('')
  const [copiedKey, setCopiedKey] = useState('')

  // QR login states keyed by channel id
  const [qrMap, setQrMap] = useState<Record<string, QrLoginStatusView>>({})

  // Create / Edit Channel dialog state
  const [editorOpen, setEditorOpen] = useState(false)
  const [editingChannel, setEditingChannel] = useState<ChannelRecord | null>(null)
  const [formKind, setFormKind] = useState<ChannelKind>('wechat_ilink')
  const [formName, setFormName] = useState('')
  const [formAgentId, setFormAgentId] = useState('intelligence-hub')
  const [formSessionMode, setFormSessionMode] = useState<SessionMode>('per_peer')
  const [formRequireBinding, setFormRequireBinding] = useState(false)
  const [formAllowedPeers, setFormAllowedPeers] = useState('')
  const [formSettings, setFormSettings] = useState<Record<string, string>>({})
  const [savingChannel, setSavingChannel] = useState(false)

  // Test Send dialog
  const [testTargetChannel, setTestTargetChannel] = useState<ChannelRecord | null>(null)
  const [testTo, setTestTo] = useState('')
  const [testText, setTestText] = useState('你好，这是一条来自 Astmora 的测试消息。')
  const [sendingTest, setSendingTest] = useState(false)

  // Add Binding dialog
  const [bindingOpen, setBindingOpen] = useState(false)
  const [bindChannelId, setBindChannelId] = useState('*')
  const [bindExternalId, setBindExternalId] = useState('')
  const [bindAgentId, setBindAgentId] = useState('intelligence-hub')
  const [bindAlias, setBindAlias] = useState('')
  const [savingBinding, setSavingBinding] = useState(false)

  // WeCom AI Bot modal (supports editing existing bots + creating new bots)
  const [wecomModalOpen, setWecomModalOpen] = useState(false)
  const [wecomEditingKey, setWecomEditingKey] = useState<string | null>(null)
  const [wecomBotName, setWecomBotName] = useState('')
  const [wecomCustomSlug, setWecomCustomSlug] = useState('')
  const [wecomBotId, setWecomBotId] = useState('')
  const [wecomSecret, setWecomSecret] = useState('')
  const [wecomWsUrl, setWecomWsUrl] = useState('')
  const [wecomAgentId, setWecomAgentId] = useState('intelligence-hub')
  const [wecomWelcome, setWecomWelcome] = useState('')
  const [wecomEnabled, setWecomEnabled] = useState(true)
  const [savingWecom, setSavingWecom] = useState(false)

  const invalidateAll = () => {
    void queryClient.invalidateQueries({ queryKey: ['channels'] })
    void queryClient.invalidateQueries({ queryKey: ['channel-bindings'] })
    void queryClient.invalidateQueries({ queryKey: ['wecom-aibot-status'] })
  }

  // Poll active WeChat QR login states every 1.8s until confirmed/expired
  const activeQrIds = useMemo(
    () =>
      Object.entries(qrMap)
        .filter(([, q]) => q.status === 'wait' || q.status === 'scanned')
        .map(([id]) => id),
    [qrMap],
  )

  useEffect(() => {
    if (activeQrIds.length === 0) return
    const timer = window.setInterval(() => {
      for (const id of activeQrIds) {
        void pollWechatQrLogin(id)
          .then((qr) => {
            setQrMap((prev) => ({ ...prev, [id]: qr }))
            if (qr.status === 'confirmed') {
              setNotice('个人微信扫码登录成功，通道已启用。')
              invalidateAll()
            }
          })
          .catch(() => {})
      }
    }, 1800)
    return () => window.clearInterval(timer)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [activeQrIds.join(',')])

  const openCreateDialog = (kind: ChannelKind) => {
    const meta = kindMeta(kind)
    setEditingChannel(null)
    setFormKind(kind)
    setFormName(meta.label)
    setFormAgentId('intelligence-hub')
    setFormSessionMode('per_peer')
    setFormRequireBinding(false)
    setFormAllowedPeers('')
    setFormSettings({})
    setError('')
    setEditorOpen(true)
  }

  const openEditDialog = (ch: ChannelRecord) => {
    setEditingChannel(ch)
    setFormKind(ch.kind)
    setFormName(ch.name)
    setFormAgentId(ch.default_agent_id || 'intelligence-hub')
    setFormSessionMode(ch.session_mode)
    setFormRequireBinding(ch.require_binding)
    setFormAllowedPeers((ch.allowed_peers ?? []).join(', '))
    const next: Record<string, string> = {}
    for (const [k, v] of Object.entries(ch.config ?? {})) {
      if (typeof v === 'string') {
        next[k] = v
      }
    }
    setFormSettings(next)
    setError('')
    setEditorOpen(true)
  }

  const updateSettingField = (key: string, value: string) => {
    setFormSettings((prev) => ({ ...prev, [key]: value }))
  }

  const handleSaveChannel = async () => {
    setSavingChannel(true)
    setError('')
    setNotice('')
    try {
      const peers = formAllowedPeers
        .split(/[,，\n]/)
        .map((s) => s.trim())
        .filter(Boolean)
      const configPayload: Record<string, unknown> = {}
      for (const [k, v] of Object.entries(formSettings)) {
        configPayload[k] = v
      }

      if (editingChannel) {
        await updateChannel(editingChannel.id, {
          name: formName.trim() || kindMeta(formKind).label,
          default_agent_id: formAgentId || 'intelligence-hub',
          session_mode: formSessionMode,
          require_binding: formRequireBinding,
          allowed_peers: peers,
          config: configPayload,
        })
        setNotice(`通道「${formName.trim()}」配置已更新。`)
      } else {
        const created = await createChannel({
          kind: formKind,
          name: formName.trim() || kindMeta(formKind).label,
          enabled: true,
          default_agent_id: formAgentId || 'intelligence-hub',
          session_mode: formSessionMode,
          require_binding: formRequireBinding,
          allowed_peers: peers,
          config: configPayload,
        })
        setNotice(`已创建通道「${created.name}」。`)
      }
      setEditorOpen(false)
      invalidateAll()
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : '保存消息通道失败')
    } finally {
      setSavingChannel(false)
    }
  }

  const handleToggle = async (ch: ChannelRecord) => {
    setBusyId(ch.id)
    setError('')
    try {
      await toggleChannel(ch.id, !ch.enabled)
      invalidateAll()
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : '切换通道状态失败')
    } finally {
      setBusyId('')
    }
  }

  const handleRestart = async (ch: ChannelRecord) => {
    setBusyId(ch.id)
    setError('')
    try {
      await restartChannel(ch.id)
      setNotice(`已重启通道「${ch.name}」。`)
      invalidateAll()
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : '重启通道失败')
    } finally {
      setBusyId('')
    }
  }

  const handleDelete = async (ch: ChannelRecord) => {
    setBusyId(ch.id)
    setError('')
    try {
      await deleteChannel(ch.id)
      setQrMap((prev) => {
        const next = { ...prev }
        delete next[ch.id]
        return next
      })
      setNotice(`已删除通道「${ch.name}」。`)
      invalidateAll()
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : '删除通道失败')
    } finally {
      setBusyId('')
    }
  }

  const handleStartQr = async (ch: ChannelRecord) => {
    setBusyId(ch.id)
    setError('')
    try {
      const qr = await startWechatQrLogin(ch.id)
      setQrMap((prev) => ({ ...prev, [ch.id]: qr }))
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : '获取二维码失败')
    } finally {
      setBusyId('')
    }
  }

  const handleWechatLogout = async (ch: ChannelRecord) => {
    setBusyId(ch.id)
    setError('')
    try {
      await logoutWechatChannel(ch.id)
      setQrMap((prev) => {
        const next = { ...prev }
        delete next[ch.id]
        return next
      })
      setNotice(`已退出「${ch.name}」的微信登录。`)
      invalidateAll()
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : '退出登录失败')
    } finally {
      setBusyId('')
    }
  }

  const handleTestSend = async () => {
    if (!testTargetChannel) return
    setSendingTest(true)
    setError('')
    try {
      await testChannel(testTargetChannel.id, testTo.trim(), testText.trim())
      setNotice(`测试消息已发送（通道：${testTargetChannel.name}）。`)
      setTestTargetChannel(null)
      invalidateAll()
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : '测试发送失败')
    } finally {
      setSendingTest(false)
    }
  }

  const handleSaveBinding = async () => {
    if (!bindExternalId.trim()) {
      setError('请填写外部平台用户 ID（如微信 open_id / 飞书 open_id / TG user_id）')
      return
    }
    setSavingBinding(true)
    setError('')
    try {
      await upsertChannelBinding({
        channel_id: bindChannelId || '*',
        external_user_id: bindExternalId.trim(),
        agent_id: bindAgentId || 'intelligence-hub',
        user_alias: bindAlias.trim(),
      })
      setBindingOpen(false)
      setBindExternalId('')
      setBindAlias('')
      setNotice('用户路由绑定已保存。')
      invalidateAll()
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : '保存绑定失败')
    } finally {
      setSavingBinding(false)
    }
  }

  const handleCopyWebhook = async (key: string, path: string) => {
    const fullUrl =
      typeof window !== 'undefined' ? `${window.location.origin}${path}` : path
    const ok = await copyTextToClipboard(fullUrl)
    if (ok) {
      setCopiedKey(key)
      window.setTimeout(() => setCopiedKey((prev) => (prev === key ? '' : prev)), 1600)
    } else {
      setError('复制失败，请手动选中地址复制')
    }
  }

  const wecomBots: WeComAiBotStatus[] = useMemo(() => {
    const st = wecomBotQuery.data
    if (!st) return []
    if (Array.isArray(st.bots) && st.bots.length > 0) return st.bots
    return [st]
  }, [wecomBotQuery.data])

  const editingWecomBot = useMemo(
    () => (wecomEditingKey ? wecomBots.find((b) => b.id === wecomEditingKey) ?? null : null),
    [wecomBots, wecomEditingKey],
  )

  const openWeComCreateModal = () => {
    setWecomEditingKey(null)
    setWecomBotName('')
    setWecomCustomSlug('')
    setWecomBotId('')
    setWecomSecret('')
    setWecomWsUrl('wss://openws.work.weixin.qq.com')
    setWecomAgentId(agents.find((a) => a.id === 'product-selector')?.id || 'intelligence-hub')
    setWecomWelcome('')
    setWecomEnabled(true)
    setError('')
    setWecomModalOpen(true)
  }

  const openWeComEditModal = (bot: WeComAiBotStatus) => {
    setWecomEditingKey(bot.id || 'default')
    setWecomBotName(bot.name || (bot.is_default ? '默认企微机器人' : bot.id))
    setWecomCustomSlug(bot.id || 'default')
    setWecomBotId(bot.bot_id ?? '')
    setWecomSecret('')
    setWecomWsUrl(bot.ws_url || 'wss://openws.work.weixin.qq.com')
    setWecomAgentId(bot.default_agent_id || 'intelligence-hub')
    setWecomWelcome(bot.welcome_text ?? '')
    setWecomEnabled(bot.enabled ?? true)
    setError('')
    setWecomModalOpen(true)
  }

  const handleSaveWeComBot = async () => {
    setSavingWecom(true)
    setError('')
    try {
      if (wecomEditingKey === null) {
        if (!wecomBotName.trim()) {
          throw new Error('请填写机器人名称（如：智能选品报价助手）')
        }
        await createWeComAiBot({
          ...(wecomCustomSlug.trim() ? { id: wecomCustomSlug.trim() } : {}),
          name: wecomBotName.trim(),
          enabled: wecomEnabled,
          bot_id: wecomBotId.trim(),
          secret: wecomSecret.trim(),
          ws_url: wecomWsUrl.trim() || undefined,
          default_agent_id: wecomAgentId || 'intelligence-hub',
          welcome_text: wecomWelcome.trim() || undefined,
        })
        setNotice(`企业微信机器人「${wecomBotName.trim()}」已创建并开始连接。`)
      } else {
        await updateWeComAiBot(wecomEditingKey, {
          name: wecomBotName.trim() || undefined,
          enabled: wecomEnabled,
          bot_id: wecomBotId.trim(),
          ...(wecomSecret.trim() ? { secret: wecomSecret.trim() } : {}),
          ws_url: wecomWsUrl.trim() || undefined,
          default_agent_id: wecomAgentId || 'intelligence-hub',
          welcome_text: wecomWelcome.trim(),
        })
        setNotice('企业微信智能机器人配置已保存。')
      }
      setWecomModalOpen(false)
      invalidateAll()
      void queryClient.invalidateQueries({ queryKey: ['plugins'] })
      void queryClient.invalidateQueries({ queryKey: ['plugin-detail', 'wecom-aibot'] })
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : '保存企业微信智能机器人失败')
    } finally {
      setSavingWecom(false)
    }
  }

  const handleReconnectWeComBot = async (bot: WeComAiBotStatus) => {
    const key = bot.id || 'default'
    setBusyId(`wecom-reconnect-${key}`)
    setError('')
    try {
      await reconnectWeComAiBotById(key)
      setNotice(`已触发企业微信机器人「${bot.name || key}」重新连接。`)
      invalidateAll()
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : '重连失败')
    } finally {
      setBusyId('')
    }
  }

  const handleDeleteWeComBot = async (bot: WeComAiBotStatus) => {
    if (bot.is_default || bot.id === 'default') return
    if (!window.confirm(`确定删除企业微信机器人「${bot.name || bot.id}」？将断开其长连接并移除凭证与会话绑定。`)) {
      return
    }
    setBusyId(`wecom-delete-${bot.id}`)
    setError('')
    try {
      await deleteWeComAiBot(bot.id)
      setNotice(`已删除企业微信机器人「${bot.name || bot.id}」。`)
      invalidateAll()
      void queryClient.invalidateQueries({ queryKey: ['plugins'] })
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : '删除失败')
    } finally {
      setBusyId('')
    }
  }

  const handleQuickChangeWeComAgent = async (bot: WeComAiBotStatus, nextAgentId: string) => {
    const key = bot.id || 'default'
    if (!bot.configured) {
      openWeComEditModal({ ...bot, default_agent_id: nextAgentId })
      return
    }
    setBusyId(`wecom-agent-${key}`)
    setError('')
    try {
      await updateWeComAiBot(key, { default_agent_id: nextAgentId })
      setNotice(`企业微信机器人「${bot.name || key}」默认智能体已切换为 ${nextAgentId}。`)
      invalidateAll()
      void queryClient.invalidateQueries({ queryKey: ['plugins'] })
      void queryClient.invalidateQueries({ queryKey: ['plugin-detail', 'wecom-aibot'] })
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : '切换智能体失败')
    } finally {
      setBusyId('')
    }
  }

  return (
    <div className="space-y-6">
      {(notice || error) && (
        <div
          className={`rounded-xl border px-4 py-2.5 text-xs ${
            error
              ? 'border-destructive/30 bg-destructive/10 text-destructive'
              : 'border-emerald-500/30 bg-emerald-500/10 text-emerald-700 dark:text-emerald-400'
          }`}
        >
          {error || notice}
        </div>
      )}

      {/* 1. Built-in WeCom AI Bots (Multi-bot WebSocket long-connection + File I/O) */}
      <SettingsGroup
        title="企业微信智能机器人（长连接 · 多机器人 · 收发文件）"
        description="基于企微官方 WebSocket 长连接（wss://openws.work.weixin.qq.com），免公网 IP，支持并行添加多个独立机器人、接收解密文件/图片并自动回传导出报表。"
        label="企业微信智能机器人"
        action={
          <div className="flex items-center gap-3">
            <Button size="sm" variant="outline" onClick={openWeComCreateModal}>
              <Plus size={14} />
              新增企微机器人
            </Button>
            <Link
              to="/plugins"
              search={{ name: 'wecom-aibot' }}
              className="text-xs text-muted-foreground underline-offset-4 hover:text-foreground hover:underline"
            >
              插件中心
            </Link>
          </div>
        }
      >
        {wecomBots.length === 0 ? (
          <SettingsRow
            title="正在读取企业微信智能机器人状态..."
            description="加载内置主机器人与已添加的独立企微机器人列表"
            control={null}
          />
        ) : (
          wecomBots.map((bot) => {
            const key = bot.id || 'default'
            const pill = statusPill(
              bot.authenticated
                ? 'connected'
                : bot.enabled
                  ? bot.state === 'auth_failed' || bot.state === 'disconnected'
                    ? 'error'
                    : 'starting'
                  : 'stopped',
            )
            return (
              <SettingsRow
                key={key}
                title={
                  <div className="flex flex-wrap items-center gap-2">
                    <Bot size={15} className="text-primary" />
                    <span className="font-medium">
                      {bot.name || (bot.is_default ? '默认企微机器人' : key)}
                    </span>
                    <span className="rounded bg-muted px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground">
                      {key}
                    </span>
                    <span
                      className={`inline-flex items-center gap-1.5 rounded-full border px-2 py-0.5 text-[11px] font-medium ${pill.badgeClass}`}
                    >
                      <span className={`size-1.5 rounded-full ${pill.dotClass}`} />
                      {pill.label}
                    </span>
                  </div>
                }
                description={
                  <div className="space-y-0.5">
                    <p>
                      Bot ID：{bot.bot_id || '未配置'} · 默认智能体：
                      {bot.default_agent_id || 'intelligence-hub'} · 消息收/发：
                      {bot.messages_received}/{bot.messages_replied} · 文件收/发：
                      {bot.files_received ?? 0}/{bot.files_sent ?? 0}
                    </p>
                    {bot.last_error && (
                      <p className="text-destructive">错误：{bot.last_error}</p>
                    )}
                  </div>
                }
                control={
                  <div className="flex flex-wrap items-center gap-2">
                    <Select
                      aria-label={`企业微信机器人 ${bot.name || key} 默认智能体`}
                      value={bot.default_agent_id || 'intelligence-hub'}
                      disabled={busyId === `wecom-agent-${key}` || savingWecom}
                      onChange={(e) => void handleQuickChangeWeComAgent(bot, e.target.value)}
                      className="h-8 max-w-52 rounded-lg border border-border-accent bg-background px-2.5 text-xs text-foreground outline-none disabled:opacity-60"
                    >
                      {agents.length === 0 && (
                        <option value={bot.default_agent_id || 'intelligence-hub'}>
                          {bot.default_agent_id || 'intelligence-hub'}
                        </option>
                      )}
                      {agents.map((a) => (
                        <option key={a.id} value={a.id}>
                          {a.nickname || a.name || a.id} ({a.id})
                        </option>
                      ))}
                    </Select>
                    <Button size="sm" variant="outline" onClick={() => openWeComEditModal(bot)}>
                      <Settings2 size={14} />
                      配置
                    </Button>
                    {bot.configured && (
                      <Button
                        size="sm"
                        variant="outline"
                        disabled={busyId === `wecom-reconnect-${key}`}
                        onClick={() => void handleReconnectWeComBot(bot)}
                      >
                        <RefreshCw
                          size={14}
                          className={busyId === `wecom-reconnect-${key}` ? 'animate-spin' : ''}
                        />
                        重连
                      </Button>
                    )}
                    {!bot.is_default && key !== 'default' && (
                      <Button
                        size="sm"
                        variant="outline"
                        disabled={busyId === `wecom-delete-${key}`}
                        onClick={() => void handleDeleteWeComBot(bot)}
                        className="text-destructive hover:text-destructive"
                      >
                        <Trash2 size={14} />
                      </Button>
                    )}
                  </div>
                }
              />
            )
          })
        )}
      </SettingsGroup>

      {/* 2. Quick Add Multi-Channel */}
      <section className="space-y-3" aria-label="添加消息通道">
        <SectionHeading
          title="多通道接入中心"
          description="支持个人微信（OpeniLink 扫码）、企业微信自建应用回调、飞书 / Lark、Telegram 与通用 Webhook。"
        />
        <div className="grid gap-2.5 sm:grid-cols-2 lg:grid-cols-3">
          {CHANNEL_KINDS.map((item) => (
            <button
              key={item.kind}
              type="button"
              onClick={() => openCreateDialog(item.kind)}
              className="group flex flex-col justify-between gap-2 rounded-xl border border-border bg-card p-3.5 text-left transition-colors hover:border-border-accent hover:bg-muted/35"
            >
              <div className="flex items-start justify-between gap-2">
                <div className="flex items-center gap-2">
                  <span className="inline-flex size-7 items-center justify-center rounded-lg border border-border bg-background text-primary">
                    {item.kind === 'wechat_ilink' ? (
                      <QrCode size={14} />
                    ) : item.kind === 'webhook' ? (
                      <Webhook size={14} />
                    ) : item.kind === 'telegram' ? (
                      <Globe size={14} />
                    ) : (
                      <MessagesSquare size={14} />
                    )}
                  </span>
                  <div>
                    <p className="text-sm font-medium text-foreground">{item.label}</p>
                    <p className="text-[11px] text-muted-foreground">{item.badge}</p>
                  </div>
                </div>
                <Plus
                  size={15}
                  className="shrink-0 text-muted-foreground transition-transform group-hover:scale-110 group-hover:text-foreground"
                />
              </div>
              <p className="text-xs leading-relaxed text-muted-foreground">{item.summary}</p>
            </button>
          ))}
        </div>
      </section>

      {/* 3. Configured Channels List */}
      <section className="space-y-3" aria-label="已配置消息通道">
        <SectionHeading
          title={`已配置通道 (${channels.length})`}
          description="每条外部对话默认隔离独立会话（支持在微信/飞书/TG 中发送 /new 开启新会话、/status 查看状态、/stop 中止执行）。"
          action={
            <Button
              size="sm"
              variant="ghost"
              onClick={() => invalidateAll()}
              disabled={channelsQuery.isFetching}
            >
              <RefreshCw size={13} className={channelsQuery.isFetching ? 'animate-spin' : ''} />
              刷新
            </Button>
          }
        />

        {channels.length === 0 ? (
          <SettingsCard className="py-8 text-center">
            <MessageSquare className="mx-auto mb-2 size-7 text-muted-foreground/60" />
            <p className="text-sm font-medium text-foreground">还没有配置任何多通道实例</p>
            <p className="mt-1 text-xs text-muted-foreground">
              点击上方卡片（如「个人微信」扫码即可免公网 IP 对话）快速创建一个通道。
            </p>
          </SettingsCard>
        ) : (
          <div className="space-y-3">
            {channels.map((ch) => {
              const pill = statusPill(ch.status?.state ?? 'stopped')
              const meta = kindMeta(ch.kind)
              const qr = qrMap[ch.id]
              const isBusy = busyId === ch.id
              const fullWebhookUrl =
                ch.webhook_path && typeof window !== 'undefined'
                  ? `${window.location.origin}${ch.webhook_path}`
                  : ch.webhook_path

              return (
                <SettingsCard key={ch.id} className="space-y-3">
                  <div className="flex flex-col gap-3 sm:flex-row sm:items-start sm:justify-between">
                    <div className="min-w-0 space-y-1">
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="text-sm font-medium text-foreground">{ch.name}</span>
                        <span className="rounded-md border border-border bg-muted/60 px-1.5 py-0.5 text-[11px] text-muted-foreground">
                          {meta.label}
                        </span>
                        <span
                          className={`inline-flex items-center gap-1.5 rounded-full border px-2 py-0.5 text-[11px] font-medium ${pill.badgeClass}`}
                        >
                          <span className={`size-1.5 rounded-full ${pill.dotClass}`} />
                          {pill.label}
                        </span>
                      </div>

                      <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-muted-foreground">
                        <span>ID: {ch.id}</span>
                        <span>默认智能体: {ch.default_agent_id}</span>
                        <span>
                          会话: {ch.session_mode === 'main' ? '共享主会话' : '按用户隔离'}
                        </span>
                        {ch.status?.connected_account && (
                          <span className="text-foreground">
                            账号: {ch.status.connected_account}
                          </span>
                        )}
                        <span>
                          收/发: {ch.status?.inbound_count ?? 0}/{ch.status?.outbound_count ?? 0}
                        </span>
                      </div>

                      {ch.status?.last_error && (
                        <p className="text-xs text-destructive">
                          最近错误：{ch.status.last_error}
                        </p>
                      )}
                    </div>

                    <div className="flex flex-wrap items-center gap-1.5">
                      <Button
                        size="sm"
                        variant={ch.enabled ? 'outline' : 'default'}
                        disabled={isBusy}
                        onClick={() => void handleToggle(ch)}
                      >
                        {ch.enabled ? '停用' : '启用'}
                      </Button>

                      {ch.kind === 'wechat_ilink' && (
                        <>
                          <Button
                            size="sm"
                            variant="outline"
                            disabled={isBusy}
                            onClick={() => void handleStartQr(ch)}
                          >
                            <QrCode size={14} />
                            {hasSecretFlag(ch.config, 'bot_token') ? '重新扫码' : '扫码登录'}
                          </Button>
                          {hasSecretFlag(ch.config, 'bot_token') && (
                            <Button
                              size="sm"
                              variant="outline"
                              disabled={isBusy}
                              onClick={() => void handleWechatLogout(ch)}
                            >
                              <Unplug size={14} />
                              退出登录
                            </Button>
                          )}
                        </>
                      )}

                      <Button
                        size="sm"
                        variant="outline"
                        disabled={isBusy}
                        onClick={() => {
                          setTestTargetChannel(ch)
                          setTestTo('')
                          setError('')
                        }}
                      >
                        <Send size={13} />
                        测试
                      </Button>

                      <Button
                        size="sm"
                        variant="outline"
                        disabled={isBusy}
                        onClick={() => openEditDialog(ch)}
                      >
                        <Settings2 size={13} />
                        编辑
                      </Button>

                      <Button
                        size="icon-sm"
                        variant="ghost"
                        title="重启通道"
                        disabled={isBusy}
                        onClick={() => void handleRestart(ch)}
                      >
                        <RefreshCw size={13} className={isBusy ? 'animate-spin' : ''} />
                      </Button>

                      <Button
                        size="icon-sm"
                        variant="destructive-secondary"
                        title="删除通道"
                        disabled={isBusy}
                        onClick={() => void handleDelete(ch)}
                      >
                        <Trash2 size={13} />
                      </Button>
                    </div>
                  </div>

                  {/* Webhook URL hint */}
                  {fullWebhookUrl && (
                    <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-border bg-muted/40 px-3 py-2 text-xs">
                      <div className="min-w-0 flex-1">
                        <span className="mr-2 text-muted-foreground">回调地址 (Webhook):</span>
                        <code className="break-all font-mono text-[11px] text-foreground">
                          {fullWebhookUrl}
                        </code>
                      </div>
                      <Button
                        size="xs"
                        variant="outline"
                        onClick={() => void handleCopyWebhook(ch.id, ch.webhook_path!)}
                      >
                        {copiedKey === ch.id ? <Check size={12} /> : <Copy size={12} />}
                        {copiedKey === ch.id ? '已复制' : '复制'}
                      </Button>
                    </div>
                  )}

                  {/* Inline QR code panel for WeChat OpeniLink */}
                  {ch.kind === 'wechat_ilink' && qr && qr.status !== 'idle' && (
                    <div className="flex flex-col items-start gap-4 rounded-lg border border-border bg-muted/30 p-3.5 sm:flex-row sm:items-center">
                      {qr.qr_svg && qr.status !== 'confirmed' && (
                        <div className="shrink-0 overflow-hidden rounded-lg border border-border bg-white p-2">
                          <img
                            src={`data:image/svg+xml;utf8,${encodeURIComponent(qr.qr_svg)}`}
                            alt="微信登录二维码"
                            className="size-36"
                          />
                        </div>
                      )}
                      <div className="space-y-1.5 text-xs">
                        <div className="flex items-center gap-2 font-medium text-foreground">
                          {(qr.status === 'wait' || qr.status === 'scanned') && (
                            <Loader2 size={13} className="animate-spin text-primary" />
                          )}
                          <span>
                            {qr.status === 'confirmed'
                              ? '微信已登录'
                              : qr.status === 'scanned'
                                ? '已扫码，等待手机确认'
                                : qr.status === 'expired'
                                  ? '二维码已过期'
                                  : '等待扫码'}
                          </span>
                        </div>
                        <p className="text-muted-foreground">{qr.message}</p>
                        {qr.ilink_bot_id && (
                          <p className="text-muted-foreground">Bot ID: {qr.ilink_bot_id}</p>
                        )}
                      </div>
                    </div>
                  )}
                </SettingsCard>
              )
            })}
          </div>
        )}
      </section>

      {/* 4. User <-> Agent Routing Bindings */}
      <SettingsGroup
        title="用户与智能体路由绑定"
        description="按外部用户 ID（微信 open_id、飞书 open_id、TG user_id 等）精确路由到指定智能体；未命中绑定时走通道默认智能体。"
        label="用户路由绑定"
        action={
          <Button
            size="sm"
            variant="outline"
            onClick={() => {
              setBindChannelId(channels[0]?.id ?? '*')
              setBindExternalId('')
              setBindAlias('')
              setBindAgentId('intelligence-hub')
              setError('')
              setBindingOpen(true)
            }}
          >
            <Plus size={14} />
            添加绑定
          </Button>
        }
      >
        {bindings.length === 0 ? (
          <div className="px-4 py-5 text-xs text-muted-foreground">
            暂无自定义用户绑定。未绑定用户发消息时将由对应通道的「默认智能体」处理。
          </div>
        ) : (
          bindings.map((b) => (
            <SettingsRow
              key={b.id}
              title={
                <span className="font-mono text-xs">
                  {b.external_user_id}
                  {b.user_alias ? ` (${b.user_alias})` : ''}
                </span>
              }
              description={`通道：${b.channel_id === '*' ? '全部通道 (*)' : b.channel_id} → 智能体：${b.agent_id}`}
              control={
                <Button
                  size="icon-sm"
                  variant="destructive-secondary"
                  title="删除绑定"
                  onClick={() => {
                    void deleteChannelBinding(b.id)
                      .then(() => invalidateAll())
                      .catch((e) =>
                        setError(e instanceof Error ? e.message : '删除绑定失败'),
                      )
                  }}
                >
                  <Trash2 size={13} />
                </Button>
              }
            />
          ))
        )}

        {legacyBindings.length > 0 && (
          <div className="bg-muted/30 px-4 py-2.5 text-[11px] text-muted-foreground">
            同时兼容 {legacyBindings.length} 条历史 OpeniLink 绑定（`openilink.db`）：
            {legacyBindings.map((lb) => `${lb.open_id}→${lb.agent_id}`).join('，')}
          </div>
        )}
      </SettingsGroup>

      {/* Dialog: Create / Edit Channel */}
      <Dialog open={editorOpen} onOpenChange={setEditorOpen}>
        <DialogContent className="max-h-[88vh] overflow-y-auto sm:max-w-lg">
          <DialogHeader>
            <DialogTitle>
              {editingChannel
                ? `编辑通道 · ${editingChannel.name}`
                : `接入 ${kindMeta(formKind).label}`}
            </DialogTitle>
            <DialogDescription>{kindMeta(formKind).summary}</DialogDescription>
          </DialogHeader>

          <div className="space-y-3.5 text-xs">
            <div className="space-y-1.5">
              <label className="font-medium text-foreground">通道名称</label>
              <Input
                value={formName}
                onChange={(e) => setFormName(e.target.value)}
                placeholder="例如：我的个人微信"
              />
            </div>

            <div className="grid gap-3 sm:grid-cols-2">
              <div className="space-y-1.5">
                <label className="font-medium text-foreground">默认智能体</label>
                <Select value={formAgentId}
                onChange={(e) => setFormAgentId(e.target.value)}
                className="block h-9 w-full rounded-lg border border-border-accent/90 bg-card/85 px-3 text-sm text-foreground outline-none dark:bg-input/70">{agents.length === 0 && <option value="intelligence-hub">intelligence-hub</option>}
                {agents.map((a) => (
                  <option key={a.id} value={a.id}>
                    {a.nickname || a.name || a.id} ({a.id})
                  </option>
                ))}</Select>
              </div>

              <div className="space-y-1.5">
                <label className="font-medium text-foreground">会话模式</label>
                <Select value={formSessionMode}
                onChange={(e) => setFormSessionMode(e.target.value as SessionMode)}
                className="block h-9 w-full rounded-lg border border-border-accent/90 bg-card/85 px-3 text-sm text-foreground outline-none dark:bg-input/70"><option value="per_peer">按用户独立会话 (per_peer)</option>
                <option value="main">共享主会话 (main)</option></Select>
              </div>
            </div>

            {/* Kind-specific config fields */}
            {formKind === 'wechat_ilink' && (
              <div className="space-y-2.5 rounded-lg border border-border bg-muted/25 p-3">
                <p className="text-muted-foreground">
                  个人微信使用 OpeniLink 扫码登录，创建后在通道卡片点击「扫码登录」即可。
                </p>
                <div className="space-y-1">
                  <label className="font-medium text-foreground">网关 Base URL（可选）</label>
                  <Input
                    value={formSettings.base_url ?? ''}
                    onChange={(e) => updateSettingField('base_url', e.target.value)}
                    placeholder="默认 https://ilinkai.weixin.qq.com"
                  />
                </div>
              </div>
            )}

            {formKind === 'wecom' && (
              <div className="space-y-2.5 rounded-lg border border-border bg-muted/25 p-3">
                <div className="grid gap-2.5 sm:grid-cols-2">
                  <div className="space-y-1">
                    <label className="font-medium text-foreground">企业 ID (CorpID)</label>
                    <Input
                      value={formSettings.corp_id ?? ''}
                      onChange={(e) => updateSettingField('corp_id', e.target.value)}
                      placeholder="ww..."
                    />
                  </div>
                  <div className="space-y-1">
                    <label className="font-medium text-foreground">应用 AgentID</label>
                    <Input
                      value={formSettings.agent_id ?? ''}
                      onChange={(e) => updateSettingField('agent_id', e.target.value)}
                      placeholder="1000002"
                    />
                  </div>
                </div>
                <div className="space-y-1">
                  <label className="font-medium text-foreground">应用 Secret</label>
                  <Input
                    type="password"
                    value={formSettings.corp_secret ?? ''}
                    onChange={(e) => updateSettingField('corp_secret', e.target.value)}
                    placeholder={secretPlaceholder(
                      editingChannel?.config ?? {},
                      'corp_secret',
                      '应用凭证密钥',
                    )}
                  />
                </div>
                <div className="grid gap-2.5 sm:grid-cols-2">
                  <div className="space-y-1">
                    <label className="font-medium text-foreground">回调 Token</label>
                    <Input
                      type="password"
                      value={formSettings.callback_token ?? ''}
                      onChange={(e) => updateSettingField('callback_token', e.target.value)}
                      placeholder={secretPlaceholder(
                        editingChannel?.config ?? {},
                        'callback_token',
                        '回调 Token',
                      )}
                    />
                  </div>
                  <div className="space-y-1">
                    <label className="font-medium text-foreground">EncodingAESKey</label>
                    <Input
                      type="password"
                      value={formSettings.encoding_aes_key ?? ''}
                      onChange={(e) => updateSettingField('encoding_aes_key', e.target.value)}
                      placeholder={secretPlaceholder(
                        editingChannel?.config ?? {},
                        'encoding_aes_key',
                        '43 位 Base64 密钥',
                      )}
                    />
                  </div>
                </div>
                <div className="space-y-1">
                  <label className="font-medium text-foreground">群机器人 Webhook（可选）</label>
                  <Input
                    type="password"
                    value={formSettings.group_webhook_url ?? ''}
                    onChange={(e) => updateSettingField('group_webhook_url', e.target.value)}
                    placeholder={secretPlaceholder(
                      editingChannel?.config ?? {},
                      'group_webhook_url',
                      'https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=...',
                    )}
                  />
                </div>
              </div>
            )}

            {formKind === 'feishu' && (
              <div className="space-y-2.5 rounded-lg border border-border bg-muted/25 p-3">
                <div className="space-y-1">
                  <label className="font-medium text-foreground">App ID</label>
                  <Input
                    value={formSettings.app_id ?? ''}
                    onChange={(e) => updateSettingField('app_id', e.target.value)}
                    placeholder="cli_..."
                  />
                </div>
                <div className="space-y-1">
                  <label className="font-medium text-foreground">App Secret</label>
                  <Input
                    type="password"
                    value={formSettings.app_secret ?? ''}
                    onChange={(e) => updateSettingField('app_secret', e.target.value)}
                    placeholder={secretPlaceholder(
                      editingChannel?.config ?? {},
                      'app_secret',
                      '飞书应用 App Secret',
                    )}
                  />
                </div>
                <div className="grid gap-2.5 sm:grid-cols-2">
                  <div className="space-y-1">
                    <label className="font-medium text-foreground">Verification Token</label>
                    <Input
                      type="password"
                      value={formSettings.verification_token ?? ''}
                      onChange={(e) => updateSettingField('verification_token', e.target.value)}
                      placeholder={secretPlaceholder(
                        editingChannel?.config ?? {},
                        'verification_token',
                        '可选',
                      )}
                    />
                  </div>
                  <div className="space-y-1">
                    <label className="font-medium text-foreground">Encrypt Key</label>
                    <Input
                      type="password"
                      value={formSettings.encrypt_key ?? ''}
                      onChange={(e) => updateSettingField('encrypt_key', e.target.value)}
                      placeholder={secretPlaceholder(
                        editingChannel?.config ?? {},
                        'encrypt_key',
                        '可选事件加密密钥',
                      )}
                    />
                  </div>
                </div>
              </div>
            )}

            {formKind === 'telegram' && (
              <div className="space-y-2.5 rounded-lg border border-border bg-muted/25 p-3">
                <div className="space-y-1">
                  <label className="font-medium text-foreground">Bot Token</label>
                  <Input
                    type="password"
                    value={formSettings.bot_token ?? ''}
                    onChange={(e) => updateSettingField('bot_token', e.target.value)}
                    placeholder={secretPlaceholder(
                      editingChannel?.config ?? {},
                      'bot_token',
                      '123456:ABC-DEF...',
                    )}
                  />
                </div>
                <div className="space-y-1">
                  <label className="font-medium text-foreground">API Base URL（可选代理）</label>
                  <Input
                    value={formSettings.api_base_url ?? ''}
                    onChange={(e) => updateSettingField('api_base_url', e.target.value)}
                    placeholder="默认 https://api.telegram.org"
                  />
                </div>
              </div>
            )}

            {formKind === 'webhook' && (
              <div className="space-y-2.5 rounded-lg border border-border bg-muted/25 p-3">
                <div className="space-y-1">
                  <label className="font-medium text-foreground">入站签名密钥 / Bearer Token（可选）</label>
                  <Input
                    type="password"
                    value={formSettings.inbound_secret ?? ''}
                    onChange={(e) => updateSettingField('inbound_secret', e.target.value)}
                    placeholder={secretPlaceholder(
                      editingChannel?.config ?? {},
                      'inbound_secret',
                      '用于校验 X-Signature-256 或 Authorization',
                    )}
                  />
                </div>
                <div className="space-y-1">
                  <label className="font-medium text-foreground">异步出站回调 URL（可选）</label>
                  <Input
                    value={formSettings.outbound_url ?? ''}
                    onChange={(e) => updateSettingField('outbound_url', e.target.value)}
                    placeholder="https://your-bridge.example.com/reply"
                  />
                </div>
                <div className="space-y-1">
                  <label className="font-medium text-foreground">出站 Bearer Token（可选）</label>
                  <Input
                    type="password"
                    value={formSettings.outbound_bearer_token ?? ''}
                    onChange={(e) => updateSettingField('outbound_bearer_token', e.target.value)}
                    placeholder={secretPlaceholder(
                      editingChannel?.config ?? {},
                      'outbound_bearer_token',
                      '请求 outbound_url 时携带',
                    )}
                  />
                </div>
              </div>
            )}

            <div className="space-y-1.5">
              <label className="font-medium text-foreground">允许的发送者白名单（可选，逗号分隔）</label>
              <Input
                value={formAllowedPeers}
                onChange={(e) => setFormAllowedPeers(e.target.value)}
                placeholder="留空表示允许所有人；或填 open_id / chat_id"
              />
            </div>

            <label className="flex items-center gap-2 text-xs text-foreground">
              <input
                type="checkbox"
                checked={formRequireBinding}
                onChange={(e) => setFormRequireBinding(e.target.checked)}
                className="size-4 rounded border-border"
              />
              <span>仅允许已绑定的外部用户对话（未绑定用户会收到提醒）</span>
            </label>
          </div>

          <DialogFooter>
            <Button variant="outline" onClick={() => setEditorOpen(false)}>
              取消
            </Button>
            <Button disabled={savingChannel} onClick={() => void handleSaveChannel()}>
              {savingChannel ? '保存中...' : '保存'}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* Dialog: Test Send */}
      <Dialog
        open={testTargetChannel !== null}
        onOpenChange={(open) => {
          if (!open) setTestTargetChannel(null)
        }}
      >
        <DialogContent className="sm:max-w-md">
          <DialogHeader>
            <DialogTitle>测试发送 · {testTargetChannel?.name}</DialogTitle>
            <DialogDescription>
              向指定外部用户或会话 ID 主动发送一条测试文本消息。
            </DialogDescription>
          </DialogHeader>
          <div className="space-y-3 text-xs">
            <div className="space-y-1">
              <label className="font-medium text-foreground">目标用户 / 会话 ID</label>
              <Input
                value={testTo}
                onChange={(e) => setTestTo(e.target.value)}
                placeholder="例如：open_id / userid / Telegram chat_id（企微群机器人可留空）"
              />
            </div>
            <div className="space-y-1">
              <label className="font-medium text-foreground">消息内容</label>
              <Input
                value={testText}
                onChange={(e) => setTestText(e.target.value)}
                placeholder="输入测试消息"
              />
            </div>
          </div>
          <DialogFooter>
            <Button variant="outline" onClick={() => setTestTargetChannel(null)}>
              取消
            </Button>
            <Button disabled={sendingTest} onClick={() => void handleTestSend()}>
              {sendingTest ? '发送中...' : '发送测试'}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* Dialog: Add Binding */}
      <Dialog open={bindingOpen} onOpenChange={setBindingOpen}>
        <DialogContent className="sm:max-w-md">
          <DialogHeader>
            <DialogTitle>添加用户路由绑定</DialogTitle>
            <DialogDescription>
              把外部平台用户映射到指定 Astmora 智能体，优先级高于通道默认智能体。
            </DialogDescription>
          </DialogHeader>
          <div className="space-y-3 text-xs">
            <div className="space-y-1">
              <label className="font-medium text-foreground">适用通道</label>
              <Select value={bindChannelId}
              onChange={(e) => setBindChannelId(e.target.value)}
              className="block h-9 w-full rounded-lg border border-border-accent/90 bg-card/85 px-3 text-sm text-foreground outline-none dark:bg-input/70"><option value="*">全部通道 (*)</option>
              {channels.map((ch) => (
                <option key={ch.id} value={ch.id}>
                  {ch.name} ({ch.id})
                </option>
              ))}</Select>
            </div>
            <div className="space-y-1">
              <label className="font-medium text-foreground">外部用户 ID</label>
              <Input
                value={bindExternalId}
                onChange={(e) => setBindExternalId(e.target.value)}
                placeholder="例如：o9cq...@im.wechat / ou_xxx / 123456789"
              />
            </div>
            <div className="space-y-1">
              <label className="font-medium text-foreground">目标智能体</label>
              <Select value={bindAgentId}
              onChange={(e) => setBindAgentId(e.target.value)}
              className="block h-9 w-full rounded-lg border border-border-accent/90 bg-card/85 px-3 text-sm text-foreground outline-none dark:bg-input/70">{agents.length === 0 && <option value="intelligence-hub">intelligence-hub</option>}
              {agents.map((a) => (
                <option key={a.id} value={a.id}>
                  {a.nickname || a.name || a.id} ({a.id})
                </option>
              ))}</Select>
            </div>
            <div className="space-y-1">
              <label className="font-medium text-foreground">备注别名（可选）</label>
              <Input
                value={bindAlias}
                onChange={(e) => setBindAlias(e.target.value)}
                placeholder="例如：Max"
              />
            </div>
          </div>
          <DialogFooter>
            <Button variant="outline" onClick={() => setBindingOpen(false)}>
              取消
            </Button>
            <Button disabled={savingBinding} onClick={() => void handleSaveBinding()}>
              {savingBinding ? '保存中...' : '保存绑定'}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* Dialog: WeCom AI Bot create / edit */}
      <Dialog open={wecomModalOpen} onOpenChange={setWecomModalOpen}>
        <DialogContent className="sm:max-w-md">
          <DialogHeader>
            <DialogTitle>
              {wecomEditingKey === null
                ? '新增企业微信智能机器人'
                : `配置企业微信机器人 · ${editingWecomBot?.name || wecomEditingKey}`}
            </DialogTitle>
            <DialogDescription>
              填写企微后台智能机器人（API 长连接模式）的 Bot ID 与 Secret，保存后自动建连并开启文件/图片收发。
            </DialogDescription>
          </DialogHeader>
          <div className="space-y-3 text-xs">
            <div className="space-y-1">
              <label className="font-medium text-foreground">机器人名称</label>
              <Input
                value={wecomBotName}
                onChange={(e) => setWecomBotName(e.target.value)}
                placeholder="例如：智能选品报价助手"
              />
            </div>
            {wecomEditingKey === null && (
              <div className="space-y-1">
                <label className="font-medium text-foreground">自定义标识 ID（可选）</label>
                <Input
                  value={wecomCustomSlug}
                  onChange={(e) => setWecomCustomSlug(e.target.value)}
                  placeholder="留空自动生成，如 selector-bot（仅小写字母/数字/-/_）"
                />
              </div>
            )}
            <div className="space-y-1">
              <label className="font-medium text-foreground">Bot ID</label>
              <Input
                value={wecomBotId}
                onChange={(e) => setWecomBotId(e.target.value)}
                placeholder="aib..."
              />
            </div>
            <div className="space-y-1">
              <label className="font-medium text-foreground">Secret</label>
              <Input
                type="password"
                value={wecomSecret}
                onChange={(e) => setWecomSecret(e.target.value)}
                placeholder={
                  editingWecomBot?.credential_saved ? '已加密存入 Vault，留空保持不变' : '填写 Bot Secret'
                }
              />
            </div>
            <div className="space-y-1">
              <label className="font-medium text-foreground">默认路由智能体</label>
              <Select
                value={wecomAgentId}
                onChange={(e) => setWecomAgentId(e.target.value)}
                className="block h-9 w-full rounded-lg border border-border-accent/90 bg-card/85 px-3 text-sm text-foreground outline-none dark:bg-input/70"
              >
                {agents.length === 0 && <option value="intelligence-hub">intelligence-hub</option>}
                {agents.map((a) => (
                  <option key={a.id} value={a.id}>
                    {a.nickname || a.name || a.id} ({a.id})
                  </option>
                ))}
              </Select>
            </div>
            <div className="space-y-1">
              <label className="font-medium text-foreground">欢迎语（可选）</label>
              <Input
                value={wecomWelcome}
                onChange={(e) => setWecomWelcome(e.target.value)}
                placeholder="进入会话时的欢迎消息（留空使用默认）"
              />
            </div>
            <div className="space-y-1">
              <label className="font-medium text-foreground">WebSocket 接入地址（可选）</label>
              <Input
                value={wecomWsUrl}
                onChange={(e) => setWecomWsUrl(e.target.value)}
                placeholder="wss://openws.work.weixin.qq.com"
              />
            </div>
            <label className="flex items-center gap-2 text-xs text-foreground">
              <input
                type="checkbox"
                checked={wecomEnabled}
                onChange={(e) => setWecomEnabled(e.target.checked)}
                className="size-4 rounded border-border"
              />
              <span>启用企业微信智能机器人长连接</span>
            </label>
          </div>
          <DialogFooter>
            <Button variant="outline" onClick={() => setWecomModalOpen(false)}>
              取消
            </Button>
            <Button disabled={savingWecom} onClick={() => void handleSaveWeComBot()}>
              {savingWecom ? '保存中...' : wecomEditingKey === null ? '创建并连接' : '保存并连接'}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </div>
  )
}
