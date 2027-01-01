import { buildAroundSeqWindow } from '../lib/group-chat-search'
import { apiUrl } from '../server-base'
import { jsonHeaders, readError } from './shared'

// ---------------------------------------------------------------------------
// End-to-End Encrypted Group Chat API (host-scoped: local OR attached host)
// ---------------------------------------------------------------------------

export const GROUP_CHAT_PREFIX = 'group:'

export function makeGroupAgentParam(groupId: string): string {
  return `${GROUP_CHAT_PREFIX}${groupId}`
}

export function parseGroupChatId(agentParam: string): string {
  if (!agentParam || !agentParam.startsWith(GROUP_CHAT_PREFIX)) return ''
  return agentParam.slice(GROUP_CHAT_PREFIX.length).trim()
}

export type GroupKind = 'mesh_e2ee' | 'local_chat' | 'state_machine'
export type GroupVisibility = 'invite_only' | 'public'
export type GroupMemberRole = 'owner' | 'admin' | 'member'
export type JoinRequestStatus = 'pending' | 'approved' | 'rejected'

export type GroupView = {
  id: string
  name: string
  description: string
  visibility: GroupVisibility
  require_approval: boolean
  is_default?: boolean
  is_account_mesh_all?: boolean
  group_kind?: GroupKind
  state_machine_kind?: string | null
  target_agent_id?: string | null
  owner_node_id: string
  owner_account_id: string
  latest_seq: number
  last_summary_seq: number
  created_at: string
  updated_at: string
  member_count: number
}

export function effectiveGroupKind(group?: Pick<GroupView, 'group_kind' | 'id'> | null): GroupKind {
  if (group?.group_kind === 'local_chat' || group?.group_kind === 'state_machine' || group?.group_kind === 'mesh_e2ee') {
    return group.group_kind
  }
  if (group?.id?.startsWith('smgrp_')) return 'state_machine'
  if (group?.id?.startsWith('lgrp_')) return 'local_chat'
  return 'mesh_e2ee'
}

export function computeGroupUnreadSummary(data?: GroupListMeta): {
  loudUnread: number
  totalUnread: number
  hasMutedUnread: boolean
} {
  if (!data?.groups?.length) {
    return { loudUnread: 0, totalUnread: 0, hasMutedUnread: false }
  }
  const readSeqs = data.readSeqs ?? {}
  const mutedSet = new Set(data.mutedGroups ?? [])
  let loudUnread = 0
  let totalUnread = 0
  let hasMutedUnread = false
  for (const g of data.groups) {
    const unread = Math.max(0, (g.latest_seq ?? 0) - (readSeqs[g.id] ?? 0))
    if (unread <= 0) continue
    totalUnread += unread
    if (mutedSet.has(g.id)) {
      hasMutedUnread = true
    } else {
      loudUnread += unread
    }
  }
  return { loudUnread, totalUnread, hasMutedUnread }
}

export type GroupAvatarMemberMeta = {
  id: string
  name: string
  kind?: string
  agentId?: string
  isSelf?: boolean
}

export type GroupListMeta = {
  groups: GroupView[]
  selfNodeId: string
  selfDeviceName: string
  hubUrl: string
  readSeqs: Record<string, number>
  e2eeGroups: string[]
  pinnedGroups: string[]
  mutedGroups: string[]
  groupAvatars: Record<string, GroupAvatarMemberMeta[]>
}

export type LocalGroupPolicy = {
  speak_policy: 'mention_only' | 'manual' | 'proactive' | 'free' | string
  daily_wake_limit: number
  wakes_today: number
  wakes_date: string
  approval_timeout_secs: number
  auto_upload_exports: boolean
  custom_space_dir?: string | null
  pinned: boolean
  muted: boolean
}

export type GroupSettingsOverview = {
  group: GroupView
  policy: LocalGroupPolicy
  my_role?: 'owner' | 'admin' | 'member' | string | null
  self_node_id: string
  self_device_name: string
  has_key: boolean
  space_dir: string
  default_space_dir: string
  local_cache_files: number
  local_cache_bytes: number
  cloud_files: number
  cloud_bytes: number
}

export type GroupCacheClearResult = {
  cleared_files: number
  cleared_bytes: number
  space_dir: string
}

export type GroupMemberView = {
  group_id: string
  node_id: string
  account_id: string
  account_handle?: string | null
  device_name: string
  role: GroupMemberRole
  speak_policy: string
  online: boolean
  joined_at: string
  last_seen_at: string
}

export type GroupAgentView = {
  group_id: string
  node_id: string
  agent_id: string
  agent_name: string
  nickname?: string | null
  role: string
  device_name: string
  online: boolean
  added_by_node_id: string
  created_at: string
}

export type GroupAgentTriggerMode = 'mention_only' | 'subscribed' | 'all' | 'muted'

export type GroupSubscriptionRule =
  | { kind: 'member'; node_id: string; label?: string }
  | { kind: 'agent'; node_id: string; agent_id: string; label?: string }
  | { kind: 'any_human' }
  | { kind: 'any_agent' }
  | { kind: 'keyword'; pattern: string }
  | { kind: 'has_attachment' }

export type GroupAgentSettings = {
  group_id: string
  agent_id: string
  trigger_mode: GroupAgentTriggerMode
  reply_on_reply_to_me: boolean
  allow_silent_skip: boolean
  subscriptions: GroupSubscriptionRule[]
  cooldown_secs: number
  daily_wake_limit: number
  wakes_today: number
  wakes_date: string
  max_chain_depth: number
  updated_at: string
}

export type GroupAgentCursor = {
  group_id: string
  agent_id: string
  delivered_seq: number
  last_replied_seq: number
  seen_file_ids: string[]
  last_triggered_at: string
}

export type GroupAgentSettingsWithCursor = {
  settings: GroupAgentSettings
  cursor: GroupAgentCursor
}

export type GroupSearchContextLine = {
  seq: number
  sender: string
  sender_type: string
  body: string
  created_at: string
}

export type GroupSearchHit = {
  group_id: string
  group_name: string
  seq: number
  sender: string
  sender_type: string
  agent_id?: string | null
  body: string
  created_at: string
  file_ids: string[]
  reply_to_seq?: number | null
  context_before: GroupSearchContextLine[]
  context_after: GroupSearchContextLine[]
}

export type GroupSearchResponse = {
  total_hits: number
  searched_groups: { group_id: string; group_name: string }[]
  hits: GroupSearchHit[]
}

export type GroupJoinRequestView = {
  id: string
  group_id: string
  node_id: string
  account_id: string
  device_name: string
  message: string
  status: JoinRequestStatus
  created_at: string
  reviewed_by_node_id?: string | null
  reviewed_at?: string | null
}

export type GroupMentionInput = {
  node_id: string
  agent_id?: string | null
}

export type GroupEventView = {
  group_id: string
  seq: number
  kind: string
  sender_node_id: string
  sender_name: string
  task_id?: string | null
  body: string
  payload: Record<string, unknown>
  mentions: GroupMentionInput[]
  created_at: string
}

export type GroupFailedTurn = {
  group_id: string
  agent_id: string
  agent_name: string
  trigger_seq: number
  error: string
  attempts: number
  failed_at: string
}

export type GroupPendingTurn = {
  group_id: string
  node_id?: string | null
  agent_id: string
  agent_name: string
  trigger_seq: number
  attempts: number
  created_at: string
  last_error?: string | null
  search_count?: number
  tool_count?: number
  active_tool?: string | null
  tool_preview?: string | null
  started_at?: string | null
}

export type GroupBackgroundTask = {
  group_id: string
  agent_id: string
  agent_name: string
  session_id: string
  goal: string
  trigger_seq?: number | null
  started_at: string
}

export type GroupEventsPage = {
  groupId: string
  selfNodeId: string
  selfDeviceName: string
  hasKey: boolean
  latestSeq: number
  readSeq: number
  hasMore: boolean
  events: GroupEventView[]
  failedTurns: GroupFailedTurn[]
  pendingTurns: GroupPendingTurn[]
  backgroundTasks: GroupBackgroundTask[]
}

export type GroupInviteView = {
  groupId: string
  groupName: string
  hubUrl: string
  hasKey: boolean
  inviteUri: string
  qrSvg: string
}

export type JoinInviteOutcome = {
  groupId: string
  keyImported: boolean
  alreadyMember: boolean
  joinRequest?: GroupJoinRequestView | null
}

export async function listGroups(scope?: 'mine' | 'public'): Promise<GroupListMeta> {
  const qs = scope === 'public' ? '?scope=public' : ''
  const response = await fetch(apiUrl(`/api/groups${qs}`), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (response.status === 404 || response.status === 502) {
    return {
      groups: [],
      selfNodeId: '',
      selfDeviceName: '',
      hubUrl: '',
      readSeqs: {},
      e2eeGroups: [],
      pinnedGroups: [],
      mutedGroups: [],
      groupAvatars: {},
    }
  }
  if (!response.ok) throw new Error(await readError(response, '读取群聊列表失败'))
  const body = (await response.json()) as Record<string, unknown>
  const rawReadSeqs =
    body.read_seqs && typeof body.read_seqs === 'object'
      ? (body.read_seqs as Record<string, number>)
      : {}
  const rawAvatars =
    body.group_avatars && typeof body.group_avatars === 'object'
      ? (body.group_avatars as Record<string, unknown>)
      : {}
  const groupAvatars: Record<string, GroupAvatarMemberMeta[]> = {}
  for (const [gid, rawArr] of Object.entries(rawAvatars)) {
    if (!Array.isArray(rawArr)) continue
    const items: GroupAvatarMemberMeta[] = []
    for (const entry of rawArr) {
      if (!entry || typeof entry !== 'object') continue
      const row = entry as Record<string, unknown>
      const id = typeof row.id === 'string' ? row.id.trim() : ''
      if (!id) continue
      const name = typeof row.name === 'string' && row.name.trim() ? row.name.trim() : id
      const agentId =
        typeof row.agent_id === 'string' && row.agent_id.trim() ? row.agent_id.trim() : undefined
      const kind = typeof row.kind === 'string' ? row.kind : undefined
      const isSelf = row.is_self === true ? true : undefined
      items.push({ id, name, kind, agentId, isSelf })
    }
    groupAvatars[gid] = items
  }
  return {
    groups: Array.isArray(body.groups) ? (body.groups as GroupView[]) : [],
    selfNodeId: typeof body.self_node_id === 'string' ? body.self_node_id : '',
    selfDeviceName: typeof body.self_device_name === 'string' ? body.self_device_name : '',
    hubUrl: typeof body.hub_url === 'string' ? body.hub_url : '',
    readSeqs: rawReadSeqs,
    e2eeGroups: Array.isArray(body.e2ee_groups) ? (body.e2ee_groups as string[]) : [],
    pinnedGroups: Array.isArray(body.pinned_groups) ? (body.pinned_groups as string[]) : [],
    mutedGroups: Array.isArray(body.muted_groups) ? (body.muted_groups as string[]) : [],
    groupAvatars,
  }
}

export async function createGroup(input: {
  name: string
  description?: string
  visibility?: GroupVisibility
  requireApproval?: boolean
  groupKind?: GroupKind
  stateMachineKind?: string
  targetAgentId?: string
  initialAgentIds?: string[]
}): Promise<GroupView> {
  const response = await fetch(apiUrl('/api/groups'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({
      name: input.name.trim(),
      description: (input.description ?? '').trim(),
      visibility: input.visibility ?? 'invite_only',
      require_approval: input.requireApproval ?? true,
      ...(input.groupKind ? { group_kind: input.groupKind } : {}),
      ...(input.stateMachineKind ? { state_machine_kind: input.stateMachineKind } : {}),
      ...(input.targetAgentId ? { target_agent_id: input.targetAgentId } : {}),
      ...(input.initialAgentIds && input.initialAgentIds.length > 0
        ? { initial_agent_ids: input.initialAgentIds }
        : {}),
    }),
  })
  if (!response.ok) throw new Error(await readError(response, '创建群聊失败'))
  return (await response.json()) as GroupView
}

export async function getGroupEvents(
  groupId: string,
  afterSeq = 0,
  limit = 200,
  beforeSeq?: number,
  aroundSeq?: number,
): Promise<GroupEventsPage> {
  const params = new URLSearchParams({
    limit: String(limit),
  })
  if (typeof aroundSeq === 'number' && Number.isFinite(aroundSeq) && aroundSeq > 0) {
    const win = buildAroundSeqWindow(aroundSeq, limit)
    params.set('after_seq', String(win.afterSeq))
    params.set('before_seq', String(win.beforeSeq))
    params.set('around_seq', String(Math.floor(aroundSeq)))
  } else {
    params.set('after_seq', String(Math.max(0, afterSeq)))
    if (typeof beforeSeq === 'number' && beforeSeq > 0) {
      params.set('before_seq', String(beforeSeq))
    }
  }
  const response = await fetch(
    apiUrl(`/api/groups/${encodeURIComponent(groupId)}/events?${params.toString()}`),
    { headers: jsonHeaders, cache: 'no-store' },
  )
  if (!response.ok) throw new Error(await readError(response, '读取群消息失败'))
  const body = (await response.json()) as Record<string, unknown>
  return {
    groupId: typeof body.group_id === 'string' ? body.group_id : groupId,
    selfNodeId: typeof body.self_node_id === 'string' ? body.self_node_id : '',
    selfDeviceName: typeof body.self_device_name === 'string' ? body.self_device_name : '',
    hasKey: body.has_key === true,
    latestSeq: typeof body.latest_seq === 'number' ? body.latest_seq : 0,
    readSeq: typeof body.read_seq === 'number' ? body.read_seq : 0,
    hasMore: body.has_more === true,
    events: Array.isArray(body.events) ? (body.events as GroupEventView[]) : [],
    failedTurns: Array.isArray(body.failed_turns) ? (body.failed_turns as GroupFailedTurn[]) : [],
    pendingTurns: Array.isArray(body.pending_turns) ? (body.pending_turns as GroupPendingTurn[]) : [],
    backgroundTasks: Array.isArray(body.background_tasks)
      ? (body.background_tasks as GroupBackgroundTask[])
      : [],
  }
}

export async function stopGroupAgent(
  groupId: string,
  agentId: string,
  sessionId?: string,
): Promise<{ ok: boolean; stopped: boolean }> {
  const response = await fetch(
    apiUrl(
      `/api/groups/${encodeURIComponent(groupId)}/agents/${encodeURIComponent(agentId)}/stop`,
    ),
    {
      method: 'POST',
      headers: { ...jsonHeaders, 'content-type': 'application/json' },
      body: JSON.stringify(sessionId ? { session_id: sessionId } : {}),
    },
  )
  if (!response.ok) throw new Error(await readError(response, '停止智能体任务失败'))
  const body = (await response.json()) as Record<string, unknown>
  return {
    ok: body.ok === true,
    stopped: body.stopped === true,
  }
}

export async function retryGroupEvent(
  groupId: string,
  seq: number,
  agentId?: string,
): Promise<{ ok: boolean; seq: number; retriedAgents: string[] }> {
  const response = await fetch(
    apiUrl(`/api/groups/${encodeURIComponent(groupId)}/events/${seq}/retry`),
    {
      method: 'POST',
      headers: { ...jsonHeaders, 'content-type': 'application/json' },
      body: JSON.stringify(agentId ? { agent_id: agentId } : {}),
    },
  )
  if (!response.ok) throw new Error(await readError(response, '重试智能体回复失败'))
  const body = (await response.json()) as Record<string, unknown>
  return {
    ok: body.ok === true,
    seq: typeof body.seq === 'number' ? body.seq : seq,
    retriedAgents: Array.isArray(body.retried_agents)
      ? body.retried_agents.filter((x): x is string => typeof x === 'string')
      : [],
  }
}

export async function postGroupMessage(
  groupId: string,
  bodyText: string,
  mentions: GroupMentionInput[] = [],
  payload: Record<string, unknown> = {},
): Promise<GroupEventView> {
  const response = await fetch(apiUrl(`/api/groups/${encodeURIComponent(groupId)}/events`), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({
      kind: 'message',
      body: bodyText,
      payload,
      mentions,
    }),
  })
  if (!response.ok) throw new Error(await readError(response, '发送群消息失败'))
  return (await response.json()) as GroupEventView
}

export async function markGroupRead(groupId: string, seq: number): Promise<number> {
  const response = await fetch(apiUrl(`/api/groups/${encodeURIComponent(groupId)}/read`), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({ seq }),
  })
  if (!response.ok) return seq
  const body = (await response.json().catch(() => null)) as { read_seq?: number } | null
  return typeof body?.read_seq === 'number' ? body.read_seq : seq
}

export async function getGroupInvite(groupId: string): Promise<GroupInviteView> {
  const response = await fetch(apiUrl(`/api/groups/${encodeURIComponent(groupId)}/invite`), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) throw new Error(await readError(response, '生成群邀请链接失败'))
  const body = (await response.json()) as Record<string, unknown>
  return {
    groupId: typeof body.group_id === 'string' ? body.group_id : groupId,
    groupName: typeof body.group_name === 'string' ? body.group_name : '',
    hubUrl: typeof body.hub_url === 'string' ? body.hub_url : '',
    hasKey: body.has_key === true,
    inviteUri: typeof body.invite_uri === 'string' ? body.invite_uri : '',
    qrSvg: typeof body.qr_svg === 'string' ? body.qr_svg : '',
  }
}

export async function joinGroupByInvite(uri: string, message = ''): Promise<JoinInviteOutcome> {
  const response = await fetch(apiUrl('/api/groups/join-invite'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({ uri: uri.trim(), message: message.trim() }),
  })
  if (!response.ok) throw new Error(await readError(response, '加入群聊失败'))
  const body = (await response.json()) as Record<string, unknown>
  return {
    groupId: typeof body.group_id === 'string' ? body.group_id : '',
    keyImported: body.key_imported === true,
    alreadyMember: body.already_member === true,
    joinRequest: (body.join_request as GroupJoinRequestView | null | undefined) ?? null,
  }
}

export async function importGroupKey(groupId: string, key: string): Promise<void> {
  const response = await fetch(apiUrl(`/api/groups/${encodeURIComponent(groupId)}/key`), {
    method: 'PUT',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({ key: key.trim() }),
  })
  if (!response.ok) throw new Error(await readError(response, '导入群密钥失败'))
}

export async function listGroupMembers(groupId: string): Promise<GroupMemberView[]> {
  const response = await fetch(apiUrl(`/api/groups/${encodeURIComponent(groupId)}/members`), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) throw new Error(await readError(response, '读取群成员失败'))
  const body = (await response.json()) as { members?: GroupMemberView[] }
  return Array.isArray(body.members) ? body.members : []
}

export async function removeGroupMember(groupId: string, nodeId: string): Promise<void> {
  const response = await fetch(
    apiUrl(`/api/groups/${encodeURIComponent(groupId)}/members/${encodeURIComponent(nodeId)}`),
    { method: 'DELETE', headers: jsonHeaders },
  )
  if (!response.ok) throw new Error(await readError(response, '移除成员失败'))
}

export type GroupVoiceTransport = 'local' | 'p2p_direct' | 'p2p_relay' | 'connecting'

export type GroupVoiceParticipantView = {
  participant_id: string
  node_id: string
  account_id?: string | null
  display_name: string
  kind: 'human' | 'agent'
  agent_id?: string | null
  status: 'joined' | 'ringing' | 'declined'
  muted: boolean
  speaking: boolean
  level: number
  transport: GroupVoiceTransport
  rtt_ms?: number | null
  is_self: boolean
}

export type GroupScreenShareState = {
  sharer_node_id: string
  sharer_account_id?: string | null
  sharer_name: string
  sharer_client_id?: string | null
  width: number
  height: number
  codec: number
  started_at: string
}

export type GroupVoiceRoomSnapshot = {
  group_id: string
  group_name: string
  room_id: string
  initiator_node_id: string
  initiator_account_id?: string | null
  initiator_name: string
  started_at: string
  max_participants: number
  e2ee_enabled: boolean
  joined_count: number
  self_joined: boolean
  self_ringing: boolean
  participants: GroupVoiceParticipantView[]
  screen_share?: GroupScreenShareState | null
}

export type GroupVoiceLevelView = {
  participant_id: string
  speaking: boolean
  level: number
  transport: GroupVoiceTransport
  rtt_ms?: number | null
}

export type IncomingVoiceCallPayload = {
  call_id: string
  kind?: 'hub' | 'group'
  agent_id: string
  agent_name: string
  session_id: string
  reason: string
  opening_line?: string
  urgency?: 'normal' | 'urgent'
  status: 'ringing' | 'answered' | 'declined' | 'missed' | 'cancelled'
  group_id?: string | null
  group_name?: string | null
  room_id?: string | null
  participant_count?: number | null
}

export async function listActiveGroupVoiceRooms(): Promise<GroupVoiceRoomSnapshot[]> {
  const response = await fetch(apiUrl('/api/groups/voice/active'), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) return []
  const body = (await response.json()) as { rooms?: GroupVoiceRoomSnapshot[] }
  return Array.isArray(body.rooms) ? body.rooms : []
}

export async function getGroupVoiceRoom(groupId: string): Promise<GroupVoiceRoomSnapshot | null> {
  const response = await fetch(apiUrl(`/api/groups/${encodeURIComponent(groupId)}/voice/room`), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) return null
  const body = (await response.json()) as { room?: GroupVoiceRoomSnapshot | null }
  return body.room ?? null
}

export async function startGroupVoiceCall(
  groupId: string,
  invitedAccountIds: string[] = [],
  invitedNodeIds: string[] = [],
): Promise<GroupVoiceRoomSnapshot> {
  const response = await fetch(apiUrl(`/api/groups/${encodeURIComponent(groupId)}/voice/start`), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({
      invited_account_ids: invitedAccountIds,
      invited_node_ids: invitedNodeIds,
    }),
  })
  if (!response.ok) throw new Error(await readError(response, '发起群语音通话失败'))
  const body = (await response.json()) as { room: GroupVoiceRoomSnapshot }
  return body.room
}

export async function inviteGroupVoiceMembers(
  groupId: string,
  invitedAccountIds: string[],
  invitedNodeIds: string[] = [],
): Promise<GroupVoiceRoomSnapshot> {
  const response = await fetch(apiUrl(`/api/groups/${encodeURIComponent(groupId)}/voice/invite`), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({
      invited_account_ids: invitedAccountIds,
      invited_node_ids: invitedNodeIds,
    }),
  })
  if (!response.ok) throw new Error(await readError(response, '邀请成员失败'))
  const body = (await response.json()) as { room: GroupVoiceRoomSnapshot }
  return body.room
}

export async function declineGroupVoiceCall(groupId: string): Promise<void> {
  await fetch(apiUrl(`/api/groups/${encodeURIComponent(groupId)}/voice/decline`), {
    method: 'POST',
    headers: jsonHeaders,
  })
}

export async function leaveGroupVoiceCall(groupId: string): Promise<void> {
  await fetch(apiUrl(`/api/groups/${encodeURIComponent(groupId)}/voice/leave`), {
    method: 'POST',
    headers: jsonHeaders,
  })
}

export async function getGroupSettings(groupId: string): Promise<GroupSettingsOverview> {
  const response = await fetch(apiUrl(`/api/groups/${encodeURIComponent(groupId)}/settings`), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) throw new Error(await readError(response, '读取群设置失败'))
  return (await response.json()) as GroupSettingsOverview
}

export async function updateGroup(
  groupId: string,
  patch: {
    name?: string
    description?: string
    visibility?: 'private' | 'public'
    require_approval?: boolean
  },
): Promise<GroupView> {
  const response = await fetch(apiUrl(`/api/groups/${encodeURIComponent(groupId)}`), {
    method: 'PATCH',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify(patch),
  })
  if (!response.ok) throw new Error(await readError(response, '更新群设置失败'))
  return (await response.json()) as GroupView
}

export async function updateGroupPolicy(
  groupId: string,
  policy: LocalGroupPolicy,
): Promise<LocalGroupPolicy> {
  const response = await fetch(apiUrl(`/api/groups/${encodeURIComponent(groupId)}/policy`), {
    method: 'PUT',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify(policy),
  })
  if (!response.ok) throw new Error(await readError(response, '保存本机偏好失败'))
  return (await response.json()) as LocalGroupPolicy
}

export async function clearGroupCache(groupId: string): Promise<GroupCacheClearResult> {
  const response = await fetch(
    apiUrl(`/api/groups/${encodeURIComponent(groupId)}/cache/clear`),
    { method: 'POST', headers: jsonHeaders },
  )
  if (!response.ok) throw new Error(await readError(response, '清理本机缓存失败'))
  return (await response.json()) as GroupCacheClearResult
}

export async function leaveGroup(groupId: string): Promise<void> {
  const response = await fetch(apiUrl(`/api/groups/${encodeURIComponent(groupId)}/leave`), {
    method: 'POST',
    headers: jsonHeaders,
  })
  if (!response.ok) throw new Error(await readError(response, '退出群聊失败'))
}

export async function deleteGroup(groupId: string): Promise<void> {
  const response = await fetch(apiUrl(`/api/groups/${encodeURIComponent(groupId)}`), {
    method: 'DELETE',
    headers: jsonHeaders,
  })
  if (!response.ok) throw new Error(await readError(response, '解散群聊失败'))
}

export async function listGroupAgents(groupId: string): Promise<GroupAgentView[]> {
  const response = await fetch(apiUrl(`/api/groups/${encodeURIComponent(groupId)}/agents`), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (response.status === 404 || response.status === 502) return []
  if (!response.ok) throw new Error(await readError(response, '读取群智能体失败'))
  const body = (await response.json()) as { agents?: GroupAgentView[] }
  return Array.isArray(body.agents) ? body.agents : []
}

export async function addGroupAgent(
  groupId: string,
  input: { agentId: string; agentName?: string; nickname?: string; role?: string },
): Promise<GroupAgentView> {
  const response = await fetch(apiUrl(`/api/groups/${encodeURIComponent(groupId)}/agents`), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({
      agent_id: input.agentId,
      ...(input.agentName ? { agent_name: input.agentName } : {}),
      ...(input.nickname ? { nickname: input.nickname } : {}),
      ...(input.role ? { role: input.role } : {}),
    }),
  })
  if (!response.ok) throw new Error(await readError(response, '添加群智能体失败'))
  return (await response.json()) as GroupAgentView
}

export async function updateGroupAgent(
  groupId: string,
  nodeId: string,
  agentId: string,
  input: { nickname?: string; role?: string; agentName?: string },
): Promise<GroupAgentView> {
  const response = await fetch(
    apiUrl(
      `/api/groups/${encodeURIComponent(groupId)}/agents/${encodeURIComponent(nodeId)}/${encodeURIComponent(agentId)}`,
    ),
    {
      method: 'PATCH',
      headers: { ...jsonHeaders, 'content-type': 'application/json' },
      body: JSON.stringify({
        ...(input.nickname !== undefined ? { nickname: input.nickname } : {}),
        ...(input.role !== undefined ? { role: input.role } : {}),
        ...(input.agentName !== undefined ? { agent_name: input.agentName } : {}),
      }),
    },
  )
  if (!response.ok) throw new Error(await readError(response, '更新群智能体资料失败'))
  return (await response.json()) as GroupAgentView
}

export async function listGroupAgentSettings(
  groupId: string,
): Promise<GroupAgentSettingsWithCursor[]> {
  const response = await fetch(
    apiUrl(`/api/groups/${encodeURIComponent(groupId)}/agent-settings`),
    { headers: jsonHeaders, cache: 'no-store' },
  )
  if (response.status === 404 || response.status === 502) return []
  if (!response.ok) throw new Error(await readError(response, '读取群智能体触发配置失败'))
  const body = (await response.json()) as { items?: GroupAgentSettingsWithCursor[] }
  return Array.isArray(body.items) ? body.items : []
}

export async function getGroupAgentSettings(
  groupId: string,
  agentId: string,
): Promise<GroupAgentSettingsWithCursor> {
  const response = await fetch(
    apiUrl(
      `/api/groups/${encodeURIComponent(groupId)}/agents/${encodeURIComponent(agentId)}/settings`,
    ),
    { headers: jsonHeaders, cache: 'no-store' },
  )
  if (!response.ok) throw new Error(await readError(response, '读取智能体订阅配置失败'))
  return (await response.json()) as GroupAgentSettingsWithCursor
}

export async function putGroupAgentSettings(
  groupId: string,
  agentId: string,
  settings: GroupAgentSettings,
): Promise<GroupAgentSettingsWithCursor> {
  const response = await fetch(
    apiUrl(
      `/api/groups/${encodeURIComponent(groupId)}/agents/${encodeURIComponent(agentId)}/settings`,
    ),
    {
      method: 'PUT',
      headers: { ...jsonHeaders, 'content-type': 'application/json' },
      body: JSON.stringify(settings),
    },
  )
  if (!response.ok) throw new Error(await readError(response, '保存智能体订阅配置失败'))
  return (await response.json()) as GroupAgentSettingsWithCursor
}

export async function searchGroupMessages(
  groupId: string,
  input: {
    q?: string
    senders?: string[]
    senderType?: 'agent' | 'human' | 'all'
    since?: string
    until?: string
    hasFiles?: boolean
    contextLines?: number
    limit?: number
  },
): Promise<GroupSearchResponse> {
  const params = new URLSearchParams()
  if (input.q?.trim()) params.set('q', input.q.trim())
  if (input.senders && input.senders.length > 0) params.set('senders', input.senders.join(','))
  if (input.senderType) params.set('sender_type', input.senderType)
  if (input.since?.trim()) params.set('since', input.since.trim())
  if (input.until?.trim()) params.set('until', input.until.trim())
  if (input.hasFiles !== undefined) params.set('has_files', String(input.hasFiles))
  if (input.contextLines !== undefined) params.set('context_lines', String(input.contextLines))
  if (input.limit !== undefined) params.set('limit', String(input.limit))
  const response = await fetch(
    apiUrl(`/api/groups/${encodeURIComponent(groupId)}/search?${params.toString()}`),
    { headers: jsonHeaders, cache: 'no-store' },
  )
  if (!response.ok) throw new Error(await readError(response, '搜索群聊天记录失败'))
  return (await response.json()) as GroupSearchResponse
}

export async function removeGroupAgent(
  groupId: string,
  nodeId: string,
  agentId: string,
): Promise<void> {
  const response = await fetch(
    apiUrl(
      `/api/groups/${encodeURIComponent(groupId)}/agents/${encodeURIComponent(nodeId)}/${encodeURIComponent(agentId)}`,
    ),
    { method: 'DELETE', headers: jsonHeaders },
  )
  if (!response.ok) throw new Error(await readError(response, '移出群智能体失败'))
}

export async function listGroupJoinRequests(groupId: string): Promise<GroupJoinRequestView[]> {
  const response = await fetch(
    apiUrl(`/api/groups/${encodeURIComponent(groupId)}/join-requests`),
    { headers: jsonHeaders, cache: 'no-store' },
  )
  if (response.status === 403 || response.status === 502) return []
  if (!response.ok) throw new Error(await readError(response, '读取入群申请失败'))
  const body = (await response.json()) as { requests?: GroupJoinRequestView[] }
  return Array.isArray(body.requests) ? body.requests : []
}

export async function reviewGroupJoinRequest(
  groupId: string,
  requestId: string,
  approve: boolean,
  role: GroupMemberRole = 'member',
): Promise<GroupJoinRequestView> {
  const response = await fetch(
    apiUrl(
      `/api/groups/${encodeURIComponent(groupId)}/join-requests/${encodeURIComponent(requestId)}/review`,
    ),
    {
      method: 'POST',
      headers: { ...jsonHeaders, 'content-type': 'application/json' },
      body: JSON.stringify({ approve, role }),
    },
  )
  if (!response.ok) throw new Error(await readError(response, '审核入群申请失败'))
  return (await response.json()) as GroupJoinRequestView
}

export type GroupFileView = {
  id: string
  group_id: string
  uploader_node_id: string
  uploader_name: string
  file_name: string
  mime_type: string
  size_bytes: number
  sha256: string
  storage_backend: string
  message_seq?: number | null
  created_at: string
  is_image: boolean
  encrypted: boolean
  locked: boolean
}

export type GroupFilesPage = {
  groupId: string
  storageBackend: string
  files: GroupFileView[]
}

export function groupFileContentUrl(
  groupId: string,
  fileId: string,
  download = false,
): string {
  const qs = download ? '?download=true' : ''
  return apiUrl(
    `/api/groups/${encodeURIComponent(groupId)}/files/${encodeURIComponent(fileId)}/content${qs}`,
  )
}

export async function listGroupFiles(
  groupId: string,
  limit = 200,
): Promise<GroupFilesPage> {
  const response = await fetch(
    apiUrl(`/api/groups/${encodeURIComponent(groupId)}/files?limit=${limit}`),
    { headers: jsonHeaders, cache: 'no-store' },
  )
  if (response.status === 404 || response.status === 502) {
    return { groupId, storageBackend: 'local', files: [] }
  }
  if (!response.ok) throw new Error(await readError(response, '读取群空间文件失败'))
  const body = (await response.json()) as Record<string, unknown>
  return {
    groupId: typeof body.group_id === 'string' ? body.group_id : groupId,
    storageBackend:
      typeof body.storage_backend === 'string' ? body.storage_backend : 'local',
    files: Array.isArray(body.files) ? (body.files as GroupFileView[]) : [],
  }
}

export async function uploadGroupFile(
  groupId: string,
  file: File,
  messageSeq?: number,
): Promise<GroupFileView> {
  const params = new URLSearchParams({
    name: file.name || 'file.bin',
    mime: file.type || 'application/octet-stream',
  })
  if (typeof messageSeq === 'number' && messageSeq > 0) {
    params.set('message_seq', String(messageSeq))
  }
  const response = await fetch(
    apiUrl(`/api/groups/${encodeURIComponent(groupId)}/files?${params.toString()}`),
    {
      method: 'POST',
      headers: {
        'content-type': file.type || 'application/octet-stream',
      },
      body: file,
    },
  )
  if (!response.ok) throw new Error(await readError(response, '上传群文件失败'))
  return (await response.json()) as GroupFileView
}

export async function deleteGroupFile(
  groupId: string,
  fileId: string,
): Promise<void> {
  const response = await fetch(
    apiUrl(
      `/api/groups/${encodeURIComponent(groupId)}/files/${encodeURIComponent(fileId)}`,
    ),
    { method: 'DELETE', headers: jsonHeaders },
  )
  if (!response.ok) throw new Error(await readError(response, '删除群文件失败'))
}

export type GroupFilePreviewSheet = {
  name: string
  rows: string[][]
  total_rows: number
  truncated?: boolean
}

export type GroupFilePreviewDocxBlock =
  | { type: 'heading'; level: number; text: string }
  | { type: 'paragraph'; text: string }
  | { type: 'table'; rows: string[][] }

export type GroupFilePreviewPptxSlide = {
  index: number
  title: string
  bullets: string[]
}

export type GroupFilePreviewArchiveEntry = {
  path: string
  name: string
  is_dir: boolean
  size: number
}

export type GroupFilePreviewResponse = {
  kind: 'image' | 'pdf' | 'office' | 'markdown' | 'html' | 'text' | 'archive' | 'binary' | 'error'
  file: GroupFileView
  text?: string
  language?: string
  truncated?: boolean
  error?: string
  entries?: GroupFilePreviewArchiveEntry[]
  office?:
    | { kind: 'xlsx'; sheets: GroupFilePreviewSheet[] }
    | { kind: 'docx'; blocks: GroupFilePreviewDocxBlock[] }
    | { kind: 'pptx'; slides: GroupFilePreviewPptxSlide[] }
}

export async function getGroupFilePreview(
  groupId: string,
  fileId: string,
): Promise<GroupFilePreviewResponse> {
  const response = await fetch(
    apiUrl(
      `/api/groups/${encodeURIComponent(groupId)}/files/${encodeURIComponent(fileId)}/preview`,
    ),
    { headers: jsonHeaders, cache: 'no-store' },
  )
  if (!response.ok) throw new Error(await readError(response, '读取文件预览失败'))
  return (await response.json()) as GroupFilePreviewResponse
}

