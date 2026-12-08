export type ModelPrefixInfo = {
  key: string
  label: string
  shortLabel: string
  fromSlash: boolean
}

export type ModelPrefixEntry<T> = {
  item: T
  id: string
  fullLabel: string
  displayLabel: string
}

export type ModelPrefixGroup<T> = {
  key: string
  label: string
  entries: ModelPrefixEntry<T>[]
}

export const OTHER_PREFIX_KEY = '__other__'

const CANONICAL_PREFIX_LABELS: Record<string, string> = {
  claude: 'Claude',
  gemini: 'Gemini',
  glm: 'GLM',
  gpt: 'GPT',
  grok: 'Grok',
  minimax: 'MiniMax',
  deepseek: 'DeepSeek',
  qwen: 'Qwen',
  kimi: 'Kimi',
  doubao: 'Doubao',
  mistral: 'Mistral',
  llama: 'Llama',
  command: 'Command',
  o1: 'O1',
  o3: 'O3',
  o4: 'O4',
}

/**
 * Extract a prefix group from a model ID / display label.
 *
 * 1. If the text contains `/`, the segment before the first `/` is the group
 *    prefix (e.g. `假流式/gemini-3.8-flash` -> `假流式`, `AxonHub/GLM-5.3` -> `AxonHub`),
 *    and the remainder becomes `shortLabel`.
 * 2. Otherwise split on the first `-`, `_`, `:`, or whitespace to extract the
 *    leading family token (e.g. `claude-opus-5-5` -> `Claude`, `MiniMax-M3` -> `MiniMax`).
 */
export function extractModelPrefix(id: string, displayLabel?: string): ModelPrefixInfo {
  const full = (displayLabel?.trim() || id.trim())
  const slashIdx = full.indexOf('/')
  if (slashIdx > 0 && slashIdx < full.length - 1) {
    const rawPrefix = full.slice(0, slashIdx).trim()
    const rest = full.slice(slashIdx + 1).trim()
    if (rawPrefix) {
      const key = rawPrefix.toLowerCase()
      return {
        key,
        label: CANONICAL_PREFIX_LABELS[key] ?? rawPrefix,
        shortLabel: rest || full,
        fromSlash: true,
      }
    }
  }

  const idSlashIdx = id.indexOf('/')
  if (idSlashIdx > 0 && idSlashIdx < id.length - 1) {
    const rawPrefix = id.slice(0, idSlashIdx).trim()
    const rest = id.slice(idSlashIdx + 1).trim()
    if (rawPrefix) {
      const key = rawPrefix.toLowerCase()
      return {
        key,
        label: CANONICAL_PREFIX_LABELS[key] ?? rawPrefix,
        shortLabel: rest || full,
        fromSlash: true,
      }
    }
  }

  const target = displayLabel?.trim() || id.trim() || full
  const sepMatch = target.match(/^([^-\s_:./]+)[-_:.\s]/u)
  const rawToken = (sepMatch ? sepMatch[1] : target).trim()
  if (!rawToken) {
    return { key: OTHER_PREFIX_KEY, label: '其他', shortLabel: full, fromSlash: false }
  }
  const key = rawToken.toLowerCase()
  return {
    key,
    label: CANONICAL_PREFIX_LABELS[key] ?? rawToken,
    shortLabel: full,
    fromSlash: false,
  }
}

/**
 * Group models by prefix, merging case variants (`MiniMax-*` + `minimax-*`),
 * keeping slash-prefixed and well-known model families as top-level groups,
 * and optionally folding miscellaneous singletons into `其他` when there are
 * many distinct prefixes.
 */
export function groupModelsByPrefix<T>(
  items: readonly T[],
  getId: (item: T) => string,
  getLabel?: (item: T) => string,
): ModelPrefixGroup<T>[] {
  if (items.length === 0) return []

  type Bucket = {
    key: string
    label: string
    fromSlash: boolean
    entries: ModelPrefixEntry<T>[]
  }

  const buckets = new Map<string, Bucket>()
  for (const item of items) {
    const id = getId(item)
    const fullLabel = getLabel ? getLabel(item) : id
    const info = extractModelPrefix(id, fullLabel)
    const existing = buckets.get(info.key)
    const entry: ModelPrefixEntry<T> = {
      item,
      id,
      fullLabel,
      displayLabel: info.fromSlash ? info.shortLabel : fullLabel,
    }
    if (existing) {
      existing.entries.push(entry)
      if (info.fromSlash) existing.fromSlash = true
    } else {
      buckets.set(info.key, {
        key: info.key,
        label: info.label,
        fromSlash: info.fromSlash,
        entries: [entry],
      })
    }
  }

  const bucketList = Array.from(buckets.values())
  const shouldFoldSingletons = bucketList.length > 6
  const miscSingletons = shouldFoldSingletons
    ? bucketList.filter(
        (b) =>
          b.key !== OTHER_PREFIX_KEY &&
          b.entries.length === 1 &&
          !b.fromSlash &&
          !(b.key in CANONICAL_PREFIX_LABELS),
      )
    : []

  const foldKeys = miscSingletons.length >= 2 ? new Set(miscSingletons.map((b) => b.key)) : new Set<string>()

  const finalGroups: ModelPrefixGroup<T>[] = []
  const otherEntries: ModelPrefixEntry<T>[] = []

  for (const bucket of bucketList) {
    if (bucket.key === OTHER_PREFIX_KEY || foldKeys.has(bucket.key)) {
      otherEntries.push(
        ...bucket.entries.map((e) => ({
          ...e,
          displayLabel: e.fullLabel,
        })),
      )
    } else {
      finalGroups.push({
        key: bucket.key,
        label: bucket.label,
        entries: bucket.entries,
      })
    }
  }

  finalGroups.sort((a, b) => {
    const aAscii = /^[a-z0-9]/i.test(a.label)
    const bAscii = /^[a-z0-9]/i.test(b.label)
    if (aAscii !== bAscii) return aAscii ? -1 : 1
    return a.label.localeCompare(b.label, 'zh-CN', { sensitivity: 'base' })
  })

  if (otherEntries.length > 0) {
    otherEntries.sort((a, b) => a.fullLabel.localeCompare(b.fullLabel, 'zh-CN', { sensitivity: 'base' }))
    finalGroups.push({
      key: OTHER_PREFIX_KEY,
      label: '其他',
      entries: otherEntries,
    })
  }

  return finalGroups
}
