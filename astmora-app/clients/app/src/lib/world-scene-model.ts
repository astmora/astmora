import { classifyCommandRisks, type StepRiskFlag } from './process-step.ts'

export type WorldWorkerStatus = 'working' | 'approval' | 'idle' | 'error'

export type WorldWorkerAccessory = 'headphones' | 'glasses' | 'visor' | 'crown' | 'cap' | 'none'

export type WorldApprovalLike = {
  id: string
  agent_id: string
  session_id: string
  tool_name: string
  risk: 'low' | 'medium' | 'high' | 'critical' | string
  reason: string
  summary: string
  approval_key?: string
  created_at?: string
  source?: string
  category?: string
  title?: string
  flow?: string
  stage_index?: number
  stage_total?: number
  stage_label?: string
  details?: Record<string, unknown> | null
  allowed_decisions?: Array<'allow_once' | 'allow_session' | 'allow_project' | 'downgrade' | 'deny'>
  downgrade_label?: string
  gatekeeper_state?: string
  hub_summary?: string | null
  hub_recommendation?: string | null
  resolved_by?: string | null
}

export type WorldWorkerRoleCategory = 'hub' | 'engineering' | 'product' | 'data' | 'media' | 'general'

export type WorldWorker = {
  key: string
  agentId: string
  sessionId: string
  name: string
  badge: string
  roleLabel: string
  roleCategory?: WorldWorkerRoleCategory
  projectSlug: string
  roomId: string
  status: WorldWorkerStatus
  shirtColor: string
  skinColor: string
  hairColor: string
  accessory?: WorldWorkerAccessory
  isHubCommander?: boolean
  taskTitle: string
  liveTool?: string
  liveToolRisks?: StepRiskFlag[]
  approval?: WorldApprovalLike
  model?: string
  updatedAt?: string
  x: number
  z: number
  facingYaw: number
}

export type WorldRoom = {
  id: string
  name: string
  workerCount: number
  workingCount: number
  approvalCount: number
  openIssues: number
  x: number
  z: number
  width: number
  depth: number
  accentColor: string
  isHub?: boolean
}

export type WorldRack = {
  id: string
  name: string
  online: boolean
  kind: string
  x: number
  z: number
}

export type WorldLink = {
  id: string
  from: { x: number; z: number }
  to: { x: number; z: number }
  kind: 'tool' | 'relay' | 'approval' | 'heartbeat'
  color: string
}

export type WorldFeedItem = {
  id: string
  ts: string
  category: 'chat' | 'tool' | 'approval' | 'system'
  actor: string
  agentId?: string
  sessionId?: string
  text: string
  tone: 'ok' | 'warn' | 'info' | 'danger'
}

export type WorldTaskBrief = {
  id: string
  code: string
  title: string
  status: string
  approvalState?: string
  priority?: string
  ownerAgentId: string
  ownerName: string
  projectSlug: string
  updatedAt?: string
}

export type WorldTaskSummary = {
  total: number
  running: number
  queued: number
  blocked: number
  review: number
  pendingApproval: number
  needsAttention: number
  done: number
}

export type WorldTelemetry = {
  totalWorkers: number
  workingCount: number
  approvalCount: number
  errorCount: number
  projectCount: number
  onlineDevices: number
  totalDevices: number
  openIssues: number
  evolutionCommitted24h: number
  activeRuns: number
  totalModelCalls24h: number
  taskSummary?: WorldTaskSummary
}

export type WorldSnapshot = {
  mode: 'live' | 'demo'
  rooms: WorldRoom[]
  workers: WorldWorker[]
  racks: WorldRack[]
  links: WorldLink[]
  feed: WorldFeedItem[]
  tasks?: WorldTaskBrief[]
  telemetry: WorldTelemetry
}

export type LiveOverviewProjectLike = {
  slug?: string
  project_id?: string | null
  name?: string
  open_issue_count?: number
  active_issue_count?: number
}

export type LiveOverviewRunLike = {
  id?: string
  kind?: string
  project_slug?: string
  project_name?: string
  agent_id: string
  agent_name?: string
  agent_category?: string
  model?: string
  session_id?: string | null
  title?: string
  goal?: string | null
  last_tool?: string | null
  last_tool_status?: string | null
  last_trace_at?: string | null
  updated_at?: string
}

export type LiveOverviewAgentLike = {
  id: string
  name?: string
  nickname?: string | null
  category?: string
  model?: string
  owned_projects?: string[]
  running?: boolean
  active_sessions?: Array<{
    id: string
    goal?: string | null
    updated_at?: string
    last_tool?: string | null
    last_tool_status?: string | null
    last_trace_at?: string | null
  }>
}

export type LiveOverviewLike = {
  default_model?: string
  projects?: LiveOverviewProjectLike[]
  live_runs?: LiveOverviewRunLike[]
  agents?: LiveOverviewAgentLike[]
  llm_health?: {
    models?: Array<{
      total_24h?: number
    }>
  }
  evolution?: {
    last_24h?: {
      committed?: number
    }
  }
  activity_feed?: Array<{
    id?: string
    kind?: string
    project_slug?: string | null
    actor?: string
    verb?: string
    title?: string
    note?: string
    ts?: string
    tone?: string
  }>
}

export type LiveAgentLike = {
  id: string
  name?: string
  nickname?: string
  status?: string
  category?: string
  ownedProjects?: string[]
  model?: string
  roleName?: string
  updatedAt?: string
}

export type LiveDeviceLike = {
  id: string
  kind?: string
  name?: string
  online?: boolean
}

export type LiveTaskCountsLike = {
  total?: number
  queued?: number
  running?: number
  blocked?: number
  review?: number
  done?: number
  cancelled?: number
  needs_attention?: number
  pending_approval?: number
}

export type LiveTaskItemLike = {
  id: string
  code?: string
  title: string
  status: string
  priority?: string
  approval_state?: string
  owner_agent_id?: string
  updated_at?: string
}

export type BuildLiveWorldInput = {
  overview?: LiveOverviewLike | null
  agents?: LiveAgentLike[]
  approvals?: WorldApprovalLike[]
  devices?: LiveDeviceLike[]
  tasks?: {
    counts?: LiveTaskCountsLike | null
    items?: LiveTaskItemLike[]
  } | null
}

const ROOM_ACCENTS = ['#c8963e', '#5b7c8d', '#6b7d6e', '#82738c', '#8c7662', '#5f7382'] as const
const SHIRT_PALETTE = ['#2c4a6e', '#3a5a52', '#4c4666', '#5e4b40', '#334155', '#475569'] as const
const HUB_HERO_SHIRT = '#0f766e'
const SKIN_PALETTE = ['#f1c27d', '#e0ac69', '#f5cfa0', '#c68642'] as const
const HAIR_PALETTE = ['#1f2937', '#3b2f2f', '#5c4033', '#2d3748', '#4a3728'] as const

function pickShirtColor(agentId: string): string {
  return agentId === 'intelligence-hub' ? HUB_HERO_SHIRT : pickPalette(SHIRT_PALETTE, agentId)
}

function hashCode(input: string): number {
  let h = 2166136261
  for (let i = 0; i < input.length; i += 1) {
    h ^= input.charCodeAt(i)
    h = Math.imul(h, 16777619)
  }
  return h >>> 0
}

function pickPalette<T>(arr: readonly T[], seed: string): T {
  return arr[hashCode(seed) % arr.length]
}

const DEFAULT_ACCESSORIES: readonly WorldWorkerAccessory[] = ['headphones', 'glasses', 'cap', 'none']

export function resolveWorkerRoleCategory(
  agentId: string,
  category?: string,
): WorldWorkerRoleCategory {
  const cat = (category ?? '').trim().toLowerCase()
  if (agentId === 'intelligence-hub' || cat === 'meta' || cat === 'hub') return 'hub'
  if (cat === 'engineering' || cat === 'code' || cat === 'infra' || cat === 'ops') return 'engineering'
  if (cat === 'product' || cat === 'qa' || cat === 'experience') return 'product'
  if (cat === 'data' || cat === 'analytics') return 'data'
  if (cat === 'media' || cat === 'creative' || cat === 'design') return 'media'
  return 'general'
}

export function pickWorkerAccessory(agentId: string, category?: string): WorldWorkerAccessory {
  const cat = (category ?? '').trim().toLowerCase()
  if (agentId === 'intelligence-hub' || cat === 'meta' || cat === 'hub') return 'crown'
  if (cat === 'media') return 'headphones'
  if (cat === 'data') return 'visor'
  if (cat === 'product') return 'glasses'
  return pickPalette(DEFAULT_ACCESSORIES, agentId)
}

export function makeWorkerBadge(name: string, agentId: string): string {
  const source = (name || agentId).trim()
  if (!source) return 'AG'
  const cleaned = source.replace(/^\[[^\]]+\]\s*/, '').trim() || source
  const firstChar = cleaned.charAt(0)
  if (/[\u4e00-\u9fff]/.test(firstChar)) {
    const cjk = Array.from(cleaned).filter((ch) => /[\u4e00-\u9fffA-Za-z0-9]/.test(ch))
    if (cjk.length >= 2) return `${cjk[0]}${cjk[1]}`.toUpperCase()
    if (cjk.length === 1) return cjk[0].toUpperCase()
  }
  const tokens = cleaned
    .split(/[\s_.:/-]+/)
    .map((part) => part.replace(/[^A-Za-z0-9]/g, ''))
    .filter(Boolean)
  if (tokens.length >= 2) {
    return `${tokens[0].charAt(0)}${tokens[1].charAt(0)}`.toUpperCase()
  }
  if (tokens.length === 1 && tokens[0].length >= 2) {
    return tokens[0].slice(0, 2).toUpperCase()
  }
  const fallback = agentId.replace(/[^A-Za-z0-9]/g, '').toUpperCase()
  return (fallback.slice(0, 2) || 'AG').padEnd(2, 'G')
}

function normalizeSlug(raw: string | undefined | null): string {
  return (raw ?? '')
    .trim()
    .replace(/^projects\//, '')
    .replace(/[/\\]+$/, '')
    .toLowerCase()
}

const DESK_SPACING_X = 2.55
const HUB_DESK_SPACING_X = 3.15
const DESK_SPACING_Z = 2.45
const ROOM_PAD_X = 1.25
const HUB_ROOM_PAD_X = 1.55
const ROOM_PAD_Z = 1.25
const MAX_DESKS_PER_ROW = 3
const MAX_ROOMS_PER_ROW = 4
const ROOM_GAP_X = 1.3
const ROOM_GAP_Z = 1.55
const PROMENADE_HALF_WIDTH = 2.6

function placeWorkersGrid(
  room: WorldRoom,
  list: WorldWorker[],
  facingYaw: number,
  markFirstAsCommander = false,
): void {
  const cols = Math.min(MAX_DESKS_PER_ROW, Math.max(1, list.length))
  const rows = Math.ceil(Math.max(1, list.length) / cols)
  const spacingX = room.isHub ? HUB_DESK_SPACING_X : DESK_SPACING_X
  for (let idx = 0; idx < list.length; idx += 1) {
    const col = idx % cols
    const row = Math.floor(idx / cols)
    const worker = list[idx]
    worker.x = Number((room.x + (col - (cols - 1) / 2) * spacingX).toFixed(3))
    worker.z = Number(
      (room.z + (room.isHub && list.length === 1 ? 0.1 : (row - (rows - 1) / 2) * DESK_SPACING_Z)).toFixed(3),
    )
    worker.facingYaw = facingYaw
    worker.isHubCommander = markFirstAsCommander && idx === 0
  }
}

/**
 * Computes deterministic, non-overlapping room bounds, radial horseshoe amphitheater
 * placement around the central Hub Sanctuary when present, and rear server-room racks.
 */
export function layoutWorldGeometry(
  rooms: WorldRoom[],
  workers: WorldWorker[],
  racks: WorldRack[],
): void {
  const workersByRoom = new Map<string, WorldWorker[]>()
  for (const worker of workers) {
    const list = workersByRoom.get(worker.roomId) ?? []
    list.push(worker)
    workersByRoom.set(worker.roomId, list)
  }

  for (const room of rooms) {
    const list = workersByRoom.get(room.id) ?? []
    const count = Math.max(1, list.length)
    const cols = Math.min(MAX_DESKS_PER_ROW, count)
    const rows = Math.ceil(count / cols)
    if (room.id === 'hub-core' || room.isHub) {
      room.isHub = true
      room.width = Math.max(5.4, (cols - 1) * HUB_DESK_SPACING_X + HUB_ROOM_PAD_X * 2)
      room.depth = Math.max(4.8, (rows - 1) * DESK_SPACING_Z + ROOM_PAD_Z * 2)
    } else {
      room.width = Math.max(3.8, (cols - 1) * DESK_SPACING_X + ROOM_PAD_X * 2)
      room.depth = Math.max(3.4, (rows - 1) * DESK_SPACING_Z + ROOM_PAD_Z * 2)
    }
    room.workerCount = list.length
    room.workingCount = list.filter((w) => w.status === 'working').length
    room.approvalCount = list.filter((w) => w.status === 'approval').length
  }

  const hubRoom = rooms.find((r) => r.id === 'hub-core' || r.isHub)

  if (hubRoom) {
    hubRoom.x = 0
    hubRoom.z = 0
    placeWorkersGrid(hubRoom, workersByRoom.get(hubRoom.id) ?? [], 0, true)

    const satellites = rooms.filter((r) => r !== hubRoom)

    // Row 0: immediate left/right wings flanking the central circular dais
    const row0Sats = satellites.slice(0, 4)
    let leftEdgeX = -(hubRoom.width / 2 + ROOM_GAP_X)
    let rightEdgeX = hubRoom.width / 2 + ROOM_GAP_X
    for (let i = 0; i < row0Sats.length; i += 1) {
      const room = row0Sats[i]
      room.z = 0.35
      if (i % 2 === 0) {
        room.x = Number((leftEdgeX - room.width / 2).toFixed(3))
        leftEdgeX -= room.width + ROOM_GAP_X
      } else {
        room.x = Number((rightEdgeX + room.width / 2).toFixed(3))
        rightEdgeX += room.width + ROOM_GAP_X
      }
      placeWorkersGrid(room, workersByRoom.get(room.id) ?? [], room.x < 0 ? 0.14 : -0.14, false)
    }

    // Forward terrace rows 1, 2, ... flanking a clean 5.9m open front promenade
    const row0MaxZ =
      row0Sats.length > 0 ? Math.max(...row0Sats.map((r) => r.z + r.depth / 2)) : -Infinity
    let prevRowMaxZ = Math.max(hubRoom.z + hubRoom.depth / 2, row0MaxZ)

    const remaining = satellites.slice(4)
    for (let offset = 0; offset < remaining.length; offset += MAX_ROOMS_PER_ROW) {
      const terraceRooms = remaining.slice(offset, offset + MAX_ROOMS_PER_ROW)
      const rowDepth = Math.max(...terraceRooms.map((r) => r.depth))
      const rowCenterZ = Number((prevRowMaxZ + ROOM_GAP_Z + rowDepth / 2).toFixed(3))
      let tLeftEdge = -PROMENADE_HALF_WIDTH
      let tRightEdge = PROMENADE_HALF_WIDTH

      for (let i = 0; i < terraceRooms.length; i += 1) {
        const room = terraceRooms[i]
        room.z = rowCenterZ
        if (i % 2 === 0) {
          room.x = Number((tLeftEdge - room.width / 2).toFixed(3))
          tLeftEdge -= room.width + ROOM_GAP_X
        } else {
          room.x = Number((tRightEdge + room.width / 2).toFixed(3))
          tRightEdge += room.width + ROOM_GAP_X
        }
        placeWorkersGrid(room, workersByRoom.get(room.id) ?? [], room.x < 0 ? 0.14 : -0.14, false)
      }

      prevRowMaxZ = rowCenterZ + rowDepth / 2
    }
  } else {
    const roomRows: WorldRoom[][] = []
    for (let i = 0; i < rooms.length; i += MAX_ROOMS_PER_ROW) {
      roomRows.push(rooms.slice(i, i + MAX_ROOMS_PER_ROW))
    }

    let nextRowMinZ = -2.2
    for (const rowRooms of roomRows) {
      const rowWidth =
        rowRooms.reduce((sum, room) => sum + room.width, 0) +
        ROOM_GAP_X * Math.max(0, rowRooms.length - 1)
      const rowDepth = Math.max(...rowRooms.map((r) => r.depth))
      const rowCenterZ = nextRowMinZ + rowDepth / 2
      let cursorX = -rowWidth / 2
      for (const room of rowRooms) {
        room.x = Number((cursorX + room.width / 2).toFixed(3))
        room.z = Number(rowCenterZ.toFixed(3))
        cursorX += room.width + ROOM_GAP_X
        placeWorkersGrid(room, workersByRoom.get(room.id) ?? [], 0, false)
      }
      nextRowMinZ += rowDepth + ROOM_GAP_Z
    }
  }

  const minRoomBackZ =
    rooms.length > 0 ? Math.min(...rooms.map((r) => r.z - r.depth / 2)) : -2.2
  const rackZ = Number((minRoomBackZ - 3.4).toFixed(3))

  let leftCount = 0
  let rightCount = 0
  for (let i = 0; i < racks.length; i += 1) {
    const rack = racks[i]
    if (i % 2 === 0) {
      rack.x = Number((-5.4 - leftCount * 1.75).toFixed(3))
      leftCount += 1
    } else {
      rack.x = Number((5.4 + rightCount * 1.75).toFixed(3))
      rightCount += 1
    }
    rack.z = rackZ
  }
}

function classifyFeedCategory(kind: string | undefined): WorldFeedItem['category'] {
  const k = (kind ?? '').toLowerCase()
  if (k.includes('approval') || k.includes('security')) return 'approval'
  if (k.includes('tool') || k.includes('bash') || k.includes('run')) return 'tool'
  if (k.includes('chat') || k.includes('message')) return 'chat'
  return 'system'
}

function deviceKindPriority(kind?: string): number {
  const k = (kind ?? '').trim().toLowerCase()
  if (k === 'server') return 0
  if (k === 'mesh') return 1
  if (k === 'desktop') return 2
  if (k === 'android' || k === 'ios' || k === 'phone') return 3
  if (k === 'web') return 5
  return 4
}

function localizeFeedVerb(verb?: string): string {
  const v = (verb ?? '').trim()
  switch (v.toLowerCase()) {
    case 'committed':
      return '进化晋升'
    case 'staging_queued':
      return '待晋升'
    case 'rejected':
      return '已驳回'
    case 'failed':
      return '执行失败'
    case 'running':
      return '执行中'
    case 'noop':
      return '无需变更'
    default:
      return v
  }
}

function taskAttentionRank(task: LiveTaskItemLike): number {
  if (task.approval_state === 'pending') return 0
  if (task.status === 'review') return 1
  if (task.status === 'running') return 2
  if (task.status === 'blocked') return 3
  if (task.status === 'queued') return 4
  return 5
}

export function buildLiveWorldSnapshot(input: BuildLiveWorldInput): WorldSnapshot {
  const overview = input.overview ?? null
  const registeredAgents = input.agents ?? []
  const overviewAgents = overview?.agents ?? []
  const liveRuns = overview?.live_runs ?? []
  const approvals = input.approvals ?? []
  const devices = input.devices ?? []
  const rawTasks = input.tasks?.items ?? []
  const rawTaskCounts = input.tasks?.counts ?? null

  const agentMetaMap = new Map<
    string,
    {
      name: string
      category: string
      model: string
      status: string
      ownedProjects: string[]
      roleName: string
    }
  >()

  for (const agent of registeredAgents) {
    agentMetaMap.set(agent.id, {
      name: (agent.nickname || agent.name || agent.id).trim(),
      category: agent.category || 'general',
      model: agent.model || overview?.default_model || '',
      status: agent.status || 'idle',
      ownedProjects: agent.ownedProjects ?? [],
      roleName: agent.roleName || agent.category || '智能体',
    })
  }
  for (const oa of overviewAgents) {
    const existing = agentMetaMap.get(oa.id)
    const displayName = (oa.nickname || oa.name || existing?.name || oa.id).trim()
    agentMetaMap.set(oa.id, {
      name: displayName,
      category: oa.category || existing?.category || 'general',
      model: oa.model || existing?.model || overview?.default_model || '',
      status: oa.running ? 'running' : (existing?.status ?? 'idle'),
      ownedProjects:
        oa.owned_projects && oa.owned_projects.length > 0
          ? oa.owned_projects
          : (existing?.ownedProjects ?? []),
      roleName: existing?.roleName || oa.category || '智能体',
    })
  }

  const hubMeta = agentMetaMap.get('intelligence-hub')
  const hubRoomTitle = hubMeta?.name ? `${hubMeta.name} · 原初中枢` : '核心中枢 Hub'

  const roomMap = new Map<string, WorldRoom>()
  const ensureRoom = (rawId: string, name?: string, openIssues = 0): WorldRoom => {
    const id = normalizeSlug(rawId) || 'hub-core'
    const existing = roomMap.get(id)
    if (existing) {
      if (openIssues > existing.openIssues) existing.openIssues = openIssues
      if (name && name.trim() && existing.name === existing.id) {
        existing.name = name.trim()
      }
      return existing
    }
    const isHub = id === 'hub-core'
    const room: WorldRoom = {
      id,
      name: isHub ? hubRoomTitle : name?.trim() || id,
      workerCount: 0,
      workingCount: 0,
      approvalCount: 0,
      openIssues,
      x: 0,
      z: 0,
      width: isHub ? 5.4 : 3.8,
      depth: isHub ? 4.8 : 3.4,
      accentColor: isHub ? '#c8963e' : pickPalette(ROOM_ACCENTS, id),
      isHub,
    }
    roomMap.set(id, room)
    return room
  }

  for (const proj of overview?.projects ?? []) {
    const slug = normalizeSlug(proj.slug || proj.project_id || proj.name)
    if (!slug) continue
    ensureRoom(slug, proj.name || slug, proj.open_issue_count ?? 0)
  }

  const resolveAgentRoom = (agentId: string, preferredSlug?: string): string => {
    const meta = agentMetaMap.get(agentId)
    const isHubAgent =
      agentId === 'intelligence-hub' || meta?.category === 'hub' || meta?.category === 'meta'
    if (isHubAgent) {
      ensureRoom('hub-core', hubRoomTitle)
      return 'hub-core'
    }
    const ownedSlug = normalizeSlug(meta?.ownedProjects[0])
    const pref = normalizeSlug(preferredSlug)
    // Runtime overview tags unowned live runs with "system"; keep them anchored in general-guild
    // so agents never jump rooms when starting or finishing a turn.
    const slug = (pref && pref !== 'system' ? pref : '') || ownedSlug
    if (!slug) {
      ensureRoom('general-guild', '综合专席')
      return 'general-guild'
    }
    ensureRoom(slug, slug)
    return slug
  }

  const workers: WorldWorker[] = []
  const workerByKey = new Map<string, WorldWorker>()
  const activeRunCountByAgent = new Map<string, number>()

  const upsertWorker = (partial: Omit<WorldWorker, 'x' | 'z' | 'facingYaw'>): WorldWorker => {
    const existing = workerByKey.get(partial.key)
    if (existing) {
      if (partial.status === 'working' && existing.status === 'idle') {
        existing.status = 'working'
      }
      if (partial.liveTool && !existing.liveTool) {
        existing.liveTool = partial.liveTool
        existing.liveToolRisks = partial.liveToolRisks
      }
      if (partial.taskTitle && (!existing.taskTitle || existing.taskTitle === '待命中')) {
        existing.taskTitle = partial.taskTitle
      }
      return existing
    }
    const created: WorldWorker = { ...partial, x: 0, z: 0, facingYaw: 0 }
    workers.push(created)
    workerByKey.set(created.key, created)
    return created
  }

  // 1. Live runs from runtime overview
  for (const run of liveRuns) {
    const count = activeRunCountByAgent.get(run.agent_id) ?? 0
    if (count >= 6) continue
    activeRunCountByAgent.set(run.agent_id, count + 1)

    const sessionId = (run.session_id ?? '').trim() || 'main'
    const meta = agentMetaMap.get(run.agent_id)
    const displayName = (run.agent_name || meta?.name || run.agent_id).trim()
    const roomId = resolveAgentRoom(run.agent_id, run.project_slug)
    const liveTool = (run.last_tool ?? '').trim() || undefined
    const isError = run.last_tool_status === 'error' || run.last_tool_status === 'failed'
    const status: WorldWorkerStatus = isError ? 'error' : 'working'

    upsertWorker({
      key: `${run.agent_id}:${sessionId}`,
      agentId: run.agent_id,
      sessionId,
      name: displayName,
      badge: makeWorkerBadge(displayName, run.agent_id),
      roleLabel: run.agent_category || meta?.roleName || '智能体',
      roleCategory: resolveWorkerRoleCategory(run.agent_id, run.agent_category || meta?.category),
      projectSlug: roomId,
      roomId,
      status,
      shirtColor: pickShirtColor(run.agent_id),
      skinColor: pickPalette(SKIN_PALETTE, `${run.agent_id}:${sessionId}`),
      hairColor: pickPalette(HAIR_PALETTE, run.agent_id),
      accessory: pickWorkerAccessory(run.agent_id, run.agent_category || meta?.category),
      taskTitle: (run.goal || run.title || '执行后台任务').trim(),
      liveTool,
      liveToolRisks: liveTool ? classifyCommandRisks(liveTool) : undefined,
      model: run.model || meta?.model,
      updatedAt: run.last_trace_at || run.updated_at,
    })
  }

  // 2. Active sessions from overview.agents
  for (const oa of overviewAgents) {
    const meta = agentMetaMap.get(oa.id)
    const displayName = (oa.nickname || oa.name || meta?.name || oa.id).trim()
    const roomId = resolveAgentRoom(oa.id)
    for (const sess of oa.active_sessions ?? []) {
      const count = activeRunCountByAgent.get(oa.id) ?? 0
      const key = `${oa.id}:${sess.id}`
      if (!workerByKey.has(key) && count >= 6) continue
      if (!workerByKey.has(key)) activeRunCountByAgent.set(oa.id, count + 1)
      const liveTool = (sess.last_tool ?? '').trim() || undefined
      const isError = sess.last_tool_status === 'error' || sess.last_tool_status === 'failed'
      upsertWorker({
        key,
        agentId: oa.id,
        sessionId: sess.id,
        name: displayName,
        badge: makeWorkerBadge(displayName, oa.id),
        roleLabel: oa.category || meta?.roleName || '智能体',
        roleCategory: resolveWorkerRoleCategory(oa.id, oa.category || meta?.category),
        projectSlug: roomId,
        roomId,
        status: isError ? 'error' : oa.running ? 'working' : 'idle',
        shirtColor: pickShirtColor(oa.id),
        skinColor: pickPalette(SKIN_PALETTE, key),
        hairColor: pickPalette(HAIR_PALETTE, oa.id),
        accessory: pickWorkerAccessory(oa.id, oa.category || meta?.category),
        taskTitle: (sess.goal || '活跃会话').trim(),
        liveTool,
        liveToolRisks: liveTool ? classifyCommandRisks(liveTool) : undefined,
        model: oa.model || meta?.model,
        updatedAt: sess.last_trace_at || sess.updated_at,
      })
    }
  }

  // 3. Ensure every registered agent appears at a workstation in its room
  for (const [agentId, meta] of agentMetaMap.entries()) {
    const hasWorker = workers.some((w) => w.agentId === agentId)
    if (hasWorker) continue
    const roomId = resolveAgentRoom(agentId)
    const isWorking = meta.status === 'running'
    upsertWorker({
      key: `${agentId}:main`,
      agentId,
      sessionId: 'main',
      name: meta.name,
      badge: makeWorkerBadge(meta.name, agentId),
      roleLabel: meta.roleName,
      roleCategory: resolveWorkerRoleCategory(agentId, meta.category),
      projectSlug: roomId,
      roomId,
      status: isWorking ? 'working' : 'idle',
      shirtColor: pickShirtColor(agentId),
      skinColor: pickPalette(SKIN_PALETTE, agentId),
      hairColor: pickPalette(HAIR_PALETTE, agentId),
      accessory: pickWorkerAccessory(agentId, meta.category),
      taskTitle: isWorking ? '主会话运行中' : '待命中 · 点击派发任务',
      model: meta.model,
    })
  }

  // 4. Bind pending approvals to matching worker (or synthesize one)
  for (const req of approvals) {
    let target =
      workers.find((w) => w.agentId === req.agent_id && w.sessionId === req.session_id) ??
      workers.find((w) => w.agentId === req.agent_id && !w.approval) ??
      workers.find((w) => w.agentId === req.agent_id)
    if (!target) {
      const roomId = resolveAgentRoom(req.agent_id)
      const meta = agentMetaMap.get(req.agent_id)
      const name = meta?.name || req.agent_id
      target = upsertWorker({
        key: `${req.agent_id}:${req.session_id || 'main'}`,
        agentId: req.agent_id,
        sessionId: req.session_id || 'main',
        name,
        badge: makeWorkerBadge(name, req.agent_id),
        roleLabel: meta?.roleName || '智能体',
        roleCategory: resolveWorkerRoleCategory(req.agent_id, meta?.category),
        projectSlug: roomId,
        roomId,
        status: 'approval',
        shirtColor: pickShirtColor(req.agent_id),
        skinColor: pickPalette(SKIN_PALETTE, req.agent_id),
        hairColor: pickPalette(HAIR_PALETTE, req.agent_id),
        accessory: pickWorkerAccessory(req.agent_id, meta?.category),
        taskTitle: (req.title || req.summary || req.tool_name).trim(),
        model: meta?.model,
        updatedAt: req.created_at,
      })
    }
    target.status = 'approval'
    target.approval = req
    if (!target.taskTitle || target.taskTitle.startsWith('待命中')) {
      target.taskTitle = (req.title || req.summary || req.tool_name).trim()
    }
    if (!target.liveTool && req.tool_name) {
      target.liveTool = req.summary ? `${req.tool_name} · ${req.summary}` : req.tool_name
      target.liveToolRisks = classifyCommandRisks(req.summary || req.tool_name)
    }
  }

  // Ensure at least one room exists even on fresh empty state
  if (roomMap.size === 0 || workers.length === 0) {
    ensureRoom('hub-core', hubRoomTitle)
  }

  // Attribute active/open work tasks to their owning agent's room so openIssues & Wall Screen stay live
  const openTasks = rawTasks.filter((t) => t.status !== 'done' && t.status !== 'cancelled')
  const openTaskCountByRoom = new Map<string, number>()
  const tasks: WorldTaskBrief[] = [...openTasks]
    .sort((a, b) => {
      const rankDiff = taskAttentionRank(a) - taskAttentionRank(b)
      if (rankDiff !== 0) return rankDiff
      return (b.updated_at ?? '').localeCompare(a.updated_at ?? '')
    })
    .slice(0, 16)
    .map((task) => {
      const ownerId = (task.owner_agent_id ?? '').trim() || 'intelligence-hub'
      const meta = agentMetaMap.get(ownerId)
      const roomId = agentMetaMap.has(ownerId)
        ? resolveAgentRoom(ownerId)
        : normalizeSlug(meta?.ownedProjects[0]) || 'hub-core'
      return {
        id: task.id,
        code: (task.code ?? '').trim() || task.id.slice(0, 8),
        title: task.title,
        status: task.status,
        approvalState: task.approval_state,
        priority: task.priority,
        ownerAgentId: ownerId,
        ownerName: meta?.name || ownerId,
        projectSlug: roomId,
        updatedAt: task.updated_at,
      }
    })
  for (const task of openTasks) {
    const ownerId = (task.owner_agent_id ?? '').trim()
    if (!ownerId || !agentMetaMap.has(ownerId)) continue
    const roomId = resolveAgentRoom(ownerId)
    openTaskCountByRoom.set(roomId, (openTaskCountByRoom.get(roomId) ?? 0) + 1)
  }
  for (const [roomId, count] of openTaskCountByRoom.entries()) {
    const room = roomMap.get(roomId)
    if (room && count > room.openIssues) {
      room.openIssues = count
    }
  }

  // Prune empty 0-worker probe/smoke rooms so the campus reflects active/owned teams cleanly
  const statsByRoom = new Map<string, { total: number; working: number; approval: number }>()
  for (const w of workers) {
    const cur = statsByRoom.get(w.roomId) ?? { total: 0, working: 0, approval: 0 }
    cur.total += 1
    if (w.status === 'working') cur.working += 1
    if (w.status === 'approval') cur.approval += 1
    statsByRoom.set(w.roomId, cur)
  }

  // Sort rooms: hub-core first -> approvalCount desc -> workingCount desc -> workerCount desc -> openIssues desc -> name
  const rooms = Array.from(roomMap.values())
    .filter((room) => (workers.length === 0 ? room.id === 'hub-core' : (statsByRoom.get(room.id)?.total ?? 0) > 0))
    .sort((a, b) => {
      if (a.id === 'hub-core' && b.id !== 'hub-core') return -1
      if (b.id === 'hub-core' && a.id !== 'hub-core') return 1
      const sa = statsByRoom.get(a.id) ?? { total: 0, working: 0, approval: 0 }
      const sb = statsByRoom.get(b.id) ?? { total: 0, working: 0, approval: 0 }
      if (sb.approval !== sa.approval) return sb.approval - sa.approval
      if (sb.working !== sa.working) return sb.working - sa.working
      if (sb.total !== sa.total) return sb.total - sa.total
      if (b.openIssues !== a.openIssues) return b.openIssues - a.openIssues
      return a.name.localeCompare(b.name, 'zh-CN')
    })

  // Prioritize online physical/mesh nodes and filter stale offline browser tabs so active servers
  // are never crowded out of the 8 physical 3D racks.
  const nonOfflineWeb = devices.filter(
    (d) => d.online === true || (d.kind ?? '').trim().toLowerCase() !== 'web',
  )
  const candidateDevices = nonOfflineWeb.length > 0 ? nonOfflineWeb : devices
  const sortedDevices = [...candidateDevices].sort((a, b) => {
    const onlineDiff = Number(b.online === true) - Number(a.online === true)
    if (onlineDiff !== 0) return onlineDiff
    return deviceKindPriority(a.kind) - deviceKindPriority(b.kind)
  })
  const dedupedRackDevices: LiveDeviceLike[] = []
  const seenOfflineRackNames = new Set<string>()
  for (const dev of sortedDevices) {
    const label = (dev.name || dev.kind || dev.id).trim().toLowerCase()
    if (dev.online !== true && seenOfflineRackNames.has(label)) continue
    if (dev.online !== true) seenOfflineRackNames.add(label)
    dedupedRackDevices.push(dev)
    if (dedupedRackDevices.length >= 8) break
  }

  const racks: WorldRack[] = dedupedRackDevices.map((dev) => ({
    id: dev.id,
    name: (dev.name || dev.kind || dev.id).trim(),
    online: dev.online === true,
    kind: dev.kind || 'desktop',
    x: 0,
    z: 0,
  }))
  if (racks.length === 0) {
    racks.push({
      id: 'local-host',
      name: 'local-host',
      online: true,
      kind: 'server',
      x: 0,
      z: 0,
    })
  }

  layoutWorldGeometry(rooms, workers, racks)

  const onlineRacks = racks.filter((r) => r.online)
  const targetRacks = onlineRacks.length > 0 ? onlineRacks : racks
  const hubRoom = rooms.find((r) => r.id === 'hub-core') ?? rooms[0]
  const hubWorker = workers.find((w) => w.roomId === 'hub-core')
  const hubPoint = hubWorker ? { x: hubWorker.x, z: hubWorker.z } : { x: hubRoom.x, z: hubRoom.z }

  const links: WorldLink[] = []
  let rackCursor = 0
  for (const worker of workers) {
    if (worker.status === 'approval') {
      links.push({
        id: `link:approval:${worker.key}`,
        from: { x: worker.x, z: worker.z },
        to: hubPoint,
        kind: 'approval',
        color: '#f59e0b',
      })
    } else if (worker.status === 'working') {
      const rack = targetRacks[rackCursor % targetRacks.length]
      rackCursor += 1
      links.push({
        id: `link:tool:${worker.key}`,
        from: { x: worker.x, z: worker.z },
        to: { x: rack.x, z: rack.z },
        kind: 'tool',
        color: '#34d399',
      })
      if (worker.roomId !== 'hub-core') {
        links.push({
          id: `link:relay:${worker.key}`,
          from: { x: worker.x, z: worker.z },
          to: hubPoint,
          kind: 'relay',
          color: '#38bdf8',
        })
      }
    }
  }

  const feed: WorldFeedItem[] = []
  for (const req of approvals) {
    const worker = workers.find((w) => w.agentId === req.agent_id)
    feed.push({
      id: `feed:approval:${req.id}`,
      ts: req.created_at || new Date().toISOString(),
      category: 'approval',
      actor: worker?.name || req.agent_id,
      agentId: req.agent_id,
      sessionId: req.session_id || 'main',
      text: `等待审批：${req.title || req.summary || req.tool_name}`,
      tone: req.risk === 'critical' || req.risk === 'high' ? 'danger' : 'warn',
    })
  }
  for (const run of liveRuns) {
    feed.push({
      id: `feed:run:${run.id || `${run.agent_id}:${run.session_id}`}`,
      ts: run.last_trace_at || run.updated_at || new Date().toISOString(),
      category: run.last_tool ? 'tool' : 'system',
      actor: run.agent_name || run.agent_id,
      agentId: run.agent_id,
      sessionId: run.session_id || 'main',
      text: run.last_tool ? `${run.title || '执行中'} · ${run.last_tool}` : run.title || '会话运行中',
      tone: run.last_tool_status === 'error' ? 'danger' : 'info',
    })
  }
  for (const item of overview?.activity_feed ?? []) {
    const rawActor = (item.actor ?? '').trim()
    const actorMeta = rawActor ? agentMetaMap.get(rawActor) : undefined
    const actorLabel = actorMeta?.name || rawActor || '系统'
    feed.push({
      id: `feed:act:${item.id || `${rawActor}:${item.ts}`}`,
      ts: item.ts || '',
      category: classifyFeedCategory(item.kind),
      actor: actorLabel,
      agentId: actorMeta ? rawActor : undefined,
      text:
        [localizeFeedVerb(item.verb), item.title, item.note].filter(Boolean).join(' · ') ||
        '状态更新',
      tone: item.tone === 'warn' ? 'warn' : item.tone === 'ok' ? 'ok' : 'info',
    })
  }

  const totalModelCalls24h = (overview?.llm_health?.models ?? []).reduce(
    (sum, m) => sum + (m.total_24h ?? 0),
    0,
  )

  const totalOnlineDevices =
    devices.length > 0 ? devices.filter((d) => d.online === true).length : racks.filter((r) => r.online).length
  const totalManagedDevices =
    devices.length > 0 ? Math.max(racks.length, candidateDevices.length) : racks.length

  const taskSummary: WorldTaskSummary | undefined =
    rawTaskCounts || rawTasks.length > 0
      ? {
          total: rawTaskCounts?.total ?? rawTasks.length,
          running:
            rawTaskCounts?.running ?? rawTasks.filter((t) => t.status === 'running').length,
          queued: rawTaskCounts?.queued ?? rawTasks.filter((t) => t.status === 'queued').length,
          blocked:
            rawTaskCounts?.blocked ?? rawTasks.filter((t) => t.status === 'blocked').length,
          review: rawTaskCounts?.review ?? rawTasks.filter((t) => t.status === 'review').length,
          pendingApproval:
            rawTaskCounts?.pending_approval ??
            rawTasks.filter((t) => t.approval_state === 'pending').length,
          needsAttention:
            rawTaskCounts?.needs_attention ??
            rawTasks.filter(
              (t) =>
                t.approval_state === 'pending' || t.status === 'review' || t.status === 'blocked',
            ).length,
          done: rawTaskCounts?.done ?? rawTasks.filter((t) => t.status === 'done').length,
        }
      : undefined

  const openTaskTotal = taskSummary
    ? taskSummary.running + taskSummary.queued + taskSummary.blocked + taskSummary.review
    : 0

  return {
    mode: 'live',
    rooms,
    workers,
    racks,
    links,
    feed: feed.slice(0, 40),
    tasks,
    telemetry: {
      totalWorkers: workers.length,
      workingCount: workers.filter((w) => w.status === 'working').length,
      approvalCount: workers.filter((w) => w.status === 'approval').length,
      errorCount: workers.filter((w) => w.status === 'error').length,
      projectCount: rooms.length,
      onlineDevices: totalOnlineDevices,
      totalDevices: totalManagedDevices,
      openIssues: Math.max(
        rooms.reduce((sum, r) => sum + r.openIssues, 0),
        openTaskTotal,
      ),
      evolutionCommitted24h: overview?.evolution?.last_24h?.committed ?? 0,
      activeRuns: liveRuns.length,
      totalModelCalls24h,
      taskSummary,
    },
  }
}

export type WorldBounds = {
  minX: number
  maxX: number
  minZ: number
  maxZ: number
  centerX: number
  centerZ: number
  spanX: number
  spanZ: number
  radius: number
  minRoomBackZ: number
}

export function computeWorldBounds(snapshot: Pick<WorldSnapshot, 'rooms' | 'racks'>): WorldBounds {
  const rooms = snapshot.rooms ?? []
  const racks = snapshot.racks ?? []
  if (rooms.length === 0 && racks.length === 0) {
    return {
      minX: -6,
      maxX: 6,
      minZ: -6,
      maxZ: 6,
      centerX: 0,
      centerZ: 0,
      spanX: 12,
      spanZ: 12,
      radius: 8.5,
      minRoomBackZ: -2.2,
    }
  }

  let minX = Infinity
  let maxX = -Infinity
  let minZ = Infinity
  let maxZ = -Infinity
  let minRoomBackZ = Infinity

  for (const room of rooms) {
    minX = Math.min(minX, room.x - room.width / 2)
    maxX = Math.max(maxX, room.x + room.width / 2)
    minZ = Math.min(minZ, room.z - room.depth / 2)
    maxZ = Math.max(maxZ, room.z + room.depth / 2)
    minRoomBackZ = Math.min(minRoomBackZ, room.z - room.depth / 2)
  }
  if (!Number.isFinite(minRoomBackZ)) {
    minRoomBackZ = -2.2
  }

  for (const rack of racks) {
    minX = Math.min(minX, rack.x - 1.1)
    maxX = Math.max(maxX, rack.x + 1.1)
    minZ = Math.min(minZ, rack.z - 1.5)
    maxZ = Math.max(maxZ, rack.z + 1.1)
  }

  const wallZ = minRoomBackZ - 3.8
  minZ = Math.min(minZ, wallZ)
  minX = Math.min(minX, -6.0)
  maxX = Math.max(maxX, 6.0)

  const centerX = (minX + maxX) / 2
  const centerZ = (minZ + maxZ) / 2
  const spanX = Math.max(8, maxX - minX)
  const spanZ = Math.max(8, maxZ - minZ)
  const radius = Math.hypot(spanX * 0.5, spanZ * 0.5)

  return {
    minX,
    maxX,
    minZ,
    maxZ,
    centerX,
    centerZ,
    spanX,
    spanZ,
    radius,
    minRoomBackZ,
  }
}

export function buildDemoWorldSnapshot(): WorldSnapshot {
  const nowIso = new Date().toISOString()
  const rooms: WorldRoom[] = [
    {
      id: 'hub-core',
      name: 'Astmora · 原初中枢',
      workerCount: 0,
      workingCount: 0,
      approvalCount: 0,
      openIssues: 1,
      x: 0,
      z: 0,
      width: 5.4,
      depth: 4.8,
      accentColor: '#c8963e',
      isHub: true,
    },
    {
      id: 'astmora-core',
      name: 'Astmora 核心研发',
      workerCount: 0,
      workingCount: 0,
      approvalCount: 0,
      openIssues: 4,
      x: 0,
      z: 0,
      width: 3.8,
      depth: 3.4,
      accentColor: '#5b7c8d',
    },
    {
      id: 'store-experience',
      name: '商城体验端',
      workerCount: 0,
      workingCount: 0,
      approvalCount: 0,
      openIssues: 2,
      x: 0,
      z: 0,
      width: 3.8,
      depth: 3.4,
      accentColor: '#6b7d6e',
    },
  ]

  const workers: WorldWorker[] = [
    {
      key: 'intelligence-hub:main',
      agentId: 'intelligence-hub',
      sessionId: 'main',
      name: 'Astmora · 接待台',
      badge: '中枢',
      roleLabel: '接待台',
      roleCategory: 'hub',
      projectSlug: 'hub-core',
      roomId: 'hub-core',
      status: 'working',
      shirtColor: HUB_HERO_SHIRT,
      skinColor: '#f1c27d',
      hairColor: '#1f2937',
      accessory: 'crown',
      isHubCommander: true,
      taskTitle: '编排 M3 夜间回归与记忆共享分支',
      liveTool: 'session_open · fork research + hub_orchestrate',
      model: 'claude-opus-4-6',
      updatedAt: nowIso,
      x: 0,
      z: 0,
      facingYaw: 0,
    },
    {
      key: 'intelligence-hub:brain-ops',
      agentId: 'intelligence-hub',
      sessionId: 'brain-ops',
      name: 'Astmora · 智能中枢',
      badge: '中枢',
      roleLabel: '智能中枢',
      roleCategory: 'data',
      projectSlug: 'hub-core',
      roomId: 'hub-core',
      status: 'idle',
      shirtColor: '#435b66',
      skinColor: '#f5cfa0',
      hairColor: '#2d3748',
      accessory: 'glasses',
      taskTitle: '值守中 · 监控设备与熔断态',
      model: 'deepseek-reasoner',
      updatedAt: nowIso,
      x: 0,
      z: 0,
      facingYaw: 0,
    },
    {
      key: 'proj-astmora:main',
      agentId: 'proj-astmora',
      sessionId: 'main',
      name: 'Astmora 负责人',
      badge: '负责',
      roleLabel: '项目负责人',
      roleCategory: 'engineering',
      projectSlug: 'astmora-core',
      roomId: 'astmora-core',
      status: 'approval',
      shirtColor: '#475569',
      skinColor: '#e0ac69',
      hairColor: '#3b2f2f',
      accessory: 'glasses',
      taskTitle: '发布前强推清理工作区缓存',
      liveTool: 'bash · git push --force origin release',
      liveToolRisks: classifyCommandRisks('git push --force origin release'),
      approval: {
        id: 'demo-appr-1',
        agent_id: 'proj-astmora',
        session_id: 'main',
        tool_name: 'bash',
        risk: 'high',
        title: '高危 Git 操作需确认',
        summary: 'git push --force origin release-preview',
        reason: '检测到改写远端历史分支操作，建议确认目标分支与最新构建状态。',
        details: {
          command: 'git push --force origin release-preview',
          branch: 'release-preview',
          repo: 'astmora',
        },
        allowed_decisions: ['allow_once', 'downgrade', 'deny'],
        downgrade_label: '改为普通推送',
      },
      model: 'claude-sonnet-4-6',
      updatedAt: nowIso,
      x: 0,
      z: 0,
      facingYaw: 0,
    },
    {
      key: 'proj-astmora:fork-world',
      agentId: 'proj-astmora',
      sessionId: 'fork-world',
      name: '前端实作窗口',
      badge: '前端',
      roleLabel: 'Fork 子窗口',
      roleCategory: 'media',
      projectSlug: 'astmora-core',
      roomId: 'astmora-core',
      status: 'working',
      shirtColor: '#5b5668',
      skinColor: '#f1c27d',
      hairColor: '#1f2937',
      accessory: 'headphones',
      taskTitle: '渲染 3D 体素工作区与光线追踪',
      liveTool: 'bash · pnpm build && node --test world.test.mjs',
      model: 'gpt-5.4',
      updatedAt: nowIso,
      x: 0,
      z: 0,
      facingYaw: 0,
    },
    {
      key: 'software-lead:main',
      agentId: 'software-lead',
      sessionId: 'main',
      name: 'Rust 内核架构师',
      badge: '内核',
      roleLabel: '系统工程',
      roleCategory: 'engineering',
      projectSlug: 'astmora-core',
      roomId: 'astmora-core',
      status: 'working',
      shirtColor: '#52525b',
      skinColor: '#c68642',
      hairColor: '#1f2937',
      accessory: 'cap',
      taskTitle: 'Shadow Tree 回滚与群聊注入防护压测',
      liveTool: 'bash · cargo test checkpoint',
      model: 'claude-opus-4-6',
      updatedAt: nowIso,
      x: 0,
      z: 0,
      facingYaw: 0,
    },
    {
      key: 'product-experience-officer:main',
      agentId: 'product-experience-officer',
      sessionId: 'main',
      name: '产品体验官',
      badge: '体验',
      roleLabel: '真机验收',
      roleCategory: 'product',
      projectSlug: 'store-experience',
      roomId: 'store-experience',
      status: 'approval',
      shirtColor: '#57534e',
      skinColor: '#f5cfa0',
      hairColor: '#5c4033',
      accessory: 'glasses',
      taskTitle: '连接测试手机清理历史测试数据库',
      liveTool: 'bash · sqlite3 test.db "DELETE FROM orders;"',
      liveToolRisks: classifyCommandRisks('sqlite3 test.db "DELETE FROM orders;"'),
      approval: {
        id: 'demo-appr-2',
        agent_id: 'product-experience-officer',
        session_id: 'main',
        tool_name: 'bash',
        risk: 'medium',
        title: '测试数据库清理请求',
        summary: 'sqlite3 /tmp/demo-store.db "DELETE FROM orders;"',
        reason: '体验官正在重置商城订单回归基线，需要您放行或拒绝。',
        details: {
          command: 'sqlite3 /tmp/demo-store.db "DELETE FROM orders;"',
          device: 'xiaomi-test',
        },
        allowed_decisions: ['allow_once', 'allow_session', 'deny'],
      },
      model: 'gemini-2.5-pro',
      updatedAt: nowIso,
      x: 0,
      z: 0,
      facingYaw: 0,
    },
    {
      key: 'store-ops:main',
      agentId: 'store-ops',
      sessionId: 'main',
      name: '运维巡检员',
      badge: '运维',
      roleLabel: '基础设施',
      roleCategory: 'engineering',
      projectSlug: 'store-experience',
      roomId: 'store-experience',
      status: 'idle',
      shirtColor: '#4b5563',
      skinColor: '#e0ac69',
      hairColor: '#4a3728',
      accessory: 'headphones',
      taskTitle: '待命中 · 节点健康 100%',
      model: 'kimi-k2.5',
      updatedAt: nowIso,
      x: 0,
      z: 0,
      facingYaw: 0,
    },
  ]

  const racks: WorldRack[] = [
    { id: 'home-server', name: 'home-server', online: true, kind: 'server', x: 0, z: 0 },
    { id: 'prod-node', name: 'prod-node', online: true, kind: 'server', x: 0, z: 0 },
    { id: 'xiaomi-test', name: 'xiaomi-test', online: true, kind: 'android', x: 0, z: 0 },
    { id: 'macbook-pro', name: 'macbook-pro', online: false, kind: 'desktop', x: 0, z: 0 },
  ]

  layoutWorldGeometry(rooms, workers, racks)

  const links: WorldLink[] = [
    {
      id: 'demo-link-1',
      from: { x: workers[0].x, z: workers[0].z },
      to: { x: racks[0].x, z: racks[0].z },
      kind: 'tool',
      color: '#34d399',
    },
    {
      id: 'demo-link-2',
      from: { x: workers[3].x, z: workers[3].z },
      to: { x: workers[0].x, z: workers[0].z },
      kind: 'relay',
      color: '#38bdf8',
    },
    {
      id: 'demo-link-3',
      from: { x: workers[4].x, z: workers[4].z },
      to: { x: racks[1].x, z: racks[1].z },
      kind: 'tool',
      color: '#34d399',
    },
    {
      id: 'demo-link-4',
      from: { x: workers[2].x, z: workers[2].z },
      to: { x: workers[0].x, z: workers[0].z },
      kind: 'approval',
      color: '#f59e0b',
    },
    {
      id: 'demo-link-5',
      from: { x: workers[5].x, z: workers[5].z },
      to: { x: racks[2].x, z: racks[2].z },
      kind: 'approval',
      color: '#f59e0b',
    },
  ]

  const feed: WorldFeedItem[] = [
    {
      id: 'demo-f1',
      ts: nowIso,
      category: 'approval',
      actor: 'Astmora 负责人',
      agentId: 'proj-astmora',
      sessionId: 'main',
      text: '请求放行：git push --force origin release-preview（点击小人即可原地审批）',
      tone: 'danger',
    },
    {
      id: 'demo-f2',
      ts: nowIso,
      category: 'tool',
      actor: '前端实作窗口',
      agentId: 'proj-astmora',
      sessionId: 'fork-world',
      text: '运行 pnpm build && node --test world.test.mjs · 校验 3D 懒加载分包',
      tone: 'info',
    },
    {
      id: 'demo-f3',
      ts: nowIso,
      category: 'approval',
      actor: '产品体验官',
      agentId: 'product-experience-officer',
      sessionId: 'main',
      text: '申请重置测试库订单基线表（xiaomi-test 虚拟屏待命）',
      tone: 'warn',
    },
    {
      id: 'demo-f4',
      ts: nowIso,
      category: 'chat',
      actor: 'Astmora · 决策主脑',
      agentId: 'intelligence-hub',
      sessionId: 'main',
      text: '已通过上下文分支完成调研并派发 #104 至 Astmora 核心研发，中枢自进化今日完成 3 项规则晋升。',
      tone: 'ok',
    },
  ]

  const tasks: WorldTaskBrief[] = [
    {
      id: 'demo-task-1',
      code: 'T-104',
      title: '发布前强推清理工作区缓存并校验 Shadow Tree 回滚',
      status: 'blocked',
      approvalState: 'pending',
      priority: 'high',
      ownerAgentId: 'proj-astmora',
      ownerName: 'Astmora 负责人',
      projectSlug: 'astmora-core',
      updatedAt: nowIso,
    },
    {
      id: 'demo-task-2',
      code: 'T-105',
      title: '真机回归验收：重置商城测试订单基线表并验证下单链路',
      status: 'blocked',
      approvalState: 'pending',
      priority: 'medium',
      ownerAgentId: 'product-experience-officer',
      ownerName: '产品体验官',
      projectSlug: 'store-experience',
      updatedAt: nowIso,
    },
    {
      id: 'demo-task-3',
      code: 'T-106',
      title: '优化数字世界 3D 分包加载与雨夜光影渲染性能',
      status: 'running',
      approvalState: 'not_required',
      priority: 'medium',
      ownerAgentId: 'proj-astmora',
      ownerName: '前端实作窗口',
      projectSlug: 'astmora-core',
      updatedAt: nowIso,
    },
    {
      id: 'demo-task-4',
      code: 'T-107',
      title: '巡检 4 台算力机柜在线心跳与离线节点自动告警',
      status: 'queued',
      approvalState: 'not_required',
      priority: 'low',
      ownerAgentId: 'store-ops',
      ownerName: '运维巡检员',
      projectSlug: 'store-experience',
      updatedAt: nowIso,
    },
  ]

  return {
    mode: 'demo',
    rooms,
    workers,
    racks,
    links,
    feed,
    tasks,
    telemetry: {
      totalWorkers: workers.length,
      workingCount: workers.filter((w) => w.status === 'working').length,
      approvalCount: workers.filter((w) => w.status === 'approval').length,
      errorCount: 0,
      projectCount: rooms.length,
      onlineDevices: racks.filter((r) => r.online).length,
      totalDevices: racks.length,
      openIssues: 7,
      evolutionCommitted24h: 3,
      activeRuns: 3,
      totalModelCalls24h: 1284,
      taskSummary: {
        total: tasks.length,
        running: 1,
        queued: 1,
        blocked: 2,
        review: 0,
        pendingApproval: 2,
        needsAttention: 2,
        done: 0,
      },
    },
  }
}
