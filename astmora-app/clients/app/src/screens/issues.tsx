import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { useNavigate, useSearch } from '@tanstack/react-router'
import { ChevronLeft, CircleCheck, CircleDot, Link2, Pencil, Plus, Search } from 'lucide-react'
import { useEffect, useMemo, useRef, useState, type FormEvent, type ReactNode } from 'react'

import { PaneHeader } from '@/components/pane-header'
import { PhoneBar } from '@/components/phone-bar'
import { SidebarTrigger } from '@/components/ui/sidebar'
import {
  fileWorkIssue,
  listWorkIssues,
  readWorkIssue,
  relateWorkIssue,
  reviseWorkIssue,
  type WorkIssue,
  type WorkIssueEvent,
} from '@/api'
import { Face } from '@/face'
import { DETAIL_LIMIT, RichBody, RichText, looksRich, toEditorHtml } from '@/rich-text'

const KIND: Record<string, string> = { requirement: '需求', problem: '问题', optimization: '优化' }
const STATUS: Record<string, string> = {
  open: '待分派',
  handling: '处理中',
  done: '已收口',
  dismissed: '已放下',
}
const UNBOUND = '__unbound__'
type View = 'queue' | 'handling' | 'closed'

function sourceLabel(source: string) {
  if (source === 'user') return '你'
  return source || '未知'
}

function projectName(path: string) {
  return path.startsWith('projects/') ? path.slice('projects/'.length) : path
}

function when(value: string) {
  const date = new Date(value)
  if (Number.isNaN(date.getTime())) return ''
  return date.toLocaleString('zh-CN', { month: 'numeric', day: 'numeric', hour: '2-digit', minute: '2-digit' })
}

function statusText(status: string) {
  return STATUS[status] ?? status
}

function kindText(kind: string) {
  return KIND[kind] ?? kind
}

function closed(status: string) {
  return status === 'done' || status === 'dismissed'
}

function inProject(item: WorkIssue, project: string) {
  if (!project) return true
  if (project === UNBOUND) return !item.project
  return projectName(item.project.trim()) === project
}

function matches(item: WorkIssue, project: string, kind: string, needle: string) {
  if (!inProject(item, project)) return false
  if (kind && item.kind !== kind) return false
  if (!needle) return true
  return [
    item.title,
    item.detail,
    item.project,
    projectName(item.project),
    item.source,
    sourceLabel(item.source),
    item.handler,
    item.note,
    String(item.id),
    kindText(item.kind),
    statusText(item.status),
  ]
    .join('\n')
    .toLowerCase()
    .includes(needle)
}

function messageOf(error: unknown, fallback: string) {
  return error instanceof Error && error.message ? error.message : fallback
}

function eventLine(event: WorkIssueEvent) {
  const who = sourceLabel(event.actor)
  if (event.verb === 'filed') return `${who} 记下`
  if (event.verb === 'duplicate') return `${who} 标成与 #${event.relatedId ?? ''} 重复`
  if (event.verb === 'blocked') return `${who} 标成被 #${event.relatedId ?? ''} 挡住`
  if (event.verb === 'unblocked') return `${who} 解开挡住`
  if (event.verb === 'status') {
    return `${who} 把状态从${statusText(event.fromStatus)}改成${statusText(event.toStatus)}`
  }
  if (event.verb === 'revised') return event.note ? `${who} 改了${event.note}` : `${who} 改了内容`
  return `${who} ${event.verb}`
}

function detailBlocks(detail: string) {
  const parts = detail
    .trim()
    .split(/(?=(?:现象|原因|修复|回归|设计记录)：)/)
    .map((part) => part.trim())
    .filter(Boolean)
  if (parts.length < 2) return null
  return parts.map((part) => {
    const index = part.indexOf('：')
    if (index <= 0) return { label: '', text: part }
    return { label: part.slice(0, index), text: part.slice(index + 1).trim() }
  })
}

function StatusMark({ status }: { status: string }) {
  const Icon = closed(status) ? CircleCheck : CircleDot
  const tone =
    status === 'handling'
      ? 'text-status-running'
      : status === 'open'
        ? 'text-status-online'
        : 'text-muted-foreground'
  return <Icon className={`size-4 shrink-0 ${tone}`} strokeWidth={1.75} aria-hidden="true" />
}

function StatusBadge({ status }: { status: string }) {
  const tone =
    status === 'handling'
      ? 'bg-status-running/12 text-status-running'
      : status === 'open'
        ? 'bg-status-online/12 text-status-online'
        : 'bg-muted text-muted-foreground'
  return (
    <span className={`inline-flex h-6 items-center gap-1 rounded-md px-2 text-xs font-normal ${tone}`}>
      <StatusMark status={status} />
      {statusText(status)}
    </span>
  )
}

function KindChip({ kind }: { kind: string }) {
  const tone =
    kind === 'problem'
      ? 'bg-destructive/10 text-destructive'
      : kind === 'optimization'
        ? 'bg-status-running/10 text-status-running'
        : 'bg-muted text-muted-foreground'
  return <span className={`inline-flex h-5 shrink-0 items-center rounded-md px-1.5 text-[11px] font-normal ${tone}`}>{kindText(kind)}</span>
}

function Person({ name, seed }: { name: string; seed: string }) {
  const label = sourceLabel(name)
  return (
    <span className="inline-flex min-w-0 items-center gap-2">
      <Face name={label} seed={seed || label} className="size-5 text-[10px]" />
      <span className="truncate">{label}</span>
    </span>
  )
}

export function Issues() {
  const navigate = useNavigate()
  const { id } = useSearch({ from: '/issues' })
  const openedId = id ?? 0
  const cleaned = useRef(false)
  const queryClient = useQueryClient()
  const [view, setView] = useState<View>('queue')
  const [creating, setCreating] = useState(false)
  const [text, setText] = useState('')
  const [project, setProject] = useState('')
  const [kind, setKind] = useState('')

  useEffect(() => {
    if (cleaned.current || openedId <= 0) return
    const query = window.location.search
    if (!query.includes('%22') && !query.includes('"')) return
    cleaned.current = true
    void navigate({ to: '/issues', search: { id: openedId }, replace: true })
  }, [navigate, openedId])

  const board = useQuery({
    queryKey: ['work-issues'],
    queryFn: async () => {
      const [open, handling, done, dismissed] = await Promise.all([
        listWorkIssues({ status: 'open', limit: 100 }),
        listWorkIssues({ status: 'handling', limit: 100 }),
        listWorkIssues({ status: 'done', limit: 100 }),
        listWorkIssues({ status: 'dismissed', limit: 100 }),
      ])
      return { open, handling, done, dismissed }
    },
  })

  const detail = useQuery({
    queryKey: ['work-issue', openedId],
    queryFn: () => readWorkIssue(openedId),
    enabled: openedId > 0,
  })

  const buckets = board.data
  const all = useMemo(
    () => [...(buckets?.open ?? []), ...(buckets?.handling ?? []), ...(buckets?.done ?? []), ...(buckets?.dismissed ?? [])],
    [buckets],
  )
  const needle = text.trim().toLowerCase()
  const queue = (buckets?.open ?? []).filter((item) => matches(item, project, kind, needle))
  const handling = (buckets?.handling ?? []).filter((item) => matches(item, project, kind, needle))
  const closedItems = [...(buckets?.done ?? []), ...(buckets?.dismissed ?? [])]
    .filter((item) => matches(item, project, kind, needle))
    .sort((a, b) => b.id - a.id)
  const visible = view === 'queue' ? queue : view === 'handling' ? handling : closedItems
  const projects = [...new Set(all.map((item) => projectName(item.project.trim())).filter(Boolean))].sort((a, b) =>
    a.localeCompare(b, 'zh'),
  )
  const unbound = all.some((item) => !item.project)
  const cached = all.find((item) => item.id === openedId) ?? null
  const opened = detail.data?.item ?? cached
  const mode = openedId > 0 ? 'detail' : creating ? 'create' : 'list'
  const rawFull =
    view === 'queue'
      ? (buckets?.open.length ?? 0) >= 100
      : view === 'handling'
        ? (buckets?.handling.length ?? 0) >= 100
        : (buckets?.done.length ?? 0) >= 100 || (buckets?.dismissed.length ?? 0) >= 100

  function openIssue(id: number) {
    setCreating(false)
    void navigate({ to: '/issues', search: { id } })
  }

  function closeIssue() {
    setCreating(false)
    void navigate({ to: '/issues', search: { id: undefined } })
  }

  return (
    <main className="flex h-full min-h-0 flex-col bg-background">
      <PaneHeader
        title={
          mode === 'list' ? (
            '问题和优化'
          ) : (
            <span className="flex min-w-0 items-center gap-1.5">
              <button
                type="button"
                className="text-muted-foreground transition-colors hover:text-foreground"
                onClick={closeIssue}
              >
                问题和优化
              </button>
              <span className="text-muted-foreground/50">/</span>
              <span className="truncate text-foreground">
                {mode === 'create' ? '记下一条' : opened ? `#${opened.id}` : `#${openedId}`}
              </span>
            </span>
          )
        }
        actions={
          mode === 'list' ? (
            <div className="flex items-center gap-2">
              <label className="flex h-7 w-56 items-center rounded-md border border-border bg-card px-2 focus-within:border-border-accent">
                <Search size={13} strokeWidth={1.5} className="me-1.5 shrink-0 text-muted-foreground" />
                <input
                  value={text}
                  onChange={(event) => setText(event.target.value)}
                  aria-label="搜索问题和优化"
                  placeholder="搜索标题、编号或处理人"
                  className="w-full bg-transparent text-xs text-foreground placeholder:text-muted-foreground outline-none"
                />
              </label>
              <button
                type="button"
                className="inline-flex h-7 shrink-0 items-center gap-1 rounded-md bg-foreground px-2.5 text-xs font-normal text-background transition-opacity hover:opacity-90"
                onClick={() => setCreating(true)}
              >
                <Plus size={13} strokeWidth={1.75} />
                记下一条
              </button>
            </div>
          ) : null
        }
      />
      <PhoneBar
        navigation={<SidebarTrigger />}
        title={mode === 'detail' && opened ? `#${opened.id}` : mode === 'create' ? '记下一条' : '问题和优化'}
        subtitle={mode === 'list' ? '需求、问题和优化' : undefined}
        actions={
          mode === 'list' ? (
            <button
              type="button"
              className="inline-flex h-7 items-center gap-1 rounded-md bg-foreground px-2.5 text-xs font-normal text-background"
              onClick={() => setCreating(true)}
            >
              <Plus size={13} strokeWidth={1.75} />
              记下
            </button>
          ) : null
        }
      />
      <div
        className={
          mode === 'list'
            ? 'flex min-h-0 flex-1 flex-col overflow-hidden pb-[calc(env(safe-area-inset-bottom)+5rem)] md:pb-6'
            : 'flex min-h-0 flex-1 flex-col overflow-hidden'
        }
      >
        {mode === 'create' ? (
          <IssueForm
            projects={projects}
            defaultKind={kind || 'requirement'}
            defaultProject={project === UNBOUND ? '' : project}
            onClose={() => setCreating(false)}
            onCreated={(item) => {
              setCreating(false)
              void queryClient.invalidateQueries({ queryKey: ['work-issues'] })
              void navigate({ to: '/issues', search: { id: item.id } })
            }}
          />
        ) : mode === 'detail' ? (
          <IssueDetail
            item={opened}
            projects={projects}
            events={detail.data?.events ?? null}
            loading={detail.isLoading && !opened}
            error={detail.isError ? messageOf(detail.error, '这条没有读到') : ''}
            onBack={closeIssue}
            onOpen={openIssue}
            onCreate={() => {
              setCreating(true)
              void navigate({ to: '/issues', search: { id: undefined } })
            }}
          />
        ) : (
          <div className="flex min-h-0 w-full flex-1 flex-col overflow-hidden px-3 py-4 md:px-6 md:py-5">
            <div className="mx-auto flex min-h-0 w-full max-w-6xl flex-1 flex-col">
              <div className="mb-3 flex items-center gap-2 md:hidden">
                <label className="flex h-8 min-w-0 flex-1 items-center rounded-md border border-border bg-card px-2.5 focus-within:border-border-accent">
                  <Search size={14} strokeWidth={1.5} className="me-2 shrink-0 text-muted-foreground" />
                  <input
                    value={text}
                    onChange={(event) => setText(event.target.value)}
                    aria-label="搜索问题和优化"
                    placeholder="搜索标题、编号、项目或处理人"
                    className="w-full bg-transparent text-sm outline-none"
                  />
                </label>
              </div>
              <section
                className={`flex min-h-0 flex-col overflow-hidden rounded-xl border border-border bg-card ${
                  visible.length > 0 ? 'flex-1' : ''
                }`}
                aria-label="问题和优化列表"
              >
                <div className="flex flex-wrap items-center gap-1 border-b border-border px-3 py-2">
                  <Tab pressed={view === 'queue'} onClick={() => setView('queue')} label="待分派" count={queue.length} tone="open" />
                  <Tab pressed={view === 'handling'} onClick={() => setView('handling')} label="处理中" count={handling.length} tone="handling" />
                  <Tab pressed={view === 'closed'} onClick={() => setView('closed')} label="已关闭" count={closedItems.length} tone="closed" />
                  <span className="ms-auto flex flex-wrap items-center gap-1.5">
                    <select
                      aria-label="筛选项目"
                      value={project}
                      onChange={(event) => setProject(event.target.value)}
                      className="h-7 rounded-md border border-border bg-background px-2 text-xs text-foreground outline-none hover:border-border-accent"
                    >
                      <option value="">全部项目</option>
                      {projects.map((item) => (
                        <option key={item} value={item}>
                          {item}
                        </option>
                      ))}
                      {unbound && <option value={UNBOUND}>未绑定</option>}
                    </select>
                    <select
                      aria-label="筛选种类"
                      value={kind}
                      onChange={(event) => setKind(event.target.value)}
                      className="h-7 rounded-md border border-border bg-background px-2 text-xs text-foreground outline-none hover:border-border-accent"
                    >
                      <option value="">全部种类</option>
                      <option value="requirement">需求</option>
                      <option value="problem">问题</option>
                      <option value="optimization">优化</option>
                    </select>
                  </span>
                </div>
                {board.isLoading && !buckets && <p className="px-4 py-6 text-sm text-muted-foreground">正在读取…</p>}
                {board.isError && !buckets && (
                  <p className="px-4 py-6 text-sm text-destructive" role="alert">
                    {messageOf(board.error, '问题和优化没有读到')}
                  </p>
                )}
                {buckets && visible.length === 0 && (
                  <div className="flex flex-col items-center justify-center gap-2.5 px-6 py-16 text-center">
                    <span className="inline-flex size-10 items-center justify-center rounded-xl border border-border bg-muted/50 text-muted-foreground">
                      <CircleDot size={18} strokeWidth={1.6} />
                    </span>
                    <div className="space-y-1">
                      <p className="text-sm font-medium text-foreground">
                        {needle || project || kind
                          ? '没有匹配的记录'
                          : view === 'closed'
                            ? '还没有已关闭的记录'
                            : view === 'handling'
                              ? '当前没有处理中的记录'
                              : '还没有待分派的记录'}
                      </p>
                      <p className="max-w-sm text-xs leading-5 text-muted-foreground">
                        {needle || project || kind
                          ? '尝试调整搜索词或重置筛选条件。'
                          : '把需求、缺陷或优化点记在这里，智能体会按项目自动认领并跟踪收口。'}
                      </p>
                    </div>
                    {needle || project || kind ? (
                      <button
                        type="button"
                        onClick={() => {
                          setText('')
                          setProject('')
                          setKind('')
                        }}
                        className="mt-1 inline-flex h-8 items-center rounded-md border border-border bg-background px-3 text-xs text-foreground hover:bg-muted"
                      >
                        清空筛选
                      </button>
                    ) : view === 'queue' ? (
                      <button
                        type="button"
                        onClick={() => setCreating(true)}
                        className="mt-1 inline-flex h-8 items-center gap-1 rounded-md bg-foreground px-3 text-xs font-medium text-background transition-opacity hover:opacity-90"
                      >
                        <Plus size={13} strokeWidth={1.75} />
                        <span>记下一条</span>
                      </button>
                    ) : null}
                  </div>
                )}
                {visible.length > 0 && (
                  <ul className="min-h-0 flex-1 divide-y divide-border overflow-y-auto">
                    {visible.map((item) => (
                      <li key={item.id}>
                        <button
                          type="button"
                          className="flex w-full items-start gap-3 px-4 py-3 text-left transition-colors hover:bg-muted/50"
                          onClick={() => openIssue(item.id)}
                        >
                          <span className="pt-0.5">
                            <StatusMark status={item.status} />
                          </span>
                          <span className="min-w-0 flex-1">
                            <span className="flex min-w-0 items-center gap-2">
                              <span className="truncate text-sm font-normal text-foreground">{item.title}</span>
                              <KindChip kind={item.kind} />
                            </span>
                            <span className="mt-1 block truncate text-xs text-muted-foreground">
                              #{item.id}
                              {' · '}
                              {statusText(item.status)}
                              {item.project ? ` · ${projectName(item.project)}` : ' · 未绑定'}
                              {item.handler ? ` · ${sourceLabel(item.handler)}` : ' · 未分派'}
                              {item.duplicateOf ? ` · 与 #${item.duplicateOf} 重复` : ''}
                              {item.blockedBy ? ` · 被 #${item.blockedBy} 挡住` : ''}
                              {when(item.createdAt) ? ` · ${when(item.createdAt)}` : ''}
                            </span>
                          </span>
                        </button>
                      </li>
                    ))}
                  </ul>
                )}
                {buckets && rawFull && (
                  <p className="border-t border-border px-3.5 py-2 text-xs text-muted-foreground">每一栏最多列出 100 条。</p>
                )}
              </section>
            </div>
          </div>
        )}
      </div>
    </main>
  )
}

function Tab({
  pressed,
  onClick,
  label,
  count,
  tone,
}: {
  pressed: boolean
  onClick: () => void
  label: string
  count: number
  tone: 'open' | 'handling' | 'closed'
}) {
  const iconTone = tone === 'handling' ? 'text-status-running' : tone === 'open' ? 'text-status-online' : 'text-muted-foreground'
  const Icon = tone === 'closed' ? CircleCheck : CircleDot
  return (
    <button
      type="button"
      aria-pressed={pressed}
      className={`inline-flex h-7 items-center gap-1.5 rounded-md px-2 text-xs transition-colors ${pressed ? 'bg-muted font-medium text-foreground' : 'font-normal text-muted-foreground hover:bg-muted/60 hover:text-foreground'}`}
      onClick={onClick}
    >
      <Icon className={`size-3.5 ${iconTone}`} strokeWidth={1.75} aria-hidden="true" />
      {label}
      <span className="text-[11px] tabular-nums text-muted-foreground">{count}</span>
    </button>
  )
}

function IssueForm({
  projects,
  defaultKind,
  defaultProject,
  onClose,
  onCreated,
}: {
  projects: string[]
  defaultKind: string
  defaultProject: string
  onClose: () => void
  onCreated: (item: WorkIssue) => void
}) {
  const [error, setError] = useState('')
  const [detail, setDetail] = useState('')
  const file = useMutation({
    mutationFn: fileWorkIssue,
    onSuccess: onCreated,
    onError: (reason) => setError(messageOf(reason, '没有记下')),
  })

  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    const data = new FormData(event.currentTarget)
    const title = String(data.get('title') ?? '').trim()
    if (!title) {
      setError('标题不能为空')
      return
    }
    setError('')
    if ([...detail].length > DETAIL_LIMIT) {
      setError(`说明超过 ${DETAIL_LIMIT} 字`)
      return
    }
    file.mutate({
      kind: String(data.get('kind') ?? 'requirement'),
      title,
      detail,
      project: String(data.get('project') ?? '').trim(),
    })
  }

  return (
    <form className="grid min-h-0 w-full flex-1 content-start gap-5 overflow-y-auto px-3 py-4 pb-[calc(env(safe-area-inset-bottom)+5rem)] md:grid-cols-[minmax(0,1fr)_19rem] md:px-6 md:py-6 md:pb-6" onSubmit={submit} aria-label="记下问题和优化">
      <div>
        <button type="button" className="inline-flex items-center gap-1 text-xs text-muted-foreground transition-colors hover:text-foreground" onClick={onClose}>
          <ChevronLeft size={14} strokeWidth={1.5} />
          返回列表
        </button>
        <div className="mt-3 space-y-3">
          <input
            name="title"
            aria-label="标题"
            required
            maxLength={120}
            placeholder="标题"
            className="h-10 w-full rounded-lg border border-border bg-card px-3 text-sm text-foreground outline-none focus:border-border-accent"
          />
          <RichText label="说明" value={detail} onChange={setDetail} />
        </div>
        {error && (
          <p className="mt-3 text-sm text-destructive" role="alert">
            {error}
          </p>
        )}
      </div>
      <aside className="space-y-3 md:pt-7">
        <label className="block text-xs text-muted-foreground">
          种类
          <select name="kind" aria-label="种类" defaultValue={defaultKind} className="mt-1 h-8 w-full rounded-md border border-border bg-card px-2 text-xs text-foreground outline-none focus:border-border-accent">
            <option value="requirement">需求</option>
            <option value="problem">问题</option>
            <option value="optimization">优化</option>
          </select>
        </label>
        <label className="block text-xs text-muted-foreground">
          项目
          <input
            name="project"
            aria-label="项目"
            maxLength={200}
            defaultValue={defaultProject}
            placeholder="projects/名称，可空"
            list="issue-projects"
            className="mt-1 h-8 w-full rounded-md border border-border bg-card px-2 text-xs text-foreground outline-none focus:border-border-accent"
          />
          <datalist id="issue-projects">
            {projects.map((item) => (
              <option key={item} value={item} />
            ))}
          </datalist>
        </label>
        <button
          type="submit"
          disabled={file.isPending}
          className="inline-flex h-8 w-full items-center justify-center rounded-md bg-foreground text-xs font-normal text-background transition-opacity hover:opacity-90 disabled:opacity-40"
        >
          {file.isPending ? '正在记下…' : '记下'}
        </button>
      </aside>
    </form>
  )
}

function IssueDetail({
  item,
  projects,
  events,
  loading,
  error,
  onBack,
  onOpen,
  onCreate,
}: {
  item: WorkIssue | null
  projects: string[]
  events: WorkIssueEvent[] | null
  loading: boolean
  error: string
  onBack: () => void
  onOpen: (id: number) => void
  onCreate: () => void
}) {
  const queryClient = useQueryClient()
  const [relatedText, setRelatedText] = useState('')
  const [notice, setNotice] = useState('')
  const [actionError, setActionError] = useState('')
  const [editing, setEditing] = useState(false)
  const [draft, setDraft] = useState({ title: '', detail: '', kind: 'requirement', project: '', handler: '' })
  const opened = item

  useEffect(() => {
    setRelatedText('')
    setNotice('')
    setActionError('')
    setEditing(false)
  }, [opened?.id])

  const relate = useMutation({
    mutationFn: async (action: 'duplicate' | 'block' | 'unblock') => {
      if (!opened) throw new Error('这条没有读到')
      const related = Number(relatedText.trim())
      if (action !== 'unblock' && (!Number.isInteger(related) || related <= 0)) {
        throw new Error('另一条编号要是正整数')
      }
      return relateWorkIssue(opened.id, action, action === 'unblock' ? undefined : related)
    },
    onSuccess: async (next) => {
      setNotice(next.duplicateOf ? `已标成与 #${next.duplicateOf} 重复` : next.blockedBy ? `已标成被 #${next.blockedBy} 挡住` : '已解开挡住')
      setActionError('')
      await queryClient.invalidateQueries({ queryKey: ['work-issues'] })
      await queryClient.invalidateQueries({ queryKey: ['work-issue', next.id] })
    },
    onError: (reason) => {
      setNotice('')
      setActionError(messageOf(reason, '关系没有记下'))
    },
  })

  const revise = useMutation({
    mutationFn: async () => {
      if (!opened) throw new Error('这条没有读到')
      const title = draft.title.trim()
      if (!title) throw new Error('标题不能为空')
      if ([...draft.detail].length > DETAIL_LIMIT) throw new Error(`说明超过 ${DETAIL_LIMIT} 字`)
      return reviseWorkIssue(opened.id, {
        title,
        detail: draft.detail,
        kind: draft.kind,
        project: draft.project.trim(),
        handler: draft.handler.trim(),
      })
    },
    onSuccess: async () => {
      setEditing(false)
      setActionError('')
      setNotice('已保存')
      await queryClient.invalidateQueries({ queryKey: ['work-issues'] })
      if (opened) await queryClient.invalidateQueries({ queryKey: ['work-issue', opened.id] })
    },
    onError: (reason) => {
      setNotice('')
      setActionError(messageOf(reason, '没有保存'))
    },
  })

  function beginEdit() {
    if (!opened) return
    setDraft({
      title: opened.title,
      detail: toEditorHtml(opened.detail),
      kind: opened.kind || 'requirement',
      project: opened.project,
      handler: opened.handler,
    })
    setNotice('')
    setActionError('')
    setEditing(true)
  }

  async function copyLink() {
    try {
      const url = new URL(window.location.href)
      if (opened) {
        url.search = ''
        url.searchParams.set('id', String(opened.id))
      }
      await navigator.clipboard.writeText(url.toString())
      setActionError('')
      setNotice('已复制链接')
    } catch {
      setNotice('')
      setActionError('没有复制成功')
    }
  }

  const later = (events ?? []).filter((event) => event.verb !== 'filed')
  const noteInThread = later.some((event) => event.note && opened && event.note === opened.note)
  const blocks = opened ? detailBlocks(opened.detail) : null

  return (
    <article className="flex min-h-0 w-full flex-1 flex-col" aria-label="记录详情">
      <div className="flex shrink-0 items-center justify-between gap-3 border-b border-border px-3 py-2 md:px-6">
        <button type="button" className="inline-flex items-center gap-1 text-xs text-muted-foreground transition-colors hover:text-foreground" onClick={onBack}>
          <ChevronLeft size={14} strokeWidth={1.5} />
          返回列表
        </button>
        <div className="flex items-center gap-1.5">
          {editing ? (
            <>
              <button type="button" className="inline-flex h-7 items-center rounded-md px-2 text-xs text-muted-foreground hover:bg-muted hover:text-foreground" onClick={() => setEditing(false)}>
                取消
              </button>
              <button
                type="button"
                disabled={revise.isPending}
                className="inline-flex h-7 items-center rounded-md bg-foreground px-2.5 text-xs font-normal text-background transition-opacity hover:opacity-90 disabled:opacity-40"
                onClick={() => revise.mutate()}
              >
                {revise.isPending ? '正在保存…' : '保存'}
              </button>
            </>
          ) : (
            <button type="button" className="inline-flex h-7 items-center gap-1 rounded-md border border-border-accent px-2.5 text-xs font-normal text-foreground transition-colors hover:bg-muted" onClick={beginEdit}>
              <Pencil size={12} strokeWidth={1.5} />
              编辑
            </button>
          )}
          <button type="button" className="inline-flex h-7 items-center gap-1 rounded-md border border-border-accent px-2.5 text-xs font-normal text-foreground transition-colors hover:bg-muted" onClick={onCreate}>
            <Plus size={12} strokeWidth={1.5} />
            记下一条
          </button>
          <button type="button" aria-label="复制链接" className="inline-flex size-7 items-center justify-center rounded-md border border-border-accent text-muted-foreground transition-colors hover:bg-muted hover:text-foreground" onClick={() => void copyLink()}>
            <Link2 size={13} strokeWidth={1.5} />
          </button>
        </div>
      </div>
      {loading && <p className="px-3 py-6 text-sm text-muted-foreground md:px-6">正在读取…</p>}
      {!opened && error && (
        <p className="px-3 py-6 text-sm text-destructive md:px-6" role="alert">
          {error}
        </p>
      )}
      {opened && (
        <div className="grid min-h-0 flex-1 items-stretch md:grid-cols-[minmax(0,1fr)_18rem]">
          <div className="min-h-0 min-w-0 overflow-y-auto px-3 py-4 pb-[calc(env(safe-area-inset-bottom)+5rem)] md:px-6 md:pb-6">
          <div className="w-full">
          <header>
            <div className="flex flex-wrap items-center gap-2">
              <StatusBadge status={opened.status} />
              <KindChip kind={editing ? draft.kind : opened.kind} />
              <span className="text-xs tabular-nums text-muted-foreground">#{opened.id}</span>
            </div>
            {editing ? (
              <input
                aria-label="标题"
                value={draft.title}
                maxLength={120}
                onChange={(event) => setDraft((current) => ({ ...current, title: event.target.value }))}
                className="mt-2.5 h-10 w-full rounded-lg border border-border bg-card px-3 text-base outline-none focus:border-border-accent"
              />
            ) : (
              <h1 className="mt-2.5 text-lg font-medium tracking-tight text-balance text-foreground">{opened.title}</h1>
            )}
            <p className="mt-1.5 text-xs text-muted-foreground">
              <span className="text-foreground">{sourceLabel(opened.source)}</span>
              {when(opened.createdAt) ? ` 于 ${when(opened.createdAt)} 记下` : ' 记下'}
              {(editing ? draft.project : opened.project) ? ` · ${projectName(editing ? draft.project : opened.project)}` : ' · 未绑定项目'}
              {(editing ? draft.handler : opened.handler) ? ` · ${sourceLabel(editing ? draft.handler : opened.handler)} 在处理` : ' · 还没有人接手'}
            </p>
          </header>
          {notice && <p className="mt-3 text-xs text-status-online">{notice}</p>}
          {(actionError || error) && (
            <p className="mt-3 text-xs text-destructive" role="alert">
              {actionError || error}
            </p>
          )}
            <div aria-label="活动" className="mt-5 min-w-0 space-y-3">
              <article className="rounded-lg border border-border bg-card">
                <header className="flex items-center gap-2 border-b border-border px-3 py-2 text-xs">
                  <Person name={opened.source} seed={opened.source} />
                  <span className="text-muted-foreground">记下</span>
                  <time className="ms-auto text-[11px] tabular-nums text-muted-foreground" dateTime={opened.createdAt}>
                    {when(opened.createdAt)}
                  </time>
                </header>
                <div className="px-3.5 py-3 text-sm leading-6">
                  {editing ? (
                    <RichText
                      label="说明"
                      value={draft.detail}
                      onChange={(detail) => setDraft((current) => ({ ...current, detail }))}
                    />
                  ) : looksRich(opened.detail) ? (
                    <RichBody value={opened.detail} />
                  ) : blocks ? (
                    <dl className="space-y-3">
                      {blocks.map((block) => (
                        <div key={`${block.label}:${block.text.slice(0, 24)}`}>
                          {block.label && <dt className="text-xs font-medium text-muted-foreground">{block.label}</dt>}
                          <dd className="whitespace-pre-wrap">{block.text}</dd>
                        </div>
                      ))}
                    </dl>
                  ) : opened.detail.trim() ? (
                    <p className="whitespace-pre-wrap">{opened.detail}</p>
                  ) : (
                    <p className="text-muted-foreground">没有补充说明。</p>
                  )}
                </div>
              </article>
              {events === null && <p className="text-sm text-muted-foreground">正在读取活动…</p>}
              {later.map((event) =>
                event.note && event.verb !== 'revised' ? (
                  <article key={event.id} className="rounded-lg border border-border bg-card">
                    <header className="flex items-center gap-2 border-b border-border px-3 py-2 text-xs">
                      <Person name={event.actor} seed={event.actor} />
                      <span className="min-w-0 truncate text-muted-foreground">{eventLine(event)}</span>
                      <time className="ms-auto shrink-0 text-[11px] tabular-nums text-muted-foreground" dateTime={event.createdAt}>
                        {when(event.createdAt)}
                      </time>
                    </header>
                    <div className="whitespace-pre-wrap px-3.5 py-3 text-sm leading-6">{event.note}</div>
                  </article>
                ) : (
                  <div key={event.id} className="flex items-center gap-2 px-1 text-xs text-muted-foreground">
                    <StatusMark status={event.toStatus || opened.status} />
                    <span className="min-w-0 truncate">{eventLine(event)}</span>
                    <time className="ms-auto shrink-0 text-[11px] tabular-nums" dateTime={event.createdAt}>
                      {when(event.createdAt)}
                    </time>
                  </div>
                ),
              )}
              {events !== null && opened.note && !noteInThread && (
                <article className="rounded-lg border border-border bg-card">
                  <header className="flex items-center gap-2 border-b border-border px-3 py-2 text-xs">
                    <Person name={opened.handler || opened.source} seed={opened.handler || opened.source} />
                    <span className="text-muted-foreground">写下备注</span>
                  </header>
                  <div className="whitespace-pre-wrap px-3.5 py-3 text-sm leading-6">{opened.note}</div>
                </article>
              )}
            </div>
          </div>
          </div>
            <aside className="min-h-0 space-y-4 overflow-y-auto border-t border-border p-4 text-sm md:border-s md:border-t-0" aria-label="这条记录">
              <Field title="处理人">
                {editing ? (
                  <input
                    aria-label="处理人"
                    value={draft.handler}
                    maxLength={80}
                    placeholder="可空"
                    onChange={(event) => setDraft((current) => ({ ...current, handler: event.target.value }))}
                    className="h-9 w-full rounded-lg border border-border bg-background px-2 text-sm outline-none"
                  />
                ) : opened.handler ? (
                  <Person name={opened.handler} seed={opened.handler} />
                ) : (
                  '还没有人接手'
                )}
              </Field>
              <Field title="种类">
                {editing ? (
                  <select
                    aria-label="种类"
                    value={draft.kind}
                    onChange={(event) => setDraft((current) => ({ ...current, kind: event.target.value }))}
                    className="h-9 w-full rounded-lg border border-border bg-background px-2 text-sm"
                  >
                    <option value="requirement">需求</option>
                    <option value="problem">问题</option>
                    <option value="optimization">优化</option>
                  </select>
                ) : (
                  <KindChip kind={opened.kind} />
                )}
              </Field>
              <Field title="项目">
                {editing ? (
                  <>
                    <input
                      aria-label="项目"
                      value={draft.project}
                      maxLength={200}
                      placeholder="projects/名称，可空"
                      list="issue-edit-projects"
                      onChange={(event) => setDraft((current) => ({ ...current, project: event.target.value }))}
                      className="h-9 w-full rounded-lg border border-border bg-background px-2 text-sm outline-none"
                    />
                    <datalist id="issue-edit-projects">
                      {projects.map((item) => (
                        <option key={item} value={item} />
                      ))}
                    </datalist>
                  </>
                ) : opened.project ? (
                  projectName(opened.project)
                ) : (
                  '未绑定'
                )}
              </Field>
              <Field title="来源">
                <Person name={opened.source} seed={opened.source} />
                {opened.windowId && <p className="mt-1 truncate text-xs text-muted-foreground">{opened.windowId}</p>}
              </Field>
              <Field title="关联">
                {opened.duplicateOf ? (
                  <button type="button" className="text-link hover:underline" onClick={() => onOpen(opened.duplicateOf ?? 0)}>
                    与 #{opened.duplicateOf} 重复
                  </button>
                ) : null}
                {opened.blockedBy ? (
                  <button type="button" className="block text-link hover:underline" onClick={() => onOpen(opened.blockedBy ?? 0)}>
                    被 #{opened.blockedBy} 挡住
                  </button>
                ) : null}
                {!opened.duplicateOf && !opened.blockedBy && <p className="text-muted-foreground">还没有关联</p>}
                <div className="mt-2 space-y-2">
                  <input
                    aria-label="另一条编号"
                    inputMode="numeric"
                    value={relatedText}
                    placeholder="另一条编号"
                    onChange={(event) => setRelatedText(event.target.value)}
                    className="h-8 w-full rounded-lg border border-border bg-background px-2 text-sm outline-none"
                  />
                  <div className="flex flex-wrap gap-1.5">
                    <button type="button" disabled={relate.isPending} className="h-7 rounded-md border border-border-accent px-2 text-xs font-normal text-foreground hover:bg-muted disabled:opacity-40" onClick={() => relate.mutate('duplicate')}>
                      标成重复
                    </button>
                    <button type="button" disabled={relate.isPending} className="h-7 rounded-md border border-border-accent px-2 text-xs font-normal text-foreground hover:bg-muted disabled:opacity-40" onClick={() => relate.mutate('block')}>
                      标成被挡住
                    </button>
                    {opened.blockedBy ? (
                      <button type="button" disabled={relate.isPending} className="h-7 rounded-md border border-border-accent px-2 text-xs font-normal text-foreground hover:bg-muted disabled:opacity-40" onClick={() => relate.mutate('unblock')}>
                        解开挡住
                      </button>
                    ) : null}
                  </div>
                  <p className="text-xs leading-5 text-muted-foreground">标成重复会放下这一条。处理中和收口仍由智能中枢改。</p>
                </div>
              </Field>
            </aside>
        </div>
      )}
    </article>
  )
}

function Field({ title, children }: { title: string; children: ReactNode }) {
  return (
    <section>
      <h2 className="mb-1 text-xs text-muted-foreground">{title}</h2>
      <div>{children}</div>
    </section>
  )
}
