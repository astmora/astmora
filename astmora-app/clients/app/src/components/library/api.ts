import { apiUrl } from '@/server-base'

export type CoreMemoryRecord = {
  id: string
  scope: string
  kind: string
  tier: string
  status: string
  content: string
  created_at: string
  updated_at: string
  pinned: boolean
  superseded_by?: string | null
  hit_count: number
  last_accessed_at?: string | null
  origin: string
  confidence: number
  tags?: string[]
}

export type CoreMemoryStats = {
  active_hot: number
  active_archive: number
  pinned: number
  obsolete: number
  archived_status: number
  embedded_active: number
  embedded_ratio: number
  embed_model_keys: string[]
  distilled_sessions: number
  last_distilled_at?: string | null
  hot_bytes_by_scope: Record<string, number>
  hot_items_by_scope: Record<string, number>
}

export type MemoryVaultFile = {
  path: string
  title: string
  category: 'index' | 'scope' | string
  scope?: string | null
  item_count: number
  updated_at: string
}

export type MemoryVaultSyncReport = {
  scopes_synced: number
  added: number
  updated: number
  unchanged: number
  removed: number
  changed_ids: string[]
}

export type ReindexVectorsReport = {
  ok: boolean
  embedder: string
  target_dim: number
  kb_sections_reindexed: number
  media_assets_reindexed: number
  memories_reindexed: number
}

export type EngineStats = {
  active_memories: number
  historical_memories: number
  pinned_memories: number
  pending_episodes: number
  total_episodes: number
  entity_count: number
  active_edges: number
  kb_collections: number
  kb_active_docs: number
  kb_distilled_docs: number
  kb_needs_review_docs: number
  kb_sections: number
  open_conflicts: number
  open_gaps: number
  media_inbox_count: number
  media_total_assets: number
  media_albums: number
  media_libraries: number
}

export type RosterAgent = {
  id: string
  name: string
  role: string
  read_only: boolean
  tools: string[]
}

export type LoopStatus = {
  ok: boolean
  embedder: string
  llm_configured: boolean
  llm_model: string
  stats: EngineStats
  agents: RosterAgent[]
}

export type MemoryItem = {
  id: string
  kind: string
  scope: string
  origin: string
  authority: number
  confidence: number
  pinned: boolean
  hit_count: number
  valid_from: string
  valid_to?: string | null
  superseded_by?: string | null
  evidence_quote?: string | null
  source_episode_id?: string | null
  l0_summary: string
  content: string
  folded_into_doc?: string | null
  created_at: string
  updated_at: string
}

export type MemorySnapshot = {
  id: string
  actor: string
  op_summary: string
  reverted: boolean
  created_at: string
}

export type EpisodeRecord = {
  id: string
  agent_id: string
  session_id: string
  workspace: string
  user_text: string
  assistant_text: string
  status: string
  created_at: string
}

export type KbCollection = {
  id: string
  name: string
  description: string
  scope: string
  source_dir: string
  readonly_imported: boolean
  doc_count: number
}

export type KbTocEntry = {
  section_id: string
  heading_path: string
  level: number
  line_start: number
  line_end: number
  l0_summary: string
}

export type KbDocument = {
  id: string
  collection_id: string
  title: string
  source_path: string
  authority: string
  version: number
  status: string
  l0_abstract: string
  l1_overview: string
  toc: KbTocEntry[]
  derived_from: string[]
  tags: string[]
  starred: boolean
  pinned: boolean
  created_at: string
  updated_at: string
}

export type UnifiedTagStat = {
  tag: string
  doc_count: number
  media_count: number
  memory_count?: number
  total: number
}

export type KnowledgeHit = {
  doc_id: string
  collection_id: string
  collection_name: string
  title: string
  authority: string
  section_id: string
  heading_path: string
  line_start: number
  line_end: number
  l0_summary: string
  snippet: string
  score: number
  memory_caveats: string[]
}

export type KbDocumentRawResponse = {
  document: KbDocument
  raw_content: string
  memory_caveats: string[]
}

export type KbSectionContent = {
  doc_id: string
  title: string
  authority: string
  section_id: string
  heading_path: string
  line_start: number
  line_end: number
  content: string
  toc: KbTocEntry[]
  memory_caveats: string[]
}

export type LoopConflict = {
  id: string
  kind: string
  memory_id: string
  doc_id?: string | null
  summary: string
  status: string
  created_at: string
}

export type KbGap = {
  id: string
  scope: string
  query: string
  miss_count: number
  status: string
  updated_at: string
}

export type EvalGateResult = {
  id: string
  name: string
  passed: boolean
  detail: string
  latency_ms: number
}

export type EvalSuiteReport = {
  total: number
  passed: number
  all_passed: boolean
  gates: EvalGateResult[]
}

export type MindGraphNode = {
  id: string
  layer: 'core' | 'memory' | 'entity' | 'distilled_kb' | 'imported_kb' | string
  label: string
  subtitle: string
  scope: string
  origin_or_authority: string
  community_id: number
  degree: number
  is_god_node: boolean
  is_orphan: boolean
  status: string
  pinned: boolean
  updated_at: string
}

export type MindGraphEdge = {
  id: string
  source: string
  target: string
  kind: 'entity_link' | 'co_occurs' | 'lineage' | 'supersedes' | 'conflict' | string
  confidence_tag: 'EXTRACTED' | 'INFERRED' | 'AMBIGUOUS' | string
  label: string
}

export type CommunitySummary = {
  community_id: number
  label: string
  size: number
  memory_count: number
  kb_count: number
  entity_count: number
  top_nodes: string[]
}

export type SurprisingBridge = {
  edge_id: string
  source_id: string
  source_label: string
  source_community: number
  target_id: string
  target_label: string
  target_community: number
  relation: string
}

export type MindGraphOverview = {
  nodes: MindGraphNode[]
  edges: MindGraphEdge[]
  communities: CommunitySummary[]
  god_nodes: MindGraphNode[]
  surprising_bridges: SurprisingBridge[]
  orphan_count: number
}

export type OrganizeSuggestion = {
  id: string
  kind: 'promote_cluster' | 'resolve_conflict' | 'review_doc' | 'fill_gap' | 'extract_pending' | string
  priority: 'high' | 'medium' | 'low' | string
  title: string
  description: string
  payload: Record<string, unknown>
}

export type MindReport = {
  generated_at: string
  health_score: number
  total_nodes: number
  total_edges: number
  community_count: number
  orphan_count: number
  god_nodes: MindGraphNode[]
  communities: CommunitySummary[]
  surprising_bridges: SurprisingBridge[]
  suggestions: OrganizeSuggestion[]
  markdown: string
}

export type ImpactAffectedItem = {
  node_id: string
  layer: string
  label: string
  severity: 'critical' | 'warning' | 'info' | string
  reason: string
}

export type ImpactRippleReport = {
  target_type: string
  target_id: string
  target_label: string
  affected: ImpactAffectedItem[]
  summary: string
}

export type TopicStoryStep = {
  step_index: number
  node_id: string
  phase: string
  timestamp: string
  title: string
  summary: string
  detail: string
}

export type TopicStoryReport = {
  query: string
  steps: TopicStoryStep[]
}

export type BacklinkRef = {
  node_id: string
  layer: string
  label: string
  relation: string
  snippet: string
  confidence_tag: string
}

export type OutgoingLinkRef = {
  target_text: string
  resolved_doc_id?: string | null
  resolved_title?: string | null
  exists: boolean
}

export type UnlinkedMentionRef = {
  source_doc_id: string
  source_title: string
  matched_text: string
  snippet: string
}

export type NodeBacklinksReport = {
  node_id: string
  node_type: string
  depth: number
  entities: string[]
  outgoing_links: OutgoingLinkRef[]
  linked_mentions: BacklinkRef[]
  unlinked_mentions: UnlinkedMentionRef[]
  lineage_sources: BacklinkRef[]
  lineage_derived: BacklinkRef[]
  conflicts: LoopConflict[]
  local_nodes: MindGraphNode[]
  local_edges: MindGraphEdge[]
}

export function normalizeNoteKey(raw: string): string {
  return raw
    .trim()
    .toLowerCase()
    .replace(/\.(md|markdown|txt)$/i, '')
    .replace(/[-_]+/g, ' ')
    .replace(/\s+/g, ' ')
    .trim()
}

export type ChatMessage = {
  role: 'user' | 'assistant'
  content: string
  citations?: ChatCitation[]
  used_llm?: boolean
  episode_id?: string | null
}

export type ChatCitation = {
  kind: 'memory' | 'kb' | 'media' | string
  id: string
  title: string
  section_id?: string | null
  heading_path?: string | null
  line_start?: number | null
  line_end?: number | null
  origin_or_authority: string
  snippet: string
  memory_caveats: string[]
  thumb_url?: string | null
  media_kind?: string | null
  space?: string | null
}

export type MindChatResponse = {
  reply: string
  used_llm: boolean
  citations: ChatCitation[]
  episode_id?: string | null
}

export type CoreBlockSummary = {
  scope: string
  markdown: string
  token_estimate: number
  pinned_count: number
}

export type RecallDebugItem = {
  id: string
  scope: string
  kind: string
  origin: string
  pinned: boolean
  content: string
  valid_to?: string | null
  breakdown: {
    fts_rank?: number | null
    fts_score: number
    vec_sim: number
    graph_hit: boolean
    authority_factor: number
    recency_factor: number
    final_score: number
  }
}

export type RecallDebugResponse = {
  query: string
  fts_query?: string | null
  query_entities: string[]
  results: RecallDebugItem[]
}

const TOKEN_STORAGE_KEY = 'astmora_mind_token'

export function getStoredToken(): string {
  try {
    return localStorage.getItem(TOKEN_STORAGE_KEY) ?? ''
  } catch {
    return ''
  }
}

export function setStoredToken(token: string) {
  try {
    if (token.trim()) {
      localStorage.setItem(TOKEN_STORAGE_KEY, token.trim())
    } else {
      localStorage.removeItem(TOKEN_STORAGE_KEY)
    }
  } catch {
    // ignore
  }
}

export class UnauthorizedError extends Error {
  constructor() {
    super('需要填写访问令牌 (ASTMORA_MIND_TOKEN)')
  }
}

export async function api<T>(path: string, init?: RequestInit): Promise<T> {
  const token = getStoredToken()
  const headers: Record<string, string> = {
    'content-type': 'application/json',
    ...(init?.headers as Record<string, string> | undefined),
  }
  if (token) {
    headers.authorization = `Bearer ${token}`
  }
  const url = path.startsWith('http://') || path.startsWith('https://') ? path : apiUrl(path)
  const res = await fetch(url, { ...init, headers })
  if (res.status === 401) {
    throw new UnauthorizedError()
  }
  const data = await res.json().catch(() => ({}))
  if (!res.ok) {
    throw new Error(typeof data?.error === 'string' ? data.error : `请求失败 (HTTP ${res.status})`)
  }
  return data as T
}

// ============================================================================
// PERSONAL + WORK MEDIA VAULT, INBOX & ALBUMS API TYPES & HELPERS
// ============================================================================

export type MediaLibrary = {
  id: string
  name: string
  space: 'inbox' | 'work' | 'personal' | 'archive' | string
  storage_mode: 'managed' | 'external' | string
  root_path: string
  agent_visible: boolean
  ai_index_policy: 'off' | 'local_only' | 'cloud_allowed' | string
  is_system: boolean
  last_scanned_at?: string | null
  asset_count: number
  total_bytes: number
  created_at: string
  updated_at: string
}

export type LinkedNoteRef = {
  doc_id: string
  title: string
  collection_id: string
}

export type MediaKeyframe = {
  id: string
  asset_id: string
  timestamp_ms: number
  thumb_url: string
  ocr_text: string
  caption: string
}

export type MediaAsset = {
  id: string
  library_id: string
  library_name: string
  storage_mode: 'managed' | 'external' | string
  space: 'inbox' | 'work' | 'personal' | 'archive' | string
  rel_path: string
  abs_path: string
  filename: string
  ext: string
  mime_type: string
  media_kind: 'image' | 'video' | 'audio' | 'document' | 'other' | string
  size_bytes: number
  sha256: string
  width?: number | null
  height?: number | null
  duration_ms?: number | null
  fps?: number | null
  video_codec?: string | null
  audio_codec?: string | null
  taken_at?: string | null
  camera_make?: string | null
  camera_model?: string | null
  gps_lat?: number | null
  gps_lon?: number | null
  thumb_url?: string | null
  preview_url?: string | null
  poster_url?: string | null
  file_url: string
  title: string
  caption: string
  ocr_text: string
  tags: string[]
  starred: boolean
  triage_status: 'inbox' | 'organized' | 'trashed' | string
  agent_visible_override?: boolean | null
  effective_agent_visible: boolean
  exif?: Record<string, unknown>
  album_ids: string[]
  linked_notes: LinkedNoteRef[]
  ai_status: 'pending' | 'indexed_local' | 'indexed_vlm' | 'skipped_off' | 'error' | string
  ai_policy_used: string
  suggested_library_id?: string | null
  suggested_reason?: string | null
  keyframes: MediaKeyframe[]
  trashed_at?: string | null
  created_at: string
  updated_at: string
}

export type MediaAlbum = {
  id: string
  name: string
  space: string
  description: string
  cover_asset_id?: string | null
  cover_thumb_url?: string | null
  item_count: number
  created_at: string
  updated_at: string
}

export type MediaVaultSummary = {
  vault_root: string
  cache_dir: string
  trash_dir: string
  ffmpeg_available: boolean
  ffprobe_available: boolean
  tesseract_available: boolean
  pdftotext_available: boolean
  vlm_configured: boolean
  vlm_model: string
  ai_indexed_count: number
  ai_pending_count: number
  watcher_active: boolean
  watched_dirs: number
  last_auto_sync_at?: string | null
  auto_synced_count: number
  inbox_count: number
  trashed_count: number
  total_assets: number
  total_bytes: number
  by_space: Record<string, number>
  by_kind: Record<string, number>
  libraries: MediaLibrary[]
  albums: MediaAlbum[]
}

export type MediaSearchHit = {
  asset: MediaAsset
  score: number
  match_reason: string
}

export type MediaAnalyzeOutcome = {
  asset: MediaAsset
  policy_used: string
  used_local_ocr: boolean
  used_vlm: boolean
  keyframes_extracted: number
  skipped: boolean
  note?: string | null
}

export type MediaBatchAnalyzeReport = {
  checked: number
  indexed_local: number
  indexed_vlm: number
  skipped: number
  errors: number
}

export type MediaUploadResponse = {
  ok: boolean
  count: number
  duplicates: number
  library_id: string
  items: Array<{ asset: MediaAsset; duplicate_of?: string | null }>
}

export type MediaScanReport = {
  library_id: string
  scanned_files: number
  added: number
  updated: number
  skipped: number
  errors: number
}

export function mediaUrl(path?: string | null): string {
  if (!path) return ''
  const resolved = path.startsWith('http://') || path.startsWith('https://') ? path : apiUrl(path)
  const token = getStoredToken()
  if (!token) return resolved
  const sep = resolved.includes('?') ? '&' : '?'
  return `${resolved}${sep}token=${encodeURIComponent(token)}`
}

export async function uploadMediaFiles(
  files: File[] | FileList,
  opts: { libraryId?: string; albumId?: string; caption?: string } = {},
): Promise<MediaUploadResponse> {
  const arr = Array.from(files)
  if (arr.length === 0) {
    throw new Error('请选择至少一个媒体文件')
  }
  const fd = new FormData()
  if (opts.libraryId) fd.append('library_id', opts.libraryId)
  if (opts.albumId) fd.append('album_id', opts.albumId)
  if (opts.caption) fd.append('caption', opts.caption)
  for (const f of arr) {
    fd.append('file', f, f.name)
  }
  const token = getStoredToken()
  const headers: Record<string, string> = {}
  if (token) headers.authorization = `Bearer ${token}`
  const res = await fetch(apiUrl('/api/library/media/upload'), {
    method: 'POST',
    headers,
    body: fd,
  })
  if (res.status === 401) throw new UnauthorizedError()
  const data = await res.json().catch(() => ({}))
  if (!res.ok) {
    throw new Error(typeof data?.error === 'string' ? data.error : `上传失败 (HTTP ${res.status})`)
  }
  return data as MediaUploadResponse
}

export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B'
  const units = ['B', 'KB', 'MB', 'GB', 'TB']
  let i = 0
  let v = bytes
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024
    i++
  }
  return `${v >= 100 || i === 0 ? Math.round(v) : v.toFixed(1)} ${units[i]}`
}

export function formatDurationMs(ms?: number | null): string {
  if (!ms || ms <= 0) return '0:00'
  const totalSec = Math.round(ms / 1000)
  const h = Math.floor(totalSec / 3600)
  const m = Math.floor((totalSec % 3600) / 60)
  const s = totalSec % 60
  if (h > 0) return `${h}:${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`
  return `${m}:${String(s).padStart(2, '0')}`
}

export function isBinaryMediaFilename(name: string): boolean {
  const ext = name.split('.').pop()?.toLowerCase() ?? ''
  return [
    'jpg', 'jpeg', 'png', 'webp', 'gif', 'bmp', 'tif', 'tiff', 'avif', 'heic', 'heif', 'svg', 'jxl',
    'mp4', 'm4v', 'mov', 'webm', 'mkv', 'avi', 'ts', 'mts',
    'mp3', 'm4a', 'aac', 'wav', 'flac', 'ogg', 'opus',
    'pdf', 'epub', 'doc', 'docx', 'xls', 'xlsx', 'ppt', 'pptx',
  ].includes(ext)
}

export function normalizeDoc(d: KbDocument): KbDocument {
  return {
    ...d,
    tags: Array.isArray(d.tags) ? d.tags : [],
    starred: Boolean(d.starred),
    pinned: Boolean(d.pinned),
  }
}

export async function fetchUnifiedTags(): Promise<UnifiedTagStat[]> {
  const res = await api<{ tags?: UnifiedTagStat[] }>('/api/library/tags')
  return res.tags ?? []
}

export type DocListParams = {
  collection_id?: string
  exclude_collections?: string[]
  status?: string
  authority?: string
  starred?: boolean
  pinned?: boolean
  tags?: string[]
  tag_mode?: 'and' | 'or'
  q?: string
  sort?: 'updated' | 'created' | 'title'
  limit?: number
}

export async function fetchDocuments(params: DocListParams = {}): Promise<KbDocument[]> {
  const qs = new URLSearchParams()
  if (params.collection_id) qs.set('collection_id', params.collection_id)
  if (params.exclude_collections && params.exclude_collections.length > 0) {
    qs.set('exclude_collections', params.exclude_collections.join(','))
  }
  if (params.status && params.status !== 'all') qs.set('status', params.status)
  if (params.authority && params.authority !== 'all') qs.set('authority', params.authority)
  if (params.starred) qs.set('starred', 'true')
  if (params.pinned) qs.set('pinned', 'true')
  if (params.tags && params.tags.length > 0) qs.set('tags', params.tags.join(','))
  if (params.tag_mode) qs.set('tag_mode', params.tag_mode)
  if (params.q?.trim()) qs.set('q', params.q.trim())
  if (params.sort) qs.set('sort', params.sort)
  qs.set('limit', String(params.limit ?? 200))
  const res = await api<{ documents?: KbDocument[] }>(`/api/library/kb/documents?${qs.toString()}`)
  return (res.documents ?? []).map(normalizeDoc)
}

export async function patchDocumentMeta(
  docId: string,
  patch: {
    title?: string
    collection_id?: string
    tags?: string[]
    starred?: boolean
    pinned?: boolean
  },
): Promise<KbDocument> {
  const res = await api<{ document: KbDocument }>(
    `/api/library/kb/documents/${encodeURIComponent(docId)}`,
    { method: 'PATCH', body: JSON.stringify(patch) },
  )
  return normalizeDoc(res.document)
}

export async function deleteDocument(docId: string): Promise<void> {
  await api(`/api/library/kb/documents/${encodeURIComponent(docId)}`, { method: 'DELETE' })
}

export async function markDocumentReviewed(docId: string): Promise<KbDocument> {
  const res = await api<{ document: KbDocument }>(
    `/api/library/kb/documents/${encodeURIComponent(docId)}/mark-reviewed`,
    { method: 'POST' },
  )
  return normalizeDoc(res.document)
}

export async function searchKbSemantic(
  query: string,
  collectionId?: string,
  limit = 12,
): Promise<KnowledgeHit[]> {
  const res = await api<{ hits?: KnowledgeHit[] }>('/api/library/kb/search', {
    method: 'POST',
    body: JSON.stringify({
      scope: { agent_id: 'intelligence-hub', owned_projects: [] },
      query,
      collection_id: collectionId || null,
      limit,
    }),
  })
  return res.hits ?? []
}

export async function uploadKbFiles(
  collectionId: string,
  files: Array<{ filename: string; content: string; authority?: string }>,
): Promise<{ count: number; conflicts_opened: number }> {
  return api('/api/library/kb/upload', {
    method: 'POST',
    body: JSON.stringify({ collection_id: collectionId, files }),
  })
}

export async function syncKbDirectory(
  collectionId: string,
  dir: string,
): Promise<{ ok: boolean; report: Record<string, unknown> }> {
  return api('/api/library/kb/sync-dir', {
    method: 'POST',
    body: JSON.stringify({ collection_id: collectionId, dir }),
  })
}

export async function fetchDocBacklinks(docId: string): Promise<NodeBacklinksReport> {
  return api<NodeBacklinksReport>(
    `/api/library/graph/backlinks?node_type=doc&node_id=${encodeURIComponent(docId)}&depth=2`,
  )
}

export async function convertWikilink(sourceDocId: string, mentionTitle: string): Promise<KbDocument> {
  const res = await api<{ document: KbDocument }>('/api/library/kb/wikilink/convert', {
    method: 'POST',
    body: JSON.stringify({ source_doc_id: sourceDocId, mention_title: mentionTitle }),
  })
  return normalizeDoc(res.document)
}

export type MediaListParams = {
  space?: string
  library_id?: string
  album_id?: string
  media_kind?: string
  triage_status?: 'active' | 'inbox' | 'organized' | 'trashed' | 'all'
  starred?: boolean
  tags?: string[]
  tag_mode?: 'and' | 'or'
  query?: string
  sort?: 'newest' | 'oldest' | 'size_desc' | 'name_asc'
  limit?: number
}

export async function fetchMediaAssets(params: MediaListParams = {}): Promise<MediaAsset[]> {
  const qs = new URLSearchParams()
  if (params.space && params.space !== 'all') qs.set('space', params.space)
  if (params.library_id) qs.set('library_id', params.library_id)
  if (params.album_id) qs.set('album_id', params.album_id)
  if (params.media_kind && params.media_kind !== 'all') qs.set('media_kind', params.media_kind)
  if (params.triage_status) qs.set('triage_status', params.triage_status)
  if (params.starred) qs.set('starred', 'true')
  if (params.tags && params.tags.length > 0) qs.set('tags', params.tags.join(','))
  if (params.tag_mode) qs.set('tag_mode', params.tag_mode)
  if (params.query?.trim()) qs.set('query', params.query.trim())
  if (params.sort) qs.set('sort', params.sort)
  qs.set('limit', String(params.limit ?? 200))
  const res = await api<{ items?: MediaAsset[]; assets?: MediaAsset[] }>(
    `/api/library/media/assets?${qs.toString()}`,
  )
  return res.items ?? res.assets ?? []
}

export async function searchMediaHybrid(q: string, limit = 24): Promise<MediaSearchHit[]> {
  const res = await api<{ hits?: MediaSearchHit[] }>(
    `/api/library/media/search?q=${encodeURIComponent(q)}&limit=${limit}&include_private=true`,
  )
  return res.hits ?? []
}

export async function updateMediaAsset(
  id: string,
  patch: {
    title?: string
    caption?: string
    ocr_text?: string
    tags?: string[]
    starred?: boolean
    agent_visible_override?: boolean | null
  },
): Promise<MediaAsset> {
  const res = await api<{ asset: MediaAsset }>(
    `/api/library/media/assets/${encodeURIComponent(id)}`,
    { method: 'PATCH', body: JSON.stringify(patch) },
  )
  return res.asset
}

export async function batchTriageMedia(req: {
  asset_ids: string[]
  action: 'organize' | 'trash' | 'restore' | 'purge' | 'star' | 'unstar' | 'add_album' | 'add_tag' | 'remove_tag'
  target_library_id?: string
  album_id?: string
  tag?: string
}): Promise<{ ok: boolean; affected: number }> {
  return api('/api/library/media/triage/batch', {
    method: 'POST',
    body: JSON.stringify(req),
  })
}

export async function convertMediaToNote(
  id: string,
  collectionId?: string,
  title?: string,
): Promise<KbDocument> {
  const res = await api<{ document: KbDocument }>(
    `/api/library/media/assets/${encodeURIComponent(id)}/to-note`,
    {
      method: 'POST',
      body: JSON.stringify({ collection_id: collectionId || null, title: title || null }),
    },
  )
  return normalizeDoc(res.document)
}

export async function analyzeMediaAsset(
  id: string,
  mode: 'auto' | 'local_only' | 'cloud_vlm' = 'auto',
): Promise<MediaAnalyzeOutcome> {
  const res = await api<{ outcome: MediaAnalyzeOutcome }>(
    `/api/library/media/assets/${encodeURIComponent(id)}/analyze`,
    { method: 'POST', body: JSON.stringify({ mode }) },
  )
  return res.outcome
}

export async function analyzePendingMedia(limit = 30): Promise<MediaBatchAnalyzeReport> {
  const res = await api<{ report: MediaBatchAnalyzeReport }>('/api/library/media/analyze-pending', {
    method: 'POST',
    body: JSON.stringify({ limit }),
  })
  return res.report
}

export async function createMediaAlbum(
  name: string,
  space = 'personal',
  description = '',
): Promise<MediaAlbum> {
  const res = await api<{ album: MediaAlbum }>('/api/library/media/albums', {
    method: 'POST',
    body: JSON.stringify({ name, space, description }),
  })
  return res.album
}

export async function deleteMediaAlbum(id: string): Promise<void> {
  await api(`/api/library/media/albums/${encodeURIComponent(id)}`, { method: 'DELETE' })
}

export async function updateAlbumItems(
  albumId: string,
  assetIds: string[],
  action: 'add' | 'remove',
): Promise<void> {
  await api(`/api/library/media/albums/${encodeURIComponent(albumId)}/items`, {
    method: 'POST',
    body: JSON.stringify({ asset_ids: assetIds, action }),
  })
}

export async function fetchConflicts(status = 'open'): Promise<LoopConflict[]> {
  const res = await api<{ conflicts?: LoopConflict[] }>(
    `/api/library/loop/conflicts?status=${encodeURIComponent(status)}`,
  )
  return res.conflicts ?? []
}

export async function resolveConflict(
  id: string,
  action: 'supersede_memory' | 'keep_memory' | 'dismiss',
): Promise<void> {
  await api(`/api/library/loop/conflicts/${encodeURIComponent(id)}/resolve`, {
    method: 'POST',
    body: JSON.stringify({ action }),
  })
}

export async function fetchKbGaps(): Promise<KbGap[]> {
  const res = await api<{ gaps?: KbGap[] }>('/api/library/kb/gaps')
  return res.gaps ?? []
}

export async function fetchLoopSuggestions(): Promise<OrganizeSuggestion[]> {
  const res = await api<{ suggestions?: OrganizeSuggestion[] }>('/api/library/loop/suggestions')
  return res.suggestions ?? []
}

export async function triggerLoopRun(): Promise<Record<string, unknown>> {
  return api('/api/library/loop/run', { method: 'POST', body: JSON.stringify({}) })
}

export type SessionSyncReport = {
  ok: boolean
  collection_id: string
  vault_dir: string
  synced: number
  unchanged: number
  skipped: number
  errors: string[]
}

export async function syncAgentSessions(opts?: {
  agent_id?: string
  session_id?: string
  include_unregistered?: boolean
}): Promise<SessionSyncReport> {
  return api<SessionSyncReport>('/api/library/sessions/sync', {
    method: 'POST',
    body: JSON.stringify(opts ?? {}),
  })
}

export async function saveMemoryVaultMarkdown(
  relPath: string,
  markdown: string,
): Promise<{ ok: boolean; markdown: string; report: MemoryVaultSyncReport; reembedded: number }> {
  return api(
    `/api/library/core-memory/vault/${encodeURIComponent(relPath).replace(/%2F/g, '/')}`,
    {
      method: 'PUT',
      body: JSON.stringify({ markdown }),
    },
  )
}

export async function updateMemoryTags(
  id: string,
  tags: string[],
): Promise<{ ok: boolean; record: CoreMemoryRecord }> {
  return api(`/api/library/core-memory/items/${encodeURIComponent(id)}/tags`, {
    method: 'PATCH',
    body: JSON.stringify({ tags }),
  })
}

export async function syncMemoryVaultFromDisk(): Promise<{
  ok: boolean
  report: MemoryVaultSyncReport
  reembedded: number
}> {
  return api('/api/library/core-memory/vault/sync-from-disk', {
    method: 'POST',
    body: JSON.stringify({}),
  })
}

export type ExperienceCard = {
  id: string
  rel_path: string
  title: string
  kind: 'pitfall' | 'debug' | 'playbook' | 'tuning' | string
  status: 'verified' | 'draft' | 'deprecated' | string
  load: 'always' | 'auto' | 'on_demand' | string
  projects: string[]
  skills: string[]
  agents: string[]
  devices: string[]
  tags: string[]
  priority: number
  hits: number
  source_session: string
  trigger_text: string
  solution_brief: string
  body_markdown: string
  updated_at: string
}

export type ExperienceHit = {
  card: ExperienceCard
  score: number
  specificity_label: string
  match_reason: string
}

export type UpsertExperienceReq = {
  id?: string
  title: string
  kind?: string
  status?: string
  load?: string
  projects?: string[]
  skills?: string[]
  agents?: string[]
  devices?: string[]
  tags?: string[]
  priority?: number
  source_session?: string
  body_markdown: string
}

export async function fetchExperiences(filter?: {
  project?: string
  skill?: string
  kind?: string
  status?: string
  tag?: string
  q?: string
}): Promise<ExperienceCard[]> {
  const qs = new URLSearchParams()
  if (filter?.project) qs.set('project', filter.project)
  if (filter?.skill) qs.set('skill', filter.skill)
  if (filter?.kind) qs.set('kind', filter.kind)
  if (filter?.status) qs.set('status', filter.status)
  if (filter?.tag) qs.set('tag', filter.tag)
  if (filter?.q) qs.set('q', filter.q)
  const suffix = qs.toString() ? `?${qs.toString()}` : ''
  const res = await api<{ items?: ExperienceCard[] }>(`/api/library/experiences${suffix}`)
  return res.items ?? []
}

export async function upsertExperience(req: UpsertExperienceReq): Promise<ExperienceCard> {
  const res = await api<{ experience: ExperienceCard }>('/api/library/experiences', {
    method: 'POST',
    body: JSON.stringify(req),
  })
  return res.experience
}

export async function deleteExperience(id: string): Promise<void> {
  await api(`/api/library/experiences/${encodeURIComponent(id)}`, { method: 'DELETE' })
}

export async function recallExperiences(query: {
  query?: string
  project?: string
  skills?: string[]
  agent_id?: string
  kinds?: string[]
  load_mode?: string
  limit?: number
}): Promise<ExperienceHit[]> {
  const res = await api<{ hits?: ExperienceHit[] }>('/api/library/experiences/recall', {
    method: 'POST',
    body: JSON.stringify(query),
  })
  return res.hits ?? []
}

export type RebuildAllFromDiskReport = {
  ok: boolean
  docs: { scanned: number; added_or_updated: number; unchanged: number; errors: string[] }
  experiences: { scanned: number; indexed: number; errors: string[] }
  media?: {
    libraries_scanned: number
    files_discovered: number
    sidecars_scanned: number
    metadata_restored: number
    unchanged: number
  }
  memory: MemoryVaultSyncReport
  memory_reembedded: number
}

export async function rebuildAllFromDisk(): Promise<RebuildAllFromDiskReport> {
  return api<RebuildAllFromDiskReport>('/api/library/rebuild-from-disk', {
    method: 'POST',
    body: JSON.stringify({}),
  })
}

export type EnduranceMaintenanceReport = {
  ran_at: string
  duration_ms: number
  llm_logs?: {
    bodies_cleared: number
    rows_deleted: number
    wal_checkpointed: boolean
    vacuumed: boolean
  } | null
  library_wal_checkpointed: boolean
  session_locks_swept: number
  experience_hits_flushed: number
  vectors: {
    core_memory_healed: number
    experiences_healed: number
    kb_reindexed: boolean
    target_dim?: number | null
  }
  notes: string[]
}

export type EnduranceStatus = {
  watcher: {
    active: boolean
    watched_dirs: string[]
    last_sync_at?: string | null
    docs_synced_total: number
    experiences_synced_total: number
    memory_synced_total: number
    media_synced_total?: number
    poll_active?: boolean
    poll_interval_secs?: number
    is_network_fs?: boolean
    poll_syncs_total?: number
  }
  last_maintenance?: EnduranceMaintenanceReport | null
}

export async function fetchEnduranceStatus(): Promise<EnduranceStatus | null> {
  const res = await api<{ status?: EnduranceStatus }>('/api/library/maintenance/status')
  return res.status ?? null
}

export async function runEnduranceMaintenance(vacuum = false): Promise<EnduranceMaintenanceReport> {
  const res = await api<{ report: EnduranceMaintenanceReport }>('/api/library/maintenance/run-now', {
    method: 'POST',
    body: JSON.stringify({ vacuum }),
  })
  return res.report
}

export type VaultTemplateItem = {
  id: string
  filename: string
  label: string
  description: string
  default_collection: string
  initial_title: string
  content: string
  is_custom: boolean
}

export async function fetchVaultTemplates(): Promise<VaultTemplateItem[]> {
  const res = await api<{ templates?: VaultTemplateItem[] }>('/api/library/vault/templates')
  return res.templates ?? []
}

export type CreateVaultProjectResult = {
  ok: boolean
  slug: string
  collection_id: string
  collection_name: string
  media_library_id: string
  readme_doc_id?: string | null
  path: string
}

export async function createVaultProject(req: {
  slug: string
  title?: string
  description?: string
}): Promise<CreateVaultProjectResult> {
  return api<CreateVaultProjectResult>('/api/library/vault/projects', {
    method: 'POST',
    body: JSON.stringify(req),
  })
}

export type VaultStorageConfig = {
  ok: boolean
  vault_dir: string
  workspace_root?: string
  default_vault_dir: string
  configured_vault_dir?: string | null
  env_override?: string | null
  data_dir: string
  fs_type?: string | null
  is_network_fs: boolean
  poll_interval_secs?: number | null
  effective_poll_interval_secs: number
  vault_changed?: boolean
  restart_recommended?: boolean
}

export async function fetchVaultConfig(): Promise<VaultStorageConfig> {
  return api<VaultStorageConfig>('/api/library/vault/config')
}

export async function updateVaultConfig(req: {
  vault_dir?: string
  poll_interval_secs?: number | null
}): Promise<VaultStorageConfig> {
  return api<VaultStorageConfig>('/api/library/vault/config', {
    method: 'PUT',
    body: JSON.stringify(req),
  })
}
