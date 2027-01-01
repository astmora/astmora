import { ProcessBoardSplit } from '@/components/chat-board-pane'
import { HubMissionControl } from '@/components/chat/hub-mission-control'
import type { LiveSwarmAgentItem } from '@/components/chat/live-swarm-pill'
import {
  RightWorkbench,
  type ProcessBadge,
  type RightWorkbenchTab,
} from '@/components/right-workbench'
import {
  Sheet,
  SheetContent,
  SheetDescription,
  SheetHeader,
  SheetTitle,
} from '@/components/ui/sheet'
import type { ChangesSection } from '@/components/workbench-changes-pane'
import type { WorkbenchFileMutation } from '@/components/workbench-files-pane'
import { formatUsageSummary, type TokenUsage } from '@/lib/runtime-stream'
import type { BoardSnapshot } from '../../api'

export interface MessagesWorkbenchPanelProps {
  mode: 'desktop' | 'mobile'
  open: boolean
  onOpenChange: (open: boolean) => void
  agentId: string
  chatAgentId: string
  sessionId: string
  isMainSession: boolean
  workspace?: string
  agentRelRoot: string
  workClient: string
  activeFilePath?: string
  tab: RightWorkbenchTab
  onTabChange: (tab: RightWorkbenchTab) => void
  runsCount: number
  liveRun: boolean
  activeUsage?: TokenUsage
  processBadge?: ProcessBadge
  board?: BoardSnapshot
  hubName: string
  liveSwarmItems: LiveSwarmAgentItem[]
  interruptedCount: number
  resumingInterrupted: boolean
  pendingDecisionCount: number
  activeWorktreeCount: number
  stoppingAgentId: string
  changesSection: ChangesSection
  onChangesSectionChange: (section: ChangesSection) => void
  onRewound: () => void
  onWorktreesChanged: () => void
  showAssistantTab: boolean
  coordinatorEnabled: boolean
  coordinatorWakeAt: string
  onInspectAgent: (agentId: string, sessionId?: string) => void
  onStopAgent: (agentId: string, sessionId?: string) => void
  onResumeAllInterrupted: () => void
  onOpenTasks: () => void
  onInspectBoardWindow: (targetAgentId: string, targetSessionId: string, closeSheet: boolean) => void
  onOpenCoordinator: () => void
  onQuickReply: (text: string) => void
  onInsertContext: (text: string, files?: File[]) => void
  onSelectFile: (path: string, kind: 'file' | 'directory', opts?: { edit?: boolean }) => void
  onFileMutated: (mutation: WorkbenchFileMutation) => void
  onBindWorkspace: (nextPath: string) => Promise<void>
  onOpenInFilesApp: (path: string) => void
}

export function MessagesWorkbenchPanel(props: MessagesWorkbenchPanelProps) {
  const isMobileSheet = props.mode === 'mobile'
  const closeIfMobile = () => {
    if (isMobileSheet) props.onOpenChange(false)
  }

  const processBody =
    props.chatAgentId === 'intelligence-hub' ? (
      <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
        <HubMissionControl
          hubName={props.hubName}
          liveItems={props.liveSwarmItems}
          interruptedCount={props.interruptedCount}
          resumingInterrupted={props.resumingInterrupted}
          pendingDecisionCount={props.pendingDecisionCount}
          activeWorktreeCount={props.activeWorktreeCount}
          stoppingAgentId={props.stoppingAgentId}
          onInspectAgent={(aid, sid) => {
            closeIfMobile()
            props.onInspectAgent(aid, sid)
          }}
          onStopAgent={(aid, sid) => props.onStopAgent(aid, sid)}
          onResumeAllInterrupted={props.onResumeAllInterrupted}
          onOpenChanges={() => props.onTabChange('changes')}
          onOpenTasks={() => {
            closeIfMobile()
            props.onOpenTasks()
          }}
        />
        <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
          <ProcessBoardSplit
            agentId={props.chatAgentId}
            sessionId={props.sessionId}
            isMainSession={props.isMainSession}
            live={props.liveRun}
            runsCount={props.runsCount}
            liveUsageText={formatUsageSummary(props.activeUsage)}
            board={props.board}
            onInspectWindow={(targetAgentId, targetSessionId) =>
              props.onInspectBoardWindow(targetAgentId, targetSessionId, isMobileSheet)
            }
          />
        </div>
      </div>
    ) : (
      <ProcessBoardSplit
        agentId={props.chatAgentId}
        sessionId={props.sessionId}
        isMainSession={props.isMainSession}
        live={props.liveRun}
        runsCount={props.runsCount}
        liveUsageText={formatUsageSummary(props.activeUsage)}
        board={props.board}
        onInspectWindow={(targetAgentId, targetSessionId) =>
          props.onInspectBoardWindow(targetAgentId, targetSessionId, isMobileSheet)
        }
      />
    )

  const workbenchNode = (
    <RightWorkbench
      mobileSheet={isMobileSheet}
      agentId={props.agentId}
      sessionId={props.sessionId || 'main'}
      workspace={props.workspace}
      agentRelRoot={props.agentRelRoot}
      workClient={props.workClient}
      activeFilePath={props.activeFilePath}
      tab={props.tab}
      onTabChange={props.onTabChange}
      runsCount={props.runsCount}
      liveRun={props.liveRun}
      processBadge={props.processBadge}
      processBody={processBody}
      changesCount={props.activeWorktreeCount}
      changesSection={props.changesSection}
      onChangesSectionChange={props.onChangesSectionChange}
      onRewound={props.onRewound}
      onWorktreesChanged={props.onWorktreesChanged}
      showAssistantTab={props.showAssistantTab}
      coordinatorEnabled={props.coordinatorEnabled}
      coordinatorWakeAt={props.coordinatorWakeAt}
      onOpenCoordinator={() => {
        closeIfMobile()
        props.onOpenCoordinator()
      }}
      onQuickReply={(text) => {
        closeIfMobile()
        props.onQuickReply(text)
      }}
      onInsertContext={(text, files) => {
        closeIfMobile()
        props.onInsertContext(text, files)
      }}
      onSelectFile={(path, kind, opts) => {
        props.onSelectFile(path, kind, opts)
        closeIfMobile()
      }}
      onFileMutated={props.onFileMutated}
      onBindWorkspace={props.onBindWorkspace}
      onOpenInFilesApp={(path) => {
        closeIfMobile()
        props.onOpenInFilesApp(path)
      }}
      onClose={() => props.onOpenChange(false)}
    />
  )

  if (!isMobileSheet) {
    return props.open ? workbenchNode : null
  }

  return (
    <Sheet open={props.open} onOpenChange={props.onOpenChange}>
      <SheetContent side="right" className="w-full gap-0 p-0 sm:max-w-[26rem] [&>button]:hidden">
        <SheetHeader className="sr-only">
          <SheetTitle>右侧工作台</SheetTitle>
          <SheetDescription>助理档案、状态面板、终端、浏览器与工作区文件</SheetDescription>
        </SheetHeader>
        {workbenchNode}
      </SheetContent>
    </Sheet>
  )
}
