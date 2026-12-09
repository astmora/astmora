/**
 * Pure client-side local search helpers for E2EE & local group chats.
 *
 * Security invariant:
 * - Search runs strictly over locally decrypted `GroupEventView` messages in memory.
 * - Plaintext keywords or sender filters are NEVER sent to the backend/Hub.
 * - Undecrypted / locked / failed-decryption messages and non-message system events are skipped.
 */

export type GroupEventSearchInput = {
  seq: number
  kind: string
  sender_node_id: string
  sender_name: string
  body: string
  payload?: Record<string, unknown> | null
  created_at: string
}

export type GroupSearchSenderMeta = {
  key: string
  label: string
  isAgent: boolean
  nodeId: string
  agentId: string
  searchAliases: string[]
}

export type GroupSearchSenderOption = {
  key: string
  label: string
  isAgent: boolean
  nodeId: string
  agentId: string
  messageCount: number
}

export type GroupSearchSnippetPart = {
  text: string
  matched: boolean
}

export type GroupSearchHit = {
  seq: number
  senderKey: string
  senderLabel: string
  senderNodeId: string
  senderAgentId: string
  isAgent: boolean
  createdAt: string
  snippet: string
  matchStart: number
  matchEnd: number
  parts: GroupSearchSnippetPart[]
  matchCount: number
}

export type GroupLocalSearchOptions = {
  keyword?: string
  sender?: string
  agentDisplayMap?: ReadonlyMap<string, string>
  limit?: number
  snippetMaxLength?: number
}

export type GroupLocalSearchResult = {
  hits: GroupSearchHit[]
  totalMatched: number
  scannedCount: number
  skippedEncryptedCount: number
  oldestLoadedSeq: number
  newestLoadedSeq: number
}

const UNDECRYPTED_E2EE_STATUSES = new Set([
  'locked',
  'decrypt_failed',
  'unreadable',
  'encrypted',
])

function shortNodeId(nodeId: string): string {
  const trimmed = (nodeId || '').trim()
  if (trimmed.length <= 12) return trimmed
  return `${trimmed.slice(0, 6)}…${trimmed.slice(-4)}`
}

/**
 * Returns true if the event is an E2EE message whose plaintext is unavailable locally.
 */
export function isUndecryptedGroupEvent(ev: GroupEventSearchInput): boolean {
  const payload = ev.payload
  if (!payload || typeof payload !== 'object') return false
  const status = typeof payload.e2ee_status === 'string' ? payload.e2ee_status.trim().toLowerCase() : ''
  if (status && UNDECRYPTED_E2EE_STATUSES.has(status)) return true
  if (payload.locked === true || payload.encrypted === true) return true
  return false
}

/**
 * Returns true if the event is a locally decrypted non-empty chat message eligible for local search.
 */
export function isSearchableDecryptedGroupEvent(ev: GroupEventSearchInput): boolean {
  if (!ev || !Number.isFinite(ev.seq) || ev.seq <= 0) return false
  if (ev.kind !== 'message') return false
  if (isUndecryptedGroupEvent(ev)) return false
  if (typeof ev.body !== 'string' || !ev.body.trim()) return false
  return true
}

/**
 * Resolves display metadata and searchable aliases for a message sender (human peer or agent).
 */
export function resolveGroupSearchSender(
  ev: GroupEventSearchInput,
  agentDisplayMap?: ReadonlyMap<string, string>,
): GroupSearchSenderMeta {
  const payload = ev.payload && typeof ev.payload === 'object' ? ev.payload : null
  const isAgent = payload?.sender_type === 'agent'
  const nodeId = (ev.sender_node_id || '').trim()
  const senderName = (ev.sender_name || '').trim()
  const hostLabel = senderName || shortNodeId(nodeId)
  const agentId =
    typeof payload?.sender_agent_id === 'string' ? payload.sender_agent_id.trim() : ''
  const liveLabel =
    isAgent && agentId ? agentDisplayMap?.get(`${nodeId}:${agentId}`)?.trim() : undefined
  const snapNick =
    typeof payload?.sender_agent_nickname === 'string' ? payload.sender_agent_nickname.trim() : ''
  const snapName =
    typeof payload?.sender_agent_name === 'string' ? payload.sender_agent_name.trim() : ''
  const agentName = liveLabel || snapNick || snapName || agentId || '智能体'
  const label = isAgent ? agentName : hostLabel || '未知成员'
  const key = isAgent ? `agent:${nodeId}:${agentId}` : `node:${nodeId}`

  const aliasSet = new Set<string>()
  const addAlias = (v?: string) => {
    const clean = (v || '').trim().toLowerCase()
    if (clean) aliasSet.add(clean)
  }
  addAlias(key)
  addAlias(label)
  addAlias(senderName)
  addAlias(nodeId)
  if (isAgent) {
    addAlias(agentId)
    addAlias(snapNick)
    addAlias(snapName)
    addAlias(liveLabel)
  }

  return {
    key,
    label,
    isAgent,
    nodeId,
    agentId,
    searchAliases: Array.from(aliasSet),
  }
}

/**
 * Collects unique senders from locally decrypted searchable messages,
 * ordered by message count descending, then label ascending.
 */
export function collectGroupSearchSenders(
  events: readonly GroupEventSearchInput[],
  agentDisplayMap?: ReadonlyMap<string, string>,
): GroupSearchSenderOption[] {
  const map = new Map<string, GroupSearchSenderOption>()
  for (const ev of events) {
    if (!isSearchableDecryptedGroupEvent(ev)) continue
    const meta = resolveGroupSearchSender(ev, agentDisplayMap)
    const existing = map.get(meta.key)
    if (existing) {
      existing.messageCount += 1
      if (meta.label && existing.label === shortNodeId(meta.nodeId)) {
        existing.label = meta.label
      }
    } else {
      map.set(meta.key, {
        key: meta.key,
        label: meta.label,
        isAgent: meta.isAgent,
        nodeId: meta.nodeId,
        agentId: meta.agentId,
        messageCount: 1,
      })
    }
  }
  return Array.from(map.values()).sort((a, b) => {
    if (b.messageCount !== a.messageCount) return b.messageCount - a.messageCount
    return a.label.localeCompare(b.label, 'zh-CN')
  })
}

function splitSnippetParts(snippet: string, keywordLower: string): GroupSearchSnippetPart[] {
  if (!keywordLower || !snippet) {
    return snippet ? [{ text: snippet, matched: false }] : []
  }
  const snippetLower = snippet.toLowerCase()
  const kwLen = keywordLower.length
  const parts: GroupSearchSnippetPart[] = []
  let cursor = 0
  while (cursor < snippet.length) {
    const idx = snippetLower.indexOf(keywordLower, cursor)
    if (idx === -1) {
      parts.push({ text: snippet.slice(cursor), matched: false })
      break
    }
    if (idx > cursor) {
      parts.push({ text: snippet.slice(cursor, idx), matched: false })
    }
    parts.push({ text: snippet.slice(idx, idx + kwLen), matched: true })
    cursor = idx + kwLen
  }
  return parts.length > 0 ? parts : [{ text: snippet, matched: false }]
}

/**
 * Builds a single-line excerpt around the first case-insensitive match of `keyword`
 * together with exact `[matchStart, matchEnd)` indices and highlight parts.
 */
export function buildSearchSnippet(
  body: string,
  keyword: string,
  maxLength = 110,
): {
  snippet: string
  matchStart: number
  matchEnd: number
  parts: GroupSearchSnippetPart[]
  matchCount: number
} {
  const normalized = body.replace(/\s+/g, ' ').trim()
  const safeMax = Math.max(16, Math.floor(maxLength))
  const cleanKeyword = keyword.trim()

  if (!cleanKeyword) {
    const truncated =
      normalized.length > safeMax ? `${normalized.slice(0, safeMax)}…` : normalized
    return {
      snippet: truncated,
      matchStart: -1,
      matchEnd: -1,
      parts: truncated ? [{ text: truncated, matched: false }] : [],
      matchCount: 0,
    }
  }

  const lowerText = normalized.toLowerCase()
  const lowerKw = cleanKeyword.toLowerCase()
  const kwLen = lowerKw.length

  let firstIdx = -1
  let matchCount = 0
  let searchPos = 0
  while (searchPos <= lowerText.length - kwLen) {
    const found = lowerText.indexOf(lowerKw, searchPos)
    if (found === -1) break
    if (firstIdx === -1) firstIdx = found
    matchCount += 1
    searchPos = found + kwLen
  }

  if (firstIdx === -1) {
    const truncated =
      normalized.length > safeMax ? `${normalized.slice(0, safeMax)}…` : normalized
    return {
      snippet: truncated,
      matchStart: -1,
      matchEnd: -1,
      parts: truncated ? [{ text: truncated, matched: false }] : [],
      matchCount: 0,
    }
  }

  let winStart = 0
  let winEnd = normalized.length
  if (normalized.length > safeMax) {
    if (kwLen >= safeMax) {
      winStart = firstIdx
      winEnd = Math.min(normalized.length, firstIdx + safeMax)
    } else {
      const beforeBudget = Math.floor((safeMax - kwLen) * 0.35)
      winStart = Math.max(0, firstIdx - beforeBudget)
      winEnd = Math.min(normalized.length, winStart + safeMax)
      if (winEnd - winStart < safeMax) {
        winStart = Math.max(0, winEnd - safeMax)
      }
    }
  }

  const hasLeadingEllipsis = winStart > 0
  const hasTrailingEllipsis = winEnd < normalized.length
  const prefixOffset = hasLeadingEllipsis ? 1 : 0
  const slice = normalized.slice(winStart, winEnd)
  const snippet = `${hasLeadingEllipsis ? '…' : ''}${slice}${hasTrailingEllipsis ? '…' : ''}`

  const matchStart = firstIdx - winStart + prefixOffset
  const matchEnd = Math.min(
    snippet.length - (hasTrailingEllipsis ? 1 : 0),
    matchStart + kwLen,
  )

  const parts =
    kwLen >= safeMax
      ? [
          ...(hasLeadingEllipsis ? [{ text: '…', matched: false }] : []),
          { text: slice, matched: true },
          ...(hasTrailingEllipsis ? [{ text: '…', matched: false }] : []),
        ]
      : splitSnippetParts(snippet, lowerKw)

  return {
    snippet,
    matchStart,
    matchEnd,
    parts,
    matchCount,
  }
}

function matchesSenderFilter(meta: GroupSearchSenderMeta, senderFilter: string): boolean {
  const clean = senderFilter.trim()
  if (!clean) return true
  if (meta.key === clean) return true
  const lower = clean.toLowerCase()
  return meta.searchAliases.some((alias) => alias.includes(lower))
}

/**
 * Searches locally decrypted group messages by keyword (case-insensitive) and/or sender filter.
 * Results are ordered by `seq` descending (newest first).
 */
export function searchGroupMessagesLocally(
  events: readonly GroupEventSearchInput[],
  options: GroupLocalSearchOptions,
): GroupLocalSearchResult {
  const keyword = (options.keyword || '').trim()
  const keywordLower = keyword.toLowerCase()
  const sender = (options.sender || '').trim()
  const limit = Math.max(1, Math.floor(options.limit ?? 100))
  const snippetMaxLength = Math.max(16, Math.floor(options.snippetMaxLength ?? 110))

  let scannedCount = 0
  let skippedEncryptedCount = 0
  let oldestLoadedSeq = 0
  let newestLoadedSeq = 0
  const matchedHits: GroupSearchHit[] = []

  for (const ev of events) {
    if (ev && Number.isFinite(ev.seq) && ev.seq > 0) {
      if (oldestLoadedSeq === 0 || ev.seq < oldestLoadedSeq) oldestLoadedSeq = ev.seq
      if (ev.seq > newestLoadedSeq) newestLoadedSeq = ev.seq
    }

    if (ev?.kind === 'message' && isUndecryptedGroupEvent(ev)) {
      skippedEncryptedCount += 1
      continue
    }

    if (!isSearchableDecryptedGroupEvent(ev)) {
      continue
    }

    scannedCount += 1

    if (!keyword && !sender) {
      continue
    }

    const senderMeta = resolveGroupSearchSender(ev, options.agentDisplayMap)
    if (sender && !matchesSenderFilter(senderMeta, sender)) {
      continue
    }

    if (keywordLower) {
      const normalizedLower = ev.body.replace(/\s+/g, ' ').trim().toLowerCase()
      if (!normalizedLower.includes(keywordLower)) {
        continue
      }
    }

    const snippetInfo = buildSearchSnippet(ev.body, keyword, snippetMaxLength)
    matchedHits.push({
      seq: ev.seq,
      senderKey: senderMeta.key,
      senderLabel: senderMeta.label,
      senderNodeId: senderMeta.nodeId,
      senderAgentId: senderMeta.agentId,
      isAgent: senderMeta.isAgent,
      createdAt: ev.created_at,
      snippet: snippetInfo.snippet,
      matchStart: snippetInfo.matchStart,
      matchEnd: snippetInfo.matchEnd,
      parts: snippetInfo.parts,
      matchCount: snippetInfo.matchCount,
    })
  }

  matchedHits.sort((a, b) => b.seq - a.seq)

  return {
    hits: matchedHits.slice(0, limit),
    totalMatched: matchedHits.length,
    scannedCount,
    skippedEncryptedCount,
    oldestLoadedSeq,
    newestLoadedSeq,
  }
}

/**
 * Computes `(afterSeq, beforeSeq)` query bounds centered on `aroundSeq`
 * (aligned with server `groups.rs` around_seq window semantics).
 */
export function buildAroundSeqWindow(
  aroundSeq: number,
  limit = 80,
): { afterSeq: number; beforeSeq: number } {
  const safeAround = Math.max(1, Math.floor(aroundSeq))
  const safeLimit = Math.max(1, Math.min(200, Math.floor(limit || 80)))
  const half = Math.max(1, Math.floor(safeLimit / 2))
  return {
    afterSeq: Math.max(0, safeAround - half - 1),
    beforeSeq: safeAround + half + 1,
  }
}

/**
 * Deduplicates and merges two event arrays in ascending `seq` order,
 * preferring incoming events on collision.
 */
export function mergeGroupEventsBySeq<T extends { seq: number }>(
  existing: readonly T[],
  incoming: readonly T[],
): T[] {
  const bySeq = new Map<number, T>()
  for (const ev of existing) bySeq.set(ev.seq, ev)
  for (const ev of incoming) bySeq.set(ev.seq, ev)
  return Array.from(bySeq.values()).sort((a, b) => a.seq - b.seq)
}
