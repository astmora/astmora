import { useQuery, useQueryClient } from '@tanstack/react-query'
import { Bot, Loader2, Plus, Trash2 } from 'lucide-react'
import { useEffect, useState } from 'react'

import {
  getGroupAgentSettings,
  putGroupAgentSettings,
  updateGroupAgent,
  type GroupAgentCursor,
  type GroupAgentSettings,
  type GroupAgentTriggerMode,
  type GroupAgentView,
  type GroupMemberView,
  type GroupSubscriptionRule,
} from '@/api'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import { Separator } from '@/components/ui/separator'

function defaultSettings(groupId: string, agentId: string): GroupAgentSettings {
  return {
    group_id: groupId,
    agent_id: agentId,
    trigger_mode: 'mention_only',
    reply_on_reply_to_me: true,
    allow_silent_skip: true,
    subscriptions: [],
    cooldown_secs: 2,
    daily_wake_limit: 50,
    wakes_today: 0,
    wakes_date: '',
    max_chain_depth: 3,
    updated_at: '',
  }
}

function ruleSummary(
  rule: GroupSubscriptionRule,
  members: GroupMemberView[],
  agents: GroupAgentView[],
): string {
  switch (rule.kind) {
    case 'any_human':
      return '任意群成员（人类）发言'
    case 'any_agent':
      return '任意其他智能体发言'
    case 'has_attachment':
      return '包含文件 / 图片附件的消息'
    case 'keyword':
      return `关键词包含「${rule.pattern}」`
    case 'member': {
      const m = members.find((x) => x.node_id === rule.node_id)
      const label = rule.label || m?.device_name || rule.node_id.slice(0, 10)
      return `指定成员：${label}`
    }
    case 'agent': {
      const a = agents.find((x) => x.node_id === rule.node_id && x.agent_id === rule.agent_id)
      const label =
        rule.label ||
        a?.nickname?.trim() ||
        a?.agent_name?.trim() ||
        rule.agent_id
      return `指定智能体：${label}`
    }
  }
}

export function GroupAgentConfigDialog({
  open,
  onOpenChange,
  groupId,
  agent,
  members,
  agents,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  groupId: string
  agent: GroupAgentView | null
  members: GroupMemberView[]
  agents: GroupAgentView[]
}) {
  const queryClient = useQueryClient()
  const agentId = agent?.agent_id ?? ''
  const nodeId = agent?.node_id ?? ''

  const [nickname, setNickname] = useState('')
  const [role, setRole] = useState('')
  const [settings, setSettings] = useState<GroupAgentSettings>(() =>
    defaultSettings(groupId, agentId),
  )
  const [cursor, setCursor] = useState<GroupAgentCursor | null>(null)
  const [newKeyword, setNewKeyword] = useState('')
  const [selectedMemberNodeId, setSelectedMemberNodeId] = useState('')
  const [selectedAgentKey, setSelectedAgentKey] = useState('')
  const [saving, setSaving] = useState(false)
  const [err, setErr] = useState('')

  const settingsQuery = useQuery({
    queryKey: ['group-agent-setting', groupId, agentId],
    queryFn: () => getGroupAgentSettings(groupId, agentId),
    enabled: open && Boolean(groupId && agentId),
    staleTime: 0,
  })

  useEffect(() => {
    if (!open || !agent) return
    setNickname(agent.nickname?.trim() ?? '')
    setRole(agent.role ?? '')
    setErr('')
    setNewKeyword('')
    setSelectedMemberNodeId('')
    setSelectedAgentKey('')
  }, [open, agent])

  useEffect(() => {
    if (!open || !agentId) return
    if (settingsQuery.data) {
      setSettings(settingsQuery.data.settings)
      setCursor(settingsQuery.data.cursor)
    } else if (!settingsQuery.isFetching) {
      setSettings(defaultSettings(groupId, agentId))
      setCursor(null)
    }
  }, [open, groupId, agentId, settingsQuery.data, settingsQuery.isFetching])

  if (!agent) return null

  const otherAgents = agents.filter(
    (a) => !(a.node_id === agent.node_id && a.agent_id === agent.agent_id),
  )

  const appendRule = (rule: GroupSubscriptionRule) => {
    setSettings((curr) => {
      const key = JSON.stringify(rule)
      if (curr.subscriptions.some((r) => JSON.stringify(r) === key)) {
        return curr
      }
      return {
        ...curr,
        trigger_mode: curr.trigger_mode === 'mention_only' ? 'subscribed' : curr.trigger_mode,
        subscriptions: [...curr.subscriptions, rule],
      }
    })
  }

  const removeRule = (index: number) => {
    setSettings((curr) => ({
      ...curr,
      subscriptions: curr.subscriptions.filter((_, idx) => idx !== index),
    }))
  }

  const handleSave = async () => {
    setSaving(true)
    setErr('')
    try {
      await updateGroupAgent(groupId, nodeId, agentId, {
        nickname: nickname.trim(),
        role: role.trim(),
      })
      await putGroupAgentSettings(groupId, agentId, {
        ...settings,
        group_id: groupId,
        agent_id: agentId,
      })
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ['group-agents', groupId] }),
        queryClient.invalidateQueries({ queryKey: ['group-agent-settings', groupId] }),
        queryClient.invalidateQueries({ queryKey: ['group-agent-setting', groupId, agentId] }),
        queryClient.invalidateQueries({ queryKey: ['agents'] }),
      ])
      onOpenChange(false)
    } catch (e) {
      setErr(e instanceof Error ? e.message : String(e))
    } finally {
      setSaving(false)
    }
  }

  const modeOptions: { value: GroupAgentTriggerMode; label: string; desc: string }[] = [
    { value: 'mention_only', label: '仅 @提及', desc: '仅被明确 @ 或回复我时唤醒' },
    { value: 'subscribed', label: '按订阅过滤', desc: '命中下方规则时参与判断（可静默跳过）' },
    { value: 'all', label: '监听全员', desc: '阅读每条群消息（非 @ 可静默跳过）' },
    { value: 'muted', label: '静音停用', desc: '暂停本智能体在本群的所有自动回复' },
  ]

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-h-[85vh] overflow-y-auto sm:max-w-lg">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2 text-base">
            <Bot size={16} />
            <span>配置群智能体 · {agent.nickname?.trim() || agent.agent_name || agent.agent_id}</span>
          </DialogTitle>
          <DialogDescription className="text-xs">
            智能体 ID：<span className="font-mono">{agent.agent_id}</span> · 原名：
            {agent.agent_name || agent.agent_id}
          </DialogDescription>
        </DialogHeader>

        <div className="space-y-4 py-1 text-xs">
          <div className="grid grid-cols-2 gap-3">
            <label className="space-y-1">
              <span className="font-medium text-foreground">群内称呼（群昵称）</span>
              <input
                type="text"
                value={nickname}
                maxLength={60}
                onChange={(e) => setNickname(e.target.value)}
                placeholder={agent.agent_name || agent.agent_id}
                className="h-8 w-full rounded-md border border-border bg-background px-2.5 text-xs outline-none focus:border-ring"
              />
            </label>
            <label className="space-y-1">
              <span className="font-medium text-foreground">群内角色 / 分工</span>
              <input
                type="text"
                value={role}
                maxLength={120}
                onChange={(e) => setRole(e.target.value)}
                placeholder="例如：代码审校 / 运维值守"
                className="h-8 w-full rounded-md border border-border bg-background px-2.5 text-xs outline-none focus:border-ring"
              />
            </label>
          </div>

          <Separator />

          <div className="space-y-2">
            <div className="font-medium text-foreground">触发与旁听模式</div>
            <div className="grid grid-cols-2 gap-1.5">
              {modeOptions.map((opt) => {
                const active = settings.trigger_mode === opt.value
                return (
                  <button
                    key={opt.value}
                    type="button"
                    onClick={() => setSettings((c) => ({ ...c, trigger_mode: opt.value }))}
                    className={`rounded-lg border px-2.5 py-2 text-left transition-colors ${
                      active
                        ? 'border-foreground bg-foreground text-background'
                        : 'border-border bg-card/50 text-foreground hover:bg-muted/60'
                    }`}
                  >
                    <div className="text-[12px] font-medium">{opt.label}</div>
                    <div
                      className={`mt-0.5 text-[10.5px] ${
                        active ? 'text-background/80' : 'text-muted-foreground'
                      }`}
                    >
                      {opt.desc}
                    </div>
                  </button>
                )
              })}
            </div>

            <div className="grid grid-cols-2 gap-2 pt-1">
              <label className="flex cursor-pointer items-center justify-between rounded-lg border border-border/70 px-2.5 py-2">
                <span>他人回复我时跟进</span>
                <input
                  type="checkbox"
                  checked={settings.reply_on_reply_to_me}
                  onChange={(e) =>
                    setSettings((c) => ({ ...c, reply_on_reply_to_me: e.target.checked }))
                  }
                  className="size-3.5 accent-foreground"
                />
              </label>
              <label className="flex cursor-pointer items-center justify-between rounded-lg border border-border/70 px-2.5 py-2">
                <span>非 @ 触发允许静默跳过</span>
                <input
                  type="checkbox"
                  checked={settings.allow_silent_skip}
                  onChange={(e) =>
                    setSettings((c) => ({ ...c, allow_silent_skip: e.target.checked }))
                  }
                  className="size-3.5 accent-foreground"
                />
              </label>
            </div>
          </div>

          {settings.trigger_mode === 'subscribed' && (
            <div className="space-y-2 rounded-lg border border-border/70 bg-muted/20 p-3">
              <div className="flex items-center justify-between">
                <span className="font-medium text-foreground">
                  消息订阅规则（命中任意一条即评估）
                </span>
                <span className="text-[10.5px] text-muted-foreground">
                  {settings.subscriptions.length} 条规则
                </span>
              </div>

              {settings.subscriptions.length > 0 && (
                <div className="space-y-1">
                  {settings.subscriptions.map((rule, idx) => (
                    <div
                      key={`${rule.kind}-${idx}`}
                      className="flex items-center justify-between gap-2 rounded-md border border-border/70 bg-background px-2.5 py-1.5 text-[11.5px]"
                    >
                      <span className="truncate">{ruleSummary(rule, members, agents)}</span>
                      <button
                        type="button"
                        onClick={() => removeRule(idx)}
                        className="text-muted-foreground hover:text-destructive"
                      >
                        <Trash2 size={12.5} />
                      </button>
                    </div>
                  ))}
                </div>
              )}

              <div className="flex flex-wrap gap-1.5 pt-1">
                <button
                  type="button"
                  onClick={() => appendRule({ kind: 'any_human' })}
                  className="inline-flex items-center gap-1 rounded-md border border-border bg-background px-2 py-1 text-[11px] hover:bg-muted"
                >
                  <Plus size={11} /> 全部群友
                </button>
                <button
                  type="button"
                  onClick={() => appendRule({ kind: 'any_agent' })}
                  className="inline-flex items-center gap-1 rounded-md border border-border bg-background px-2 py-1 text-[11px] hover:bg-muted"
                >
                  <Plus size={11} /> 全部其他智能体
                </button>
                <button
                  type="button"
                  onClick={() => appendRule({ kind: 'has_attachment' })}
                  className="inline-flex items-center gap-1 rounded-md border border-border bg-background px-2 py-1 text-[11px] hover:bg-muted"
                >
                  <Plus size={11} /> 带文件消息
                </button>
              </div>

              <div className="flex gap-1.5">
                <input
                  type="text"
                  value={newKeyword}
                  onChange={(e) => setNewKeyword(e.target.value)}
                  placeholder="添加关键词过滤，例如：报错 / 发布"
                  className="h-7 flex-1 rounded-md border border-border bg-background px-2 text-[11.5px] outline-none"
                />
                <button
                  type="button"
                  disabled={!newKeyword.trim()}
                  onClick={() => {
                    const p = newKeyword.trim()
                    if (!p) return
                    appendRule({ kind: 'keyword', pattern: p })
                    setNewKeyword('')
                  }}
                  className="rounded-md border border-border bg-background px-2.5 text-[11px] font-medium hover:bg-muted disabled:opacity-40"
                >
                  + 关键词
                </button>
              </div>

              {members.length > 0 && (
                <div className="flex gap-1.5">
                  <select
                    value={selectedMemberNodeId}
                    onChange={(e) => setSelectedMemberNodeId(e.target.value)}
                    className="h-7 min-w-0 flex-1 rounded-md border border-border bg-background px-2 text-[11.5px] text-foreground outline-none"
                  >
                    <option value="">选择指定人类成员/设备…</option>
                    {members.map((m) => (
                      <option key={m.node_id} value={m.node_id}>
                        {m.device_name || m.node_id.slice(0, 12)}
                      </option>
                    ))}
                  </select>
                  <button
                    type="button"
                    disabled={!selectedMemberNodeId}
                    onClick={() => {
                      const m = members.find((x) => x.node_id === selectedMemberNodeId)
                      if (!m) return
                      appendRule({
                        kind: 'member',
                        node_id: m.node_id,
                        label: m.device_name || m.node_id.slice(0, 12),
                      })
                      setSelectedMemberNodeId('')
                    }}
                    className="rounded-md border border-border bg-background px-2.5 text-[11px] font-medium hover:bg-muted disabled:opacity-40"
                  >
                    + 成员
                  </button>
                </div>
              )}

              {otherAgents.length > 0 && (
                <div className="flex gap-1.5">
                  <select
                    value={selectedAgentKey}
                    onChange={(e) => setSelectedAgentKey(e.target.value)}
                    className="h-7 min-w-0 flex-1 rounded-md border border-border bg-background px-2 text-[11.5px] text-foreground outline-none"
                  >
                    <option value="">选择订阅其他智能体…</option>
                    {otherAgents.map((a) => {
                      const k = `${a.node_id}:::${a.agent_id}`
                      return (
                        <option key={k} value={k}>
                          {a.nickname?.trim() || a.agent_name || a.agent_id} ({a.device_name})
                        </option>
                      )
                    })}
                  </select>
                  <button
                    type="button"
                    disabled={!selectedAgentKey}
                    onClick={() => {
                      const [nid, aid] = selectedAgentKey.split(':::')
                      const a = otherAgents.find((x) => x.node_id === nid && x.agent_id === aid)
                      if (!a) return
                      appendRule({
                        kind: 'agent',
                        node_id: a.node_id,
                        agent_id: a.agent_id,
                        label: a.nickname?.trim() || a.agent_name || a.agent_id,
                      })
                      setSelectedAgentKey('')
                    }}
                    className="rounded-md border border-border bg-background px-2.5 text-[11px] font-medium hover:bg-muted disabled:opacity-40"
                  >
                    + 智能体
                  </button>
                </div>
              )}
            </div>
          )}

          <div className="grid grid-cols-3 gap-2">
            <label className="space-y-1">
              <span className="text-[11px] text-muted-foreground">冷却秒数</span>
              <input
                type="number"
                min={0}
                max={600}
                value={settings.cooldown_secs}
                onChange={(e) =>
                  setSettings((c) => ({
                    ...c,
                    cooldown_secs: Math.max(0, Math.min(600, Number(e.target.value) || 0)),
                  }))
                }
                className="h-7 w-full rounded-md border border-border bg-background px-2 text-xs"
              />
            </label>
            <label className="space-y-1">
              <span className="text-[11px] text-muted-foreground">每日唤醒上限</span>
              <input
                type="number"
                min={1}
                max={2000}
                value={settings.daily_wake_limit}
                onChange={(e) =>
                  setSettings((c) => ({
                    ...c,
                    daily_wake_limit: Math.max(1, Math.min(2000, Number(e.target.value) || 1)),
                  }))
                }
                className="h-7 w-full rounded-md border border-border bg-background px-2 text-xs"
              />
            </label>
            <label className="space-y-1">
              <span className="text-[11px] text-muted-foreground">最大连续协同深度</span>
              <input
                type="number"
                min={1}
                max={10}
                value={settings.max_chain_depth}
                onChange={(e) =>
                  setSettings((c) => ({
                    ...c,
                    max_chain_depth: Math.max(1, Math.min(10, Number(e.target.value) || 1)),
                  }))
                }
                className="h-7 w-full rounded-md border border-border bg-background px-2 text-xs"
              />
            </label>
          </div>

          {cursor && (
            <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg bg-muted/30 px-2.5 py-2 text-[11px] text-muted-foreground">
              <span>已投递游标：#{cursor.delivered_seq}</span>
              <span>最近回复：#{cursor.last_replied_seq}</span>
              <span>
                今日已唤醒：{settings.wakes_today}/{settings.daily_wake_limit}
              </span>
            </div>
          )}

          {err && (
            <div className="rounded-md border border-destructive/30 bg-destructive/5 px-2.5 py-1.5 text-[11px] text-destructive">
              {err}
            </div>
          )}
        </div>

        <DialogFooter>
          <button
            type="button"
            onClick={() => onOpenChange(false)}
            className="inline-flex h-8 items-center rounded-md border border-border px-3 text-xs hover:bg-muted"
          >
            取消
          </button>
          <button
            type="button"
            disabled={saving}
            onClick={handleSave}
            className="inline-flex h-8 items-center gap-1.5 rounded-md bg-foreground px-3.5 text-xs font-medium text-background hover:opacity-90 disabled:opacity-50"
          >
            {saving && <Loader2 size={12.5} className="animate-spin" />}
            保存配置
          </button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
