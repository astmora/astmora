import { useQuery } from '@tanstack/react-query'
import {
  Check,
  ChevronDown,
  FolderTree,
  GitBranch,
  Globe,
  LayoutDashboard,
  Loader2,
  Maximize2,
  Minimize2,
  MonitorSmartphone,
  PanelRightClose,
  Puzzle,
  Sparkles,
  SquareTerminal,
} from 'lucide-react'
import {
  Suspense,
  useEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
} from 'react'

import { AppErrorBoundary } from '@/components/error-boundary'
import { fetchPlugins } from '@/components/plugins/api'
import type { ChangesSection } from '@/components/workbench-changes-pane'
import type { WorkbenchFileMutation } from '@/components/workbench-files-pane'
import { lazyWithRecovery } from '@/lib/lazy-recovery'
import {
  collectPluginWorkbenchPanels,
  isWorkbenchPluginTabId,
} from '@/lib/plugin-contributions'

const AssistantPanel = lazyWithRecovery(() =>
  import('@/components/assistant-panel').then((m) => ({ default: m.AssistantPanel })),
)
const PluginAppFramePane = lazyWithRecovery(() =>
  import('@/components/plugins/plugin-app-frame-pane').then((m) => ({
    default: m.PluginAppFramePane,
  })),
)
const PluginHtmlSandboxPane = lazyWithRecovery(() =>
  import('@/components/plugins/plugin-html-sandbox-pane').then((m) => ({
    default: m.PluginHtmlSandboxPane,
  })),
)
const PluginNativeModulePane = lazyWithRecovery(() =>
  import('@/components/plugins/plugin-native-module-pane').then((m) => ({
    default: m.PluginNativeModulePane,
  })),
)
const WorkbenchBrowserPane = lazyWithRecovery(() =>
  import('@/components/workbench-browser-pane').then((m) => ({ default: m.WorkbenchBrowserPane })),
)
const WorkbenchChangesPane = lazyWithRecovery(() =>
  import('@/components/workbench-changes-pane').then((m) => ({ default: m.WorkbenchChangesPane })),
)
const WorkbenchFilesPane = lazyWithRecovery(() =>
  import('@/components/workbench-files-pane').then((m) => ({ default: m.WorkbenchFilesPane })),
)
const WorkbenchTerminalPane = lazyWithRecovery(() =>
  import('@/components/workbench-terminal-pane').then((m) => ({
    default: m.WorkbenchTerminalPane,
  })),
)
const WorkbenchVirtualScreenPane = lazyWithRecovery(() =>
  import('@/components/workbench-virtual-screen-pane').then((m) => ({
    default: m.WorkbenchVirtualScreenPane,
  })),
)

function PaneLoadingFallback({ label }: { label: string }) {
  return (
    <div className="flex h-full w-full items-center justify-center gap-2 text-xs text-muted-foreground">
      <Loader2 size={14} className="animate-spin" />
      <span>{label}</span>
    </div>
  )
}

export type ProcessBadge = {
  tone: 'goal' | 'soft' | 'hard'
  label?: string
  title?: string
}

export type RightWorkbenchPluginTab = `plugin:${string}:${string}`

export type RightWorkbenchTab =
  | 'assistant'
  | 'process'
  | 'changes'
  | 'terminal'
  | 'browser'
  | 'screen'
  | 'files'
  | RightWorkbenchPluginTab

const WORKBENCH_WIDTH_KEY = 'astmora-workbench-width'
const WORKBENCH_MIN = 300
const WORKBENCH_MAX = 1120
const WORKBENCH_DEFAULT = 360
const WORKBENCH_WIDE = 660

function defaultWorkbenchWidth() {
  if (typeof window === 'undefined') return WORKBENCH_DEFAULT
  if (window.innerWidth >= 2200) return 520
  if (window.innerWidth >= 1800) return 440
  return WORKBENCH_DEFAULT
}

function clampWorkbenchWidth(value: number) {
  if (!Number.isFinite(value)) return defaultWorkbenchWidth()
  return Math.min(WORKBENCH_MAX, Math.max(WORKBENCH_MIN, Math.round(value)))
}

function readWorkbenchWidth() {
  try {
    const raw = localStorage.getItem(WORKBENCH_WIDTH_KEY)
    if (!raw) return defaultWorkbenchWidth()
    return clampWorkbenchWidth(Number(raw))
  } catch {
    return defaultWorkbenchWidth()
  }
}

function writeWorkbenchWidth(value: number) {
  try {
    localStorage.setItem(WORKBENCH_WIDTH_KEY, String(clampWorkbenchWidth(value)))
  } catch {
    // Layout width still applies for this session when storage is blocked.
  }
}

const PRIMARY_TAB_ITEMS: Array<{ id: RightWorkbenchTab; label: string }> = [
  { id: 'process', label: '面板' },
  { id: 'changes', label: '变更' },
  { id: 'terminal', label: '终端' },
  { id: 'files', label: '文件' },
]

const SECONDARY_TAB_ITEMS: Array<{ id: RightWorkbenchTab; label: string }> = [
  { id: 'browser', label: '浏览器' },
  { id: 'screen', label: '隔离屏' },
]

export function RightWorkbench({
  agentId,
  sessionId = 'main',
  workspace,
  agentRelRoot,
  workClient,
  activeFilePath,
  tab,
  onTabChange,
  runsCount: _runsCount = 0,
  liveRun,
  processBody,
  changesCount = 0,
  changesSection = 'worktrees',
  onChangesSectionChange,
  onRewound,
  onWorktreesChanged,
  onSelectFile,
  onOpenInFilesApp,
  onFileMutated,
  onBindWorkspace,
  onClose,
  showAssistantTab = false,
  coordinatorEnabled = false,
  coordinatorWakeAt = '',
  onOpenCoordinator,
  onQuickReply,
  onInsertContext,
  mobileSheet = false,
  processBadge,
}: {
  agentId: string
  sessionId?: string
  workspace?: string
  agentRelRoot: string
  workClient: string
  activeFilePath?: string
  tab: RightWorkbenchTab
  onTabChange: (next: RightWorkbenchTab) => void
  runsCount?: number
  liveRun: boolean
  processBody: ReactNode
  changesCount?: number
  changesSection?: ChangesSection
  onChangesSectionChange?: (next: ChangesSection) => void
  onRewound?: () => void
  onWorktreesChanged?: () => void
  onSelectFile: (path: string, kind: 'file' | 'directory', opts?: { edit?: boolean }) => void
  onOpenInFilesApp: (path: string) => void
  onFileMutated?: (event: WorkbenchFileMutation) => void
  onBindWorkspace?: (dirPath: string) => Promise<void>
  onClose: () => void
  showAssistantTab?: boolean
  coordinatorEnabled?: boolean
  coordinatorWakeAt?: string
  onOpenCoordinator?: () => void
  onQuickReply?: (text: string) => void
  onInsertContext?: (text: string, files?: File[]) => void
  mobileSheet?: boolean
  processBadge?: ProcessBadge
}) {
  const pluginsQuery = useQuery({
    queryKey: ['plugins'],
    queryFn: fetchPlugins,
    staleTime: 20_000,
    retry: false,
  })
  const pluginPanels = useMemo(
    () => collectPluginWorkbenchPanels(pluginsQuery.data?.plugins ?? []),
    [pluginsQuery.data?.plugins],
  )
  const effectiveTab: RightWorkbenchTab = (() => {
    if (tab === 'assistant' && !showAssistantTab) return 'process'
    if (isWorkbenchPluginTabId(tab)) {
      return pluginPanels.some((p) => p.tabId === tab) ? tab : 'process'
    }
    return tab
  })()
  const baseTabs = showAssistantTab
    ? [{ id: 'assistant' as RightWorkbenchTab, label: '助理' }, ...PRIMARY_TAB_ITEMS]
    : PRIMARY_TAB_ITEMS
  const activeSecondaryTab = useMemo(
    () => SECONDARY_TAB_ITEMS.find((item) => item.id === effectiveTab) ?? null,
    [effectiveTab],
  )
  const activePluginPanel = useMemo(
    () => pluginPanels.find((p) => p.tabId === effectiveTab) ?? null,
    [effectiveTab, pluginPanels],
  )
  const moreMenuActive = Boolean(activeSecondaryTab || activePluginPanel)
  const [pluginMenuOpen, setPluginMenuOpen] = useState(false)
  const pluginMenuRef = useRef<HTMLDivElement | null>(null)

  useEffect(() => {
    if (!pluginMenuOpen) return
    const onPointerDown = (ev: PointerEvent) => {
      if (pluginMenuRef.current && !pluginMenuRef.current.contains(ev.target as Node)) {
        setPluginMenuOpen(false)
      }
    }
    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === 'Escape') setPluginMenuOpen(false)
    }
    document.addEventListener('pointerdown', onPointerDown)
    document.addEventListener('keydown', onKeyDown)
    return () => {
      document.removeEventListener('pointerdown', onPointerDown)
      document.removeEventListener('keydown', onKeyDown)
    }
  }, [pluginMenuOpen])
  const workbenchCtx = useMemo(
    () => ({
      surface: 'workbench_panel' as const,
      agentId,
      sessionId,
      workspace,
      activeFilePath,
    }),
    [activeFilePath, agentId, sessionId, workspace],
  )
  const [width, setWidth] = useState(readWorkbenchWidth)
  const widthRef = useRef(width)
  const restoreWidthRef = useRef<number | null>(null)
  const [visited, setVisited] = useState<ReadonlySet<RightWorkbenchTab>>(() => new Set([effectiveTab]))

  useEffect(() => {
    setVisited((prev) => {
      if (prev.has(effectiveTab)) return prev
      const next = new Set(prev)
      next.add(effectiveTab)
      return next
    })
  }, [effectiveTab])

  function applyWidth(next: number) {
    const value = clampWorkbenchWidth(next)
    widthRef.current = value
    setWidth(value)
    return value
  }

  useEffect(() => {
    if (mobileSheet) return
    if (activePluginPanel?.defaultWidth && widthRef.current < activePluginPanel.defaultWidth) {
      writeWorkbenchWidth(applyWidth(activePluginPanel.defaultWidth))
      return
    }
    if (
      (tab === 'terminal' ||
        tab === 'browser' ||
        tab === 'screen' ||
        tab === 'changes' ||
        isWorkbenchPluginTabId(tab)) &&
      widthRef.current < 380
    ) {
      writeWorkbenchWidth(applyWidth(440))
    }
  }, [activePluginPanel, mobileSheet, tab])

  function onResizeDown(event: ReactPointerEvent<HTMLDivElement>) {
    event.preventDefault()
    restoreWidthRef.current = null
    const handle = event.currentTarget
    const startX = event.clientX
    const startW = widthRef.current
    handle.setPointerCapture(event.pointerId)
    const onMove = (ev: PointerEvent) => applyWidth(startW + (startX - ev.clientX))
    const onUp = () => {
      handle.removeEventListener('pointermove', onMove)
      handle.removeEventListener('pointerup', onUp)
      writeWorkbenchWidth(widthRef.current)
    }
    handle.addEventListener('pointermove', onMove)
    handle.addEventListener('pointerup', onUp)
  }

  function onResizeKey(event: ReactKeyboardEvent<HTMLDivElement>) {
    const step = event.shiftKey ? 48 : 16
    if (event.key === 'ArrowLeft') applyWidth(widthRef.current + step)
    else if (event.key === 'ArrowRight') applyWidth(widthRef.current - step)
    else if (event.key === 'Home') applyWidth(WORKBENCH_MIN)
    else if (event.key === 'End') applyWidth(WORKBENCH_MAX)
    else return
    event.preventDefault()
    restoreWidthRef.current = null
    writeWorkbenchWidth(widthRef.current)
  }

  const isWide = width >= 620

  function toggleWide() {
    if (isWide) {
      const target =
        restoreWidthRef.current ??
        (tab === 'terminal' || tab === 'browser' || tab === 'screen' ? 440 : WORKBENCH_DEFAULT)
      restoreWidthRef.current = null
      writeWorkbenchWidth(applyWidth(target))
    } else {
      restoreWidthRef.current = widthRef.current
      writeWorkbenchWidth(applyWidth(WORKBENCH_WIDE))
    }
  }

  return (
    <aside
      aria-label="右侧工作台"
      style={mobileSheet ? undefined : { width }}
      className={
        mobileSheet
          ? 'flex h-full w-full min-w-0 flex-col overflow-hidden bg-background'
          : 'relative flex h-full min-w-[280px] max-w-[min(46vw,calc(100vw-340px))] shrink-0 flex-col overflow-hidden border-s border-border bg-background'
      }
    >
      {!mobileSheet && (
        <div
          role="separator"
          aria-orientation="vertical"
          aria-label="调整右侧工作台宽度"
          aria-valuemin={WORKBENCH_MIN}
          aria-valuemax={WORKBENCH_MAX}
          aria-valuenow={Math.round(width)}
          tabIndex={0}
          className="absolute inset-y-0 start-0 z-10 w-2 -translate-x-1/2 cursor-col-resize touch-none after:absolute after:inset-y-0 after:left-1/2 after:w-px hover:after:bg-foreground/40 focus-visible:outline-none focus-visible:after:bg-foreground/50"
          onPointerDown={onResizeDown}
          onKeyDown={onResizeKey}
        />
      )}

      <header className="flex h-11 shrink-0 items-center gap-1 border-b border-border/80 bg-panel/35 px-2.5">
        <div className="flex min-w-0 flex-1 items-center gap-0.5 overflow-x-auto">
          {baseTabs.map((item) => {
            const active = effectiveTab === item.id
            return (
              <button
                key={item.id}
                type="button"
                role="tab"
                aria-selected={active}
                data-workbench-tab={item.id}
                title={item.id === 'process' ? processBadge?.title : undefined}
                onClick={() => onTabChange(item.id)}
                className={`inline-flex h-7 shrink-0 items-center gap-1.5 rounded-md px-2 text-[12.5px] transition-colors ${
                  active
                    ? 'bg-card font-medium text-foreground shadow-2xs ring-1 ring-border/75'
                    : 'font-normal text-muted-foreground hover:bg-muted/50 hover:text-foreground'
                }`}
              >
                {item.id === 'assistant' ? (
                  <Sparkles size={13.5} strokeWidth={1.6} />
                ) : item.id === 'process' ? (
                  liveRun ? (
                    <Loader2 size={13.5} strokeWidth={1.6} className="animate-spin text-status-running" />
                  ) : (
                    <LayoutDashboard size={13.5} strokeWidth={1.6} />
                  )
                ) : item.id === 'changes' ? (
                  <GitBranch size={13.5} strokeWidth={1.6} />
                ) : item.id === 'terminal' ? (
                  <SquareTerminal size={13.5} strokeWidth={1.6} />
                ) : item.id === 'browser' ? (
                  <Globe size={13.5} strokeWidth={1.6} />
                ) : item.id === 'screen' ? (
                  <MonitorSmartphone size={13.5} strokeWidth={1.6} />
                ) : (
                  <FolderTree size={13.5} strokeWidth={1.6} />
                )}
                <span>{item.label}</span>
                {item.id === 'process' &&
                processBadge?.label &&
                (effectiveTab !== 'process' ||
                  processBadge.tone === 'soft' ||
                  processBadge.tone === 'hard') ? (
                  <span
                    className={`rounded px-1 text-[10px] font-medium tabular-nums ${
                      processBadge.tone === 'hard'
                        ? 'bg-destructive/15 text-destructive'
                        : 'bg-amber-500/15 text-amber-700 dark:text-amber-300'
                    }`}
                  >
                    {processBadge.label}
                  </span>
                ) : item.id === 'changes' && changesCount > 0 ? (
                  <span className="rounded bg-brand/15 px-1 text-[10px] text-brand-bright tabular-nums">
                    {changesCount}
                  </span>
                ) : null}
                {item.id === 'process' &&
                processBadge &&
                !processBadge.label &&
                effectiveTab !== 'process' &&
                !liveRun ? (
                  <span
                    className="size-1.5 shrink-0 rounded-full bg-amber-500 dark:bg-amber-400"
                    aria-hidden
                  />
                ) : null}
              </button>
            )
          })}
        </div>

        <div className="flex shrink-0 items-center gap-0.5">
          <div ref={pluginMenuRef} className="relative mr-0.5">
            <button
              type="button"
              aria-haspopup="menu"
              aria-expanded={pluginMenuOpen}
              data-workbench-tab={
                activePluginPanel
                  ? activePluginPanel.tabId
                  : activeSecondaryTab
                    ? activeSecondaryTab.id
                    : 'more-menu'
              }
              title="浏览器、隔离屏与扩展工作台面板"
              onClick={() => setPluginMenuOpen((v) => !v)}
              className={`inline-flex h-7 shrink-0 items-center gap-1 rounded-md px-2 text-[12.5px] transition-colors ${
                moreMenuActive
                  ? 'bg-card font-medium text-foreground shadow-2xs ring-1 ring-border/75'
                  : 'font-normal text-muted-foreground hover:bg-muted/50 hover:text-foreground'
              }`}
            >
              {activeSecondaryTab?.id === 'browser' ? (
                <Globe size={13} strokeWidth={1.6} />
              ) : activeSecondaryTab?.id === 'screen' ? (
                <MonitorSmartphone size={13} strokeWidth={1.6} />
              ) : (
                <Puzzle
                  size={13}
                  strokeWidth={1.6}
                  className={activePluginPanel ? 'text-brand dark:text-brand-bright' : 'opacity-80'}
                />
              )}
              <span className="max-w-[84px] truncate">
                {activePluginPanel
                  ? activePluginPanel.title
                  : activeSecondaryTab
                    ? activeSecondaryTab.label
                    : '更多'}
              </span>
              {!moreMenuActive && pluginPanels.length > 0 && (
                <span className="rounded bg-muted px-1 text-[10px] tabular-nums text-muted-foreground">
                  {SECONDARY_TAB_ITEMS.length + pluginPanels.length}
                </span>
              )}
              <ChevronDown size={11.5} className="opacity-65" />
            </button>

            {pluginMenuOpen && (
              <div
                role="menu"
                className="absolute right-0 top-full z-40 mt-1.5 w-52 rounded-xl border border-border-accent/90 bg-popover p-1 shadow-[var(--shadow-popover)]"
              >
                <div className="px-2 py-1 text-[10.5px] font-medium text-muted-foreground">
                  工作台工具
                </div>
                {SECONDARY_TAB_ITEMS.map((item) => {
                  const isSelected = effectiveTab === item.id
                  return (
                    <button
                      key={item.id}
                      type="button"
                      role="menuitem"
                      onClick={() => {
                        setPluginMenuOpen(false)
                        onTabChange(item.id)
                      }}
                      className={`flex w-full items-center justify-between gap-2 rounded-lg px-2 py-1.5 text-left text-[12.5px] transition-colors ${
                        isSelected
                          ? 'bg-accent font-medium text-foreground'
                          : 'text-foreground/85 hover:bg-muted/70'
                      }`}
                    >
                      <span className="flex min-w-0 items-center gap-2">
                        {item.id === 'browser' ? (
                          <Globe size={13} className="shrink-0 text-muted-foreground" />
                        ) : (
                          <MonitorSmartphone size={13} className="shrink-0 text-muted-foreground" />
                        )}
                        <span className="truncate">{item.label}</span>
                      </span>
                      {isSelected && <Check size={13} className="shrink-0 text-brand dark:text-brand-bright" />}
                    </button>
                  )
                })}
                {pluginPanels.length > 0 && (
                  <>
                    <div className="my-1 h-px bg-border/75" />
                    <div className="px-2 py-1 text-[10.5px] font-medium text-muted-foreground">
                      扩展工作台面板
                    </div>
                    {pluginPanels.map((panel) => {
                      const isSelected = effectiveTab === panel.tabId
                      return (
                        <button
                          key={panel.tabId}
                          type="button"
                          role="menuitem"
                          onClick={() => {
                            setPluginMenuOpen(false)
                            onTabChange(panel.tabId)
                          }}
                          className={`flex w-full items-center justify-between gap-2 rounded-lg px-2 py-1.5 text-left text-[12.5px] transition-colors ${
                            isSelected
                              ? 'bg-accent font-medium text-foreground'
                              : 'text-foreground/85 hover:bg-muted/70'
                          }`}
                        >
                          <span className="flex min-w-0 items-center gap-2">
                            <Puzzle size={13} className="shrink-0 text-brand dark:text-brand-bright" />
                            <span className="truncate">{panel.title}</span>
                          </span>
                          {isSelected && <Check size={13} className="shrink-0 text-brand dark:text-brand-bright" />}
                        </button>
                      )
                    })}
                  </>
                )}
              </div>
            )}
          </div>
          {!mobileSheet && (
            <button
              type="button"
              aria-label={isWide ? '恢复默认宽度' : '宽屏工作台'}
              title={isWide ? '恢复默认宽度' : '加宽右侧工作台'}
              onClick={toggleWide}
              className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
            >
              {isWide ? (
                <Minimize2 size={14} strokeWidth={1.5} />
              ) : (
                <Maximize2 size={14} strokeWidth={1.5} />
              )}
            </button>
          )}
          <button
            type="button"
            aria-label="收起右侧工作台"
            title="收起工作台"
            onClick={onClose}
            className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
          >
            <PanelRightClose size={15} strokeWidth={1.5} />
          </button>
        </div>
      </header>

      {showAssistantTab && visited.has('assistant') && (
        <div className={effectiveTab === 'assistant' ? 'flex min-h-0 flex-1 flex-col' : 'hidden'}>
          <AppErrorBoundary scope="panel" label="助理" resetKeys={[effectiveTab, agentId, sessionId]}>
            <Suspense fallback={<PaneLoadingFallback label="正在加载助理面板…" />}>
              <AssistantPanel
                agentId={agentId}
                coordinatorEnabled={coordinatorEnabled}
                coordinatorWakeAt={coordinatorWakeAt}
                visible={effectiveTab === 'assistant'}
                onOpenCoordinator={() => onOpenCoordinator?.()}
                onOpenFile={(path) => onSelectFile(path, 'file')}
                onQuickReply={(text) => onQuickReply?.(text)}
              />
            </Suspense>
          </AppErrorBoundary>
        </div>
      )}

      <div className={effectiveTab === 'process' ? 'flex min-h-0 flex-1 flex-col' : 'hidden'}>
        <AppErrorBoundary scope="panel" label="面板" resetKeys={[effectiveTab, agentId, sessionId]}>
          {processBody}
        </AppErrorBoundary>
      </div>

      {visited.has('changes') && (
        <div className={effectiveTab === 'changes' ? 'flex min-h-0 flex-1 flex-col' : 'hidden'}>
          <AppErrorBoundary scope="panel" label="变更" resetKeys={[effectiveTab, agentId, sessionId]}>
            <Suspense fallback={<PaneLoadingFallback label="正在加载变更面板…" />}>
              <WorkbenchChangesPane
                agentId={agentId}
                sessionId={sessionId}
                visible={effectiveTab === 'changes'}
                section={changesSection}
                onSectionChange={onChangesSectionChange}
                onRewound={onRewound}
                onWorktreesChanged={onWorktreesChanged}
              />
            </Suspense>
          </AppErrorBoundary>
        </div>
      )}

      {visited.has('terminal') && (
        <div className={effectiveTab === 'terminal' ? 'flex min-h-0 flex-1 flex-col' : 'hidden'}>
          <AppErrorBoundary scope="panel" label="终端" resetKeys={[effectiveTab, agentId, sessionId]}>
            <Suspense fallback={<PaneLoadingFallback label="正在加载终端…" />}>
              <WorkbenchTerminalPane
                agentId={agentId}
                workspace={workspace}
                visible={effectiveTab === 'terminal'}
              />
            </Suspense>
          </AppErrorBoundary>
        </div>
      )}

      {visited.has('browser') && (
        <div className={effectiveTab === 'browser' ? 'flex min-h-0 flex-1 flex-col' : 'hidden'}>
          <AppErrorBoundary scope="panel" label="浏览器" resetKeys={[effectiveTab, agentId, sessionId]}>
            <Suspense fallback={<PaneLoadingFallback label="正在加载内置浏览器…" />}>
              <WorkbenchBrowserPane
                agentId={agentId}
                visible={effectiveTab === 'browser'}
                onInsertContext={onInsertContext}
                onQuickReply={onQuickReply}
              />
            </Suspense>
          </AppErrorBoundary>
        </div>
      )}

      {visited.has('screen') && (
        <div className={effectiveTab === 'screen' ? 'flex min-h-0 flex-1 flex-col' : 'hidden'}>
          <AppErrorBoundary scope="panel" label="隔离屏" resetKeys={[effectiveTab, agentId, sessionId]}>
            <Suspense fallback={<PaneLoadingFallback label="正在加载隔离屏…" />}>
              <WorkbenchVirtualScreenPane
                agentId={agentId}
                workClient={workClient}
                visible={effectiveTab === 'screen'}
                onInsertContext={onInsertContext}
              />
            </Suspense>
          </AppErrorBoundary>
        </div>
      )}

      {visited.has('files') && (
        <div className={effectiveTab === 'files' ? 'flex min-h-0 flex-1 flex-col' : 'hidden'}>
          <AppErrorBoundary scope="panel" label="文件" resetKeys={[effectiveTab, agentId, sessionId]}>
            <Suspense fallback={<PaneLoadingFallback label="正在加载文件面板…" />}>
              <WorkbenchFilesPane
                agentId={agentId}
                agentWorkspace={workspace}
                agentRelRoot={agentRelRoot}
                workClient={workClient}
                activeFilePath={activeFilePath}
                onSelectFile={onSelectFile}
                onOpenInFilesApp={onOpenInFilesApp}
                onInsertContext={onInsertContext ? (text) => onInsertContext(text) : undefined}
                onFileMutated={onFileMutated}
                onBindWorkspace={onBindWorkspace}
                visible={effectiveTab === 'files'}
              />
            </Suspense>
          </AppErrorBoundary>
        </div>
      )}

      {pluginPanels.map((panel) => {
        if (!visited.has(panel.tabId)) return null
        const isActive = effectiveTab === panel.tabId
        return (
          <div
            key={panel.tabId}
            className={isActive ? 'flex min-h-0 flex-1 flex-col overflow-hidden' : 'hidden'}
          >
            <AppErrorBoundary
              scope="panel"
              label={panel.title}
              resetKeys={[panel.tabId, panel.uiModule, panel.htmlEntry, panel.url]}
            >
              <Suspense fallback={<PaneLoadingFallback label={`正在加载 ${panel.title}…`} />}>
                {panel.uiModule ? (
                  <PluginNativeModulePane
                    pluginId={panel.pluginId}
                    title={panel.title}
                    version={panel.pluginVersion}
                    uiModule={panel.uiModule}
                    compact
                    hidden={!isActive}
                    workbenchContext={workbenchCtx}
                    onInsertContext={onInsertContext ? (text) => onInsertContext(text) : undefined}
                    onSendPrompt={onQuickReply}
                  />
                ) : panel.htmlEntry ? (
                  <PluginHtmlSandboxPane
                    pluginId={panel.pluginId}
                    title={panel.title}
                    version={panel.pluginVersion}
                    htmlEntry={panel.htmlEntry}
                    compact
                    hidden={!isActive}
                    workbenchContext={workbenchCtx}
                    onInsertContext={onInsertContext ? (text) => onInsertContext(text) : undefined}
                    onSendPrompt={onQuickReply}
                  />
                ) : panel.url?.startsWith('/api/plugins/') ? (
                  <PluginAppFramePane
                    pluginId={panel.pluginId}
                    title={`${panel.pluginName} · ${panel.title}`}
                    url={panel.url}
                    compact
                    hidden={!isActive}
                  />
                ) : panel.url ? (
                  <iframe
                    src={panel.url}
                    title={`${panel.pluginName} · ${panel.title}`}
                    className="h-full w-full border-0 bg-background"
                  />
                ) : null}
              </Suspense>
            </AppErrorBoundary>
          </div>
        )
      })}
    </aside>
  )
}
