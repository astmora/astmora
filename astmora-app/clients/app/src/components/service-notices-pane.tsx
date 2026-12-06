import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import {
  AlertCircle,
  AlertTriangle,
  ArrowLeft,
  ArrowUpRight,
  Bell,
  Check,
  CheckCheck,
  Copy,
  Info,
  PanelLeft,
  Trash2,
} from 'lucide-react'
import { useMemo, useState } from 'react'

import {
  clearServiceNotices,
  deleteServiceNotice,
  listServiceNotices,
  markServiceNoticesRead,
  type ServiceNotice,
  type ServiceNoticeLevel,
} from '@/api'
import { copyTextToClipboard } from '@/components/markdown-code'
import { PhoneBar } from '@/components/phone-bar'
import { Separator } from '@/components/ui/separator'

type NoticeFilter = 'all' | 'unread' | 'error'

const CATEGORY_LABELS: Record<string, string> = {
  llm: '模型调用',
  agent: '对话执行',
  tool: '工具熔断',
  phone: '手机操作',
  pulse: '后台脉搏',
  wechat: '微信通道',
  schedule: '定时任务',
  notification: '外推通知',
  channel_hub: '通道服务',
  system: '系统',
}

function categoryLabel(category: string): string {
  return CATEGORY_LABELS[category] || category || '系统'
}

function levelMeta(level: ServiceNoticeLevel) {
  if (level === 'error') {
    return {
      label: '错误',
      icon: AlertCircle,
      badgeClass: 'bg-destructive/12 text-destructive border-destructive/25',
      barClass: 'bg-destructive',
    }
  }
  if (level === 'warning') {
    return {
      label: '警告',
      icon: AlertTriangle,
      badgeClass:
        'bg-amber-500/12 text-amber-700 border-amber-500/30 dark:text-amber-400 dark:border-amber-400/25',
      barClass: 'bg-amber-500',
    }
  }
  return {
    label: '通知',
    icon: Info,
    badgeClass: 'bg-muted text-muted-foreground border-border',
    barClass: 'bg-muted-foreground/50',
  }
}

function formatNoticeTime(iso: string): string {
  const date = new Date(iso)
  if (Number.isNaN(date.getTime())) return ''
  const now = new Date()
  const sameDay =
    date.getFullYear() === now.getFullYear() &&
    date.getMonth() === now.getMonth() &&
    date.getDate() === now.getDate()
  const hh = String(date.getHours()).padStart(2, '0')
  const mm = String(date.getMinutes()).padStart(2, '0')
  const ss = String(date.getSeconds()).padStart(2, '0')
  if (sameDay) return `${hh}:${mm}:${ss}`
  const month = String(date.getMonth() + 1).padStart(2, '0')
  const day = String(date.getDate()).padStart(2, '0')
  return `${month}-${day} ${hh}:${mm}`
}

export function ServiceNoticesPane({
  rosterOpen,
  onOpenRoster,
  onBackMobile,
  onJumpToAgent,
}: {
  rosterOpen: boolean
  onOpenRoster: () => void
  onBackMobile: () => void
  onJumpToAgent: (agentId: string, sessionId?: string) => void
}) {
  const queryClient = useQueryClient()
  const [filter, setFilter] = useState<NoticeFilter>('all')
  const [copiedId, setCopiedId] = useState('')

  const notices = useQuery({
    queryKey: ['service-notices'],
    queryFn: () => listServiceNotices(150),
    staleTime: 10_000,
  })

  const invalidate = () => {
    void queryClient.invalidateQueries({ queryKey: ['service-notices'] })
  }

  const markReadMutation = useMutation({
    mutationFn: (opts: { ids?: string[]; all?: boolean }) => markServiceNoticesRead(opts),
    onSuccess: invalidate,
  })

  const deleteMutation = useMutation({
    mutationFn: (id: string) => deleteServiceNotice(id),
    onSuccess: invalidate,
  })

  const clearMutation = useMutation({
    mutationFn: (onlyRead: boolean) => clearServiceNotices(onlyRead),
    onSuccess: invalidate,
  })

  const items = notices.data?.items ?? []
  const unreadCount = notices.data?.unreadCount ?? 0
  const readCount = Math.max(0, items.length - unreadCount)
  const errorCount = useMemo(
    () => items.filter((item) => item.level === 'error').length,
    [items],
  )

  const filtered = useMemo(() => {
    if (filter === 'unread') return items.filter((item) => !item.read)
    if (filter === 'error') return items.filter((item) => item.level === 'error')
    return items
  }, [filter, items])

  function handleCopy(notice: ServiceNotice) {
    const lines = [
      `[${levelMeta(notice.level).label}] ${notice.title}`,
      notice.agentId
        ? `来源：${notice.agentName || notice.agentId}${notice.sessionId ? ` / ${notice.sessionId}` : ''}`
        : '',
      `时间：${notice.updatedAt}`,
      notice.count > 1 ? `次数：重复 ${notice.count} 次` : '',
      notice.detail ? `\n${notice.detail}` : '',
    ].filter(Boolean)
    void copyTextToClipboard(lines.join('\n')).then(() => {
      setCopiedId(notice.id)
      window.setTimeout(() => {
        setCopiedId((current) => (current === notice.id ? '' : current))
      }, 1500)
    })
  }

  const actionButtons = (
    <div className="flex items-center gap-1">
      {unreadCount > 0 && (
        <button
          type="button"
          disabled={markReadMutation.isPending}
          onClick={() => markReadMutation.mutate({ all: true })}
          className="inline-flex h-7 items-center gap-1 rounded-md px-2 text-xs text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-50"
          title="全部标为已读"
        >
          <CheckCheck size={14} strokeWidth={1.6} />
          <span className="hidden sm:inline">全部已读</span>
        </button>
      )}
      {readCount > 0 && (
        <button
          type="button"
          disabled={clearMutation.isPending}
          onClick={() => clearMutation.mutate(true)}
          className="inline-flex h-7 items-center gap-1 rounded-md px-2 text-xs text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-50"
          title="清空已读通知"
        >
          <Trash2 size={13.5} strokeWidth={1.6} />
          <span className="hidden sm:inline">清已读</span>
        </button>
      )}
      {items.length > 0 && readCount === 0 && (
        <button
          type="button"
          disabled={clearMutation.isPending}
          onClick={() => clearMutation.mutate(false)}
          className="inline-flex h-7 items-center gap-1 rounded-md px-2 text-xs text-muted-foreground transition-colors hover:bg-muted hover:text-destructive disabled:opacity-50"
          title="清空全部通知"
        >
          <Trash2 size={13.5} strokeWidth={1.6} />
          <span className="hidden sm:inline">清空</span>
        </button>
      )}
    </div>
  )

  return (
    <section className="flex min-h-0 min-w-0 flex-1 flex-col bg-background">
      <PhoneBar
        navigation={
          <button
            type="button"
            className="inline-flex size-8 items-center justify-center rounded-md hover:bg-accent"
            aria-label="返回消息列表"
            onClick={onBackMobile}
          >
            <ArrowLeft size={18} strokeWidth={1.5} />
          </button>
        }
        title="服务通知"
        subtitle={unreadCount > 0 ? `${unreadCount} 条未读` : '系统报错与运行告警'}
        actions={actionButtons}
      />

      <header className="hidden h-11 shrink-0 items-center gap-2 border-b border-border bg-background px-3 md:flex">
        {!rosterOpen && (
          <>
            <button
              type="button"
              aria-label="展开消息列表"
              title="展开消息列表"
              className="inline-flex size-7 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
              onClick={onOpenRoster}
            >
              <PanelLeft size={15} strokeWidth={1.5} />
            </button>
            <Separator orientation="vertical" className="h-4" />
          </>
        )}
        <div className="flex min-w-0 flex-1 items-center gap-2">
          <Bell size={15} strokeWidth={1.7} className="shrink-0 text-muted-foreground" />
          <span className="truncate text-[14px] font-medium text-foreground">服务通知</span>
          {unreadCount > 0 && (
            <span className="inline-flex h-5 min-w-5 items-center justify-center rounded-full bg-destructive px-1.5 text-[11px] font-medium text-white tabular-nums">
              {unreadCount > 99 ? '99+' : unreadCount}
            </span>
          )}
        </div>
        {actionButtons}
      </header>

      <div className="flex shrink-0 items-center justify-between gap-2 border-b border-border/60 px-3 py-2 md:px-5">
        <div className="flex items-center gap-1.5">
          {(
            [
              { id: 'all', label: `全部${items.length > 0 ? ` ${items.length}` : ''}` },
              { id: 'unread', label: `未读${unreadCount > 0 ? ` ${unreadCount}` : ''}` },
              { id: 'error', label: `仅错误${errorCount > 0 ? ` ${errorCount}` : ''}` },
            ] as const
          ).map((tab) => (
            <button
              key={tab.id}
              type="button"
              onClick={() => setFilter(tab.id)}
              className={`h-7 rounded-md px-2.5 text-xs transition-colors tabular-nums ${
                filter === tab.id
                  ? 'bg-foreground text-background font-medium'
                  : 'text-muted-foreground hover:bg-muted hover:text-foreground'
              }`}
            >
              {tab.label}
            </button>
          ))}
        </div>
        {items.length > 0 && readCount > 0 && (
          <button
            type="button"
            disabled={clearMutation.isPending}
            onClick={() => clearMutation.mutate(false)}
            className="text-xs text-muted-foreground transition-colors hover:text-destructive disabled:opacity-50"
          >
            清空全部
          </button>
        )}
      </div>

      <div className="min-h-0 flex-1 overflow-y-auto px-3 py-3 pb-[calc(env(safe-area-inset-bottom)+1.5rem)] md:px-5 md:py-4">
        {notices.isLoading && (
          <p className="py-10 text-center text-sm text-muted-foreground">正在读取服务通知…</p>
        )}
        {notices.isError && (
          <p className="py-10 text-center text-sm text-destructive">服务通知没有读到</p>
        )}
        {!notices.isLoading && !notices.isError && filtered.length === 0 && (
          <div className="mx-auto flex max-w-md flex-col items-center justify-center py-16 text-center">
            <div className="mb-3 inline-flex size-11 items-center justify-center rounded-xl bg-muted text-muted-foreground">
              <Bell size={20} strokeWidth={1.5} />
            </div>
            <p className="text-sm font-medium text-foreground">
              {filter === 'all'
                ? '运行正常，暂无服务通知'
                : filter === 'unread'
                  ? '没有未读通知'
                  : '没有错误级别的通知'}
            </p>
            <p className="mt-1.5 text-xs leading-relaxed text-muted-foreground">
              当模型调用失败、工具连续失败熔断、手机操作止损、后台脉搏配额耗尽、微信推送或定时任务出错时，系统会自动在这里发消息提醒你。
            </p>
          </div>
        )}

        <div className="w-full space-y-2.5">
          {filtered.map((notice) => {
            const meta = levelMeta(notice.level)
            const LevelIcon = meta.icon
            const targetLabel = notice.agentName || notice.agentId
            return (
              <article
                key={notice.id}
                className={`relative overflow-hidden rounded-xl border transition-colors ${
                  notice.read
                    ? 'border-border/70 bg-card/50'
                    : 'border-border bg-card shadow-xs'
                }`}
              >
                <span
                  className={`absolute inset-y-0 start-0 w-1 ${
                    notice.read ? 'bg-border' : meta.barClass
                  }`}
                />
                <div className="py-3 ps-4 pe-3.5">
                  <div className="flex flex-wrap items-center gap-1.5">
                    {!notice.read && (
                      <span
                        className="size-2 shrink-0 rounded-full bg-destructive"
                        aria-label="未读"
                      />
                    )}
                    <span
                      className={`inline-flex items-center gap-1 rounded-md border px-1.5 py-0.5 text-[11px] font-medium ${meta.badgeClass}`}
                    >
                      <LevelIcon size={12} strokeWidth={1.8} />
                      {meta.label}
                    </span>
                    <span className="rounded-md bg-muted px-1.5 py-0.5 text-[11px] text-muted-foreground">
                      {categoryLabel(notice.category)}
                    </span>
                    {targetLabel && (
                      <span className="rounded-md bg-muted/70 px-1.5 py-0.5 text-[11px] text-foreground/85">
                        {targetLabel}
                      </span>
                    )}
                    {notice.count > 1 && (
                      <span className="rounded-md bg-muted px-1.5 py-0.5 text-[11px] font-medium text-foreground/80 tabular-nums">
                        重复 {notice.count} 次
                      </span>
                    )}
                    <span
                      className="ms-auto text-[11px] text-muted-foreground tabular-nums"
                      title={notice.updatedAt}
                    >
                      {formatNoticeTime(notice.updatedAt)}
                    </span>
                  </div>

                  <h2
                    className={`mt-2 text-[14px] leading-snug ${
                      notice.read ? 'font-normal text-foreground/85' : 'font-medium text-foreground'
                    }`}
                  >
                    {notice.title}
                  </h2>

                  {notice.detail && (
                    <p className="mt-1.5 rounded-lg bg-muted/60 px-2.5 py-2 text-[12.5px] leading-relaxed whitespace-pre-wrap break-words text-foreground/85">
                      {notice.detail}
                    </p>
                  )}

                  <div className="mt-2.5 flex flex-wrap items-center gap-2">
                    {notice.agentId && (
                      <button
                        type="button"
                        onClick={() => {
                          if (!notice.read) {
                            markReadMutation.mutate({ ids: [notice.id] })
                          }
                          onJumpToAgent(notice.agentId, notice.sessionId)
                        }}
                        className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-background px-2.5 text-xs text-foreground transition-colors hover:bg-muted"
                      >
                        <span>
                          前往 {targetLabel}
                          {notice.sessionId &&
                          notice.sessionId !== 'main' &&
                          notice.sessionId !== `user:${notice.agentId}`
                            ? `（${notice.sessionId}）`
                            : ''}
                        </span>
                        <ArrowUpRight size={13} strokeWidth={1.6} />
                      </button>
                    )}

                    <div className="ms-auto flex items-center gap-1">
                      <button
                        type="button"
                        onClick={() => handleCopy(notice)}
                        className="inline-flex h-7 items-center gap-1 rounded-md px-2 text-xs text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                        title="复制报错详情"
                      >
                        {copiedId === notice.id ? (
                          <>
                            <Check size={13} strokeWidth={1.7} />
                            <span>已复制</span>
                          </>
                        ) : (
                          <>
                            <Copy size={13} strokeWidth={1.6} />
                            <span>复制</span>
                          </>
                        )}
                      </button>
                      {!notice.read && (
                        <button
                          type="button"
                          disabled={markReadMutation.isPending}
                          onClick={() => markReadMutation.mutate({ ids: [notice.id] })}
                          className="inline-flex h-7 items-center gap-1 rounded-md px-2 text-xs text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-50"
                        >
                          <Check size={13} strokeWidth={1.7} />
                          <span>已读</span>
                        </button>
                      )}
                      <button
                        type="button"
                        disabled={deleteMutation.isPending}
                        onClick={() => deleteMutation.mutate(notice.id)}
                        className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-muted hover:text-destructive disabled:opacity-50"
                        aria-label="删除这条通知"
                        title="删除"
                      >
                        <Trash2 size={13.5} strokeWidth={1.6} />
                      </button>
                    </div>
                  </div>
                </div>
              </article>
            )
          })}
        </div>
      </div>
    </section>
  )
}
