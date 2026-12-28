import {
  Check,
  ClipboardList,
  GripVertical,
  Loader2,
  Sparkles,
  X,
} from 'lucide-react'
import { useMemo, useState } from 'react'

import type { WorldTaskBrief } from '@/lib/world-scene-model'

type TaskFilter = 'attention' | 'running' | 'all'

export type WorldTaskPanelProps = {
  tasks: WorldTaskBrief[]
  mode: 'live' | 'demo'
  isLight: boolean
  approvingId: string | null
  draggingTaskId: string | null
  onDragStartTask: (task: WorldTaskBrief) => void
  onDragEndTask: () => void
  onFocusOwner: (ownerAgentId: string) => void
  onApproveTask: (task: WorldTaskBrief) => void
  onClose: () => void
}

function statusMeta(task: WorldTaskBrief): { label: string; tone: 'amber' | 'emerald' | 'rose' | 'sky' | 'slate' } {
  if (task.approvalState === 'pending') return { label: '待批准', tone: 'amber' }
  if (task.status === 'review') return { label: '待验收', tone: 'sky' }
  if (task.status === 'running') return { label: '进行中', tone: 'emerald' }
  if (task.status === 'blocked') return { label: '已阻塞', tone: 'rose' }
  return { label: '排队中', tone: 'slate' }
}

export function WorldTaskPanel({
  tasks,
  mode,
  isLight,
  approvingId,
  draggingTaskId,
  onDragStartTask,
  onDragEndTask,
  onFocusOwner,
  onApproveTask,
  onClose,
}: WorldTaskPanelProps) {
  const [filter, setFilter] = useState<TaskFilter>('attention')

  const attentionTasks = useMemo(
    () =>
      tasks.filter(
        (t) =>
          t.approvalState === 'pending' || t.status === 'review' || t.status === 'blocked',
      ),
    [tasks],
  )
  const runningTasks = useMemo(() => tasks.filter((t) => t.status === 'running'), [tasks])

  const visibleTasks = useMemo(() => {
    if (filter === 'attention') return attentionTasks.length > 0 ? attentionTasks : tasks
    if (filter === 'running') return runningTasks
    return tasks
  }, [attentionTasks, filter, runningTasks, tasks])

  const panelClass = isLight
    ? 'border-stone-300/90 bg-[#faf7f2]/95 text-slate-900 shadow-[0_14px_40px_rgba(36,28,18,0.14)]'
    : 'border-slate-700/75 bg-slate-950/92 text-slate-100 shadow-[0_16px_48px_rgba(0,0,0,0.6)]'

  return (
    <aside
      aria-label="任务派单面板"
      className={`pointer-events-auto absolute top-14 right-3 bottom-[58px] z-30 flex w-[min(370px,calc(100vw-24px))] flex-col overflow-hidden rounded-2xl border backdrop-blur-xl ${panelClass}`}
    >
      {/* Header */}
      <div
        className={`flex shrink-0 items-center justify-between gap-2 border-b px-3.5 py-2.5 ${
          isLight ? 'border-stone-200 bg-[#f3eee5]/80' : 'border-slate-800 bg-slate-900/75'
        }`}
      >
        <div className="flex items-center gap-2">
          <ClipboardList size={14} className={isLight ? 'text-amber-600' : 'text-amber-400'} />
          <span className="text-[13px] font-semibold">
            任务派单台
          </span>
          <span
            className={`rounded-full px-1.5 py-0.5 font-mono text-[10px] ${
              isLight ? 'bg-stone-200 text-slate-700' : 'bg-slate-800 text-slate-300'
            }`}
          >
            {tasks.length}
          </span>
        </div>
        <button
          type="button"
          aria-label="关闭任务派单台"
          onClick={onClose}
          className={`inline-flex size-7 items-center justify-center rounded-lg transition-colors ${
            isLight
              ? 'text-slate-500 hover:bg-stone-200 hover:text-slate-900'
              : 'text-slate-400 hover:bg-slate-800 hover:text-white'
          }`}
        >
          <X size={14} />
        </button>
      </div>

      {/* Drag Hint Banner */}
      <div
        className={`flex shrink-0 items-center gap-1.5 border-b px-3.5 py-2 text-[11px] ${
          isLight
            ? 'border-stone-200/80 bg-amber-50/70 text-amber-900'
            : 'border-slate-800/80 bg-amber-500/10 text-amber-200'
        }`}
      >
        <Sparkles size={12} className="shrink-0" />
        <span>按住任意任务卡拖到 3D 办公桌松手，即可原地指派给该智能体</span>
      </div>

      {/* Filter Pills */}
      <div
        className={`flex shrink-0 items-center gap-1 border-b px-3 py-1.5 text-[11px] ${
          isLight ? 'border-stone-200/80' : 'border-slate-800/80'
        }`}
      >
        {(
          [
            ['attention', `待关注 (${attentionTasks.length})`],
            ['running', `进行中 (${runningTasks.length})`],
            ['all', `全部 (${tasks.length})`],
          ] as const
        ).map(([id, label]) => (
          <button
            key={id}
            type="button"
            onClick={() => setFilter(id)}
            className={`rounded-lg px-2 py-1 font-medium transition-colors ${
              filter === id
                ? isLight
                  ? 'bg-slate-800 text-white'
                  : 'bg-slate-200 text-slate-900'
                : isLight
                  ? 'text-slate-600 hover:bg-stone-200/70 hover:text-slate-900'
                  : 'text-slate-400 hover:bg-slate-800 hover:text-white'
            }`}
          >
            {label}
          </button>
        ))}
      </div>

      {/* Draggable Task Cards */}
      <div className="min-h-0 flex-1 space-y-2 overflow-y-auto p-3">
        {visibleTasks.length === 0 ? (
          <div
            className={`flex h-40 flex-col items-center justify-center gap-1.5 text-center text-xs ${
              isLight ? 'text-slate-500' : 'text-slate-400'
            }`}
          >
            <span>当前筛选下没有任务</span>
            <span className="text-[11px] opacity-75">
              {mode === 'demo' ? '演示任务已全部处理完毕' : '可在下方指令栏直接向智能体派活'}
            </span>
          </div>
        ) : (
          visibleTasks.map((task) => {
            const meta = statusMeta(task)
            const isDragging = draggingTaskId === task.id
            const isApproving = approvingId === task.id
            const badgeClass =
              meta.tone === 'amber'
                ? isLight
                  ? 'bg-amber-100 text-amber-800 border-amber-300/80'
                  : 'bg-amber-500/20 text-amber-200 border-amber-400/35'
                : meta.tone === 'emerald'
                  ? isLight
                    ? 'bg-emerald-100 text-emerald-800 border-emerald-300/80'
                    : 'bg-emerald-500/20 text-emerald-200 border-emerald-400/35'
                  : meta.tone === 'rose'
                    ? isLight
                      ? 'bg-rose-100 text-rose-800 border-rose-300/80'
                      : 'bg-rose-500/20 text-rose-200 border-rose-400/35'
                    : meta.tone === 'sky'
                      ? isLight
                        ? 'bg-sky-100 text-sky-800 border-sky-300/80'
                        : 'bg-sky-500/20 text-sky-200 border-sky-400/35'
                      : isLight
                        ? 'bg-stone-200 text-slate-700 border-stone-300'
                        : 'bg-slate-800 text-slate-300 border-slate-700'

            return (
              <div
                key={task.id}
                draggable
                onDragStart={(e) => {
                  e.dataTransfer.setData('text/plain', task.id)
                  e.dataTransfer.effectAllowed = 'move'
                  onDragStartTask(task)
                }}
                onDragEnd={onDragEndTask}
                className={`group cursor-grab rounded-xl border p-2.5 transition-all active:cursor-grabbing ${
                  isDragging
                    ? isLight
                      ? 'scale-[0.98] border-teal-500 bg-teal-50/70 opacity-75'
                      : 'scale-[0.98] border-emerald-400 bg-emerald-500/15 opacity-75'
                    : isLight
                      ? 'border-stone-300/85 bg-white/90 hover:border-amber-400/90 hover:shadow-sm'
                      : 'border-slate-800 bg-slate-900/80 hover:border-amber-400/50'
                }`}
              >
                <div className="flex items-start gap-2">
                  <GripVertical
                    size={14}
                    className={`mt-0.5 shrink-0 ${
                      isLight
                        ? 'text-stone-400 group-hover:text-amber-600'
                        : 'text-slate-600 group-hover:text-amber-400'
                    }`}
                  />
                  <div className="min-w-0 flex-1">
                    <div className="flex items-center justify-between gap-1.5">
                      <div className="flex items-center gap-1.5">
                        <span
                          className={`font-mono text-[11px] font-semibold ${
                            isLight ? 'text-amber-700' : 'text-amber-300'
                          }`}
                        >
                          {task.code}
                        </span>
                        <span
                          className={`rounded border px-1.5 py-0.5 text-[10px] font-medium ${badgeClass}`}
                        >
                          {meta.label}
                        </span>
                      </div>
                      <button
                        type="button"
                        onClick={() => onFocusOwner(task.ownerAgentId)}
                        className={`max-w-[140px] truncate rounded px-1 py-0.5 text-[10.5px] transition-colors ${
                          isLight
                            ? 'text-slate-500 hover:bg-stone-100 hover:text-slate-900'
                            : 'text-slate-400 hover:bg-slate-800 hover:text-white'
                        }`}
                        title={`定位到 ${task.ownerName} 工位`}
                      >
                        @{task.ownerName}
                      </button>
                    </div>

                    <p
                      className={`mt-1 line-clamp-2 text-[12px] leading-[1.45] font-medium ${
                        isLight ? 'text-slate-800' : 'text-slate-100'
                      }`}
                    >
                      {task.title}
                    </p>

                    <div className="mt-2 flex items-center justify-between gap-2">
                      <span
                        className={`font-mono text-[10px] ${
                          isLight ? 'text-slate-400' : 'text-slate-500'
                        }`}
                      >
                        {task.projectSlug}
                      </span>

                      {task.approvalState === 'pending' && (
                        <button
                          type="button"
                          disabled={isApproving}
                          onClick={(e) => {
                            e.stopPropagation()
                            onApproveTask(task)
                          }}
                          className="inline-flex h-6 items-center gap-1 rounded-lg bg-emerald-600 px-2 text-[10.5px] font-medium text-white transition-colors hover:bg-emerald-500 disabled:opacity-50"
                        >
                          {isApproving ? (
                            <Loader2 size={10.5} className="animate-spin" />
                          ) : (
                            <Check size={10.5} />
                          )}
                          <span>批准执行</span>
                        </button>
                      )}
                    </div>
                  </div>
                </div>
              </div>
            )
          })
        )}
      </div>
    </aside>
  )
}
