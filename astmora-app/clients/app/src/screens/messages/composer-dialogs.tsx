import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import type { ResolvedPluginSlashCommand } from '@/lib/plugin-contributions'
import type { SlashCommandId } from '@/lib/slash-commands'
import type { Agent, SecurityPermissionMode } from '../../api'

export type ComposerHandle = {
  blur: () => void
  insertContext: (text: string, incomingFiles?: File[]) => void
  openEngineModal: () => void
}

export type SlashPopupItem =
  | {
      kind: 'command'
      key: string
      cmd: string
      argHint?: string
      title: string
      description: string
      shortcut?: string
      commandId: SlashCommandId
    }
  | {
      kind: 'agent'
      key: string
      agent: Agent
      title: string
      description: string
    }
  | {
      kind: 'device'
      key: string
      value: string
      title: string
      description: string
    }
  | {
      kind: 'mode'
      key: string
      value: SecurityPermissionMode
      title: string
      description: string
    }
  | {
      kind: 'plugin-command'
      key: string
      cmd: string
      argHint?: string
      title: string
      description: string
      pluginName: string
      command: ResolvedPluginSlashCommand
    }

export function ComposerSendChoiceDialog({
  open,
  uploading,
  canSteer,
  onOpenChange,
  onDeliver,
}: {
  open: boolean
  uploading: boolean
  canSteer: boolean
  onOpenChange: (open: boolean) => void
  onDeliver: (mode: 'queue' | 'now' | 'steer') => void
}) {
  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        if (!uploading || next) onOpenChange(next)
      }}
    >
      <DialogContent
        className="max-w-sm"
        onOpenAutoFocus={(event) => event.preventDefault()}
      >
        <DialogHeader>
          <DialogTitle>这条消息怎么发</DialogTitle>
          <DialogDescription>
            {canSteer
              ? '窗口正在回复。推荐「插队纠偏」不打断当前进度，在下一轮工具边界直接注入；也可排队或打断重发。'
              : '窗口正在回复。可以立即发送，或先排在输入框上方。'}
          </DialogDescription>
        </DialogHeader>
        <DialogFooter className="flex-wrap gap-2">
          <button
            type="button"
            className="inline-flex h-8 min-w-18 items-center justify-center rounded-lg border border-border-accent px-3 text-xs font-normal text-foreground transition-colors hover:bg-muted disabled:opacity-40"
            disabled={uploading}
            onClick={() => onDeliver('queue')}
          >
            加入队列
          </button>
          {canSteer ? (
            <>
              <button
                type="button"
                className="inline-flex h-8 min-w-18 items-center justify-center rounded-lg border border-border-accent px-3 text-xs font-normal text-foreground transition-colors hover:bg-muted disabled:opacity-40"
                disabled={uploading}
                onClick={() => onDeliver('now')}
              >
                打断重发
              </button>
              <button
                type="button"
                className="inline-flex h-8 min-w-18 items-center justify-center rounded-lg bg-foreground px-3 text-xs font-medium text-background transition-opacity hover:opacity-90 disabled:opacity-40"
                disabled={uploading}
                onClick={() => onDeliver('steer')}
              >
                插队纠偏
              </button>
            </>
          ) : (
            <button
              type="button"
              className="inline-flex h-8 min-w-18 items-center justify-center rounded-lg bg-foreground px-3 text-xs font-medium text-background transition-opacity hover:opacity-90 disabled:opacity-40"
              disabled={uploading}
              onClick={() => onDeliver('now')}
            >
              立即发送
            </button>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
