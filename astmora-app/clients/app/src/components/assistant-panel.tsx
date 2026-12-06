import { useQuery, useQueryClient } from '@tanstack/react-query'
import {
  Bell,
  BookOpen,
  Clock,
  ExternalLink,
  MessageSquarePlus,
  Plus,
  RefreshCw,
  Sparkles,
  Trash2,
  X,
} from 'lucide-react'
import { useMemo, useState } from 'react'

import {
  createSchedule,
  deleteSchedule,
  listSchedules,
  readWorkspacePreview,
  saveWorkspaceText,
  type ScheduleDelay,
} from '@/api'

type UserIdentityDoc = {
  updated_at?: string
  identity?: {
    name?: string
    role?: string
    location?: string
    communication_style?: string
  }
  preferences?: {
    tech_stack?: string[]
    dietary?: string[]
    notification_boundaries?: string
    [key: string]: unknown
  }
  [key: string]: unknown
}

const IDENTITY_PATH = 'knowledge/global/profiles/user_identity.json'

function formatLocalTime(iso?: string): string {
  if (!iso) return '未安排'
  const date = new Date(iso)
  if (Number.isNaN(date.getTime())) return iso
  const now = new Date()
  const sameDay =
    date.getFullYear() === now.getFullYear() &&
    date.getMonth() === now.getMonth() &&
    date.getDate() === now.getDate()
  const tomorrow = new Date(now.getFullYear(), now.getMonth(), now.getDate() + 1)
  const isTomorrow =
    date.getFullYear() === tomorrow.getFullYear() &&
    date.getMonth() === tomorrow.getMonth() &&
    date.getDate() === tomorrow.getDate()
  const hhmm = date.toLocaleTimeString('zh-CN', {
    hour: '2-digit',
    minute: '2-digit',
    hour12: false,
  })
  if (sameDay) return `今天 ${hhmm}`
  if (isTomorrow) return `明天 ${hhmm}`
  return `${date.getMonth() + 1}月${date.getDate()}日 ${hhmm}`
}

function formatDelayLabel(delay: ScheduleDelay | null, cron: string): string {
  if (cron) return `周期 ${cron}`
  if (!delay) return '一次性'
  const unit = delay.unit === 'minute' ? '分钟' : delay.unit === 'hour' ? '小时' : '天'
  return `延迟 ${delay.amount}${unit}`
}

export function AssistantPanel({
  agentId,
  coordinatorEnabled,
  coordinatorWakeAt,
  visible,
  onOpenCoordinator,
  onOpenFile,
  onQuickReply,
}: {
  agentId: string
  coordinatorEnabled: boolean
  coordinatorWakeAt: string
  visible: boolean
  onOpenCoordinator: () => void
  onOpenFile: (path: string) => void
  onQuickReply: (text: string) => void
}) {
  const queryClient = useQueryClient()
  const memoryPath = `agents/${agentId}/MEMORY.md`
  const selfPath = `agents/${agentId}/SELF.md`

  const schedules = useQuery({
    queryKey: ['schedules'],
    queryFn: listSchedules,
    enabled: visible,
    staleTime: 10_000,
    refetchInterval: visible ? 20_000 : false,
  })

  const identityQuery = useQuery({
    queryKey: ['assistant-file', IDENTITY_PATH],
    queryFn: () => readWorkspacePreview(IDENTITY_PATH),
    enabled: visible,
    staleTime: 15_000,
  })

  const memoryQuery = useQuery({
    queryKey: ['assistant-file', memoryPath],
    queryFn: () => readWorkspacePreview(memoryPath),
    enabled: visible,
    staleTime: 15_000,
  })

  const selfQuery = useQuery({
    queryKey: ['assistant-file', selfPath],
    queryFn: () => readWorkspacePreview(selfPath),
    enabled: visible,
    staleTime: 15_000,
  })

  const [docTab, setDocTab] = useState<'memory' | 'self'>('memory')
  const [addingSchedule, setAddingSchedule] = useState(false)
  const [schedAmount, setSchedAmount] = useState('30')
  const [schedUnit, setSchedUnit] = useState<'minute' | 'hour'>('minute')
  const [schedContent, setSchedContent] = useState('')
  const [schedBusy, setSchedBusy] = useState(false)
  const [schedError, setSchedError] = useState('')

  const [newDietTag, setNewDietTag] = useState('')
  const [prefSaving, setPrefSaving] = useState(false)
  const [prefNotice, setPrefNotice] = useState('')
  const [prefError, setPrefError] = useState('')

  const [correctionOpen, setCorrectionOpen] = useState(false)
  const [correctionText, setCorrectionText] = useState('')

  const agentSchedules = useMemo(() => {
    const all = schedules.data?.items ?? []
    return all
      .filter((item) => item.agentId === agentId)
      .sort((a, b) => a.nextFireAt.localeCompare(b.nextFireAt))
  }, [agentId, schedules.data])

  const parsedIdentity = useMemo<UserIdentityDoc | null>(() => {
    const raw = identityQuery.data?.content
    if (!raw) return null
    try {
      const parsed = JSON.parse(raw) as UserIdentityDoc
      return parsed && typeof parsed === 'object' ? parsed : null
    } catch {
      return null
    }
  }, [identityQuery.data?.content])

  const dietaryList = Array.isArray(parsedIdentity?.preferences?.dietary)
    ? parsedIdentity.preferences.dietary.filter((v): v is string => typeof v === 'string' && v.trim().length > 0)
    : []
  const techStackList = Array.isArray(parsedIdentity?.preferences?.tech_stack)
    ? parsedIdentity.preferences.tech_stack.filter((v): v is string => typeof v === 'string' && v.trim().length > 0)
    : []

  async function saveDietary(nextList: string[]) {
    if (!parsedIdentity || !identityQuery.data?.writable) return
    setPrefSaving(true)
    setPrefError('')
    setPrefNotice('')
    try {
      const nextDoc: UserIdentityDoc = {
        ...parsedIdentity,
        updated_at: new Date().toISOString(),
        preferences: {
          ...(parsedIdentity.preferences ?? {}),
          dietary: nextList,
        },
      }
      await saveWorkspaceText(
        IDENTITY_PATH,
        `${JSON.stringify(nextDoc, null, 2)}\n`,
        identityQuery.data.revision,
      )
      await queryClient.invalidateQueries({ queryKey: ['assistant-file', IDENTITY_PATH] })
      setPrefNotice('偏好已保存')
      window.setTimeout(() => setPrefNotice(''), 2000)
    } catch (caught) {
      setPrefError(caught instanceof Error ? caught.message : '偏好保存失败')
    } finally {
      setPrefSaving(false)
    }
  }

  async function handleAddSchedule() {
    const amount = Number(schedAmount)
    const content = schedContent.trim()
    if (!Number.isFinite(amount) || amount < 1 || !content) return
    setSchedBusy(true)
    setSchedError('')
    try {
      await createSchedule({
        agentId,
        delay: { amount: Math.floor(amount), unit: schedUnit },
        content,
      })
      setSchedContent('')
      setAddingSchedule(false)
      await queryClient.invalidateQueries({ queryKey: ['schedules'] })
    } catch (caught) {
      setSchedError(caught instanceof Error ? caught.message : '创建提醒失败')
    } finally {
      setSchedBusy(false)
    }
  }

  async function handleDeleteSchedule(id: string) {
    setSchedBusy(true)
    setSchedError('')
    try {
      await deleteSchedule(id)
      await queryClient.invalidateQueries({ queryKey: ['schedules'] })
    } catch (caught) {
      setSchedError(caught instanceof Error ? caught.message : '取消提醒失败')
    } finally {
      setSchedBusy(false)
    }
  }

  function refreshAll() {
    void queryClient.invalidateQueries({ queryKey: ['schedules'] })
    void queryClient.invalidateQueries({ queryKey: ['assistant-file', IDENTITY_PATH] })
    void queryClient.invalidateQueries({ queryKey: ['assistant-file', memoryPath] })
    void queryClient.invalidateQueries({ queryKey: ['assistant-file', selfPath] })
  }

  const activeDoc = docTab === 'memory' ? memoryQuery.data : selfQuery.data
  const activeDocPath = docTab === 'memory' ? memoryPath : selfPath

  return (
    <div className="flex min-h-0 flex-1 flex-col overflow-y-auto px-3 py-3 text-xs">
      <div className="flex flex-col gap-3">
        {/* 1. 后台自治状态 */}
        <section className="rounded-xl border border-border bg-card p-3">
          <div className="flex items-center justify-between gap-2">
            <div className="flex items-center gap-1.5 font-medium text-foreground">
              <Sparkles size={13.5} strokeWidth={1.7} className="text-status-running" />
              <span>自治巡检状态</span>
            </div>
            <div className="flex items-center gap-1">
              <button
                type="button"
                onClick={refreshAll}
                title="刷新全部状态"
                className="inline-flex size-6 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
              >
                <RefreshCw size={12} strokeWidth={1.6} />
              </button>
              <button
                type="button"
                onClick={onOpenCoordinator}
                className="inline-flex h-6 items-center gap-1 rounded-md border border-border px-2 text-[11px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
              >
                <span>后台主控</span>
                <ExternalLink size={10.5} strokeWidth={1.6} />
              </button>
            </div>
          </div>
          <div className="mt-2 grid grid-cols-2 gap-2 text-[11.5px]">
            <div className="rounded-lg bg-muted/45 px-2.5 py-1.5">
              <div className="text-muted-foreground">自治开关</div>
              <div className="mt-0.5 flex items-center gap-1.5 font-medium text-foreground">
                <span
                  className={`size-1.5 rounded-full ${
                    coordinatorEnabled ? 'bg-emerald-500' : 'bg-muted-foreground/50'
                  }`}
                />
                <span>{coordinatorEnabled ? '运行中' : '已关闭'}</span>
              </div>
            </div>
            <div className="rounded-lg bg-muted/45 px-2.5 py-1.5">
              <div className="text-muted-foreground">下次巡检</div>
              <div className="mt-0.5 truncate font-medium text-foreground">
                {coordinatorEnabled ? formatLocalTime(coordinatorWakeAt) : '—'}
              </div>
            </div>
          </div>
        </section>

        {/* 2. 定时提醒 */}
        <section className="rounded-xl border border-border bg-card p-3">
          <div className="flex items-center justify-between gap-2">
            <div className="flex items-center gap-1.5 font-medium text-foreground">
              <Bell size={13.5} strokeWidth={1.7} className="text-muted-foreground" />
              <span>定时提醒</span>
              <span className="rounded bg-muted px-1.5 py-0.5 text-[10.5px] font-normal text-muted-foreground tabular-nums">
                {agentSchedules.length}
              </span>
            </div>
            <button
              type="button"
              onClick={() => {
                setAddingSchedule((v) => !v)
                setSchedError('')
              }}
              className="inline-flex h-6 items-center gap-1 rounded-md border border-border px-2 text-[11px] text-foreground transition-colors hover:bg-accent"
            >
              <Plus size={11.5} strokeWidth={1.7} />
              <span>{addingSchedule ? '收起' : '新建'}</span>
            </button>
          </div>

          {addingSchedule ? (
            <div className="mt-2.5 space-y-2 rounded-lg border border-border/80 bg-muted/30 p-2.5">
              <div className="flex flex-wrap items-center gap-1.5">
                {[
                  { label: '30分钟后', amount: '30', unit: 'minute' as const },
                  { label: '2小时后', amount: '2', unit: 'hour' as const },
                  { label: '明天此时', amount: '24', unit: 'hour' as const },
                ].map((preset) => (
                  <button
                    key={preset.label}
                    type="button"
                    onClick={() => {
                      setSchedAmount(preset.amount)
                      setSchedUnit(preset.unit)
                    }}
                    className={`rounded-md px-2 py-0.5 text-[11px] transition-colors ${
                      schedAmount === preset.amount && schedUnit === preset.unit
                        ? 'bg-foreground text-background'
                        : 'bg-background text-muted-foreground hover:text-foreground'
                    }`}
                  >
                    {preset.label}
                  </button>
                ))}
              </div>
              <div className="flex items-center gap-1.5">
                <input
                  type="number"
                  min={1}
                  max={720}
                  value={schedAmount}
                  onChange={(e) => setSchedAmount(e.target.value)}
                  className="h-7 w-16 rounded-md border border-border bg-background px-2 text-xs text-foreground focus:outline-none focus:ring-1 focus:ring-foreground/30"
                />
                <select
                  value={schedUnit}
                  onChange={(e) => setSchedUnit(e.target.value as 'minute' | 'hour')}
                  className="h-7 rounded-md border border-border bg-background px-2 text-xs text-foreground"
                >
                  <option value="minute">分钟后</option>
                  <option value="hour">小时后</option>
                </select>
              </div>
              <input
                type="text"
                value={schedContent}
                onChange={(e) => setSchedContent(e.target.value)}
                placeholder="提醒内容，例如：出门记得带伞"
                onKeyDown={(e) => {
                  if (e.key === 'Enter') void handleAddSchedule()
                }}
                className="h-7 w-full rounded-md border border-border bg-background px-2 text-xs text-foreground placeholder:text-muted-foreground/70 focus:outline-none focus:ring-1 focus:ring-foreground/30"
              />
              <div className="flex justify-end gap-1.5">
                <button
                  type="button"
                  disabled={schedBusy || !schedContent.trim()}
                  onClick={() => void handleAddSchedule()}
                  className="inline-flex h-6 items-center rounded-md bg-foreground px-2.5 text-[11px] font-medium text-background transition-opacity hover:opacity-90 disabled:opacity-40"
                >
                  {schedBusy ? '保存中…' : '添加提醒'}
                </button>
              </div>
            </div>
          ) : null}

          {schedError ? <p className="mt-2 text-[11px] text-destructive">{schedError}</p> : null}

          {agentSchedules.length === 0 ? (
            <p className="mt-2 text-[11.5px] text-muted-foreground">当前没有待触发的定时提醒。</p>
          ) : (
            <ul className="mt-2 space-y-2">
              {agentSchedules.map((item) => (
                <li
                  key={item.id}
                  className="rounded-lg border border-border/70 bg-muted/25 px-2.5 py-2"
                >
                  <div className="flex items-center justify-between gap-2">
                    <span className="inline-flex items-center gap-1 font-medium text-foreground">
                      <Clock size={11.5} strokeWidth={1.7} className="text-muted-foreground" />
                      {formatLocalTime(item.nextFireAt)}
                    </span>
                    <div className="flex items-center gap-1.5">
                      <span className="rounded bg-background/80 px-1.5 py-0.5 text-[10px] text-muted-foreground">
                        {formatDelayLabel(item.delay, item.cron)}
                      </span>
                      <button
                        type="button"
                        disabled={schedBusy}
                        onClick={() => void handleDeleteSchedule(item.id)}
                        title="取消这条定时提醒"
                        className="inline-flex size-5 items-center justify-center rounded text-muted-foreground transition-colors hover:bg-destructive/10 hover:text-destructive disabled:opacity-40"
                      >
                        <Trash2 size={11.5} strokeWidth={1.6} />
                      </button>
                    </div>
                  </div>
                  <p className="mt-1 line-clamp-3 text-[11.5px] leading-relaxed text-muted-foreground">
                    {item.content}
                  </p>
                </li>
              ))}
            </ul>
          )}
        </section>

        {/* 3. 我的偏好档案 */}
        <section className="rounded-xl border border-border bg-card p-3">
          <div className="flex items-center justify-between gap-2">
            <span className="font-medium text-foreground">我的偏好档案</span>
            {prefNotice ? (
              <span className="text-[11px] text-emerald-600 dark:text-emerald-400">
                {prefNotice}
              </span>
            ) : (
              <button
                type="button"
                onClick={() => onOpenFile(IDENTITY_PATH)}
                className="inline-flex items-center gap-1 text-[11px] text-muted-foreground hover:text-foreground"
              >
                <span>原文</span>
                <ExternalLink size={10.5} strokeWidth={1.6} />
              </button>
            )}
          </div>

          {parsedIdentity ? (
            <div className="mt-2 space-y-2.5">
              {parsedIdentity.identity?.name ? (
                <div className="flex items-center justify-between text-[11.5px]">
                  <span className="text-muted-foreground">称呼</span>
                  <span className="font-medium text-foreground">
                    {parsedIdentity.identity.name}
                  </span>
                </div>
              ) : null}

              <div>
                <div className="mb-1.5 text-[11px] text-muted-foreground">饮食与生活偏好（点击 × 可删除）</div>
                <div className="flex flex-wrap gap-1.5">
                  {dietaryList.length === 0 ? (
                    <span className="text-[11px] text-muted-foreground/80">暂无记录</span>
                  ) : (
                    dietaryList.map((tag) => (
                      <span
                        key={tag}
                        className="inline-flex items-center gap-1 rounded-full border border-border bg-muted/50 px-2 py-0.5 text-[11px] text-foreground"
                      >
                        <span>{tag}</span>
                        {identityQuery.data?.writable ? (
                          <button
                            type="button"
                            disabled={prefSaving}
                            onClick={() =>
                              void saveDietary(dietaryList.filter((item) => item !== tag))
                            }
                            aria-label={`删除偏好 ${tag}`}
                            className="rounded-full p-0.5 text-muted-foreground transition-colors hover:bg-destructive/15 hover:text-destructive disabled:opacity-40"
                          >
                            <X size={10} strokeWidth={2} />
                          </button>
                        ) : null}
                      </span>
                    ))
                  )}
                </div>
                {identityQuery.data?.writable ? (
                  <div className="mt-2 flex items-center gap-1.5">
                    <input
                      type="text"
                      value={newDietTag}
                      onChange={(e) => setNewDietTag(e.target.value)}
                      placeholder="新增一条偏好，如：不吃香菜"
                      onKeyDown={(e) => {
                        if (e.key === 'Enter' && newDietTag.trim()) {
                          const tag = newDietTag.trim()
                          setNewDietTag('')
                          if (!dietaryList.includes(tag)) {
                            void saveDietary([...dietaryList, tag])
                          }
                        }
                      }}
                      className="h-7 min-w-0 flex-1 rounded-md border border-border bg-background px-2 text-[11.5px] text-foreground placeholder:text-muted-foreground/70 focus:outline-none focus:ring-1 focus:ring-foreground/30"
                    />
                    <button
                      type="button"
                      disabled={prefSaving || !newDietTag.trim()}
                      onClick={() => {
                        const tag = newDietTag.trim()
                        if (!tag) return
                        setNewDietTag('')
                        if (!dietaryList.includes(tag)) {
                          void saveDietary([...dietaryList, tag])
                        }
                      }}
                      className="inline-flex h-7 items-center rounded-md border border-border px-2 text-[11px] text-foreground transition-colors hover:bg-accent disabled:opacity-40"
                    >
                      添加
                    </button>
                  </div>
                ) : null}
              </div>

              {techStackList.length > 0 ? (
                <div>
                  <div className="mb-1 text-[11px] text-muted-foreground">常用技术栈</div>
                  <div className="flex flex-wrap gap-1">
                    {techStackList.map((tech) => (
                      <span
                        key={tech}
                        className="rounded-md bg-muted/60 px-1.5 py-0.5 text-[10.5px] text-muted-foreground"
                      >
                        {tech}
                      </span>
                    ))}
                  </div>
                </div>
              ) : null}
            </div>
          ) : (
            <p className="mt-2 text-[11.5px] text-muted-foreground">尚未生成结构化偏好档案。</p>
          )}
          {prefError ? <p className="mt-1.5 text-[11px] text-destructive">{prefError}</p> : null}
        </section>

        {/* 4. 活体记忆与行为准则 */}
        <section className="rounded-xl border border-border bg-card p-3">
          <div className="flex items-center justify-between gap-2">
            <div className="inline-flex items-center gap-0.5 rounded-lg bg-muted/60 p-0.5">
              <button
                type="button"
                onClick={() => setDocTab('memory')}
                className={`inline-flex items-center gap-1 rounded-md px-2 py-0.5 text-[11.5px] transition-colors ${
                  docTab === 'memory'
                    ? 'bg-background font-medium text-foreground shadow-2xs'
                    : 'text-muted-foreground hover:text-foreground'
                }`}
              >
                <BookOpen size={11.5} strokeWidth={1.6} />
                <span>活体记忆</span>
              </button>
              <button
                type="button"
                onClick={() => setDocTab('self')}
                className={`inline-flex items-center gap-1 rounded-md px-2 py-0.5 text-[11.5px] transition-colors ${
                  docTab === 'self'
                    ? 'bg-background font-medium text-foreground shadow-2xs'
                    : 'text-muted-foreground hover:text-foreground'
                }`}
              >
                <span>行为准则</span>
              </button>
            </div>
            <div className="flex items-center gap-1">
              <button
                type="button"
                onClick={() => setCorrectionOpen((v) => !v)}
                className="inline-flex h-6 items-center gap-1 rounded-md border border-border px-2 text-[11px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
                title="直接让助理修正某条记忆或准则"
              >
                <MessageSquarePlus size={11} strokeWidth={1.6} />
                <span>纠偏</span>
              </button>
              <button
                type="button"
                onClick={() => onOpenFile(activeDocPath)}
                title="在工作区查看全文"
                className="inline-flex size-6 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
              >
                <ExternalLink size={11.5} strokeWidth={1.6} />
              </button>
            </div>
          </div>

          {correctionOpen ? (
            <div className="mt-2 flex items-center gap-1.5">
              <input
                type="text"
                value={correctionText}
                onChange={(e) => setCorrectionText(e.target.value)}
                placeholder={`输入要让助理修正的${docTab === 'memory' ? '记忆' : '准则'}内容…`}
                onKeyDown={(e) => {
                  if (e.key === 'Enter' && correctionText.trim()) {
                    const msg = `请更新你的 ${docTab === 'memory' ? 'MEMORY.md' : 'SELF.md'}：${correctionText.trim()}`
                    setCorrectionText('')
                    setCorrectionOpen(false)
                    onQuickReply(msg)
                  }
                }}
                className="h-7 min-w-0 flex-1 rounded-md border border-border bg-background px-2 text-[11.5px] text-foreground placeholder:text-muted-foreground/70 focus:outline-none focus:ring-1 focus:ring-foreground/30"
              />
              <button
                type="button"
                disabled={!correctionText.trim()}
                onClick={() => {
                  if (!correctionText.trim()) return
                  const msg = `请更新你的 ${docTab === 'memory' ? 'MEMORY.md' : 'SELF.md'}：${correctionText.trim()}`
                  setCorrectionText('')
                  setCorrectionOpen(false)
                  onQuickReply(msg)
                }}
                className="inline-flex h-7 items-center rounded-md bg-foreground px-2.5 text-[11px] font-medium text-background disabled:opacity-40"
              >
                发送
              </button>
            </div>
          ) : null}

          <div className="mt-2 max-h-64 overflow-y-auto rounded-lg bg-muted/35 p-2.5 font-mono text-[11px] leading-relaxed whitespace-pre-wrap text-foreground/90 [overflow-wrap:anywhere]">
            {activeDoc?.content ? activeDoc.content : '暂无内容'}
          </div>
        </section>
      </div>
    </div>
  )
}
