import {
  FolderTree,
  GitBranch,
  Globe,
  ListTree,
  Loader2,
  Maximize2,
  Minimize2,
  MonitorSmartphone,
  PanelRightClose,
  Sparkles,
  SquareTerminal,
  Workflow,
} from 'lucide-react'
import {
  useEffect,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
} from 'react'

import { AssistantPanel } from '@/components/assistant-panel'
import { AgentEvolutionPanel, type TriadOverview } from '@/components/triad-panel'
import { WorkbenchBrowserPane } from '@/components/workbench-browser-pane'
import { WorkbenchChangesPane, type ChangesSection } from '@/components/workbench-changes-pane'
import { WorkbenchFilesPane, type WorkbenchFileMutation } from '@/components/workbench-files-pane'
import { WorkbenchTerminalPane } from '@/components/workbench-terminal-pane'
import { WorkbenchVirtualScreenPane } from '@/components/workbench-virtual-screen-pane'

export type ProcessBadge = {
  tone: 'goal' | 'soft' | 'hard'
  label?: string
  title?: string
}

export type RightWorkbenchTab =
  | 'assistant'
  | 'process'
  | 'evolution'
  | 'changes'
  | 'terminal'
  | 'browser'
  | 'screen'
  | 'files'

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

const BASE_TAB_ITEMS: Array<{ id: RightWorkbenchTab; label: string }> = [
  { id: 'process', label: '过程' },
  { id: 'evolution', label: '复盘' },
  { id: 'changes', label: '变更' },
  { id: 'terminal', label: '终端' },
  { id: 'browser', label: '浏览器' },
  { id: 'screen', label: '虚拟屏' },
  { id: 'files', label: '文件' },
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
  runsCount,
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
  triadOverview,
  triadLoading = false,
  onRefreshTriad,
}: {
  agentId: string
  sessionId?: string
  workspace?: string
  agentRelRoot: string
  workClient: string
  activeFilePath?: string
  tab: RightWorkbenchTab
  onTabChange: (next: RightWorkbenchTab) => void
  runsCount: number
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
  triadOverview?: TriadOverview | null
  triadLoading?: boolean
  onRefreshTriad?: () => void
}) {
  const effectiveTab: RightWorkbenchTab =
    tab === 'assistant' && !showAssistantTab ? 'process' : tab
  const tabItems = showAssistantTab
    ? [{ id: 'assistant' as const, label: '助理' }, ...BASE_TAB_ITEMS]
    : BASE_TAB_ITEMS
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
    if ((tab === 'terminal' || tab === 'browser' || tab === 'screen' || tab === 'changes') && widthRef.current < 380) {
      writeWorkbenchWidth(applyWidth(440))
    }
  }, [mobileSheet, tab])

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
          ? 'flex h-full w-full flex-col bg-background'
          : 'relative flex h-full shrink-0 flex-col border-s border-border bg-background'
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
          {tabItems.map((item) => {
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
                    <ListTree size={13.5} strokeWidth={1.6} />
                  )
                ) : item.id === 'evolution' ? (
                  triadOverview?.baton?.active ? (
                    <Loader2 size={13.5} strokeWidth={1.6} className="animate-spin text-status-running" />
                  ) : (
                    <Workflow size={13.5} strokeWidth={1.6} />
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
                {item.id === 'evolution' &&
                !triadOverview?.baton?.active &&
                triadOverview?.guard_status?.circuit_open ? (
                  <span
                    className="size-1.5 shrink-0 rounded-full bg-amber-500"
                    title={triadOverview.guard_status.circuit_reason || '已熔断'}
                    aria-hidden
                  />
                ) : null}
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
                ) : item.id === 'process' && runsCount > 1 ? (
                  <span className="rounded bg-background/70 px-1 text-[10px] text-muted-foreground tabular-nums">
                    {runsCount}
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
          <AssistantPanel
            agentId={agentId}
            coordinatorEnabled={coordinatorEnabled}
            coordinatorWakeAt={coordinatorWakeAt}
            visible={effectiveTab === 'assistant'}
            onOpenCoordinator={() => onOpenCoordinator?.()}
            onOpenFile={(path) => onSelectFile(path, 'file')}
            onQuickReply={(text) => onQuickReply?.(text)}
          />
        </div>
      )}

      <div className={effectiveTab === 'process' ? 'flex min-h-0 flex-1 flex-col' : 'hidden'}>
        {processBody}
      </div>

      {visited.has('evolution') && (
        <div className={effectiveTab === 'evolution' ? 'flex min-h-0 flex-1 flex-col' : 'hidden'}>
          <AgentEvolutionPanel
            agentId={agentId}
            sessionId={sessionId}
            overview={triadOverview}
            loading={triadLoading}
            onRefresh={() => onRefreshTriad?.()}
          />
        </div>
      )}

      {visited.has('changes') && (
        <div className={effectiveTab === 'changes' ? 'flex min-h-0 flex-1 flex-col' : 'hidden'}>
          <WorkbenchChangesPane
            agentId={agentId}
            sessionId={sessionId}
            visible={effectiveTab === 'changes'}
            section={changesSection}
            onSectionChange={onChangesSectionChange}
            onRewound={onRewound}
            onWorktreesChanged={onWorktreesChanged}
          />
        </div>
      )}

      {visited.has('terminal') && (
        <div className={effectiveTab === 'terminal' ? 'flex min-h-0 flex-1 flex-col' : 'hidden'}>
          <WorkbenchTerminalPane
            agentId={agentId}
            workspace={workspace}
            visible={effectiveTab === 'terminal'}
          />
        </div>
      )}

      {visited.has('browser') && (
        <div className={effectiveTab === 'browser' ? 'flex min-h-0 flex-1 flex-col' : 'hidden'}>
          <WorkbenchBrowserPane
            agentId={agentId}
            visible={effectiveTab === 'browser'}
            onInsertContext={onInsertContext}
            onQuickReply={onQuickReply}
          />
        </div>
      )}

      {visited.has('screen') && (
        <div className={effectiveTab === 'screen' ? 'flex min-h-0 flex-1 flex-col' : 'hidden'}>
          <WorkbenchVirtualScreenPane
            agentId={agentId}
            workClient={workClient}
            visible={effectiveTab === 'screen'}
            onInsertContext={onInsertContext}
          />
        </div>
      )}

      {visited.has('files') && (
        <div className={effectiveTab === 'files' ? 'flex min-h-0 flex-1 flex-col' : 'hidden'}>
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
        </div>
      )}
    </aside>
  )
}
