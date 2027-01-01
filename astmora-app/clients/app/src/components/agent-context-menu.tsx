import { useState } from 'react'
import { Activity, Copy, MessageSquare, Pencil, Square, Trash2, User, X } from 'lucide-react'

import { isGovernanceAgentId, type Agent, type AgentTriggerMode, type RetireSummary } from '@/api'
import { AgentAvatarPicker } from '@/components/agent-avatar-picker'
import { ContextMenuSurface } from '@/components/ui/context-menu-surface'

export const TRIGGER_MODE_OPTIONS: { id: AgentTriggerMode; label: string; hint: string }[] = [
  { id: 'event_only', label: '事件触发 (EventOnly)', hint: '仅在对话、协作或定时闹钟触发时唤醒' },
  { id: 'condition_probe', label: '条件探针 (ConditionProbe)', hint: '0-Token 巡检达标阈值后才唤醒' },
  { id: 'proactive_pulse', label: '主动脉冲 (ProactivePulse)', hint: '按周期主动思考巡检与跟进' },
]

const MENU_ITEM_CLASS =
  'flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-accent'

const DIALOG_OVERLAY_CLASS =
  'fixed inset-0 z-50 flex items-center justify-center bg-black/55 p-3 backdrop-blur-[2px]'

const DIALOG_CARD_CLASS =
  'flex max-h-[86vh] w-full max-w-[440px] flex-col overflow-hidden rounded-xl border border-border bg-background shadow-2xl'

const INPUT_CLASS =
  'h-8 w-full rounded-md border border-border bg-card px-2.5 text-xs text-foreground outline-none focus:border-border-accent'

const GHOST_BUTTON_CLASS =
  'inline-flex h-8 items-center rounded-md border border-border px-3 text-xs text-muted-foreground hover:text-foreground'

const PRIMARY_BUTTON_CLASS =
  'inline-flex h-8 items-center rounded-md bg-foreground px-3.5 text-xs font-medium text-background transition-opacity hover:opacity-90 disabled:opacity-40'

/** 前端 gate：系统内置智能体与治理官一律禁止退役（后端 409 仅作兜底）。 */
export function retireBlockedReason(agentId: string): string {
  if (agentId === 'intelligence-hub') return '智能中枢受系统保护，不能退役'
  if (agentId === 'app-builder') return '内置应用与插件开发专家受系统保护，不能退役'
  if (isGovernanceAgentId(agentId)) return '治理官受系统保护，不能退役'
  return ''
}

export function currentTriggerMode(agent: Agent): AgentTriggerMode {
  const raw = (agent.empowerment?.trigger ?? '').trim()
  return TRIGGER_MODE_OPTIONS.some((option) => option.id === raw)
    ? (raw as AgentTriggerMode)
    : 'event_only'
}

export function AgentContextMenu({
  agent,
  x,
  y,
  onClose,
  onOpenChat,
  onOpenProfile,
  onCopyId,
  onRename,
  onTrigger,
  onStop,
  onRetire,
}: {
  agent: Agent
  x: number
  y: number
  onClose: () => void
  onOpenChat: () => void
  onOpenProfile: () => void
  onCopyId: () => void
  onRename: () => void
  onTrigger: () => void
  onStop: () => void
  onRetire: () => void
}) {
  const blocked = retireBlockedReason(agent.id)
  const run = (action: () => void) => () => {
    onClose()
    action()
  }

  return (
    <ContextMenuSurface
      point={{ x, y }}
      ariaLabel={`${agent.nickname || agent.name || agent.id} 管理菜单`}
      onClose={onClose}
      repositionKey={blocked ? 'blocked' : 'open'}
      className="w-52"
    >
      <div className="truncate px-2.5 py-1 text-[11px] font-medium text-muted-foreground">
        {agent.nickname || agent.name || agent.id}
      </div>
      <button type="button" role="menuitem" className={MENU_ITEM_CLASS} onClick={run(onOpenChat)}>
        <MessageSquare size={13} className="text-muted-foreground" />
        <span>打开会话</span>
      </button>
      <button type="button" role="menuitem" className={MENU_ITEM_CLASS} onClick={run(onOpenProfile)}>
        <User size={13} className="text-muted-foreground" />
        <span>查看资料</span>
      </button>
      <button type="button" role="menuitem" className={MENU_ITEM_CLASS} onClick={run(onCopyId)}>
        <Copy size={13} className="text-muted-foreground" />
        <span>复制 ID</span>
      </button>
      <div className="my-1 h-px bg-border" />
      <button type="button" role="menuitem" className={MENU_ITEM_CLASS} onClick={run(onRename)}>
        <Pencil size={13} className="text-muted-foreground" />
        <span>修改昵称</span>
      </button>
      <button type="button" role="menuitem" className={MENU_ITEM_CLASS} onClick={run(onTrigger)}>
        <Activity size={13} className="text-muted-foreground" />
        <span>切换触发模式</span>
      </button>
      <button type="button" role="menuitem" className={MENU_ITEM_CLASS} onClick={run(onStop)}>
        <Square size={13} className="text-muted-foreground" />
        <span>停止当前会话</span>
      </button>
      <div className="my-1 h-px bg-border" />
      <span className="block" title={blocked || undefined}>
        <button
          type="button"
          role="menuitem"
          disabled={Boolean(blocked)}
          title={blocked || undefined}
          onClick={blocked ? undefined : run(onRetire)}
          className={`${MENU_ITEM_CLASS} text-destructive disabled:cursor-not-allowed disabled:text-muted-foreground disabled:opacity-60`}
        >
          <Trash2 size={13} />
          <span>退役</span>
        </button>
      </span>
      {blocked && (
        <p className="px-2.5 pt-1 pb-0.5 text-[10.5px] leading-4 text-muted-foreground">{blocked}</p>
      )}
    </ContextMenuSurface>
  )
}

function DialogHeader({ title, onClose }: { title: string; onClose: () => void }) {
  return (
    <div className="flex items-center justify-between border-b border-border px-4 py-3">
      <h2 className="text-sm font-medium text-foreground">{title}</h2>
      <button
        type="button"
        aria-label="关闭"
        onClick={onClose}
        className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground hover:bg-muted hover:text-foreground"
      >
        <X size={15} />
      </button>
    </div>
  )
}

export function AgentRenameDialog({
  agent,
  busy,
  error,
  onClose,
  onSubmit,
}: {
  agent: Agent
  busy: boolean
  error: string
  onClose: () => void
  onSubmit: (nickname: string) => void
}) {
  const [draft, setDraft] = useState(agent.nickname ?? '')

  return (
    <div
      role="dialog"
      aria-modal="true"
      data-state="open"
      aria-label="修改昵称"
      className={DIALOG_OVERLAY_CLASS}
      onClick={onClose}
    >
      <div className={DIALOG_CARD_CLASS} onClick={(event) => event.stopPropagation()}>
        <DialogHeader title="修改昵称" onClose={onClose} />
        <form
          className="space-y-3 px-4 py-4"
          onSubmit={(event) => {
            event.preventDefault()
            onSubmit(draft.trim())
          }}
        >
          <div className="rounded-lg border border-border/70 bg-muted/25 p-3">
            <p className="mb-2 text-[11px] font-medium text-muted-foreground">头像</p>
            <AgentAvatarPicker
              agentId={agent.id}
              name={agent.nickname || agent.name || agent.id}
              size={52}
              compact
            />
          </div>
          <label className="block space-y-1">
            <span className="text-xs font-medium text-foreground">
              {agent.name || agent.id} 的昵称
            </span>
            <input
              value={draft}
              onChange={(event) => setDraft(event.target.value)}
              placeholder="留空可恢复原名"
              autoComplete="off"
              className={INPUT_CLASS}
            />
          </label>
          <p className="text-[11px] leading-4 text-muted-foreground">
            昵称只影响展示名，不改智能体 ID 与名称；最多 32 个字符。
          </p>
          {error && (
            <p className="text-xs text-destructive" role="alert">
              {error}
            </p>
          )}
          <div className="flex items-center justify-end gap-2">
            <button type="button" onClick={onClose} className={GHOST_BUTTON_CLASS}>
              取消
            </button>
            <button type="submit" disabled={busy} className={PRIMARY_BUTTON_CLASS}>
              {busy ? '保存中…' : '保存'}
            </button>
          </div>
        </form>
      </div>
    </div>
  )
}

export function AgentTriggerDialog({
  agent,
  busy,
  error,
  onClose,
  onSubmit,
}: {
  agent: Agent
  busy: boolean
  error: string
  onClose: () => void
  onSubmit: (trigger: AgentTriggerMode) => void
}) {
  const current = currentTriggerMode(agent)
  const [selected, setSelected] = useState<AgentTriggerMode>(current)

  return (
    <div
      role="dialog"
      aria-modal="true"
      data-state="open"
      aria-label="切换触发模式"
      className={DIALOG_OVERLAY_CLASS}
      onClick={onClose}
    >
      <div className={DIALOG_CARD_CLASS} onClick={(event) => event.stopPropagation()}>
        <DialogHeader title="切换触发模式" onClose={onClose} />
        <div className="min-h-0 flex-1 space-y-2 overflow-y-auto px-4 py-4">
          {TRIGGER_MODE_OPTIONS.map((option) => (
            <label
              key={option.id}
              className="flex cursor-pointer items-start gap-2 rounded-md border border-border bg-card px-3 py-2"
            >
              <input
                type="radio"
                name="agent-trigger-mode"
                value={option.id}
                checked={selected === option.id}
                onChange={() => setSelected(option.id)}
                className="mt-0.5"
              />
              <span className="min-w-0">
                <span className="block text-xs font-medium text-foreground">
                  {option.label}
                  {option.id === current && (
                    <span className="ml-1.5 text-[10.5px] font-normal text-muted-foreground">
                      当前
                    </span>
                  )}
                </span>
                <span className="block text-[11px] leading-4 text-muted-foreground">
                  {option.hint}
                </span>
              </span>
            </label>
          ))}
          {error && (
            <p className="text-xs text-destructive" role="alert">
              {error}
            </p>
          )}
        </div>
        <div className="flex items-center justify-end gap-2 border-t border-border px-4 py-3">
          <button type="button" onClick={onClose} className={GHOST_BUTTON_CLASS}>
            取消
          </button>
          <button
            type="button"
            disabled={busy || selected === current}
            onClick={() => onSubmit(selected)}
            className={PRIMARY_BUTTON_CLASS}
          >
            {busy ? '保存中…' : '保存'}
          </button>
        </div>
      </div>
    </div>
  )
}

export function AgentRetireDialog({
  agent,
  busy,
  error,
  summary,
  onClose,
  onConfirm,
}: {
  agent: Agent
  busy: boolean
  error: string
  summary: RetireSummary | null
  onClose: () => void
  onConfirm: (agentId: string) => void
}) {
  const [typed, setTyped] = useState('')
  const blocked = retireBlockedReason(agent.id)
  const matched = typed.trim() === agent.id
  const domains = agent.ownedProjects ?? []

  return (
    <div
      role="dialog"
      aria-modal="true"
      data-state="open"
      aria-label={summary ? '退役完成' : '退役智能体'}
      className={DIALOG_OVERLAY_CLASS}
      onClick={onClose}
    >
      <div className={DIALOG_CARD_CLASS} onClick={(event) => event.stopPropagation()}>
        <DialogHeader title={summary ? '退役完成' : '退役智能体'} onClose={onClose} />
        <div className="min-h-0 flex-1 space-y-3 overflow-y-auto px-4 py-4">
          {summary ? (
            <div className="space-y-1.5 text-xs text-foreground">
              <p>已退役：{summary.retiredAgentId}</p>
              <p>
                保留的记忆域：
                {summary.preservedDomains.length > 0 ? summary.preservedDomains.join('、') : '无'}
              </p>
              <p>已取消定时任务：{summary.cancelledSchedules}</p>
              <p>已关闭协作链接：{summary.closedDirectLinks}</p>
            </div>
          ) : (
            <>
              <p className="text-xs leading-5 text-muted-foreground">
                退役会删除该智能体的配置目录 <code className="font-mono">.data/agents/{agent.id}/</code>
                ，此操作不可撤销。
                <strong className="font-medium text-foreground">
                  记忆域、经验卡与历史会话会保留。
                </strong>
              </p>
              <div className="rounded-md border border-border bg-card px-3 py-2">
                <p className="text-[11px] text-muted-foreground">
                  将被保留的记忆域（{domains.length}）
                </p>
                {domains.length > 0 ? (
                  <ul className="mt-1 space-y-0.5 font-mono text-[11px] text-foreground">
                    {domains.map((domain) => (
                      <li key={domain}>{domain}</li>
                    ))}
                  </ul>
                ) : (
                  <p className="mt-1 text-[11px] text-muted-foreground">该智能体未绑定记忆域</p>
                )}
              </div>
              {blocked ? (
                <p className="text-xs text-destructive" role="alert">
                  {blocked}
                </p>
              ) : (
                <label className="block space-y-1">
                  <span className="text-xs font-medium text-foreground">
                    输入 <code className="font-mono">{agent.id}</code> 以确认退役
                  </span>
                  <input
                    value={typed}
                    onChange={(event) => setTyped(event.target.value)}
                    placeholder={agent.id}
                    autoComplete="off"
                    className={INPUT_CLASS}
                  />
                </label>
              )}
              {error && (
                <p className="text-xs text-destructive" role="alert">
                  {error}
                </p>
              )}
            </>
          )}
        </div>
        <div className="flex items-center justify-end gap-2 border-t border-border px-4 py-3">
          {summary ? (
            <button type="button" onClick={onClose} className={PRIMARY_BUTTON_CLASS}>
              完成
            </button>
          ) : (
            <>
              <button type="button" onClick={onClose} className={GHOST_BUTTON_CLASS}>
                取消
              </button>
              <button
                type="button"
                disabled={busy || Boolean(blocked) || !matched}
                onClick={() => onConfirm(agent.id)}
                className="inline-flex h-8 items-center rounded-md bg-destructive px-3.5 text-xs font-medium text-background transition-opacity hover:opacity-90 disabled:opacity-40"
              >
                {busy ? '退役中…' : '确认退役'}
              </button>
            </>
          )}
        </div>
      </div>
    </div>
  )
}
