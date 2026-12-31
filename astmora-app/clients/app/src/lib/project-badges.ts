export type ProjectBadgeAgentLike = {
  id: string
  name?: string
  nickname?: string
  ownedProjects?: ReadonlyArray<string>
  archived?: boolean
}

export type ProjectBadgeTone = {
  badgeClass: string
  activeFilterClass: string
  dotClass: string
}

export type AgentProjectTeamBadge = {
  slug: string
  label: string
  /** Role suffix extracted when the agent name follows `<project> · <role>`. */
  roleSuffix: string
  tone: ProjectBadgeTone
}

export type ProjectTeamSummary = {
  slug: string
  label: string
  count: number
  tone: ProjectBadgeTone
}

const PROJECT_BADGE_TONES: ReadonlyArray<ProjectBadgeTone> = [
  {
    badgeClass:
      'border-sky-500/20 bg-sky-500/10 text-sky-700 dark:border-sky-400/25 dark:bg-sky-400/14 dark:text-sky-300',
    activeFilterClass:
      'border-sky-500/35 bg-sky-500/15 font-medium text-sky-700 dark:border-sky-400/35 dark:bg-sky-400/20 dark:text-sky-300',
    dotClass: 'bg-sky-500 dark:bg-sky-400',
  },
  {
    badgeClass:
      'border-emerald-500/20 bg-emerald-500/10 text-emerald-700 dark:border-emerald-400/25 dark:bg-emerald-400/14 dark:text-emerald-300',
    activeFilterClass:
      'border-emerald-500/35 bg-emerald-500/15 font-medium text-emerald-700 dark:border-emerald-400/35 dark:bg-emerald-400/20 dark:text-emerald-300',
    dotClass: 'bg-emerald-500 dark:bg-emerald-400',
  },
  {
    badgeClass:
      'border-violet-500/20 bg-violet-500/10 text-violet-700 dark:border-violet-400/25 dark:bg-violet-400/14 dark:text-violet-300',
    activeFilterClass:
      'border-violet-500/35 bg-violet-500/15 font-medium text-violet-700 dark:border-violet-400/35 dark:bg-violet-400/20 dark:text-violet-300',
    dotClass: 'bg-violet-500 dark:bg-violet-400',
  },
  {
    badgeClass:
      'border-amber-500/22 bg-amber-500/10 text-amber-700 dark:border-amber-400/25 dark:bg-amber-400/14 dark:text-amber-300',
    activeFilterClass:
      'border-amber-500/35 bg-amber-500/15 font-medium text-amber-700 dark:border-amber-400/35 dark:bg-amber-400/20 dark:text-amber-300',
    dotClass: 'bg-amber-500 dark:bg-amber-400',
  },
  {
    badgeClass:
      'border-rose-500/20 bg-rose-500/10 text-rose-700 dark:border-rose-400/25 dark:bg-rose-400/14 dark:text-rose-300',
    activeFilterClass:
      'border-rose-500/35 bg-rose-500/15 font-medium text-rose-700 dark:border-rose-400/35 dark:bg-rose-400/20 dark:text-rose-300',
    dotClass: 'bg-rose-500 dark:bg-rose-400',
  },
  {
    badgeClass:
      'border-cyan-500/20 bg-cyan-500/10 text-cyan-700 dark:border-cyan-400/25 dark:bg-cyan-400/14 dark:text-cyan-300',
    activeFilterClass:
      'border-cyan-500/35 bg-cyan-500/15 font-medium text-cyan-700 dark:border-cyan-400/35 dark:bg-cyan-400/20 dark:text-cyan-300',
    dotClass: 'bg-cyan-500 dark:bg-cyan-400',
  },
  {
    badgeClass:
      'border-indigo-500/20 bg-indigo-500/10 text-indigo-700 dark:border-indigo-400/25 dark:bg-indigo-400/14 dark:text-indigo-300',
    activeFilterClass:
      'border-indigo-500/35 bg-indigo-500/15 font-medium text-indigo-700 dark:border-indigo-400/35 dark:bg-indigo-400/20 dark:text-indigo-300',
    dotClass: 'bg-indigo-500 dark:bg-indigo-400',
  },
  {
    badgeClass:
      'border-teal-500/20 bg-teal-500/10 text-teal-700 dark:border-teal-400/25 dark:bg-teal-400/14 dark:text-teal-300',
    activeFilterClass:
      'border-teal-500/35 bg-teal-500/15 font-medium text-teal-700 dark:border-teal-400/35 dark:bg-teal-400/20 dark:text-teal-300',
    dotClass: 'bg-teal-500 dark:bg-teal-400',
  },
]

const ROLE_SUFFIX_RE =
  /\s*(?:项目负责人|负责人|专职\s*QA|项目\s*UI|体验官|数据查询专家|开源训练专家|助手)$/u

export function normalizeProjectSlug(raw: string | undefined | null): string {
  return (raw ?? '')
    .trim()
    .replace(/^\.\/+/, '')
    .replace(/^projects\//i, '')
    .replace(/\/+$/, '')
    .toLowerCase()
}

export function projectBadgeTone(slug: string): ProjectBadgeTone {
  let hash = 2166136261
  for (let i = 0; i < slug.length; i += 1) {
    hash ^= slug.charCodeAt(i)
    hash = Math.imul(hash, 16777619)
  }
  const idx = (hash >>> 0) % PROJECT_BADGE_TONES.length
  return PROJECT_BADGE_TONES[idx]
}

/**
 * Extracts the single dedicated project slug owned by an agent.
 * Multi-project global specialists (e.g. product-experience-officer spanning 8 repos)
 * intentionally return `null` so they are not mislabeled as belonging to one team.
 */
export function resolveDedicatedProjectSlug(agent: ProjectBadgeAgentLike): string | null {
  const rawList = agent.ownedProjects ?? []
  const unique: string[] = []
  for (const item of rawList) {
    const slug = normalizeProjectSlug(item)
    if (slug && !unique.includes(slug)) unique.push(slug)
  }
  if (unique.length === 1) return unique[0]
  if (unique.length > 1 && agent.id.startsWith('proj-')) return unique[0]
  return null
}

function inferLabelFromAgentName(agent: ProjectBadgeAgentLike): {
  label: string
  priority: number
} | null {
  const rawName = (agent.name || agent.nickname || '').trim()
  if (!rawName) return null
  const dotIdx = rawName.indexOf('·')
  if (dotIdx > 0) {
    const prefix = rawName.slice(0, dotIdx).trim()
    if (prefix) return { label: prefix, priority: 3 }
  }
  const stripped = rawName.replace(ROLE_SUFFIX_RE, '').trim()
  if (stripped && stripped !== rawName) {
    return { label: stripped, priority: agent.id.startsWith('proj-') ? 2 : 1 }
  }
  return null
}

export function buildProjectLabelMap(
  agents: ReadonlyArray<ProjectBadgeAgentLike>,
): Map<string, string> {
  const best = new Map<string, { label: string; priority: number }>()
  for (const agent of agents) {
    const slug = resolveDedicatedProjectSlug(agent)
    if (!slug) continue
    const inferred = inferLabelFromAgentName(agent)
    if (!inferred) continue
    const prev = best.get(slug)
    if (!prev || inferred.priority > prev.priority) {
      best.set(slug, inferred)
    }
  }
  const map = new Map<string, string>()
  for (const [slug, item] of best.entries()) {
    map.set(slug, item.label)
  }
  return map
}

export function resolveAgentProjectTeam(
  agent: ProjectBadgeAgentLike,
  labelMap?: ReadonlyMap<string, string>,
): AgentProjectTeamBadge | null {
  const slug = resolveDedicatedProjectSlug(agent)
  if (!slug) return null
  const fallback = inferLabelFromAgentName(agent)?.label ?? slug
  const label = labelMap?.get(slug) || fallback

  let roleSuffix = ''
  const display = (agent.nickname || agent.name || '').trim()
  const dotIdx = display.indexOf('·')
  if (dotIdx > 0) {
    const prefix = display.slice(0, dotIdx).trim()
    const suffix = display.slice(dotIdx + 1).trim()
    if (suffix && (prefix === label || prefix.toLowerCase() === slug)) {
      roleSuffix = suffix
    }
  }

  return {
    slug,
    label,
    roleSuffix,
    tone: projectBadgeTone(slug),
  }
}

export function collectProjectTeams(
  agents: ReadonlyArray<ProjectBadgeAgentLike>,
  options: { includeArchived?: boolean } = {},
): ProjectTeamSummary[] {
  const includeArchived = options.includeArchived ?? false
  const filtered = agents.filter(
    (a) => a.id !== 'intelligence-hub' && (includeArchived || !a.archived),
  )
  const labelMap = buildProjectLabelMap(agents)
  const counts = new Map<string, number>()
  for (const agent of filtered) {
    const slug = resolveDedicatedProjectSlug(agent)
    if (!slug) continue
    counts.set(slug, (counts.get(slug) ?? 0) + 1)
  }
  return Array.from(counts.entries())
    .map(([slug, count]) => ({
      slug,
      label: labelMap.get(slug) || slug,
      count,
      tone: projectBadgeTone(slug),
    }))
    .sort((a, b) => {
      if (b.count !== a.count) return b.count - a.count
      return a.label.localeCompare(b.label, 'zh-CN')
    })
}
