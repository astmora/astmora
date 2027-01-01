import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import {
  AlertCircle,
  Bot,
  Check,
  CheckCircle2,
  Clock,
  Cog,
  Copy,
  History,
  KeyRound,
  Pencil,
  Play,
  Plus,
  Power,
  RefreshCw,
  RotateCw,
  Search,
  Shield,
  Terminal,
  Trash2,
  Webhook,
  Zap,
} from 'lucide-react'
import { useEffect, useMemo, useState } from 'react'

import { deleteSchedule, listAgents, listCredentials } from '@/api'
import { PaneHeader } from '@/components/pane-header'
import { PhoneBar } from '@/components/phone-bar'
import {
  buildFullWebhookUrl,
  createTrigger,
  deleteTrigger,
  fetchTriggerRuns,
  fetchTriggersOverview,
  fireSystemBuiltinTrigger,
  fireTriggerManual,
  previewCronExpression,
  rotateTriggerSecret,
  toggleTrigger,
  updateTrigger,
  type CronPreviewFire,
  type ScheduleMode,
  type SystemMethodSpec,
  type TriggerActionKind,
  type TriggerConcurrencyPolicy,
  type TriggerRunRecord,
  type TriggerSourceKind,
  type TriggerView,
} from '@/components/triggers/api'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import { Select } from '@/components/ui/select'
import { SidebarTrigger } from '@/components/ui/sidebar'
import { displayName } from '@/people'

type PageTab = 'list' | 'runs'
type SourceFilter = 'all' | 'schedule' | 'external' | 'agent_schedule' | 'system_builtin'
type ActionFilter = 'all' | TriggerActionKind

const CRON_PRESETS: Array<{ label: string; expr: string }> = [
  { label: '每 5 分钟', expr: '*/5 * * * *' },
  { label: '每小时整点', expr: '0 * * * *' },
  { label: '每天 09:00', expr: '0 9 * * *' },
  { label: '工作日 09:00', expr: '0 9 * * 1-5' },
  { label: '每天 22:00', expr: '0 22 * * *' },
  { label: '每周一 10:00', expr: '0 10 * * 1' },
]

const INTERVAL_UNITS = [
  { id: 'minute', label: '分钟', factor: 60 },
  { id: 'hour', label: '小时', factor: 3600 },
  { id: 'day', label: '天', factor: 86400 },
  { id: 'second', label: '秒', factor: 1 },
] as const

const TEMPLATE_SNIPPETS = [
  { label: '触发器名称', token: '{{trigger.name}}' },
  { label: '触发时间', token: '{{fired_at}}' },
  { label: '完整 Payload', token: '{{payload}}' },
  { label: 'Payload 字段', token: '{{payload.message}}' },
]

function formatTime(iso?: string | null): string {
  if (!iso) return '—'
  const dt = new Date(iso)
  if (Number.isNaN(dt.getTime())) return iso
  return dt.toLocaleString('zh-CN', {
    month: '2-digit',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit',
    second: '2-digit',
    hour12: false,
  })
}

function formatScheduleSummary(cfg: Record<string, unknown>): string {
  const mode = typeof cfg.mode === 'string' ? cfg.mode : 'cron'
  if (mode === 'cron') {
    return `Cron · ${typeof cfg.cron === 'string' ? cfg.cron : '—'}`
  }
  if (mode === 'interval') {
    const secs = Number(cfg.interval_secs ?? 0)
    if (secs >= 86400 && secs % 86400 === 0) return `每 ${secs / 86400} 天`
    if (secs >= 3600 && secs % 3600 === 0) return `每 ${secs / 3600} 小时`
    if (secs >= 60 && secs % 60 === 0) return `每 ${secs / 60} 分钟`
    return `每 ${secs} 秒`
  }
  return `单次 · ${formatTime(typeof cfg.run_at === 'string' ? cfg.run_at : '')}`
}

function decomposeInterval(secs: number): { amount: number; unit: 'second' | 'minute' | 'hour' | 'day' } {
  if (secs >= 86400 && secs % 86400 === 0) return { amount: secs / 86400, unit: 'day' }
  if (secs >= 3600 && secs % 3600 === 0) return { amount: secs / 3600, unit: 'hour' }
  if (secs >= 60 && secs % 60 === 0) return { amount: secs / 60, unit: 'minute' }
  return { amount: Math.max(30, secs), unit: 'second' }
}

function actionLabel(kind: TriggerActionKind): string {
  if (kind === 'agent_message') return '发消息给 Agent'
  if (kind === 'system_method') return '触发系统方法'
  return '执行脚本'
}

function firedByLabel(firedBy: string): string {
  if (firedBy === 'schedule') return '定时触发'
  if (firedBy === 'external') return '外部 Webhook'
  if (firedBy === 'manual') return '手动触发'
  return firedBy || '—'
}

function RunStatusBadge({ status }: { status: string }) {
  if (status === 'ok') {
    return (
      <span className="inline-flex items-center gap-1 rounded-full bg-emerald-500/12 px-2 py-0.5 text-[11px] font-medium text-emerald-600 dark:text-emerald-400">
        <CheckCircle2 size={11} />
        成功
      </span>
    )
  }
  if (status === 'failed') {
    return (
      <span className="inline-flex items-center gap-1 rounded-full bg-destructive/12 px-2 py-0.5 text-[11px] font-medium text-destructive">
        <AlertCircle size={11} />
        失败
      </span>
    )
  }
  if (status === 'skipped') {
    return (
      <span className="inline-flex items-center gap-1 rounded-full bg-amber-500/12 px-2 py-0.5 text-[11px] font-medium text-amber-600 dark:text-amber-400">
        跳过
      </span>
    )
  }
  return (
    <span className="inline-flex items-center gap-1 rounded-full bg-sky-500/12 px-2 py-0.5 text-[11px] font-medium text-sky-600 dark:text-sky-400">
      执行中
    </span>
  )
}

export function TriggersScreen() {
  const queryClient = useQueryClient()

  const [tab, setTab] = useState<PageTab>('list')
  const [sourceFilter, setSourceFilter] = useState<SourceFilter>('all')
  const [actionFilter, setActionFilter] = useState<ActionFilter>('all')
  const [search, setSearch] = useState('')
  const [runsTriggerFilter, setRunsTriggerFilter] = useState<string>('')
  const [expandedRunId, setExpandedRunId] = useState<string>('')
  const [confirmDeleteId, setConfirmDeleteId] = useState<string>('')
  const [copiedKey, setCopiedKey] = useState<string>('')
  const [banner, setBanner] = useState<{ tone: 'ok' | 'err'; text: string } | null>(null)

  // Editor dialog state
  const [editorOpen, setEditorOpen] = useState(false)
  const [editingId, setEditingId] = useState<string | null>(null)
  const [formName, setFormName] = useState('')
  const [formDesc, setFormDesc] = useState('')
  const [formEnabled, setFormEnabled] = useState(true)
  const [formConcurrency, setFormConcurrency] = useState<TriggerConcurrencyPolicy>('skip')
  const [formTimeoutSecs, setFormTimeoutSecs] = useState('60')
  const [formNotifyFail, setFormNotifyFail] = useState(true)

  // Source fields
  const [formSourceKind, setFormSourceKind] = useState<TriggerSourceKind>('schedule')
  const [formSchedMode, setFormSchedMode] = useState<ScheduleMode>('cron')
  const [formCron, setFormCron] = useState('0 9 * * *')
  const [formIntervalAmount, setFormIntervalAmount] = useState('30')
  const [formIntervalUnit, setFormIntervalUnit] = useState<'second' | 'minute' | 'hour' | 'day'>('minute')
  const [formRunAt, setFormRunAt] = useState('')
  const [cronPreview, setCronPreview] = useState<CronPreviewFire[]>([])
  const [cronPreviewErr, setCronPreviewErr] = useState('')

  const [formExtSlug, setFormExtSlug] = useState('')
  const [formExtAuthMode, setFormExtAuthMode] = useState<'secret' | 'none'>('secret')
  const [formExtFilterPath, setFormExtFilterPath] = useState('')
  const [formExtFilterEquals, setFormExtFilterEquals] = useState('')
  const [formExtDedupPath, setFormExtDedupPath] = useState('')
  const [formExtCooldown, setFormExtCooldown] = useState('')
  const [formExtSync, setFormExtSync] = useState(false)

  // Action fields
  const [formActionKind, setFormActionKind] = useState<TriggerActionKind>('agent_message')
  const [formAgentId, setFormAgentId] = useState('intelligence-hub')
  const [formAgentTarget, setFormAgentTarget] = useState<'main' | 'background' | 'job_queue'>('main')
  const [formMessageTemplate, setFormMessageTemplate] = useState('')
  const [formMethodId, setFormMethodId] = useState('bus.publish_notice')
  const [formMethodParams, setFormMethodParams] = useState<Record<string, unknown>>({})
  const [formMethodRawJson, setFormMethodRawJson] = useState('{}')
  const [formMethodUseRawJson, setFormMethodUseRawJson] = useState(false)
  const [formScriptMode, setFormScriptMode] = useState<'inline' | 'file'>('inline')
  const [formScriptInterpreter, setFormScriptInterpreter] = useState('bash')
  const [formScriptBody, setFormScriptBody] = useState('')
  const [formScriptCwd, setFormScriptCwd] = useState('')
  const [formScriptCredIds, setFormScriptCredIds] = useState<string[]>([])
  const [formError, setFormError] = useState('')

  // Secret reveal dialog
  const [revealedSecret, setRevealedSecret] = useState<{
    name: string
    webhookUrl: string
    secret: string
  } | null>(null)

  // Test Fire dialog
  const [testTarget, setTestTarget] = useState<TriggerView | null>(null)
  const [testPayloadText, setTestPayloadText] = useState('{\n  "message": "手动测试触发"\n}')
  const [testResult, setTestResult] = useState<TriggerRunRecord | null>(null)
  const [testError, setTestError] = useState('')

  const overviewQuery = useQuery({
    queryKey: ['triggers'],
    queryFn: () => fetchTriggersOverview(false),
    staleTime: 10_000,
    refetchInterval: 20_000,
  })

  const runsQuery = useQuery({
    queryKey: ['trigger-runs', runsTriggerFilter],
    queryFn: () => fetchTriggerRuns(runsTriggerFilter || undefined, 80),
    enabled: tab === 'runs',
    staleTime: 5_000,
    refetchInterval: tab === 'runs' ? 10_000 : false,
  })

  const agentsQuery = useQuery({
    queryKey: ['agents'],
    queryFn: listAgents,
    staleTime: 30_000,
  })

  const credentialsQuery = useQuery({
    queryKey: ['credentials'],
    queryFn: () => listCredentials(),
    enabled: editorOpen && formActionKind === 'script',
    staleTime: 30_000,
  })

  const triggers = overviewQuery.data?.triggers ?? []
  const agentSchedules = overviewQuery.data?.agent_schedules ?? []
  const systemBuiltins = overviewQuery.data?.system_builtins ?? []
  const systemMethods = overviewQuery.data?.system_methods ?? []
  const summary = overviewQuery.data?.summary
  const agents = agentsQuery.data ?? []

  const agentNameMap = useMemo(() => {
    const map = new Map<string, string>()
    for (const a of agents) {
      map.set(a.id, displayName(a))
    }
    return map
  }, [agents])

  const methodMap = useMemo(() => {
    const map = new Map<string, SystemMethodSpec>()
    for (const m of systemMethods) {
      map.set(m.id, m)
    }
    return map
  }, [systemMethods])

  const selectedMethodSpec = methodMap.get(formMethodId)

  // Live cron preview in editor
  useEffect(() => {
    if (!editorOpen || formSourceKind !== 'schedule' || formSchedMode !== 'cron') {
      return
    }
    const expr = formCron.trim()
    if (!expr) {
      setCronPreview([])
      setCronPreviewErr('')
      return
    }
    const timer = window.setTimeout(() => {
      void previewCronExpression(expr, 5)
        .then((res) => {
          setCronPreview(res.fires)
          setCronPreviewErr('')
        })
        .catch((err: Error) => {
          setCronPreview([])
          setCronPreviewErr(err.message)
        })
    }, 260)
    return () => window.clearTimeout(timer)
  }, [editorOpen, formSourceKind, formSchedMode, formCron])

  function showBanner(tone: 'ok' | 'err', text: string) {
    setBanner({ tone, text })
    window.setTimeout(() => {
      setBanner((curr) => (curr?.text === text ? null : curr))
    }, 4000)
  }

  function copyText(key: string, text: string) {
    void navigator.clipboard?.writeText(text)
    setCopiedKey(key)
    window.setTimeout(() => setCopiedKey((curr) => (curr === key ? '' : curr)), 1800)
  }

  function invalidateAll() {
    void queryClient.invalidateQueries({ queryKey: ['triggers'] })
    void queryClient.invalidateQueries({ queryKey: ['trigger-runs'] })
    void queryClient.invalidateQueries({ queryKey: ['schedules'] })
  }

  function selectMethodWithDefaults(methodId: string) {
    setFormMethodId(methodId)
    const spec = methodMap.get(methodId)
    const defaults: Record<string, unknown> = {}
    for (const p of spec?.params ?? []) {
      if (p.default_value !== undefined) {
        defaults[p.name] = p.default_value
      }
    }
    setFormMethodParams(defaults)
    setFormMethodRawJson(JSON.stringify(defaults, null, 2))
  }

  function openCreateDialog(defaultSource: TriggerSourceKind = 'schedule') {
    setEditingId(null)
    setFormName('')
    setFormDesc('')
    setFormEnabled(true)
    setFormConcurrency('skip')
    setFormTimeoutSecs('60')
    setFormNotifyFail(true)

    setFormSourceKind(defaultSource)
    setFormSchedMode('cron')
    setFormCron('0 9 * * *')
    setFormIntervalAmount('30')
    setFormIntervalUnit('minute')
    setFormRunAt('')
    setFormExtSlug('')
    setFormExtAuthMode('secret')
    setFormExtFilterPath('')
    setFormExtFilterEquals('')
    setFormExtDedupPath('')
    setFormExtCooldown('')
    setFormExtSync(false)

    setFormActionKind('agent_message')
    setFormAgentId(agents[0]?.id ?? 'intelligence-hub')
    setFormAgentTarget('main')
    setFormMessageTemplate('请处理触发任务「{{trigger.name}}」：\n{{payload}}')
    const defaultMethod = systemMethods[0]?.id ?? 'bus.publish_notice'
    selectMethodWithDefaults(defaultMethod)
    setFormMethodUseRawJson(false)
    setFormScriptMode('inline')
    setFormScriptInterpreter('bash')
    setFormScriptBody('#!/usr/bin/env bash\nset -euo pipefail\necho "Triggered: $ASTMORA_TRIGGER_NAME"')
    setFormScriptCwd('')
    setFormScriptCredIds([])
    setFormError('')
    setEditorOpen(true)
  }

  function openEditDialog(t: TriggerView) {
    setEditingId(t.id)
    setFormName(t.name)
    setFormDesc(t.description)
    setFormEnabled(t.enabled)
    setFormConcurrency(t.concurrency_policy)
    setFormTimeoutSecs(String(t.timeout_secs || 60))
    setFormNotifyFail(t.notify_on_failure)

    setFormSourceKind(t.source_kind)
    const sc = t.source_config ?? {}
    if (t.source_kind === 'schedule') {
      const mode = (typeof sc.mode === 'string' ? sc.mode : 'cron') as ScheduleMode
      setFormSchedMode(mode)
      setFormCron(typeof sc.cron === 'string' ? sc.cron : '0 9 * * *')
      const decomp = decomposeInterval(Number(sc.interval_secs ?? 1800))
      setFormIntervalAmount(String(decomp.amount))
      setFormIntervalUnit(decomp.unit)
      setFormRunAt(typeof sc.run_at === 'string' ? sc.run_at : '')
    } else {
      setFormExtSlug(typeof sc.slug === 'string' ? sc.slug : '')
      setFormExtAuthMode(sc.auth_mode === 'none' ? 'none' : 'secret')
      setFormExtFilterPath(typeof sc.filter_path === 'string' ? sc.filter_path : '')
      setFormExtFilterEquals(typeof sc.filter_equals === 'string' ? sc.filter_equals : '')
      setFormExtDedupPath(typeof sc.dedup_path === 'string' ? sc.dedup_path : '')
      setFormExtCooldown(
        typeof sc.min_interval_secs === 'number' && sc.min_interval_secs > 0
          ? String(sc.min_interval_secs)
          : '',
      )
      setFormExtSync(Boolean(sc.sync_response))
    }

    setFormActionKind(t.action_kind)
    const ac = t.action_config ?? {}
    if (t.action_kind === 'agent_message') {
      setFormAgentId(typeof ac.agent_id === 'string' ? ac.agent_id : 'intelligence-hub')
      setFormAgentTarget(
        ac.session_target === 'background' || ac.session_target === 'job_queue'
          ? ac.session_target
          : 'main',
      )
      setFormMessageTemplate(
        typeof ac.message_template === 'string' ? ac.message_template : '',
      )
    } else if (t.action_kind === 'system_method') {
      const mid = typeof ac.method === 'string' ? ac.method : 'bus.publish_notice'
      setFormMethodId(mid)
      const params =
        ac.params && typeof ac.params === 'object' && !Array.isArray(ac.params)
          ? (ac.params as Record<string, unknown>)
          : {}
      setFormMethodParams(params)
      setFormMethodRawJson(JSON.stringify(params, null, 2))
      setFormMethodUseRawJson(false)
    } else {
      setFormScriptMode(ac.mode === 'file' ? 'file' : 'inline')
      setFormScriptInterpreter(typeof ac.interpreter === 'string' ? ac.interpreter : 'bash')
      setFormScriptBody(typeof ac.script === 'string' ? ac.script : '')
      setFormScriptCwd(typeof ac.working_dir === 'string' ? ac.working_dir : '')
      setFormScriptCredIds(
        Array.isArray(ac.credential_ids)
          ? ac.credential_ids.filter((v): v is string => typeof v === 'string')
          : [],
      )
    }

    setFormError('')
    setEditorOpen(true)
  }

  const saveMutation = useMutation({
    mutationFn: async () => {
      const name = formName.trim()
      if (!name) throw new Error('请填写触发器名称')

      let source_config: Record<string, unknown> = {}
      if (formSourceKind === 'schedule') {
        if (formSchedMode === 'cron') {
          if (!formCron.trim()) throw new Error('请填写 5 段 Cron 表达式')
          source_config = { mode: 'cron', cron: formCron.trim() }
        } else if (formSchedMode === 'interval') {
          const amount = Number(formIntervalAmount)
          const factor = INTERVAL_UNITS.find((u) => u.id === formIntervalUnit)?.factor ?? 60
          const secs = Math.floor(amount * factor)
          if (!Number.isFinite(secs) || secs < 30) {
            throw new Error('固定间隔不能小于 30 秒')
          }
          source_config = { mode: 'interval', interval_secs: secs }
        } else {
          if (!formRunAt.trim()) throw new Error('请填写一次性触发时间')
          source_config = { mode: 'once', run_at: formRunAt.trim() }
        }
      } else {
        source_config = {
          ...(formExtSlug.trim() ? { slug: formExtSlug.trim() } : {}),
          auth_mode: formExtAuthMode,
          ...(formExtFilterPath.trim() ? { filter_path: formExtFilterPath.trim() } : {}),
          ...(formExtFilterEquals.trim() ? { filter_equals: formExtFilterEquals.trim() } : {}),
          ...(formExtDedupPath.trim() ? { dedup_path: formExtDedupPath.trim() } : {}),
          ...(formExtCooldown.trim() && Number(formExtCooldown) > 0
            ? { min_interval_secs: Math.floor(Number(formExtCooldown)) }
            : {}),
          sync_response: formExtSync,
        }
      }

      let action_config: Record<string, unknown> = {}
      if (formActionKind === 'agent_message') {
        if (!formAgentId.trim()) throw new Error('请选择目标智能体')
        if (!formMessageTemplate.trim()) throw new Error('请填写发送给智能体的消息模板')
        action_config = {
          agent_id: formAgentId.trim(),
          message_template: formMessageTemplate,
          session_target: formAgentTarget,
        }
      } else if (formActionKind === 'system_method') {
        if (!formMethodId.trim()) throw new Error('请选择系统方法')
        let params: Record<string, unknown> = formMethodParams
        if (formMethodUseRawJson) {
          try {
            const parsed = JSON.parse(formMethodRawJson || '{}')
            if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
              throw new Error('参数 JSON 必须是对象')
            }
            params = parsed as Record<string, unknown>
          } catch (e) {
            throw new Error(`系统方法参数 JSON 无效：${(e as Error).message}`)
          }
        }
        action_config = { method: formMethodId.trim(), params }
      } else {
        if (!formScriptBody.trim()) {
          throw new Error(formScriptMode === 'file' ? '请填写脚本文件路径' : '请填写脚本内容')
        }
        action_config = {
          mode: formScriptMode,
          interpreter: formScriptInterpreter.trim() || 'bash',
          script: formScriptBody,
          ...(formScriptCwd.trim() ? { working_dir: formScriptCwd.trim() } : {}),
          credential_ids: formScriptCredIds,
        }
      }

      const payload = {
        name,
        description: formDesc.trim(),
        enabled: formEnabled,
        source_kind: formSourceKind,
        source_config,
        action_kind: formActionKind,
        action_config,
        concurrency_policy: formConcurrency,
        timeout_secs: Math.max(1, Math.min(600, Math.floor(Number(formTimeoutSecs) || 60))),
        notify_on_failure: formNotifyFail,
      }

      if (editingId) {
        const res = await updateTrigger(editingId, payload)
        return { trigger: res.trigger, secret: null as string | null }
      }
      const res = await createTrigger(payload)
      return { trigger: res.trigger, secret: res.external_secret ?? null }
    },
    onSuccess: ({ trigger, secret }) => {
      setEditorOpen(false)
      invalidateAll()
      if (secret && trigger.webhook_path) {
        setRevealedSecret({
          name: trigger.name,
          webhookUrl: buildFullWebhookUrl(trigger.webhook_path),
          secret,
        })
      } else {
        showBanner('ok', editingId ? `已更新触发器「${trigger.name}」` : `已创建触发器「${trigger.name}」`)
      }
    },
    onError: (err: Error) => {
      setFormError(err.message)
    },
  })

  const toggleMutation = useMutation({
    mutationFn: ({ id, enabled }: { id: string; enabled: boolean }) => toggleTrigger(id, enabled),
    onSuccess: (res) => {
      invalidateAll()
      showBanner('ok', `${res.trigger.name} 已${res.trigger.enabled ? '启用' : '停用'}`)
    },
    onError: (err: Error) => showBanner('err', err.message),
  })

  const deleteMutation = useMutation({
    mutationFn: (id: string) => deleteTrigger(id),
    onSuccess: () => {
      setConfirmDeleteId('')
      invalidateAll()
      showBanner('ok', '触发器已删除')
    },
    onError: (err: Error) => showBanner('err', err.message),
  })

  const rotateMutation = useMutation({
    mutationFn: (id: string) => rotateTriggerSecret(id),
    onSuccess: (res) => {
      invalidateAll()
      setRevealedSecret({
        name: res.trigger.name,
        webhookUrl: buildFullWebhookUrl(res.trigger.webhook_path),
        secret: res.external_secret,
      })
    },
    onError: (err: Error) => showBanner('err', err.message),
  })

  const testFireMutation = useMutation({
    mutationFn: async () => {
      if (!testTarget) throw new Error('未选择触发器')
      let parsed: Record<string, unknown> = {}
      const trimmed = testPayloadText.trim()
      if (trimmed) {
        const val = JSON.parse(trimmed)
        if (!val || typeof val !== 'object' || Array.isArray(val)) {
          throw new Error('测试 Payload 必须是 JSON 对象')
        }
        parsed = val as Record<string, unknown>
      }
      return fireTriggerManual(testTarget.id, { payload: parsed, sync: true })
    },
    onSuccess: (res) => {
      setTestError('')
      setTestResult(res.run ?? null)
      invalidateAll()
    },
    onError: (err: Error) => {
      setTestError(err.message)
    },
  })

  const builtinFireMutation = useMutation({
    mutationFn: (id: string) => fireSystemBuiltinTrigger(id),
    onSuccess: (res) => {
      invalidateAll()
      showBanner(
        res.ok ? 'ok' : 'err',
        res.ok
          ? `系统内置触发完成：${res.run.output_summary || '成功'}`
          : `执行失败：${res.run.error || '未知错误'}`,
      )
    },
    onError: (err: Error) => showBanner('err', err.message),
  })

  const cancelAgentScheduleMutation = useMutation({
    mutationFn: (id: string) => deleteSchedule(id),
    onSuccess: () => {
      invalidateAll()
      showBanner('ok', '已取消该 Agent 定时提醒')
    },
    onError: (err: Error) => showBanner('err', err.message),
  })

  const normalizedQuery = search.trim().toLowerCase()

  const filteredTriggers = useMemo(() => {
    if (sourceFilter === 'agent_schedule' || sourceFilter === 'system_builtin') return []
    return triggers.filter((t) => {
      if (sourceFilter === 'schedule' && t.source_kind !== 'schedule') return false
      if (sourceFilter === 'external' && t.source_kind !== 'external') return false
      if (actionFilter !== 'all' && t.action_kind !== actionFilter) return false
      if (!normalizedQuery) return true
      const hay = [
        t.name,
        t.description,
        t.id,
        t.external_slug ?? '',
        String(t.action_config?.agent_id ?? ''),
        String(t.action_config?.method ?? ''),
        String(t.action_config?.script ?? ''),
      ]
        .join(' ')
        .toLowerCase()
      return hay.includes(normalizedQuery)
    })
  }, [triggers, sourceFilter, actionFilter, normalizedQuery])

  const filteredAgentSchedules = useMemo(() => {
    if (sourceFilter !== 'all' && sourceFilter !== 'agent_schedule') return []
    if (actionFilter !== 'all' && actionFilter !== 'agent_message') return []
    return agentSchedules.filter((s) => {
      if (!normalizedQuery) return true
      return `${s.agent_id} ${s.content} ${s.cron ?? ''} ${s.created_by}`
        .toLowerCase()
        .includes(normalizedQuery)
    })
  }, [agentSchedules, sourceFilter, actionFilter, normalizedQuery])

  const filteredSystemBuiltins = useMemo(() => {
    if (sourceFilter !== 'all' && sourceFilter !== 'system_builtin') return []
    if (actionFilter !== 'all' && actionFilter !== 'system_method') return []
    return systemBuiltins.filter((b) => {
      if (!normalizedQuery) return true
      return `${b.name} ${b.description} ${b.system_method} ${b.schedule_hint}`
        .toLowerCase()
        .includes(normalizedQuery)
    })
  }, [systemBuiltins, sourceFilter, actionFilter, normalizedQuery])

  function openRunsForTrigger(triggerId: string) {
    setRunsTriggerFilter(triggerId)
    setTab('runs')
  }

  return (
    <main className="flex h-full min-h-0 flex-col overflow-hidden bg-background">
      <PaneHeader
        title="触发器"
        actions={
          <div className="flex items-center gap-1.5">
            <div className="inline-flex rounded-md border border-border bg-card p-0.5 text-xs">
              <button
                type="button"
                onClick={() => setTab('list')}
                className={`inline-flex h-6 items-center gap-1 rounded px-2.5 text-xs transition-colors ${
                  tab === 'list'
                    ? 'bg-accent font-medium text-foreground shadow-2xs'
                    : 'text-muted-foreground hover:text-foreground'
                }`}
              >
                <Zap size={12} />
                <span>触发器列表</span>
              </button>
              <button
                type="button"
                onClick={() => setTab('runs')}
                className={`inline-flex h-6 items-center gap-1 rounded px-2.5 text-xs transition-colors ${
                  tab === 'runs'
                    ? 'bg-accent font-medium text-foreground shadow-2xs'
                    : 'text-muted-foreground hover:text-foreground'
                }`}
              >
                <History size={12} />
                <span>执行日志</span>
              </button>
            </div>
            <button
              type="button"
              onClick={invalidateAll}
              title="刷新"
              className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-card px-2 text-xs text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
            >
              <RefreshCw size={12.5} />
            </button>
            <button
              type="button"
              onClick={() => openCreateDialog('schedule')}
              className="inline-flex h-7 items-center gap-1 rounded-lg bg-brand px-2.5 text-xs font-medium text-on-brand shadow-xs transition-colors hover:bg-brand/90"
            >
              <Plus size={13} strokeWidth={1.8} />
              <span>新建触发器</span>
            </button>
          </div>
        }
      />

      <PhoneBar
        navigation={<SidebarTrigger />}
        title="触发器"
        subtitle="定时与外部事件统一编排"
        actions={
          <button
            type="button"
            onClick={() => openCreateDialog('schedule')}
            className="inline-flex h-7 items-center gap-1 rounded-lg bg-brand px-2.5 text-xs font-medium text-on-brand shadow-xs"
          >
            <Plus size={12.5} />
            <span>新建</span>
          </button>
        }
      />

      {/* Mobile tab switcher */}
      <div className="flex items-center gap-1 border-b border-border/70 px-4 py-2 md:hidden">
        <button
          type="button"
          onClick={() => setTab('list')}
          className={`flex-1 rounded-md py-1.5 text-xs font-medium ${
            tab === 'list' ? 'bg-accent text-foreground' : 'text-muted-foreground'
          }`}
        >
          触发器列表
        </button>
        <button
          type="button"
          onClick={() => setTab('runs')}
          className={`flex-1 rounded-md py-1.5 text-xs font-medium ${
            tab === 'runs' ? 'bg-accent text-foreground' : 'text-muted-foreground'
          }`}
        >
          执行日志
        </button>
      </div>

      {banner && (
        <div
          className={`mx-4 mt-3 flex items-center justify-between rounded-lg border px-3 py-2 text-xs ${
            banner.tone === 'ok'
              ? 'border-emerald-500/30 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300'
              : 'border-destructive/30 bg-destructive/10 text-destructive'
          }`}
        >
          <span>{banner.text}</span>
          <button type="button" onClick={() => setBanner(null)} className="opacity-70 hover:opacity-100">
            关闭
          </button>
        </div>
      )}

      <div className="min-h-0 flex-1 overflow-y-auto px-4 py-4 md:px-6">
        <div className="mx-auto flex w-full max-w-[1680px] flex-col gap-4">
          {/* Summary stat strip */}
          <div className="grid grid-cols-2 gap-2.5 sm:grid-cols-4">
            <div className="rounded-xl border border-border/70 bg-card px-3.5 py-2.5">
              <div className="text-[11px] text-muted-foreground">已配置触发器</div>
              <div className="mt-1 flex items-baseline gap-1.5">
                <span className="text-lg font-semibold tabular-nums text-foreground">
                  {summary?.total ?? 0}
                </span>
                <span className="text-[11px] text-muted-foreground">
                  启用 {summary?.enabled ?? 0}
                </span>
              </div>
            </div>
            <div className="rounded-xl border border-border/70 bg-card px-3.5 py-2.5">
              <div className="text-[11px] text-muted-foreground">定时触发</div>
              <div className="mt-1 flex items-baseline gap-1.5">
                <span className="text-lg font-semibold tabular-nums text-foreground">
                  {summary?.schedule_count ?? 0}
                </span>
                <span className="text-[11px] text-muted-foreground">
                  + Agent 定时 {summary?.agent_schedule_count ?? 0}
                </span>
              </div>
            </div>
            <div className="rounded-xl border border-border/70 bg-card px-3.5 py-2.5">
              <div className="text-[11px] text-muted-foreground">外部 Webhook</div>
              <div className="mt-1 flex items-baseline gap-1.5">
                <span className="text-lg font-semibold tabular-nums text-foreground">
                  {summary?.external_count ?? 0}
                </span>
                <span className="text-[11px] text-muted-foreground">独立鉴权入站</span>
              </div>
            </div>
            <div className="rounded-xl border border-border/70 bg-card px-3.5 py-2.5">
              <div className="text-[11px] text-muted-foreground">近 24h 执行</div>
              <div className="mt-1 flex items-baseline gap-1.5">
                <span className="text-lg font-semibold tabular-nums text-foreground">
                  {summary?.runs_24h ?? 0}
                </span>
                <span
                  className={`text-[11px] ${
                    (summary?.failed_24h ?? 0) > 0
                      ? 'font-medium text-destructive'
                      : 'text-muted-foreground'
                  }`}
                >
                  失败 {summary?.failed_24h ?? 0}
                </span>
              </div>
            </div>
          </div>

          {summary?.agent_scheduler_active === false && (
            <div className="flex items-start gap-2.5 rounded-xl border border-amber-500/40 bg-amber-500/10 px-3.5 py-2.5 text-xs text-amber-800 dark:text-amber-200">
              <AlertCircle size={15} className="mt-0.5 shrink-0 text-amber-600 dark:text-amber-400" />
              <div className="min-w-0 leading-relaxed">
                <span className="font-medium">
                  Agent 定时调度器当前未启动（env={summary.runtime_env || 'dev'}）：
                </span>
                下方「Agent 定时提醒」以及自动压缩/记忆蒸馏等 Runtime 巡检不会自动触发（触发器中心的定时触发不受影响）。如需开启，请为服务端设置{' '}
                <code className="rounded bg-amber-500/15 px-1 py-0.5 font-mono text-[11px]">
                  ASTMORA_DEV_SCHEDULER=1
                </code>{' '}
                或切换为{' '}
                <code className="rounded bg-amber-500/15 px-1 py-0.5 font-mono text-[11px]">
                  ASTMORA_ENV=prod
                </code>{' '}
                后重启。
              </div>
            </div>
          )}

          {tab === 'list' ? (
            <>
              {/* Filter bar */}
              <div className="flex flex-wrap items-center justify-between gap-2.5 rounded-xl border border-border/70 bg-card/70 px-3 py-2.5">
                <div className="flex flex-wrap items-center gap-1.5">
                  {(
                    [
                      ['all', '全部'],
                      ['schedule', '定时触发'],
                      ['external', '外部触发'],
                      ['agent_schedule', 'Agent 定时'],
                      ['system_builtin', '系统内置'],
                    ] as Array<[SourceFilter, string]>
                  ).map(([id, label]) => (
                    <button
                      key={id}
                      type="button"
                      onClick={() => setSourceFilter(id)}
                      className={`rounded-md px-2.5 py-1 text-xs transition-colors ${
                        sourceFilter === id
                          ? 'bg-brand text-on-brand font-medium'
                          : 'bg-muted/60 text-muted-foreground hover:text-foreground'
                      }`}
                    >
                      {label}
                    </button>
                  ))}
                </div>

                <div className="flex flex-wrap items-center gap-2">
                  <Select
                    value={actionFilter}
                    onChange={(e) => setActionFilter(e.target.value as ActionFilter)}
                    className="h-7 w-36 text-xs"
                  >
                    <option value="all">全部触发目标</option>
                    <option value="agent_message">发消息给 Agent</option>
                    <option value="system_method">触发系统方法</option>
                    <option value="script">执行脚本</option>
                  </Select>
                  <div className="relative">
                    <Search
                      size={13}
                      className="pointer-events-none absolute left-2.5 top-1/2 -translate-y-1/2 text-muted-foreground"
                    />
                    <Input
                      value={search}
                      onChange={(e) => setSearch(e.target.value)}
                      placeholder="搜索名称 / Agent / 方法..."
                      className="h-7 w-48 pl-7 text-xs"
                    />
                  </div>
                </div>
              </div>

              {/* Section 1: User-managed unified triggers */}
              {(sourceFilter === 'all' ||
                sourceFilter === 'schedule' ||
                sourceFilter === 'external') && (
                <section className="flex flex-col gap-2.5">
                  <div className="flex items-center justify-between">
                    <h2 className="text-xs font-medium text-muted-foreground">
                      自定义触发器 ({filteredTriggers.length})
                    </h2>
                    <div className="flex items-center gap-1.5">
                      <button
                        type="button"
                        onClick={() => openCreateDialog('schedule')}
                        className="inline-flex items-center gap-1 rounded-md border border-border bg-card px-2 py-1 text-[11px] text-muted-foreground hover:bg-accent hover:text-foreground"
                      >
                        <Clock size={11} />
                        <span>新建定时</span>
                      </button>
                      <button
                        type="button"
                        onClick={() => openCreateDialog('external')}
                        className="inline-flex items-center gap-1 rounded-md border border-border bg-card px-2 py-1 text-[11px] text-muted-foreground hover:bg-accent hover:text-foreground"
                      >
                        <Webhook size={11} />
                        <span>新建外部 Webhook</span>
                      </button>
                    </div>
                  </div>

                  {filteredTriggers.length === 0 ? (
                    <div className="flex flex-col items-center justify-center gap-2 rounded-xl border border-dashed border-border bg-card/40 px-4 py-10 text-center">
                      <Zap size={24} className="text-muted-foreground/60" />
                      <div className="text-sm font-medium text-foreground">暂无匹配的触发器</div>
                      <p className="max-w-md text-xs text-muted-foreground">
                        可以创建定时触发（Cron / 固定间隔 / 单次）或外部 Webhook 触发，将事件投递给智能体、触发系统方法或执行自动化脚本。
                      </p>
                      <button
                        type="button"
                        onClick={() => openCreateDialog('schedule')}
                        className="mt-1 inline-flex h-8 items-center gap-1.5 rounded-lg bg-brand px-3 text-xs font-medium text-on-brand hover:bg-brand/90"
                      >
                        <Plus size={13} />
                        <span>创建第一个触发器</span>
                      </button>
                    </div>
                  ) : (
                    <div className="flex flex-col gap-2.5">
                      {filteredTriggers.map((t) => {
                        const webhookFull = buildFullWebhookUrl(t.webhook_path)
                        const targetSummary =
                          t.action_kind === 'agent_message'
                            ? `${agentNameMap.get(String(t.action_config.agent_id ?? '')) ?? String(t.action_config.agent_id ?? '')} (${String(t.action_config.session_target ?? 'main')})`
                            : t.action_kind === 'system_method'
                              ? methodMap.get(String(t.action_config.method ?? ''))?.name ??
                                String(t.action_config.method ?? '')
                              : `${String(t.action_config.interpreter ?? 'bash')} · ${
                                  t.action_config.mode === 'file' ? '文件脚本' : '内联脚本'
                                }`

                        return (
                          <div
                            key={t.id}
                            className={`rounded-xl border bg-card p-3.5 transition-colors ${
                              t.enabled
                                ? 'border-border/80'
                                : 'border-border/50 opacity-70'
                            }`}
                          >
                            <div className="flex flex-wrap items-start justify-between gap-3">
                              <div className="flex min-w-0 flex-1 items-start gap-3">
                                <div
                                  className={`mt-0.5 flex size-9 shrink-0 items-center justify-center rounded-lg ${
                                    t.source_kind === 'schedule'
                                      ? 'bg-sky-500/12 text-sky-600 dark:text-sky-400'
                                      : 'bg-violet-500/12 text-violet-600 dark:text-violet-400'
                                  }`}
                                >
                                  {t.source_kind === 'schedule' ? (
                                    <Clock size={17} />
                                  ) : (
                                    <Webhook size={17} />
                                  )}
                                </div>

                                <div className="min-w-0 flex-1">
                                  <div className="flex flex-wrap items-center gap-1.5">
                                    <span className="font-medium text-foreground text-sm">
                                      {t.name}
                                    </span>
                                    <span
                                      className={`rounded-full px-2 py-0.5 text-[10.5px] font-medium ${
                                        t.enabled
                                          ? 'bg-emerald-500/12 text-emerald-600 dark:text-emerald-400'
                                          : 'bg-muted text-muted-foreground'
                                      }`}
                                    >
                                      {t.enabled ? '已启用' : '已停用'}
                                    </span>
                                    <span className="inline-flex items-center gap-1 rounded-md bg-muted/70 px-1.5 py-0.5 text-[11px] text-muted-foreground">
                                      {t.action_kind === 'agent_message' ? (
                                        <Bot size={11} />
                                      ) : t.action_kind === 'system_method' ? (
                                        <Cog size={11} />
                                      ) : (
                                        <Terminal size={11} />
                                      )}
                                      <span>{actionLabel(t.action_kind)}</span>
                                      <span className="text-foreground/80">· {targetSummary}</span>
                                    </span>
                                    {t.last_status && <RunStatusBadge status={t.last_status} />}
                                  </div>

                                  {t.description && (
                                    <p className="mt-1 text-xs text-muted-foreground">
                                      {t.description}
                                    </p>
                                  )}

                                  {/* Rule detail row */}
                                  <div className="mt-2 flex flex-wrap items-center gap-x-3 gap-y-1 text-[11.5px] text-muted-foreground">
                                    {t.source_kind === 'schedule' ? (
                                      <>
                                        <span className="font-mono text-foreground/85">
                                          {formatScheduleSummary(t.source_config)}
                                        </span>
                                        <span>下次触发：{formatTime(t.next_fire_at)}</span>
                                      </>
                                    ) : (
                                      <>
                                        <span className="inline-flex items-center gap-1 font-mono text-foreground/85">
                                          <span>POST {t.webhook_path}</span>
                                          <button
                                            type="button"
                                            onClick={() => copyText(`url-${t.id}`, webhookFull)}
                                            title="复制完整 Webhook URL"
                                            className="inline-flex items-center rounded p-0.5 text-muted-foreground hover:bg-accent hover:text-foreground"
                                          >
                                            {copiedKey === `url-${t.id}` ? (
                                              <Check size={11} className="text-emerald-500" />
                                            ) : (
                                              <Copy size={11} />
                                            )}
                                          </button>
                                        </span>
                                        <span className="inline-flex items-center gap-1">
                                          <KeyRound size={11} />
                                          {t.has_secret ? t.secret_hint : '免鉴权'}
                                        </span>
                                        {typeof t.source_config.filter_path === 'string' &&
                                          t.source_config.filter_path && (
                                            <span className="rounded bg-muted px-1.5 py-0.5 text-[10.5px]">
                                              过滤：{t.source_config.filter_path}
                                              {typeof t.source_config.filter_equals === 'string'
                                                ? `=${t.source_config.filter_equals}`
                                                : ''}
                                            </span>
                                          )}
                                      </>
                                    )}
                                    <span>累计 {t.fire_count} 次</span>
                                    {t.last_fired_at && (
                                      <span>上次：{formatTime(t.last_fired_at)}</span>
                                    )}
                                  </div>

                                  {t.last_status === 'failed' && t.last_error && (
                                    <div className="mt-1.5 rounded-md bg-destructive/8 px-2.5 py-1 text-[11px] text-destructive">
                                      最近错误：{t.last_error}
                                    </div>
                                  )}
                                </div>
                              </div>

                              {/* Action buttons */}
                              <div className="flex shrink-0 items-center gap-1">
                                <button
                                  type="button"
                                  title={t.enabled ? '停用触发器' : '启用触发器'}
                                  onClick={() =>
                                    toggleMutation.mutate({ id: t.id, enabled: !t.enabled })
                                  }
                                  className={`inline-flex h-7 items-center gap-1 rounded-md border px-2 text-xs transition-colors ${
                                    t.enabled
                                      ? 'border-emerald-500/30 bg-emerald-500/10 text-emerald-600 hover:bg-emerald-500/15 dark:text-emerald-400'
                                      : 'border-border bg-background text-muted-foreground hover:text-foreground'
                                  }`}
                                >
                                  <Power size={12} />
                                </button>
                                <button
                                  type="button"
                                  title="手动测试触发"
                                  onClick={() => {
                                    setTestTarget(t)
                                    setTestResult(null)
                                    setTestError('')
                                  }}
                                  className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-background px-2 text-xs text-foreground hover:bg-accent"
                                >
                                  <Play size={12} />
                                  <span className="hidden sm:inline">测试</span>
                                </button>
                                <button
                                  type="button"
                                  title="查看执行日志"
                                  onClick={() => openRunsForTrigger(t.id)}
                                  className="inline-flex h-7 items-center rounded-md border border-border bg-background px-2 text-xs text-muted-foreground hover:bg-accent hover:text-foreground"
                                >
                                  <History size={12.5} />
                                </button>
                                <button
                                  type="button"
                                  title="编辑"
                                  onClick={() => openEditDialog(t)}
                                  className="inline-flex h-7 items-center rounded-md border border-border bg-background px-2 text-xs text-muted-foreground hover:bg-accent hover:text-foreground"
                                >
                                  <Pencil size={12.5} />
                                </button>
                                {confirmDeleteId === t.id ? (
                                  <button
                                    type="button"
                                    onClick={() => deleteMutation.mutate(t.id)}
                                    className="inline-flex h-7 items-center rounded-md bg-destructive px-2 text-xs font-medium text-destructive-foreground"
                                  >
                                    确认删
                                  </button>
                                ) : (
                                  <button
                                    type="button"
                                    title="删除"
                                    onClick={() => setConfirmDeleteId(t.id)}
                                    className="inline-flex h-7 items-center rounded-md border border-border bg-background px-2 text-xs text-muted-foreground hover:border-destructive/40 hover:text-destructive"
                                  >
                                    <Trash2 size={12.5} />
                                  </button>
                                )}
                              </div>
                            </div>
                          </div>
                        )
                      })}
                    </div>
                  )}
                </section>
              )}

              {/* Section 2: Agent-managed schedules (unified visibility) */}
              {filteredAgentSchedules.length > 0 && (
                <section className="flex flex-col gap-2">
                  <h2 className="text-xs font-medium text-muted-foreground">
                    Agent 定时提醒 ({filteredAgentSchedules.length})
                  </h2>
                  <div className="flex flex-col gap-2">
                    {filteredAgentSchedules.map((s) => {
                      const nextMs = Date.parse(s.next_fire_at)
                      const isOverdue =
                        s.status === 'active' &&
                        Number.isFinite(nextMs) &&
                        nextMs < Date.now() - 60_000
                      return (
                        <div
                          key={s.id}
                          className={`flex flex-wrap items-center justify-between gap-3 rounded-xl border px-3.5 py-2.5 ${
                            isOverdue
                              ? 'border-destructive/40 bg-destructive/5'
                              : 'border-border/70 bg-card/80'
                          }`}
                        >
                          <div className="flex min-w-0 flex-1 items-start gap-2.5">
                            <div className="mt-0.5 flex size-8 shrink-0 items-center justify-center rounded-lg bg-amber-500/12 text-amber-600 dark:text-amber-400">
                              <Bot size={15} />
                            </div>
                            <div className="min-w-0 flex-1">
                              <div className="flex flex-wrap items-center gap-1.5 text-xs">
                                <span className="font-medium text-foreground">
                                  {agentNameMap.get(s.agent_id) ?? s.agent_id}
                                </span>
                                <span className="rounded bg-muted px-1.5 py-0.5 text-[10.5px] text-muted-foreground">
                                  {s.cron ? `Cron ${s.cron}` : s.kind === 'once' ? '一次性' : s.kind}
                                </span>
                                <span className="rounded bg-muted px-1.5 py-0.5 text-[10.5px] text-muted-foreground">
                                  目标：{s.target}
                                </span>
                                <span className="text-[11px] text-muted-foreground">
                                  来源：{s.created_by}
                                </span>
                                {isOverdue && (
                                  <span className="rounded bg-destructive/15 px-1.5 py-0.5 text-[10.5px] font-medium text-destructive">
                                    已逾期未触发
                                  </span>
                                )}
                              </div>
                              <p className="mt-1 truncate text-xs text-foreground/90">{s.content}</p>
                              <div className="mt-1 flex flex-wrap items-center gap-3 text-[11px] text-muted-foreground">
                                <span className={isOverdue ? 'font-medium text-destructive' : ''}>
                                  下次唤醒：{formatTime(s.next_fire_at)}
                                </span>
                                <span>已触发 {s.fire_count} 次</span>
                                {s.last_error && (
                                  <span className="text-destructive">最近错误：{s.last_error}</span>
                                )}
                              </div>
                            </div>
                          </div>
                          <button
                            type="button"
                            onClick={() => cancelAgentScheduleMutation.mutate(s.id)}
                            disabled={cancelAgentScheduleMutation.isPending}
                            className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-background px-2.5 text-xs text-muted-foreground hover:border-destructive/40 hover:text-destructive"
                          >
                            <Trash2 size={12} />
                            <span>取消</span>
                          </button>
                        </div>
                      )
                    })}
                  </div>
                </section>
              )}

              {/* Section 3: System built-in periodic mechanisms */}
              {filteredSystemBuiltins.length > 0 && (
                <section className="flex flex-col gap-2">
                  <h2 className="text-xs font-medium text-muted-foreground">
                    系统内置周期触发 ({filteredSystemBuiltins.length})
                  </h2>
                  <div className="grid grid-cols-1 gap-2 sm:grid-cols-2 xl:grid-cols-3">
                    {filteredSystemBuiltins.map((b) => (
                      <div
                        key={b.id}
                        className="flex items-start justify-between gap-3 rounded-xl border border-border/60 bg-card/60 px-3.5 py-3"
                      >
                        <div className="min-w-0 flex-1">
                          <div className="flex flex-wrap items-center gap-1.5">
                            <span className="text-xs font-medium text-foreground">{b.name}</span>
                            <span className="rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">
                              系统托管
                            </span>
                          </div>
                          <p className="mt-1 text-[11.5px] text-muted-foreground">{b.description}</p>
                          <div className="mt-1.5 flex flex-wrap items-center gap-2 text-[11px] text-muted-foreground">
                            <span>{b.schedule_hint}</span>
                            <span className="font-mono text-[10.5px] text-foreground/70">
                              {b.system_method}
                            </span>
                          </div>
                        </div>
                        <button
                          type="button"
                          disabled={builtinFireMutation.isPending}
                          onClick={() => builtinFireMutation.mutate(b.id)}
                          className="inline-flex h-7 shrink-0 items-center gap-1 rounded-md border border-border bg-background px-2.5 text-xs text-foreground hover:bg-accent disabled:opacity-50"
                        >
                          <Play size={11.5} />
                          <span>立即执行</span>
                        </button>
                      </div>
                    ))}
                  </div>
                </section>
              )}
            </>
          ) : (
            /* Tab 2: Run History */
            <section className="flex flex-col gap-3">
              <div className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-border/70 bg-card/70 px-3 py-2">
                <div className="flex items-center gap-2 text-xs">
                  <span className="text-muted-foreground">筛选触发器：</span>
                  <Select
                    value={runsTriggerFilter}
                    onChange={(e) => setRunsTriggerFilter(e.target.value)}
                    className="h-7 w-56 text-xs"
                  >
                    <option value="">全部触发器</option>
                    {triggers.map((t) => (
                      <option key={t.id} value={t.id}>
                        {t.name}
                      </option>
                    ))}
                    {systemBuiltins.map((b) => (
                      <option key={b.id} value={b.id}>
                        [内置] {b.name}
                      </option>
                    ))}
                  </Select>
                </div>
                <button
                  type="button"
                  onClick={() => void queryClient.invalidateQueries({ queryKey: ['trigger-runs'] })}
                  className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-background px-2.5 text-xs text-muted-foreground hover:text-foreground"
                >
                  <RefreshCw size={12} />
                  <span>刷新日志</span>
                </button>
              </div>

              {(runsQuery.data?.runs ?? []).length === 0 ? (
                <div className="rounded-xl border border-dashed border-border bg-card/40 px-4 py-10 text-center text-xs text-muted-foreground">
                  暂无执行记录
                </div>
              ) : (
                <div className="flex flex-col gap-2">
                  {(runsQuery.data?.runs ?? []).map((run) => {
                    const expanded = expandedRunId === run.id
                    return (
                      <div
                        key={run.id}
                        className="rounded-xl border border-border/70 bg-card px-3.5 py-2.5 text-xs"
                      >
                        <button
                          type="button"
                          onClick={() => setExpandedRunId(expanded ? '' : run.id)}
                          className="flex w-full flex-wrap items-center justify-between gap-2 text-left"
                        >
                          <div className="flex flex-wrap items-center gap-2">
                            <RunStatusBadge status={run.status} />
                            <span className="font-medium text-foreground">
                              {run.trigger_name || run.trigger_id}
                            </span>
                            <span className="rounded bg-muted px-1.5 py-0.5 text-[10.5px] text-muted-foreground">
                              {firedByLabel(run.fired_by)}
                            </span>
                          </div>
                          <div className="flex items-center gap-3 text-[11px] text-muted-foreground tabular-nums">
                            <span>{run.duration_ms} ms</span>
                            <span>{formatTime(run.started_at)}</span>
                          </div>
                        </button>

                        {(run.output_summary || run.error) && (
                          <div className="mt-1.5 truncate text-[11.5px] text-muted-foreground">
                            {run.error ? (
                              <span className="text-destructive">{run.error}</span>
                            ) : (
                              <span>{run.output_summary}</span>
                            )}
                          </div>
                        )}

                        {expanded && (
                          <div className="mt-2.5 flex flex-col gap-2 border-t border-border/60 pt-2.5 text-[11.5px]">
                            {run.input_summary && (
                              <div>
                                <div className="mb-1 text-[11px] text-muted-foreground">入参摘要</div>
                                <pre className="max-h-36 overflow-auto rounded-lg bg-muted/60 p-2 font-mono text-[11px]">
                                  {run.input_summary}
                                </pre>
                              </div>
                            )}
                            {run.error && (
                              <div>
                                <div className="mb-1 text-[11px] text-destructive">错误信息</div>
                                <pre className="max-h-36 overflow-auto rounded-lg bg-destructive/10 p-2 font-mono text-[11px] text-destructive">
                                  {run.error}
                                </pre>
                              </div>
                            )}
                            <div>
                              <div className="mb-1 text-[11px] text-muted-foreground">执行详情</div>
                              <pre className="max-h-60 overflow-auto rounded-lg bg-muted/60 p-2 font-mono text-[11px]">
                                {JSON.stringify(run.detail ?? {}, null, 2)}
                              </pre>
                            </div>
                          </div>
                        )}
                      </div>
                    )
                  })}
                </div>
              )}
            </section>
          )}
        </div>
      </div>

      {/* Create / Edit Trigger Dialog */}
      <Dialog open={editorOpen} onOpenChange={setEditorOpen}>
        <DialogContent className="max-h-[90vh] overflow-y-auto sm:max-w-2xl">
          <DialogHeader>
            <DialogTitle>{editingId ? '编辑触发器' : '新建触发器'}</DialogTitle>
            <DialogDescription>
              配置触发条件（定时或外部 Webhook）与触发动作（给 Agent 发消息、调用系统方法或执行脚本）。
            </DialogDescription>
          </DialogHeader>

          <div className="flex flex-col gap-4 py-2 text-xs">
            {/* Base info */}
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <div>
                <label className="mb-1 block font-medium text-foreground">触发器名称 *</label>
                <Input
                  value={formName}
                  onChange={(e) => setFormName(e.target.value)}
                  placeholder="例如：每日 9 点巡检 / GitHub Push 通知"
                  className="h-8 text-xs"
                />
              </div>
              <div>
                <label className="mb-1 block font-medium text-foreground">说明（可选）</label>
                <Input
                  value={formDesc}
                  onChange={(e) => setFormDesc(e.target.value)}
                  placeholder="简述用途"
                  className="h-8 text-xs"
                />
              </div>
            </div>

            {/* Step 1: Source */}
            <div className="rounded-xl border border-border/80 bg-muted/20 p-3.5">
              <div className="mb-2.5 text-xs font-semibold text-foreground">1. 触发方式</div>
              <div className="grid grid-cols-2 gap-2">
                <button
                  type="button"
                  onClick={() => setFormSourceKind('schedule')}
                  className={`flex items-center gap-2 rounded-lg border px-3 py-2 text-left transition-colors ${
                    formSourceKind === 'schedule'
                      ? 'border-brand bg-brand/10 text-foreground'
                      : 'border-border bg-card text-muted-foreground hover:text-foreground'
                  }`}
                >
                  <Clock size={15} />
                  <div>
                    <div className="font-medium">定时触发</div>
                    <div className="text-[10.5px] opacity-80">Cron / 固定间隔 / 单次</div>
                  </div>
                </button>
                <button
                  type="button"
                  onClick={() => setFormSourceKind('external')}
                  className={`flex items-center gap-2 rounded-lg border px-3 py-2 text-left transition-colors ${
                    formSourceKind === 'external'
                      ? 'border-brand bg-brand/10 text-foreground'
                      : 'border-border bg-card text-muted-foreground hover:text-foreground'
                  }`}
                >
                  <Webhook size={15} />
                  <div>
                    <div className="font-medium">外部触发 (Webhook)</div>
                    <div className="text-[10.5px] opacity-80">独立入站 URL + Token / HMAC</div>
                  </div>
                </button>
              </div>

              {formSourceKind === 'schedule' ? (
                <div className="mt-3 flex flex-col gap-2.5">
                  <div className="flex items-center gap-1.5">
                    {(
                      [
                        ['cron', 'Cron 表达式'],
                        ['interval', '固定间隔'],
                        ['once', '一次性定时'],
                      ] as Array<[ScheduleMode, string]>
                    ).map(([m, label]) => (
                      <button
                        key={m}
                        type="button"
                        onClick={() => setFormSchedMode(m)}
                        className={`rounded-md px-2.5 py-1 text-[11.5px] ${
                          formSchedMode === m
                            ? 'bg-foreground text-background font-medium'
                            : 'bg-card border border-border text-muted-foreground hover:text-foreground'
                        }`}
                      >
                        {label}
                      </button>
                    ))}
                  </div>

                  {formSchedMode === 'cron' && (
                    <div className="flex flex-col gap-2">
                      <Input
                        value={formCron}
                        onChange={(e) => setFormCron(e.target.value)}
                        placeholder="分 时 日 月 周，如 0 9 * * 1-5（东八区 +08:00）"
                        className="h-8 font-mono text-xs"
                      />
                      <div className="flex flex-wrap gap-1.5">
                        {CRON_PRESETS.map((p) => (
                          <button
                            key={p.expr}
                            type="button"
                            onClick={() => setFormCron(p.expr)}
                            className="rounded border border-border bg-card px-2 py-0.5 text-[11px] text-muted-foreground hover:border-brand hover:text-foreground"
                          >
                            {p.label}
                          </button>
                        ))}
                      </div>
                      {cronPreviewErr ? (
                        <div className="text-[11px] text-destructive">{cronPreviewErr}</div>
                      ) : cronPreview.length > 0 ? (
                        <div className="rounded-lg border border-border/60 bg-card px-2.5 py-2 text-[11px] text-muted-foreground">
                          <div className="mb-1 font-medium text-foreground/80">未来 5 次触发预览（+08:00）：</div>
                          <div className="flex flex-wrap gap-x-3 gap-y-1 font-mono">
                            {cronPreview.map((f) => (
                              <span key={f.utc}>{f.local}</span>
                            ))}
                          </div>
                        </div>
                      ) : null}
                    </div>
                  )}

                  {formSchedMode === 'interval' && (
                    <div className="flex items-center gap-2">
                      <span className="text-muted-foreground">每隔</span>
                      <Input
                        type="number"
                        min={1}
                        value={formIntervalAmount}
                        onChange={(e) => setFormIntervalAmount(e.target.value)}
                        className="h-8 w-24 text-xs"
                      />
                      <Select
                        value={formIntervalUnit}
                        onChange={(e) =>
                          setFormIntervalUnit(
                            e.target.value as 'second' | 'minute' | 'hour' | 'day',
                          )
                        }
                        className="h-8 w-24 text-xs"
                      >
                        {INTERVAL_UNITS.map((u) => (
                          <option key={u.id} value={u.id}>
                            {u.label}
                          </option>
                        ))}
                      </Select>
                      <span className="text-muted-foreground">执行一次（最低 30 秒）</span>
                    </div>
                  )}

                  {formSchedMode === 'once' && (
                    <div>
                      <Input
                        value={formRunAt}
                        onChange={(e) => setFormRunAt(e.target.value)}
                        placeholder="2026-12-24 09:30 或 RFC3339 时间戳"
                        className="h-8 font-mono text-xs"
                      />
                      <div className="mt-1 text-[11px] text-muted-foreground">
                        支持 `YYYY-MM-DD HH:MM`（东八区 +08:00）或 ISO 8601 时间戳；触发完成后自动停用。
                      </div>
                    </div>
                  )}
                </div>
              ) : (
                <div className="mt-3 flex flex-col gap-2.5">
                  <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
                    <div>
                      <label className="mb-1 block text-muted-foreground">自定义路径别名 Slug（可选）</label>
                      <Input
                        value={formExtSlug}
                        onChange={(e) => setFormExtSlug(e.target.value)}
                        placeholder="如 github-deploy（留空用 ID）"
                        className="h-8 font-mono text-xs"
                      />
                    </div>
                    <div>
                      <label className="mb-1 block text-muted-foreground">入站鉴权方式</label>
                      <Select
                        value={formExtAuthMode}
                        onChange={(e) =>
                          setFormExtAuthMode(e.target.value === 'none' ? 'none' : 'secret')
                        }
                        className="h-8 text-xs"
                      >
                        <option value="secret">独立 Secret（Bearer / X-Trigger-Token / HMAC）</option>
                        <option value="none">免鉴权（仅内网调试）</option>
                      </Select>
                    </div>
                  </div>
                  <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
                    <div>
                      <label className="mb-1 block text-muted-foreground">Payload 过滤路径（可选）</label>
                      <Input
                        value={formExtFilterPath}
                        onChange={(e) => setFormExtFilterPath(e.target.value)}
                        placeholder="例如 event 或 repository.name"
                        className="h-8 font-mono text-xs"
                      />
                    </div>
                    <div>
                      <label className="mb-1 block text-muted-foreground">期望匹配值（可选）</label>
                      <Input
                        value={formExtFilterEquals}
                        onChange={(e) => setFormExtFilterEquals(e.target.value)}
                        placeholder="例如 push"
                        className="h-8 font-mono text-xs"
                      />
                    </div>
                  </div>
                  <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
                    <div>
                      <label className="mb-1 block text-muted-foreground">去重字段路径（可选）</label>
                      <Input
                        value={formExtDedupPath}
                        onChange={(e) => setFormExtDedupPath(e.target.value)}
                        placeholder="例如 delivery_id（同时支持 X-Idempotency-Key）"
                        className="h-8 font-mono text-xs"
                      />
                    </div>
                    <div>
                      <label className="mb-1 block text-muted-foreground">冷却间隔秒数（可选）</label>
                      <Input
                        type="number"
                        min={0}
                        value={formExtCooldown}
                        onChange={(e) => setFormExtCooldown(e.target.value)}
                        placeholder="防风暴，例如 10"
                        className="h-8 text-xs"
                      />
                    </div>
                  </div>
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <label className="inline-flex items-center gap-1.5 text-muted-foreground">
                      <input
                        type="checkbox"
                        checked={formExtSync}
                        onChange={(e) => setFormExtSync(e.target.checked)}
                      />
                      <span>默认同步等待执行完成后返回 HTTP 200（否则异步返回 202）</span>
                    </label>
                    {editingId && formExtAuthMode === 'secret' && (
                      <button
                        type="button"
                        onClick={() => rotateMutation.mutate(editingId)}
                        disabled={rotateMutation.isPending}
                        className="inline-flex items-center gap-1 rounded-md border border-border bg-card px-2 py-1 text-[11px] text-foreground hover:bg-accent"
                      >
                        <RotateCw size={11} />
                        <span>轮换 Secret</span>
                      </button>
                    )}
                  </div>
                </div>
              )}
            </div>

            {/* Step 2: Action */}
            <div className="rounded-xl border border-border/80 bg-muted/20 p-3.5">
              <div className="mb-2.5 text-xs font-semibold text-foreground">2. 触发目标动作</div>
              <div className="grid grid-cols-3 gap-2">
                {(
                  [
                    ['agent_message', '发消息给 Agent', Bot],
                    ['system_method', '触发系统方法', Cog],
                    ['script', '执行脚本', Terminal],
                  ] as const
                ).map(([kind, label, Icon]) => (
                  <button
                    key={kind}
                    type="button"
                    onClick={() => setFormActionKind(kind)}
                    className={`flex items-center justify-center gap-1.5 rounded-lg border px-2.5 py-2 text-xs font-medium transition-colors ${
                      formActionKind === kind
                        ? 'border-brand bg-brand/10 text-foreground'
                        : 'border-border bg-card text-muted-foreground hover:text-foreground'
                    }`}
                  >
                    <Icon size={14} />
                    <span>{label}</span>
                  </button>
                ))}
              </div>

              {formActionKind === 'agent_message' && (
                <div className="mt-3 flex flex-col gap-2.5">
                  <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
                    <div>
                      <label className="mb-1 block text-muted-foreground">目标智能体 *</label>
                      <Select
                        value={formAgentId}
                        onChange={(e) => setFormAgentId(e.target.value)}
                        className="h-8 text-xs"
                      >
                        {agents.map((a) => (
                          <option key={a.id} value={a.id}>
                            {displayName(a)} ({a.id})
                          </option>
                        ))}
                        {agents.length === 0 && (
                          <option value="intelligence-hub">intelligence-hub</option>
                        )}
                      </Select>
                    </div>
                    <div>
                      <label className="mb-1 block text-muted-foreground">投递会话方式</label>
                      <Select
                        value={formAgentTarget}
                        onChange={(e) =>
                          setFormAgentTarget(
                            e.target.value as 'main' | 'background' | 'job_queue',
                          )
                        }
                        className="h-8 text-xs"
                      >
                        <option value="main">主会话（对话窗口实时可见）</option>
                        <option value="background">独立后台会话（隔离执行）</option>
                        <option value="job_queue">自治任务队列（异步排队带重试）</option>
                      </Select>
                    </div>
                  </div>
                  <div>
                    <div className="mb-1 flex flex-wrap items-center justify-between gap-1">
                      <label className="text-muted-foreground">消息内容模板 *</label>
                      <div className="flex flex-wrap gap-1">
                        {TEMPLATE_SNIPPETS.map((s) => (
                          <button
                            key={s.token}
                            type="button"
                            onClick={() => setFormMessageTemplate((prev) => `${prev}${s.token}`)}
                            className="rounded border border-border bg-card px-1.5 py-0.5 text-[10.5px] text-muted-foreground hover:text-foreground"
                          >
                            +{s.label}
                          </button>
                        ))}
                      </div>
                    </div>
                    <textarea
                      rows={4}
                      value={formMessageTemplate}
                      onChange={(e) => setFormMessageTemplate(e.target.value)}
                      placeholder="支持 {{trigger.name}}、{{fired_at}}、{{payload}}、{{payload.key}} 变量插值"
                      className="w-full rounded-lg border border-input bg-background px-3 py-2 text-xs text-foreground outline-none focus:border-brand"
                    />
                  </div>
                </div>
              )}

              {formActionKind === 'system_method' && (
                <div className="mt-3 flex flex-col gap-2.5">
                  <div>
                    <label className="mb-1 block text-muted-foreground">选择系统方法（白名单）*</label>
                    <Select
                      value={formMethodId}
                      onChange={(e) => selectMethodWithDefaults(e.target.value)}
                      className="h-8 text-xs"
                    >
                      {systemMethods.map((m) => (
                        <option key={m.id} value={m.id}>
                          {m.name} ({m.id})
                        </option>
                      ))}
                    </Select>
                    {selectedMethodSpec && (
                      <p className="mt-1 text-[11px] text-muted-foreground">
                        {selectedMethodSpec.description}
                      </p>
                    )}
                  </div>

                  {selectedMethodSpec && selectedMethodSpec.params.length > 0 && (
                    <div className="flex flex-col gap-2 rounded-lg border border-border/60 bg-card p-2.5">
                      <div className="flex items-center justify-between">
                        <span className="font-medium text-foreground/85">方法参数</span>
                        <button
                          type="button"
                          onClick={() => {
                            if (!formMethodUseRawJson) {
                              setFormMethodRawJson(JSON.stringify(formMethodParams, null, 2))
                            }
                            setFormMethodUseRawJson((v) => !v)
                          }}
                          className="text-[11px] text-brand hover:underline"
                        >
                          {formMethodUseRawJson ? '切回表单视图' : '编辑原始 JSON'}
                        </button>
                      </div>

                      {formMethodUseRawJson ? (
                        <textarea
                          rows={5}
                          value={formMethodRawJson}
                          onChange={(e) => setFormMethodRawJson(e.target.value)}
                          className="w-full rounded-md border border-input bg-background p-2 font-mono text-[11px]"
                        />
                      ) : (
                        selectedMethodSpec.params.map((p) => {
                          const val = formMethodParams[p.name]
                          return (
                            <div key={p.name}>
                              <label className="mb-1 block text-[11px] text-muted-foreground">
                                {p.label} {p.required ? '*' : ''}
                              </label>
                              {p.kind === 'boolean' ? (
                                <label className="inline-flex items-center gap-1.5 text-foreground">
                                  <input
                                    type="checkbox"
                                    checked={Boolean(val)}
                                    onChange={(e) =>
                                      setFormMethodParams((prev) => ({
                                        ...prev,
                                        [p.name]: e.target.checked,
                                      }))
                                    }
                                  />
                                  <span>{p.description || '开启'}</span>
                                </label>
                              ) : p.kind === 'select' && p.options && p.options.length > 0 ? (
                                <Select
                                  value={typeof val === 'string' ? val : p.options[0]}
                                  onChange={(e) =>
                                    setFormMethodParams((prev) => ({
                                      ...prev,
                                      [p.name]: e.target.value,
                                    }))
                                  }
                                  className="h-8 text-xs"
                                >
                                  {p.options.map((opt) => (
                                    <option key={opt} value={opt}>
                                      {opt}
                                    </option>
                                  ))}
                                </Select>
                              ) : p.kind === 'json' ? (
                                <textarea
                                  rows={3}
                                  value={
                                    typeof val === 'string'
                                      ? val
                                      : JSON.stringify(val ?? {}, null, 2)
                                  }
                                  onChange={(e) => {
                                    try {
                                      const parsed = JSON.parse(e.target.value)
                                      setFormMethodParams((prev) => ({
                                        ...prev,
                                        [p.name]: parsed,
                                      }))
                                    } catch {
                                      setFormMethodParams((prev) => ({
                                        ...prev,
                                        [p.name]: e.target.value,
                                      }))
                                    }
                                  }}
                                  className="w-full rounded-md border border-input bg-background p-2 font-mono text-[11px]"
                                />
                              ) : (
                                <Input
                                  value={typeof val === 'string' ? val : val == null ? '' : String(val)}
                                  onChange={(e) =>
                                    setFormMethodParams((prev) => ({
                                      ...prev,
                                      [p.name]: e.target.value,
                                    }))
                                  }
                                  placeholder={p.description || p.name}
                                  className="h-8 text-xs"
                                />
                              )}
                            </div>
                          )
                        })
                      )}
                    </div>
                  )}
                </div>
              )}

              {formActionKind === 'script' && (
                <div className="mt-3 flex flex-col gap-2.5">
                  <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-3">
                    <div>
                      <label className="mb-1 block text-muted-foreground">脚本形态</label>
                      <Select
                        value={formScriptMode}
                        onChange={(e) =>
                          setFormScriptMode(e.target.value === 'file' ? 'file' : 'inline')
                        }
                        className="h-8 text-xs"
                      >
                        <option value="inline">内联脚本</option>
                        <option value="file">脚本文件路径</option>
                      </Select>
                    </div>
                    <div>
                      <label className="mb-1 block text-muted-foreground">解释器</label>
                      <Select
                        value={formScriptInterpreter}
                        onChange={(e) => setFormScriptInterpreter(e.target.value)}
                        className="h-8 text-xs"
                      >
                        <option value="bash">bash</option>
                        <option value="sh">sh</option>
                        <option value="python3">python3</option>
                        <option value="node">node</option>
                      </Select>
                    </div>
                    <div>
                      <label className="mb-1 block text-muted-foreground">工作目录（可选）</label>
                      <Input
                        value={formScriptCwd}
                        onChange={(e) => setFormScriptCwd(e.target.value)}
                        placeholder="默认工作区根目录"
                        className="h-8 font-mono text-xs"
                      />
                    </div>
                  </div>

                  <div>
                    <label className="mb-1 block text-muted-foreground">
                      {formScriptMode === 'file'
                        ? '脚本路径（相对工作目录或绝对路径）*'
                        : '脚本内容 *（stdin 将传入触发 JSON，环境变量含 ASTMORA_TRIGGER_*）'}
                    </label>
                    {formScriptMode === 'file' ? (
                      <Input
                        value={formScriptBody}
                        onChange={(e) => setFormScriptBody(e.target.value)}
                        placeholder="scripts/nightly-backup.sh"
                        className="h-8 font-mono text-xs"
                      />
                    ) : (
                      <textarea
                        rows={5}
                        value={formScriptBody}
                        onChange={(e) => setFormScriptBody(e.target.value)}
                        placeholder="echo Hello from $ASTMORA_TRIGGER_NAME"
                        className="w-full rounded-lg border border-input bg-background px-3 py-2 font-mono text-[11.5px] text-foreground outline-none focus:border-brand"
                      />
                    )}
                  </div>

                  {/* Vault credential binding */}
                  {(credentialsQuery.data?.items ?? []).length > 0 && (
                    <div>
                      <div className="mb-1 flex items-center gap-1 text-muted-foreground">
                        <Shield size={11.5} />
                        <span>安全注入 Vault 凭证环境变量（日志自动脱敏）</span>
                      </div>
                      <div className="flex flex-wrap gap-1.5">
                        {(credentialsQuery.data?.items ?? []).map((cred) => {
                          const selected = formScriptCredIds.includes(cred.id)
                          return (
                            <button
                              key={cred.id}
                              type="button"
                              onClick={() =>
                                setFormScriptCredIds((prev) =>
                                  selected
                                    ? prev.filter((id) => id !== cred.id)
                                    : [...prev, cred.id],
                                )
                              }
                              className={`rounded-md border px-2 py-0.5 text-[11px] transition-colors ${
                                selected
                                  ? 'border-brand bg-brand/12 text-foreground'
                                  : 'border-border bg-card text-muted-foreground hover:text-foreground'
                              }`}
                            >
                              {cred.name} ({cred.id})
                            </button>
                          )
                        })}
                      </div>
                    </div>
                  )}
                </div>
              )}
            </div>

            {/* Step 3: Runtime policy */}
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
              <div>
                <label className="mb-1 block text-muted-foreground">并发防重入策略</label>
                <Select
                  value={formConcurrency}
                  onChange={(e) =>
                    setFormConcurrency(e.target.value as TriggerConcurrencyPolicy)
                  }
                  className="h-8 text-xs"
                >
                  <option value="skip">跳过（推荐：上次未完则跳过）</option>
                  <option value="queue">排队（串行依次执行）</option>
                  <option value="allow">允许并发</option>
                </Select>
              </div>
              <div>
                <label className="mb-1 block text-muted-foreground">执行超时（秒，1-600）</label>
                <Input
                  type="number"
                  min={1}
                  max={600}
                  value={formTimeoutSecs}
                  onChange={(e) => setFormTimeoutSecs(e.target.value)}
                  className="h-8 text-xs"
                />
              </div>
              <div className="flex flex-col justify-end gap-1.5 pb-1">
                <label className="inline-flex items-center gap-1.5 text-foreground">
                  <input
                    type="checkbox"
                    checked={formNotifyFail}
                    onChange={(e) => setFormNotifyFail(e.target.checked)}
                  />
                  <span>执行失败时发系统通知</span>
                </label>
                <label className="inline-flex items-center gap-1.5 text-foreground">
                  <input
                    type="checkbox"
                    checked={formEnabled}
                    onChange={(e) => setFormEnabled(e.target.checked)}
                  />
                  <span>保存后立即启用</span>
                </label>
              </div>
            </div>

            {formError && (
              <div className="rounded-lg border border-destructive/30 bg-destructive/10 px-3 py-2 text-xs text-destructive">
                {formError}
              </div>
            )}
          </div>

          <DialogFooter>
            <button
              type="button"
              onClick={() => setEditorOpen(false)}
              className="inline-flex h-8 items-center rounded-lg border border-border px-3 text-xs text-muted-foreground hover:bg-accent hover:text-foreground"
            >
              取消
            </button>
            <button
              type="button"
              disabled={saveMutation.isPending}
              onClick={() => saveMutation.mutate()}
              className="inline-flex h-8 items-center rounded-lg bg-brand px-4 text-xs font-medium text-on-brand hover:bg-brand/90 disabled:opacity-50"
            >
              {saveMutation.isPending ? '保存中…' : editingId ? '保存修改' : '创建触发器'}
            </button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* One-time External Secret Reveal Dialog */}
      <Dialog
        open={Boolean(revealedSecret)}
        onOpenChange={(open) => {
          if (!open) setRevealedSecret(null)
        }}
      >
        <DialogContent className="sm:max-w-xl">
          <DialogHeader>
            <DialogTitle>外部触发器密钥已生成</DialogTitle>
            <DialogDescription>
              此 Secret 仅在此处完整显示一次，请妥善保存；若遗失可在编辑弹窗中随时轮换。
            </DialogDescription>
          </DialogHeader>
          {revealedSecret && (
            <div className="flex flex-col gap-3 py-2 text-xs">
              <div>
                <div className="mb-1 text-muted-foreground">Webhook 入站地址</div>
                <div className="flex items-center gap-1.5 rounded-lg border border-border bg-muted/40 px-2.5 py-2 font-mono text-[11px]">
                  <span className="min-w-0 flex-1 break-all">{revealedSecret.webhookUrl}</span>
                  <button
                    type="button"
                    onClick={() => copyText('reveal-url', revealedSecret.webhookUrl)}
                    className="shrink-0 rounded p-1 hover:bg-accent"
                  >
                    {copiedKey === 'reveal-url' ? <Check size={13} /> : <Copy size={13} />}
                  </button>
                </div>
              </div>
              <div>
                <div className="mb-1 text-muted-foreground">触发密钥（Bearer / X-Trigger-Token / HMAC）</div>
                <div className="flex items-center gap-1.5 rounded-lg border border-amber-500/30 bg-amber-500/8 px-2.5 py-2 font-mono text-[11px]">
                  <span className="min-w-0 flex-1 break-all">{revealedSecret.secret}</span>
                  <button
                    type="button"
                    onClick={() => copyText('reveal-sec', revealedSecret.secret)}
                    className="shrink-0 rounded p-1 hover:bg-accent"
                  >
                    {copiedKey === 'reveal-sec' ? <Check size={13} /> : <Copy size={13} />}
                  </button>
                </div>
              </div>
              <div>
                <div className="mb-1 flex items-center justify-between text-muted-foreground">
                  <span>快速测试命令（curl）</span>
                  <button
                    type="button"
                    onClick={() =>
                      copyText(
                        'reveal-curl',
                        `curl -X POST '${revealedSecret.webhookUrl}?sync=true' \\\n  -H 'Content-Type: application/json' \\\n  -H 'Authorization: Bearer ${revealedSecret.secret}' \\\n  -d '{"message":"hello from webhook"}'`,
                      )
                    }
                    className="inline-flex items-center gap-1 text-[11px] text-brand hover:underline"
                  >
                    <Copy size={11} />
                    <span>{copiedKey === 'reveal-curl' ? '已复制' : '复制 curl'}</span>
                  </button>
                </div>
                <pre className="overflow-x-auto rounded-lg bg-muted/60 p-2.5 font-mono text-[11px]">
{`curl -X POST '${revealedSecret.webhookUrl}?sync=true' \\
  -H 'Content-Type: application/json' \\
  -H 'Authorization: Bearer ${revealedSecret.secret}' \\
  -d '{"message":"hello from webhook"}'`}
                </pre>
              </div>
            </div>
          )}
          <DialogFooter>
            <button
              type="button"
              onClick={() => setRevealedSecret(null)}
              className="inline-flex h-8 items-center rounded-lg bg-brand px-4 text-xs font-medium text-on-brand"
            >
              我已保存
            </button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* Manual Test Fire Dialog */}
      <Dialog
        open={Boolean(testTarget)}
        onOpenChange={(open) => {
          if (!open) {
            setTestTarget(null)
            setTestResult(null)
            setTestError('')
          }
        }}
      >
        <DialogContent className="sm:max-w-lg">
          <DialogHeader>
            <DialogTitle>手动测试触发 · {testTarget?.name}</DialogTitle>
            <DialogDescription>
              可填入模拟 JSON Payload 同步触发一次，实时查看返回结果与输出。
            </DialogDescription>
          </DialogHeader>
          <div className="flex flex-col gap-3 py-2 text-xs">
            <div>
              <label className="mb-1 block text-muted-foreground">模拟入参 Payload (JSON)</label>
              <textarea
                rows={4}
                value={testPayloadText}
                onChange={(e) => setTestPayloadText(e.target.value)}
                className="w-full rounded-lg border border-input bg-background p-2.5 font-mono text-[11.5px]"
              />
            </div>

            {testError && (
              <div className="rounded-lg border border-destructive/30 bg-destructive/10 px-3 py-2 text-destructive">
                {testError}
              </div>
            )}

            {testResult && (
              <div className="flex flex-col gap-2 rounded-xl border border-border bg-muted/30 p-3">
                <div className="flex items-center justify-between">
                  <RunStatusBadge status={testResult.status} />
                  <span className="text-[11px] text-muted-foreground tabular-nums">
                    耗时 {testResult.duration_ms} ms
                  </span>
                </div>
                {testResult.output_summary && (
                  <div className="text-foreground">{testResult.output_summary}</div>
                )}
                {testResult.error && (
                  <div className="text-destructive">{testResult.error}</div>
                )}
                <pre className="max-h-52 overflow-auto rounded-lg bg-background p-2 font-mono text-[11px]">
                  {JSON.stringify(testResult.detail ?? {}, null, 2)}
                </pre>
              </div>
            )}
          </div>
          <DialogFooter>
            <button
              type="button"
              onClick={() => setTestTarget(null)}
              className="inline-flex h-8 items-center rounded-lg border border-border px-3 text-xs text-muted-foreground"
            >
              关闭
            </button>
            <button
              type="button"
              disabled={testFireMutation.isPending}
              onClick={() => testFireMutation.mutate()}
              className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-brand px-4 text-xs font-medium text-on-brand disabled:opacity-50"
            >
              <Play size={12} />
              <span>{testFireMutation.isPending ? '执行中…' : '立即触发'}</span>
            </button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </main>
  )
}
