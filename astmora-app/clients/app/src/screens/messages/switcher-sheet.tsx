import { useEffect, useRef, useState, type ReactNode } from 'react'
import { createPortal } from 'react-dom'
import {
  Brain,
  Check,
  ChevronDown,
  ChevronRight,
  GitBranch,
  Laptop,
  Loader2,
  Plus,
  Users,
  X,
} from 'lucide-react'
import {
  Sheet,
  SheetContent,
  SheetDescription,
  SheetHeader,
  SheetTitle,
} from '@/components/ui/sheet'
import {
  buildFlatWindowTabs,
  formatCompactSessionLabel,
  isGroupChatWindow,
  isHubMindWindow,
} from '@/lib/chat-chrome'
import type { Agent } from '../../api'
import { Face } from '../../face'
import { cleanAgentName, resolvedDeviceName, subtitle } from '../../people'
import { isLegacyTriadSessionId, windowLabel } from './turn-utils'

export function SwitcherSheet({
  open,
  agentId,
  sessionId,
  windows,
  archivedWindows = [],
  people,
  closing,
  creatingDisabled,
  onOpenChange,
  onOpenSession,
  onOpenAgent,
  onCreate,
  onAskClose,
  onConfirmClose,
}: {
  open: boolean
  agentId: string
  sessionId: string
  windows: Array<{
    id: string
    title: string
    status?: string
    windowType?: string
    parentSessionId?: string
    sessionKind?: string
    taskRef?: { ownerAgentId: string; taskId: string }
  }>
  archivedWindows?: Array<{ id: string; title: string; status?: string; closedAt?: string; windowType?: string }>
  people: Agent[]
  closing: string
  creatingDisabled: boolean
  onOpenChange: (open: boolean) => void
  onOpenSession: (id: string) => void
  onOpenAgent: (id: string) => void
  onCreate: () => void
  onAskClose: (id: string) => void
  onConfirmClose: (id: string) => void
}) {
  const [expandedParents, setExpandedParents] = useState<Record<string, boolean>>({})
  const [archivedExpanded, setArchivedExpanded] = useState(false)
  const baseSessions: typeof windows =
    windows.length > 0
      ? windows.filter((w) => !isLegacyTriadSessionId(w.id))
      : sessionId && !isLegacyTriadSessionId(sessionId)
        ? [{ id: sessionId, title: '', status: '' }]
        : []
  const { tabs, archivedList } = buildFlatWindowTabs(
    baseSessions,
    archivedWindows,
    sessionId,
    agentId,
  )
  const currentPerson = people.find((item) => item.id === agentId)
  const mainFallbackLabel = currentPerson ? cleanAgentName(currentPerson) : '主会话'
  const activeParentIds = tabs.filter((tab) => tab.activeChild !== null).map((tab) => tab.window.id).join(',')
  const inArchived = archivedList.some((w) => w.id === sessionId)
  useEffect(() => {
    if (!open) return
    if (activeParentIds) {
      setExpandedParents((prev) => {
        const next = { ...prev }
        for (const pid of activeParentIds.split(',')) {
          if (pid) next[pid] = true
        }
        return next
      })
    }
    setArchivedExpanded(inArchived)
  }, [open, sessionId, activeParentIds, inArchived])
  return (
    <Sheet open={open} onOpenChange={onOpenChange}>
      <SheetContent
        side="bottom"
        className="gap-0 rounded-t-3xl bg-background p-0 pb-[env(safe-area-inset-bottom)] [&>button]:hidden"
      >
        <SheetHeader className="gap-0 px-6 pt-3 pb-2 text-left">
          <div className="flex items-center justify-between gap-2">
            <SheetTitle className="text-base font-medium">会话列表</SheetTitle>
            <button
              type="button"
              disabled={creatingDisabled}
              onClick={onCreate}
              className="inline-flex h-7 items-center gap-1 rounded-full bg-brand/14 px-2.5 text-xs font-medium text-brand-bright transition-colors hover:bg-brand/20 disabled:opacity-40"
            >
              <Plus size={13} strokeWidth={1.75} />
              <span>新建</span>
            </button>
          </div>
          <SheetDescription className="sr-only">选择会话，或换一个人。</SheetDescription>
        </SheetHeader>
        <div className="max-h-[60vh] overflow-y-auto px-2 pb-2">
          <p className="px-3 pt-1 pb-1 text-xs text-muted-foreground">会话</p>
          {tabs.map((tab) => {
            const item = tab.window
            const title = windowLabel(agentId, item, mainFallbackLabel)
            const active =
              item.id === sessionId ||
              (tab.isMain && (sessionId === 'main' || sessionId === `user:${agentId}`))
            const closable =
              !tab.isMain &&
              !isHubMindWindow(item) &&
              !isLegacyTriadSessionId(item.id) &&
              item.id !== `user:${agentId}`
            const childrenExpanded = expandedParents[item.id] ?? tab.activeChild !== null
            const isGroup = !tab.isMain && !tab.isBackBrain && isGroupChatWindow(item, agentId)
            return (
              <div key={item.id}>
                <div className="flex items-center gap-1">
                  <button
                    type="button"
                    className={`flex min-h-11 min-w-0 flex-1 items-center gap-2 rounded-lg px-3 py-1.5 text-left text-sm ${active ? 'bg-accent font-medium' : 'hover:bg-accent'}`}
                    onClick={() => onOpenSession(item.id)}
                  >
                    {item.status === 'running' ? (
                      <Loader2 size={14} strokeWidth={1.5} className="size-3.5 shrink-0 animate-spin" aria-label="运行中" />
                    ) : tab.isBackBrain ? (
                      <Brain size={14} strokeWidth={1.6} className="size-3.5 shrink-0 opacity-80" />
                    ) : isGroup ? (
                      <Users size={14} strokeWidth={1.5} className="size-3.5 shrink-0 text-emerald-600/80 dark:text-emerald-400/80" />
                    ) : null}
                    <span className="min-w-0 flex-1">
                      <span className="block line-clamp-2 break-words leading-snug">{title}</span>
                      {(item.windowType || item.taskRef) && (
                        <span className="block truncate text-xs text-muted-foreground">
                          {[item.windowType, item.taskRef && `${item.taskRef.ownerAgentId} / ${item.taskRef.taskId}`].filter(Boolean).join(' · ')}
                        </span>
                      )}
                    </span>
                    {active && <Check size={16} strokeWidth={1.5} className="shrink-0 text-muted-foreground" />}
                  </button>
                  {closable && closing !== item.id && (
                    <button
                      type="button"
                      aria-label={`关闭 ${title}`}
                      className="inline-flex size-9 shrink-0 items-center justify-center rounded-lg text-muted-foreground hover:bg-accent"
                      onClick={() => onAskClose(item.id)}
                    >
                      <X size={16} strokeWidth={1.5} />
                    </button>
                  )}
                  {closing === item.id && (
                    <button
                      type="button"
                      className="shrink-0 px-2 text-xs text-destructive"
                      onClick={() => onConfirmClose(item.id)}
                    >
                      确认关闭
                    </button>
                  )}
                </div>

                {tab.children.length > 0 && (
                  <div className="ms-3 mb-1 border-s border-border/60 ps-2">
                    <button
                      type="button"
                      className="flex w-full items-center gap-1.5 rounded-lg px-2 py-1 text-left text-xs text-muted-foreground hover:bg-accent/60 hover:text-foreground"
                      onClick={() =>
                        setExpandedParents((prev) => ({
                          ...prev,
                          [item.id]: !childrenExpanded,
                        }))
                      }
                    >
                      {childrenExpanded ? (
                        <ChevronDown size={13} strokeWidth={1.6} className="shrink-0" />
                      ) : (
                        <ChevronRight size={13} strokeWidth={1.6} className="shrink-0" />
                      )}
                      <span>子窗口（{tab.children.length}）</span>
                      {tab.runningChildCount > 0 && (
                        <span className="text-[11px] text-status-running">
                          {tab.runningChildCount} 运行中
                        </span>
                      )}
                    </button>
                    {childrenExpanded && (
                      <div className="mt-0.5 space-y-0.5">
                        {tab.children.map((entry) => {
                          const child = entry.item
                          const childTitle = windowLabel(agentId, child)
                          const childCompact = formatCompactSessionLabel(childTitle, false)
                          const childActive = child.id === sessionId
                          const childClosable =
                            !isHubMindWindow(child) &&
                            !isLegacyTriadSessionId(child.id) &&
                            child.id !== `user:${agentId}`
                          return (
                            <div
                              key={child.id}
                              style={
                                entry.depth > 1
                                  ? { paddingLeft: Math.min((entry.depth - 1) * 12, 36) }
                                  : undefined
                              }
                              className="flex items-center gap-1"
                            >
                              <button
                                type="button"
                                className={`flex min-h-10 min-w-0 flex-1 items-center gap-2 rounded-lg px-2.5 text-left text-xs ${childActive ? 'bg-accent font-medium text-foreground' : 'text-foreground/85 hover:bg-accent/60'}`}
                                onClick={() => onOpenSession(child.id)}
                              >
                                {child.status === 'running' ? (
                                  <Loader2 size={13} strokeWidth={1.5} className="size-3.5 shrink-0 animate-spin text-status-running" aria-label="运行中" />
                                ) : (
                                  <GitBranch size={12.5} strokeWidth={1.5} className="shrink-0 text-muted-foreground" />
                                )}
                                <span className="min-w-0 flex-1 truncate">{childCompact.text}</span>
                                {childActive && <Check size={14} strokeWidth={1.5} className="shrink-0 text-muted-foreground" />}
                              </button>
                              {childClosable && closing !== child.id && (
                                <button
                                  type="button"
                                  aria-label={`关闭 ${childTitle}`}
                                  className="inline-flex size-8 shrink-0 items-center justify-center rounded-lg text-muted-foreground hover:bg-accent"
                                  onClick={() => onAskClose(child.id)}
                                >
                                  <X size={14} strokeWidth={1.5} />
                                </button>
                              )}
                              {closing === child.id && (
                                <button
                                  type="button"
                                  className="shrink-0 px-2 text-xs text-destructive"
                                  onClick={() => onConfirmClose(child.id)}
                                >
                                  确认关闭
                                </button>
                              )}
                            </div>
                          )
                        })}
                      </div>
                    )}
                  </div>
                )}
              </div>
            )
          })}
          {archivedWindows.length > 0 && (
            <div className="pt-2">
              <button
                type="button"
                className="flex w-full items-center gap-1.5 rounded-lg px-3 py-1.5 text-left text-xs text-muted-foreground hover:bg-accent/60 hover:text-foreground"
                onClick={() => setArchivedExpanded((v) => !v)}
              >
                {archivedExpanded ? (
                  <ChevronDown size={13} strokeWidth={1.6} className="shrink-0" />
                ) : (
                  <ChevronRight size={13} strokeWidth={1.6} className="shrink-0" />
                )}
                <span>已归档会话（{archivedWindows.length}）</span>
              </button>
              {archivedExpanded && (
                <div className="mt-0.5 space-y-0.5">
                  {archivedWindows.map((item) => {
                    const title = windowLabel(agentId, item)
                    const active = item.id === sessionId
                    return (
                      <button
                        key={item.id}
                        type="button"
                        className={`flex min-h-10 w-full items-center gap-2 rounded-lg px-3 text-left text-xs text-muted-foreground ${active ? 'bg-accent font-medium text-foreground' : 'hover:bg-accent hover:text-foreground'}`}
                        onClick={() => onOpenSession(item.id)}
                      >
                        <span className="min-w-0 flex-1 truncate">{title}</span>
                        <span className="shrink-0 rounded bg-muted px-1.5 py-0.5 text-[10px]">已归档</span>
                        {active && <Check size={14} strokeWidth={1.5} className="shrink-0 text-muted-foreground" />}
                      </button>
                    )
                  })}
                </div>
              )}
            </div>
          )}
          <p className="px-3 pt-3 pb-1 text-xs text-muted-foreground">其他人</p>
          {people.map((item) => {
            const baseTitle = cleanAgentName(item)
            const devName = resolvedDeviceName(item)
            const active = item.id === agentId
            return (
              <button
                key={item.id}
                type="button"
                className={`flex min-h-11 w-full items-center gap-3 rounded-lg px-3 py-1.5 text-left ${active ? 'bg-accent' : 'hover:bg-accent'}`}
                onClick={() => onOpenAgent(item.id)}
              >
                <Face name={baseTitle} seed={item.id} className="size-8 shrink-0 text-[12px]" />
                <span className="min-w-0 flex-1">
                  <span className="flex flex-wrap items-center gap-1.5">
                    <span className="truncate text-sm font-medium">{baseTitle}</span>
                    {devName && (
                      <span className="inline-flex shrink-0 items-center gap-1 rounded border border-border bg-background/80 px-1.5 py-0.5 text-[10.5px] leading-none font-medium text-foreground/85">
                        <Laptop size={10} strokeWidth={1.6} className="shrink-0 opacity-75" />
                        <span>{devName}</span>
                      </span>
                    )}
                  </span>
                  {subtitle(item) ? (
                    <span className="block truncate text-xs text-muted-foreground">{subtitle(item)}</span>
                  ) : null}
                </span>
                {active && <Check size={16} strokeWidth={1.5} className="shrink-0 text-muted-foreground" />}
              </button>
            )
          })}
        </div>
        <div className="border-t border-border px-6 py-3">
          <button
            type="button"
            className="inline-flex h-9 w-full items-center justify-center gap-2 rounded-lg bg-secondary text-sm font-medium text-secondary-foreground disabled:opacity-40"
            disabled={creatingDisabled}
            onClick={onCreate}
          >
            <Plus size={16} strokeWidth={1.5} />
            新会话
          </button>
        </div>
      </SheetContent>
    </Sheet>
  )
}


export function MenuSelect({
  label,
  icon,
  value,
  display,
  options,
  disabled,
  onChange,
  caret = true,
  mark = true,
  tone = 'plain',
  emphasized = false,
}: {
  label: string
  icon?: ReactNode
  value: string
  display?: string
  options: Array<string | [string, string]>
  disabled?: boolean
  onChange: (value: string) => void
  caret?: boolean
  mark?: boolean
  tone?: 'plain' | 'brand' | 'warning'
  emphasized?: boolean
}) {
  const pairs = options.map((item) => (Array.isArray(item) ? item : [item, item]))
  const [open, setOpen] = useState(false)
  const rootRef = useRef<HTMLSpanElement>(null)
  const menuRef = useRef<HTMLDivElement>(null)
  const [box, setBox] = useState<{
    left: number
    top?: number
    bottom?: number
    minWidth: number
    maxWidth: number
    maxHeight: number
  } | null>(null)

  const place = () => {
    const node = rootRef.current
    if (!node) return
    const rect = node.getBoundingClientRect()
    const gap = 6
    const minWidth = Math.min(Math.max(rect.width, 196), window.innerWidth - 16)
    const left = Math.max(8, Math.min(rect.left, window.innerWidth - minWidth - 8))
    const maxWidth = Math.max(minWidth, Math.min(360, window.innerWidth - left - 8))
    const spaceAbove = rect.top - gap - 8
    const spaceBelow = window.innerHeight - rect.bottom - gap - 8
    const openBelow = spaceAbove < 180 && spaceBelow > spaceAbove
    if (openBelow) {
      setBox({
        left,
        top: rect.bottom + gap,
        minWidth,
        maxWidth,
        maxHeight: Math.max(140, Math.min(320, spaceBelow)),
      })
    } else {
      setBox({
        left,
        bottom: window.innerHeight - rect.top + gap,
        minWidth,
        maxWidth,
        maxHeight: Math.max(140, Math.min(320, spaceAbove)),
      })
    }
  }

  useEffect(() => {
    if (!open) return
    place()
    const onPointer = (event: PointerEvent) => {
      const target = event.target as Node
      if (rootRef.current?.contains(target) || menuRef.current?.contains(target)) return
      setOpen(false)
    }
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'Escape') setOpen(false)
    }
    window.addEventListener('pointerdown', onPointer)
    window.addEventListener('keydown', onKey)
    window.addEventListener('resize', place)
    window.addEventListener('scroll', place, true)
    return () => {
      window.removeEventListener('pointerdown', onPointer)
      window.removeEventListener('keydown', onKey)
      window.removeEventListener('resize', place)
      window.removeEventListener('scroll', place, true)
    }
  }, [open])

  useEffect(() => {
    if (!open) return
    menuRef.current?.querySelector('[aria-selected="true"]')?.scrollIntoView({ block: 'nearest' })
  }, [open, box])

  return (
    <span ref={rootRef} className={`relative inline-flex ${caret ? 'max-w-44' : 'max-w-56'}`}>
      <button
        type="button"
        aria-label={label}
        aria-haspopup="listbox"
        aria-expanded={open}
        disabled={disabled}
        className={`inline-flex h-7 min-w-0 items-center gap-1.5 rounded-md px-2 text-[13px] font-normal transition-colors disabled:opacity-40 ${
          tone === 'warning' && emphasized
            ? 'bg-amber-500/10 text-amber-700 ring-1 ring-inset ring-amber-500/30 hover:bg-amber-500/15 dark:text-amber-400'
            : tone === 'brand' && emphasized
              ? `bg-muted text-foreground ring-1 ring-inset ring-border-accent`
              : open
                ? 'bg-muted text-foreground'
                : 'text-muted-foreground hover:bg-muted hover:text-foreground'
        }`}
        onClick={() => setOpen((next) => !next)}
      >
        {icon}
        <span className="truncate">{display || value || label}</span>
        {caret && <ChevronDown size={14} className="shrink-0 text-muted-foreground" />}
      </button>
      {open &&
        box &&
        createPortal(
          <div
            ref={menuRef}
            role="listbox"
            aria-label={label}
            data-native-overlay="menu"
            onContextMenu={(event) => event.preventDefault()}
            className="native-menu fixed z-50 overflow-y-auto rounded-xl border border-border-accent bg-popover p-1 text-xs text-popover-foreground shadow-[var(--shadow-popover)]"
            style={{
              left: box.left,
              ...(box.top !== undefined ? { top: box.top } : { bottom: box.bottom }),
              minWidth: box.minWidth,
              maxWidth: box.maxWidth,
              maxHeight: box.maxHeight,
            }}
          >
            {pairs.map(([option, text]) => {
              const active = option === value
              return (
                <button
                  key={option}
                  type="button"
                  role="option"
                  aria-selected={active}
                  className={`flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-[13px] transition-colors hover:bg-menu-hover ${
                    active ? 'bg-menu-hover font-medium text-popover-foreground' : 'font-normal text-popover-foreground'
                  }`}
                  onClick={() => {
                    onChange(option)
                    setOpen(false)
                  }}
                >
                  <span className="min-w-0 flex-1">{text}</span>
                  {mark && active && <Check size={14} className="shrink-0" />}
                </button>
              )
            })}
          </div>,
          document.body,
        )}
    </span>
  )
}

