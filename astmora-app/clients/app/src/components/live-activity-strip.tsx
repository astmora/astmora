import { ChevronDown, ChevronUp, ExternalLink, Square } from 'lucide-react'
import { useEffect, useState } from 'react'

import { PixelWaveLoader, ShimmerText } from '@/components/ui/ai-primitives'
import { formatCompactSessionLabel } from '@/lib/chat-chrome'

export type BackgroundActivityItem = {
  key: string
  agentId: string
  agentLabel?: string
  windowId: string
  title: string
  action: string
  round: number
  startedAt: number
}

const TOOL_LABELS: Record<string, string> = {
  web_search: '正在联网搜索',
  web_fetch: '正在读取网页',
  phone: '正在操作手机',
  knowledge_search: '正在检索资料库',
  knowledge_read: '正在读取资料库',
  knowledge_upsert: '正在更新记忆档案',
  schedule: '正在设置定时提醒',
  shell: '正在运行脚本命令',
  bash: '正在运行终端命令',
  apply_patch: '正在应用代码补丁',
  glob: '正在匹配文件路径',
  grep: '正在检索文件内容',
  read: '正在读取文件',
  read_file: '正在读取文件',
  write: '正在写入文件',
  write_file: '正在写入文件',
  edit: '正在修改文件',
  edit_file: '正在修改文件',
  list: '正在查看目录',
  search: '正在检索代码',
  window_open: '正在派发子任务',
  inbox: '正在同步任务进度',
  reach_user: '正在整理交付消息',
  browser_open: '正在打开浏览器',
  browser_snapshot: '正在读取页面无障碍树',
  browser_screenshot: '正在截取浏览器画面',
  browser_click: '正在点击网页元素',
  browser_fill: '正在填写网页表单',
  browser_type: '正在输入网页文本',
  browser_key: '正在发送网页按键',
  browser_hover: '正在悬停网页元素',
  browser_select: '正在选择下拉选项',
  browser_upload: '正在上传工作区文件',
  browser_scroll: '正在滚动网页',
  browser_wait: '正在等待页面就绪',
  browser_console: '正在检查浏览器控制台',
  browser_network: '正在检查网络请求',
  browser_evaluate: '正在执行页面脚本',
  browser_tabs: '正在管理浏览器标签页',
  browser_navigate: '正在导航浏览历史',
  browser_resize: '正在调整浏览器视口',
  browser_request_human: '正在等待人工接管浏览器',
  pulse_rest: '正在整理巡检状态',
}

export function describeLiveTool(rawName?: string): string {
  if (!rawName) return '后台处理中'
  const cleaned = rawName.replace(/^system_/, '').trim().toLowerCase()
  return TOOL_LABELS[cleaned] ?? `正在执行 ${cleaned}`
}

function formatElapsed(ms: number): string {
  const totalSec = Math.max(0, Math.floor(ms / 1000))
  const m = Math.floor(totalSec / 60)
  const s = totalSec % 60
  return m > 0 ? `${m}m${String(s).padStart(2, '0')}s` : `${s}s`
}

function ActivityActions({
  stopping,
  onInspect,
  onStop,
}: {
  stopping: boolean
  onInspect: () => void
  onStop: () => void
}) {
  return (
    <div className="flex shrink-0 items-center gap-0.5">
      <button
        type="button"
        onClick={onInspect}
        className="inline-flex h-6 items-center gap-1 rounded-md px-1.5 text-[11px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
        title="查看这个后台任务的完整过程"
      >
        <ExternalLink size={11.5} strokeWidth={1.6} />
        <span>查看</span>
      </button>
      <button
        type="button"
        disabled={stopping}
        onClick={onStop}
        className="inline-flex h-6 items-center gap-1 rounded-md px-1.5 text-[11px] text-muted-foreground transition-colors hover:bg-destructive/12 hover:text-destructive disabled:opacity-40"
        title="立即停止这个后台任务"
      >
        <Square size={10} strokeWidth={2} className="fill-current" />
        <span>{stopping ? '停止中' : '停止'}</span>
      </button>
    </div>
  )
}

export function LiveActivityStrip({
  items,
  onInspect,
  onStop,
}: {
  items: BackgroundActivityItem[]
  onInspect: (agentId: string, windowId: string) => void
  onStop: (agentId: string, windowId: string) => Promise<void> | void
}) {
  const [now, setNow] = useState(() => Date.now())
  const [stoppingKey, setStoppingKey] = useState('')
  const [expanded, setExpanded] = useState(false)

  useEffect(() => {
    if (items.length <= 1) {
      setExpanded(false)
    }
  }, [items.length])

  useEffect(() => {
    if (items.length === 0) return
    setNow(Date.now())
    const timer = window.setInterval(() => setNow(Date.now()), 1000)
    return () => window.clearInterval(timer)
  }, [items.length])

  if (items.length === 0) return null

  const triggerStop = async (item: BackgroundActivityItem) => {
    setStoppingKey(item.key)
    try {
      await onStop(item.agentId, item.windowId)
    } finally {
      setStoppingKey((curr) => (curr === item.key ? '' : curr))
    }
  }

  if (items.length === 1) {
    const item = items[0]
    const compact = formatCompactSessionLabel(item.title)
    const elapsed = item.startedAt > 0 ? formatElapsed(now - item.startedAt) : ''
    return (
      <div
        role="status"
        aria-live="polite"
        className="shrink-0 border-b border-border/60 bg-muted/20 px-4 py-1.5"
      >
        <div className="mx-auto flex h-7 w-full max-w-[1440px] min-w-0 flex-nowrap items-center gap-2 text-xs">
          <PixelWaveLoader />
          {item.agentLabel ? (
            <span className="shrink-0 rounded bg-muted px-1.5 py-0.5 text-[10.5px] font-medium text-foreground">
              {item.agentLabel}
            </span>
          ) : null}
          {compact.badge ? (
            <span className="shrink-0 rounded bg-muted px-1.5 py-0.5 font-mono text-[10.5px] font-medium text-foreground">
              {compact.badge}
            </span>
          ) : null}
          <span className="min-w-0 flex-1 truncate font-medium text-foreground" title={compact.full}>
            {compact.text}
          </span>
          <span className="max-w-52 shrink-0 truncate text-muted-foreground">
            {item.round > 0 ? `第${item.round}轮 · ` : ''}
            <ShimmerText>{item.action || '后台执行中'}</ShimmerText>
          </span>
          {elapsed ? (
            <span className="shrink-0 font-mono text-[11px] text-muted-foreground/85 tabular-nums">
              {elapsed}
            </span>
          ) : null}
          <ActivityActions
            stopping={stoppingKey === item.key}
            onInspect={() => onInspect(item.agentId, item.windowId)}
            onStop={() => void triggerStop(item)}
          />
        </div>
      </div>
    )
  }

  return (
    <div
      role="status"
      aria-live="polite"
      className="shrink-0 border-b border-border/60 bg-muted/20 px-4 py-1.5"
    >
      <div className="mx-auto w-full max-w-[1440px]">
        <div className="flex h-7 min-w-0 flex-nowrap items-center gap-2 text-xs">
          <div className="flex shrink-0 items-center gap-2">
            <PixelWaveLoader />
            <span className="font-medium text-foreground">后台运行</span>
            <span className="inline-flex h-4.5 min-w-4.5 items-center justify-center rounded-full bg-muted px-1.5 font-mono text-[10.5px] font-medium text-foreground tabular-nums">
              {items.length}
            </span>
          </div>
          <div className="flex min-w-0 flex-1 items-center gap-1.5 overflow-hidden">
            {!expanded ? (
              items.map((item) => {
                const compact = formatCompactSessionLabel(item.title)
                const elapsed = item.startedAt > 0 ? formatElapsed(now - item.startedAt) : ''
                return (
                  <button
                    key={item.key}
                    type="button"
                    onClick={() => onInspect(item.agentId, item.windowId)}
                    title={`${compact.full}${item.round > 0 ? ` · 第 ${item.round} 轮` : ''} · ${item.action || '后台执行中'}`}
                    className="inline-flex h-6 max-w-[220px] shrink-0 items-center gap-1.5 rounded-md border border-border/60 bg-background/75 px-2 text-[11.5px] transition-colors hover:border-border-accent hover:bg-background"
                  >
                    <span className="shrink-0 font-mono font-medium text-foreground">
                      {compact.badge || compact.text}
                    </span>
                    <span className="min-w-0 truncate text-muted-foreground">
                      {item.action || '后台执行中'}
                    </span>
                    {elapsed ? (
                      <span className="shrink-0 font-mono text-[10.5px] text-muted-foreground/80 tabular-nums">
                        {elapsed}
                      </span>
                    ) : null}
                  </button>
                )
              })
            ) : (
              <span className="truncate text-[11.5px] text-muted-foreground">
                点击任务查看过程，或直接停止
              </span>
            )}
          </div>
          <button
            type="button"
            aria-expanded={expanded}
            onClick={() => setExpanded((v) => !v)}
            className="inline-flex h-6 shrink-0 items-center gap-1 rounded-md px-2 text-[11.5px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
          >
            <span>{expanded ? '收起' : '展开'}</span>
            {expanded ? <ChevronUp size={12} /> : <ChevronDown size={12} />}
          </button>
        </div>

        {expanded && (
          <div className="mt-1.5 max-h-44 divide-y divide-border/50 overflow-y-auto rounded-lg border border-border/60 bg-background/80">
            {items.map((item) => {
              const compact = formatCompactSessionLabel(item.title)
              const elapsed = item.startedAt > 0 ? formatElapsed(now - item.startedAt) : ''
              return (
                <div
                  key={item.key}
                  className="flex h-8.5 min-w-0 flex-nowrap items-center gap-2 px-2.5 text-xs hover:bg-muted/40"
                >
                  <span className="size-1.5 shrink-0 animate-pulse rounded-full bg-status-running" aria-hidden />
                  {item.agentLabel ? (
                    <span className="shrink-0 rounded bg-muted px-1.5 py-0.5 text-[10.5px] font-medium text-foreground">
                      {item.agentLabel}
                    </span>
                  ) : null}
                  {compact.badge ? (
                    <span className="shrink-0 rounded bg-muted px-1.5 py-0.5 font-mono text-[10.5px] font-medium text-foreground">
                      {compact.badge}
                    </span>
                  ) : null}
                  <span className="min-w-0 flex-1 truncate font-medium text-foreground" title={compact.full}>
                    {compact.text}
                  </span>
                  <span className="max-w-44 shrink-0 truncate text-[11.5px] text-muted-foreground">
                    {item.round > 0 ? `第${item.round}轮 · ` : ''}
                    <ShimmerText>{item.action || '后台执行中'}</ShimmerText>
                  </span>
                  {elapsed ? (
                    <span className="shrink-0 font-mono text-[11px] text-muted-foreground/80 tabular-nums">
                      {elapsed}
                    </span>
                  ) : null}
                  <ActivityActions
                    stopping={stoppingKey === item.key}
                    onInspect={() => onInspect(item.agentId, item.windowId)}
                    onStop={() => void triggerStop(item)}
                  />
                </div>
              )
            })}
          </div>
        )}
      </div>
    </div>
  )
}
