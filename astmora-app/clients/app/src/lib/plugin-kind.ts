export type PluginKind = 'app' | 'skill' | 'extension'

export type PluginKindLike = {
  kind?: string
  capabilities?: readonly string[]
  has_native_ui?: boolean
  has_bundled_ui?: boolean
  has_remote_service?: boolean
  has_skill_doc?: boolean
  has_adapter?: boolean
  declared_mcp_count?: number
  nav_entry?: unknown
}

export type PluginRecordKindLike = {
  manifest: PluginKindLike & {
    id?: string
    tools?: readonly string[]
  }
  status?: {
    enabled?: boolean
    nav_entry?: unknown
  }
}

function normalizeExplicitKind(raw: unknown): PluginKind | null {
  if (typeof raw !== 'string') return null
  const s = raw.trim().toLowerCase()
  if (s === 'app' || s === 'workbench_app' || s === 'mini_app') return 'app'
  if (s === 'skill') return 'skill'
  if (s === 'extension' || s === 'ext' || s === 'guard' || s === 'connector' || s === 'channel') {
    return 'extension'
  }
  return null
}

function isPluginRecordLike(
  input: PluginRecordKindLike | PluginKindLike,
): input is PluginRecordKindLike {
  return 'manifest' in input && Boolean(input.manifest)
}

/**
 * Single-source product classification matching Rust `astmora_plugin_spec::infer_plugin_kind`.
 * Accepts a `PluginRecord`, a `PluginManifest`, or a `MarketPluginEntry`.
 */
export function resolvePluginKind(
  input: PluginRecordKindLike | PluginKindLike | null | undefined,
): PluginKind {
  if (!input) return 'skill'
  const meta: PluginKindLike = isPluginRecordLike(input) ? input.manifest : input
  const navEntry = isPluginRecordLike(input)
    ? (input.status?.nav_entry ?? meta.nav_entry)
    : meta.nav_entry

  const explicit = normalizeExplicitKind(meta.kind)
  if (explicit) return explicit

  const caps = new Set((meta.capabilities ?? []).map((c) => c.toLowerCase()))
  if (caps.has('ui') || Boolean(navEntry) || Boolean(meta.has_native_ui) || Boolean(meta.has_bundled_ui)) {
    return 'app'
  }

  const hasSkillDoc =
    typeof meta.has_skill_doc === 'boolean'
      ? meta.has_skill_doc
      : caps.has('prompt') || caps.size === 0
  if (
    caps.has('guard') ||
    caps.has('channel') ||
    Boolean(meta.has_remote_service) ||
    (!hasSkillDoc && (Boolean(meta.has_adapter) || (meta.declared_mcp_count ?? 0) > 0))
  ) {
    return 'extension'
  }

  return 'skill'
}

export function isWorkbenchAppPlugin(
  input: PluginRecordKindLike | PluginKindLike | null | undefined,
): boolean {
  return resolvePluginKind(input) === 'app'
}

export function isCapabilityPlugin(
  input: PluginRecordKindLike | PluginKindLike | null | undefined,
): boolean {
  return resolvePluginKind(input) !== 'app'
}

export function isExtensionPlugin(
  input: PluginRecordKindLike | PluginKindLike | null | undefined,
): boolean {
  return resolvePluginKind(input) === 'extension'
}

export function isSkillPlugin(
  input: PluginRecordKindLike | PluginKindLike | null | undefined,
): boolean {
  return resolvePluginKind(input) === 'skill'
}

export function pluginKindLabel(kind: PluginKind): string {
  switch (kind) {
    case 'app':
      return '工作台应用'
    case 'extension':
      return '系统扩展'
    case 'skill':
    default:
      return '智能体技能'
  }
}

export function pluginKindShortLabel(kind: PluginKind): string {
  switch (kind) {
    case 'app':
      return '应用'
    case 'extension':
      return '扩展'
    case 'skill':
    default:
      return '技能'
  }
}

/**
 * True when an installed Workbench App (`kind === 'app'`) also exposes agent-facing
 * capabilities (MCP tools, `SKILL.md` guidance, or declared tools) so the Capabilities
 * Center and Agent selector can surface it transparently with a read-only app source badge.
 */
export function appProvidesAgentCapabilities(rec: PluginRecordKindLike): boolean {
  if (!isWorkbenchAppPlugin(rec)) return false
  const caps = new Set((rec.manifest.capabilities ?? []).map((c) => c.toLowerCase()))
  return Boolean(
    rec.manifest.has_skill_doc ||
      (rec.manifest as { has_cli?: boolean; has_rpc?: boolean }).has_cli ||
      (rec.manifest as { has_cli?: boolean; has_rpc?: boolean }).has_rpc ||
      (rec.manifest.declared_mcp_count ?? 0) > 0 ||
      (rec.manifest.tools?.length ?? 0) > 0 ||
      caps.has('tools') ||
      caps.has('prompt'),
  )
}

export function splitPluginsByKind<T extends PluginRecordKindLike | PluginKindLike>(items: readonly T[]): {
  apps: T[]
  capabilities: T[]
  skills: T[]
  extensions: T[]
} {
  const apps: T[] = []
  const capabilities: T[] = []
  const skills: T[] = []
  const extensions: T[] = []
  for (const item of items) {
    const kind = resolvePluginKind(item)
    if (kind === 'app') {
      apps.push(item)
    } else {
      capabilities.push(item)
      if (kind === 'extension') extensions.push(item)
      else skills.push(item)
    }
  }
  return { apps, capabilities, skills, extensions }
}
