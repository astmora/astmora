import { Archive, Check, GitBranch, Layers, Loader2, Search, X } from 'lucide-react'
import {
  formatCompactSessionLabel,
  isHubMindWindow,
  type FlatWindowTab,
} from '@/lib/chat-chrome'
import type { AgentWindow } from '../../api'

export type DesktopTabsMenuState =
  | { kind: 'children'; parentId: string; top: number; left: number }
  | { kind: 'archived'; top: number; left: number }
  | null

export function DesktopTabsOverlayMenus({
  menu,
  activeChildrenTab,
  filteredChildren,
  archivedList,
  filteredArchived,
  mainSessionLabel,
  agentId,
  sessionId,
  hasActiveFileTab,
  closing,
  query,
  onQueryChange,
  onSetClosing,
  onCloseIdleChildren,
  onConfirmCloseWindow,
  onSelectWindow,
}: {
  menu: DesktopTabsMenuState
  activeChildrenTab: FlatWindowTab<AgentWindow> | null
  filteredChildren: FlatWindowTab<AgentWindow>['children']
  archivedList: AgentWindow[]
  filteredArchived: AgentWindow[]
  mainSessionLabel: string
  agentId: string
  sessionId: string
  hasActiveFileTab: boolean
  closing: string
  query: string
  onQueryChange: (next: string) => void
  onSetClosing: (id: string) => void
  onCloseIdleChildren: (ids: string[]) => void
  onConfirmCloseWindow: (id: string) => void
  onSelectWindow: (windowId: string) => void
}) {
  if (!menu) return null

  if (menu.kind === 'children' && activeChildrenTab) {
    const parentWin = activeChildrenTab.window
    const parentIsMain = activeChildrenTab.isMain
    const parentTitle = parentIsMain
      ? mainSessionLabel
      : formatCompactSessionLabel(parentWin.title || parentWin.id, false).text
    const parentClosable = !parentIsMain && !isHubMindWindow(parentWin)
    const idleClosableChildIds = activeChildrenTab.children
      .map((entry) => entry.item)
      .filter(
        (child) =>
          child.status !== 'running' &&
          !isHubMindWindow(child) &&
          child.id !== `user:${agentId}`,
      )
      .map((child) => child.id)
    const bulkCloseKey = `__idle_children__:${parentWin.id}`

    return (
      <div
        role="menu"
        aria-label="子窗口列表"
        data-native-overlay="menu"
        onContextMenu={(event) => {
          if (!(event.target instanceof Element && event.target.closest('input'))) {
            event.preventDefault()
          }
        }}
        style={{ top: menu.top, left: menu.left }}
        className="fixed z-50 flex max-h-[65vh] w-84 max-w-[calc(100vw-1rem)] flex-col rounded-xl border border-border-accent bg-popover p-1.5 shadow-[var(--shadow-popover)]"
      >
        <div className="mb-1 flex items-center justify-between gap-2 px-2 py-1 text-[11px] font-medium text-muted-foreground">
          <span className="min-w-0 truncate">
            {parentTitle} · 子窗口（{activeChildrenTab.children.length}）
          </span>
          <div className="flex shrink-0 items-center gap-2">
            {activeChildrenTab.runningChildCount > 0 && (
              <span className="text-status-running">
                {activeChildrenTab.runningChildCount} 运行中
              </span>
            )}
            {idleClosableChildIds.length >= 2 && closing !== bulkCloseKey && (
              <button
                type="button"
                aria-label={`清理 ${parentTitle} 的空闲子窗口`}
                onClick={() => onSetClosing(bulkCloseKey)}
                className="rounded px-1 py-0.5 text-[10.5px] text-muted-foreground hover:bg-muted hover:text-foreground"
              >
                清理空闲 ({idleClosableChildIds.length})
              </button>
            )}
            {idleClosableChildIds.length >= 2 && closing === bulkCloseKey && (
              <button
                type="button"
                onClick={() => onCloseIdleChildren(idleClosableChildIds)}
                className="rounded px-1 py-0.5 text-[10.5px] font-medium text-destructive hover:bg-destructive/10"
              >
                确认清理
              </button>
            )}
            {parentClosable && closing !== parentWin.id && (
              <button
                type="button"
                aria-label={`关闭 ${parentTitle}`}
                onClick={() => onSetClosing(parentWin.id)}
                className="rounded px-1 py-0.5 text-[10.5px] text-muted-foreground hover:bg-muted hover:text-foreground"
              >
                关闭父窗
              </button>
            )}
            {parentClosable && closing === parentWin.id && (
              <button
                type="button"
                onClick={() => onConfirmCloseWindow(parentWin.id)}
                className="rounded px-1 py-0.5 text-[10.5px] font-medium text-destructive hover:bg-destructive/10"
              >
                确认关闭
              </button>
            )}
          </div>
        </div>
        {activeChildrenTab.children.length >= 6 && (
          <label className="mb-1.5 flex h-7 shrink-0 items-center rounded-md bg-muted/80 px-2 focus-within:bg-muted focus-within:ring-1 focus-within:ring-border-accent">
            <Search
              size={12.5}
              strokeWidth={1.6}
              className="me-1.5 shrink-0 text-muted-foreground"
            />
            <input
              autoFocus
              value={query}
              onChange={(event) => onQueryChange(event.target.value)}
              placeholder="搜索子窗口编号或标题…"
              className="w-full bg-transparent text-xs text-foreground placeholder:text-muted-foreground outline-none"
            />
          </label>
        )}
        <div className="min-h-0 flex-1 space-y-0.5 overflow-y-auto">
          {filteredChildren.map((entry) => {
            const item = entry.item
            const active = !hasActiveFileTab && item.id === sessionId
            const title = item.title || item.id
            const compact = formatCompactSessionLabel(title, false)
            const isFork = item.sessionKind === 'fork' || item.id.startsWith('fork-')
            return (
              <div
                key={item.id}
                style={
                  entry.depth > 1
                    ? { paddingLeft: Math.min((entry.depth - 1) * 14, 42) }
                    : undefined
                }
                className="group flex items-center gap-1 rounded-lg hover:bg-accent/60"
              >
                <button
                  type="button"
                  role="menuitem"
                  title={compact.full}
                  onClick={() => onSelectWindow(item.id)}
                  className={`flex min-w-0 flex-1 items-start gap-2 rounded-lg px-2 py-1.5 text-left text-xs ${
                    active
                      ? 'bg-accent font-medium text-foreground'
                      : 'text-foreground/90'
                  }`}
                >
                  <span className="mt-0.5 flex size-3.5 shrink-0 items-center justify-center">
                    {item.status === 'running' ? (
                      <Loader2
                        size={12}
                        strokeWidth={1.6}
                        className="animate-spin text-status-running"
                      />
                    ) : active ? (
                      <Check size={12} strokeWidth={1.8} className="text-foreground" />
                    ) : isFork ? (
                      <GitBranch
                        size={11.5}
                        strokeWidth={1.5}
                        className="text-muted-foreground"
                      />
                    ) : (
                      <Layers
                        size={11.5}
                        strokeWidth={1.5}
                        className="text-muted-foreground"
                      />
                    )}
                  </span>
                  <span className="min-w-0 flex-1">
                    <span className="flex items-start gap-1.5">
                      {compact.badge ? (
                        <span className="mt-0.5 shrink-0 rounded bg-muted px-1 font-mono text-[10.5px] text-muted-foreground">
                          {compact.badge}
                        </span>
                      ) : null}
                      <span className="line-clamp-2 min-w-0 flex-1 break-words leading-snug">
                        {compact.text}
                      </span>
                    </span>
                  </span>
                </button>
                {!isHubMindWindow(item) && closing !== item.id && (
                  <button
                    type="button"
                    aria-label={`关闭 ${title}`}
                    onClick={() => onSetClosing(item.id)}
                    className="me-1 inline-flex size-6 shrink-0 items-center justify-center rounded-md text-muted-foreground hover:bg-muted hover:text-foreground"
                  >
                    <X size={12} strokeWidth={1.6} />
                  </button>
                )}
                {!isHubMindWindow(item) && closing === item.id && (
                  <button
                    type="button"
                    onClick={() => onConfirmCloseWindow(item.id)}
                    className="me-1.5 shrink-0 rounded px-1.5 py-0.5 text-[11px] font-medium text-destructive hover:bg-destructive/10"
                  >
                    确认关闭
                  </button>
                )}
              </div>
            )
          })}
          {filteredChildren.length === 0 && (
            <p className="px-2 py-3 text-center text-xs text-muted-foreground">
              没有匹配的子窗口
            </p>
          )}
        </div>
      </div>
    )
  }

  if (menu.kind === 'archived' && archivedList.length > 0) {
    return (
      <div
        role="menu"
        aria-label="归档窗口列表"
        data-native-overlay="menu"
        onContextMenu={(event) => {
          if (!(event.target instanceof Element && event.target.closest('input'))) {
            event.preventDefault()
          }
        }}
        style={{ top: menu.top, left: menu.left }}
        className="fixed z-50 flex max-h-[65vh] w-84 max-w-[calc(100vw-1rem)] flex-col rounded-xl border border-border-accent bg-popover p-1.5 shadow-[var(--shadow-popover)]"
      >
        <div className="mb-1 flex items-center justify-between px-2 py-1 text-[11px] font-medium text-muted-foreground">
          <span>归档窗口（{archivedList.length}）</span>
        </div>
        {archivedList.length >= 6 && (
          <label className="mb-1.5 flex h-7 shrink-0 items-center rounded-md bg-muted/80 px-2 focus-within:bg-muted focus-within:ring-1 focus-within:ring-border-accent">
            <Search
              size={12.5}
              strokeWidth={1.6}
              className="me-1.5 shrink-0 text-muted-foreground"
            />
            <input
              autoFocus
              value={query}
              onChange={(event) => onQueryChange(event.target.value)}
              placeholder="搜索窗口编号或标题…"
              className="w-full bg-transparent text-xs text-foreground placeholder:text-muted-foreground outline-none"
            />
          </label>
        )}
        <div className="min-h-0 flex-1 space-y-0.5 overflow-y-auto">
          {filteredArchived.map((item) => {
            const active = !hasActiveFileTab && item.id === sessionId
            const title = item.title || item.id
            const compact = formatCompactSessionLabel(title, false)
            return (
              <button
                key={item.id}
                type="button"
                role="menuitem"
                title={compact.full}
                onClick={() => onSelectWindow(item.id)}
                className={`flex w-full items-start gap-2 rounded-lg px-2 py-1.5 text-left text-xs transition-colors hover:bg-accent/60 ${
                  active
                    ? 'bg-accent font-medium text-foreground'
                    : 'text-foreground/85'
                }`}
              >
                <span className="mt-0.5 flex size-3.5 shrink-0 items-center justify-center">
                  {active ? (
                    <Check size={12} strokeWidth={1.8} className="text-foreground" />
                  ) : (
                    <Archive
                      size={11.5}
                      strokeWidth={1.5}
                      className="text-amber-600/80 dark:text-amber-400/80"
                    />
                  )}
                </span>
                <span className="min-w-0 flex-1">
                  <span className="flex items-start gap-1.5">
                    {compact.badge ? (
                      <span className="mt-0.5 shrink-0 rounded bg-muted px-1 font-mono text-[10.5px] text-muted-foreground">
                        {compact.badge}
                      </span>
                    ) : null}
                    <span className="line-clamp-2 min-w-0 flex-1 break-words leading-snug">
                      {compact.text}
                    </span>
                  </span>
                </span>
              </button>
            )
          })}
          {filteredArchived.length === 0 && (
            <p className="px-2 py-3 text-center text-xs text-muted-foreground">
              没有匹配的归档窗口
            </p>
          )}
        </div>
      </div>
    )
  }

  return null
}
