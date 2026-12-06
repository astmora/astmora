export interface WorkspacePathTarget {
  raw: string
  path: string
  displayDir: string
  displayBase: string
  isDirectory: boolean
  lineStart?: number
  lineEnd?: number
}

export type InlineSyntaxKind =
  | { kind: 'file'; target: WorkspacePathTarget }
  | { kind: 'env'; name: string; value: string }
  | { kind: 'route'; method: string; route: string }
  | { kind: 'sh' }
  | { kind: 'json' }
  | { kind: 'js' }
  | { kind: 'plain' }

const KNOWN_FILE_EXTS = new Set([
  'js',
  'mjs',
  'cjs',
  'ts',
  'tsx',
  'jsx',
  'json',
  'jsonc',
  'md',
  'mdx',
  'rs',
  'toml',
  'yaml',
  'yml',
  'css',
  'scss',
  'html',
  'htm',
  'svg',
  'py',
  'sh',
  'bash',
  'zsh',
  'sql',
  'go',
  'java',
  'kt',
  'kts',
  'gradle',
  'c',
  'h',
  'cpp',
  'hpp',
  'cs',
  'rb',
  'php',
  'swift',
  'lua',
  'zig',
  'lock',
  'txt',
  'csv',
  'xml',
  'ini',
  'conf',
  'ps1',
])

const KNOWN_EXACT_NAMES = new Set([
  'Dockerfile',
  'Makefile',
  'LICENSE',
  'README',
  'Cargo.lock',
  '.gitignore',
  '.env',
])

const CLI_TOOLS = new Set([
  'npm',
  'npx',
  'pnpm',
  'yarn',
  'bun',
  'node',
  'deno',
  'cargo',
  'rustc',
  'rustup',
  'git',
  'curl',
  'wget',
  'docker',
  'kubectl',
  'python',
  'python3',
  'pip',
  'pytest',
  'uv',
  'go',
  'make',
  'sh',
  'bash',
  'cd',
  'ls',
  'mkdir',
  'rm',
  'cp',
  'mv',
  'cat',
  'grep',
  'rg',
  'chmod',
  'kill',
  'pkill',
  'systemctl',
  'journalctl',
  'astmora',
])

const WORKSPACE_ROOT_RE = /^\/(?:home|Users)\/[^/]+\/(?:[^/]+\/)?((?:projects|agents|knowledge|domains|tools)\/.+)$/

function stripWorkspacePrefix(path: string): string {
  const match = WORKSPACE_ROOT_RE.exec(path)
  if (match) {
    return match[1]
  }
  return path
}

function parseLineHash(hash: string): { lineStart?: number; lineEnd?: number } | null {
  const clean = hash.startsWith('#') ? hash.slice(1) : hash
  if (!clean) return {}
  const match = /^L([0-9]+)(?:C[0-9]+)?(?:-L?([0-9]+)(?:C[0-9]+)?)?$/i.exec(clean)
  if (!match) return null
  const lineStart = Number(match[1])
  const lineEnd = match[2] ? Number(match[2]) : undefined
  if (!Number.isInteger(lineStart) || lineStart <= 0) return null
  if (lineEnd !== undefined && (!Number.isInteger(lineEnd) || lineEnd < lineStart)) return null
  return { lineStart, lineEnd }
}

function extractTargetParts(candidate: string): {
  pathPart: string
  lineStart?: number
  lineEnd?: number
} | null {
  const hashIndex = candidate.indexOf('#')
  if (hashIndex > 0) {
    const lineInfo = parseLineHash(candidate.slice(hashIndex))
    if (!lineInfo) return null
    return {
      pathPart: candidate.slice(0, hashIndex),
      ...lineInfo,
    }
  }

  const colonMatch = /^(.+?):([0-9]+)(?::[0-9]+)?(?:-([0-9]+)(?::[0-9]+)?)?$/.exec(candidate)
  if (colonMatch) {
    const lineStart = Number(colonMatch[2])
    const lineEnd = colonMatch[3] ? Number(colonMatch[3]) : undefined
    if (!Number.isInteger(lineStart) || lineStart <= 0) return null
    if (lineEnd !== undefined && (!Number.isInteger(lineEnd) || lineEnd < lineStart)) return null
    return { pathPart: colonMatch[1], lineStart, lineEnd }
  }

  const parenMatch = /^(.+?)\(([0-9]+)(?:,[0-9]+)?(?:-([0-9]+)(?:,[0-9]+)?)?\)$/.exec(candidate)
  if (parenMatch) {
    const lineStart = Number(parenMatch[2])
    const lineEnd = parenMatch[3] ? Number(parenMatch[3]) : undefined
    if (!Number.isInteger(lineStart) || lineStart <= 0) return null
    if (lineEnd !== undefined && (!Number.isInteger(lineEnd) || lineEnd < lineStart)) return null
    return { pathPart: parenMatch[1], lineStart, lineEnd }
  }

  return { pathPart: candidate }
}

function isRecognizedFilename(base: string): boolean {
  if (!base || base === '.' || base === '..') return false
  if (KNOWN_EXACT_NAMES.has(base) || base.startsWith('.env.')) return true
  const dot = base.lastIndexOf('.')
  if (dot <= 0 || dot === base.length - 1) return false
  const ext = base.slice(dot + 1).toLowerCase()
  return KNOWN_FILE_EXTS.has(ext)
}

export function parseWorkspacePathTarget(
  raw: string,
  explicitLink = false,
): WorkspacePathTarget | null {
  const trimmed = raw.trim()
  if (!trimmed || trimmed.length > 260) return null
  if (/[*?<>|"'\n\r\0]/.test(trimmed)) return null
  if (!explicitLink && /\s/.test(trimmed)) return null

  let candidate = trimmed.replace(/\\/g, '/')

  if (/^file:\/\//i.test(candidate)) {
    try {
      const url = new URL(candidate)
      if (url.protocol !== 'file:') return null
      candidate = `${stripWorkspacePrefix(decodeURIComponent(url.pathname))}${url.hash}`
    } catch {
      return null
    }
  } else {
    if (/^(?:[a-z][a-z0-9+.-]*:\/\/|(?:mailto|javascript|data|blob|about):)/i.test(candidate)) {
      return null
    }
    candidate = stripWorkspacePrefix(candidate)
  }

  if (candidate.startsWith('/')) return null

  const extracted = extractTargetParts(candidate)
  if (!extracted) return null

  let pathPart = extracted.pathPart
  if (pathPart.startsWith('./')) {
    pathPart = pathPart.slice(2)
  }
  if (!pathPart || pathPart.includes('://')) return null
  if (/\/:[A-Za-z_]|\/\{[A-Za-z_]/.test(pathPart)) return null

  const isDirectory = pathPart.endsWith('/')
  const normalized = isDirectory ? pathPart.slice(0, -1) : pathPart
  if (!normalized) return null

  const segments = normalized.split('/')
  if (segments.some((seg) => !seg || seg === '.' || seg === '..' || !/^[A-Za-z0-9._-]+$/.test(seg))) {
    return null
  }

  if (!explicitLink && segments.length > 1 && /^[A-Z][A-Z0-9_]+$/.test(segments[0])) {
    return null
  }

  if (isDirectory) {
    if (extracted.lineStart !== undefined) return null
    const base = segments[segments.length - 1]
    const dir = segments.slice(0, -1).join('/')
    return {
      raw,
      path: normalized,
      displayDir: dir ? `${dir}/` : '',
      displayBase: `${base}/`,
      isDirectory: true,
    }
  }

  const base = segments[segments.length - 1]
  if (!explicitLink && !isRecognizedFilename(base)) {
    return null
  }
  if (explicitLink && !isRecognizedFilename(base) && segments.length < 2) {
    return null
  }

  const dir = segments.slice(0, -1).join('/')
  return {
    raw,
    path: normalized,
    displayDir: dir ? `${dir}/` : '',
    displayBase: base,
    isDirectory: false,
    lineStart: extracted.lineStart,
    lineEnd: extracted.lineEnd,
  }
}

export function classifyInlineSyntax(raw: string): InlineSyntaxKind {
  const trimmed = raw.trim()
  if (!trimmed || trimmed.includes('\n')) return { kind: 'plain' }

  const fileTarget = parseWorkspacePathTarget(trimmed, false)
  if (fileTarget) {
    return { kind: 'file', target: fileTarget }
  }

  const envMatch = /^([A-Z][A-Z0-9_]{1,32})=(\S+)$/.exec(trimmed)
  if (envMatch) {
    return { kind: 'env', name: envMatch[1], value: envMatch[2] }
  }

  const methodRoute = /^(GET|POST|PUT|PATCH|DELETE|HEAD|OPTIONS)\s+(\/\S*)$/.exec(trimmed)
  if (methodRoute) {
    return { kind: 'route', method: methodRoute[1], route: methodRoute[2] }
  }

  if (/^\/(?:api|v\d+|ws|health)(?:\/\S*)?$/.test(trimmed)) {
    return { kind: 'route', method: '', route: trimmed }
  }

  const cmdText = trimmed.startsWith('$ ') ? trimmed.slice(2).trimStart() : trimmed
  const cmdMatch = /^(?:[A-Z][A-Z0-9_]*=\S+\s+)*([A-Za-z0-9._-]+)\s+(.+)$/.exec(cmdText)
  if (cmdMatch && CLI_TOOLS.has(cmdMatch[1])) {
    return { kind: 'sh' }
  }

  if (
    ((trimmed.startsWith('{') && trimmed.endsWith('}')) ||
      (trimmed.startsWith('[') && trimmed.endsWith(']'))) &&
    (trimmed.includes(':') || trimmed.includes('"'))
  ) {
    return { kind: 'json' }
  }

  if (/^[\x20-\x7E]+$/.test(trimmed)) {
    const looksLikeJsExpr =
      /[A-Za-z_$][A-Za-z0-9_$]*\s*\(/.test(trimmed) ||
      /[A-Za-z0-9_$]\.[A-Za-z_$]/.test(trimmed) ||
      /=>|[<>!=]=|\+=|-=/.test(trimmed) ||
      /[{}[\]]/.test(trimmed) ||
      /^-?\d+(?:\.\d+)*$/.test(trimmed) ||
      /^(?:true|false|null|undefined|NaN)$/.test(trimmed)
    if (looksLikeJsExpr) {
      return { kind: 'js' }
    }
  }

  return { kind: 'plain' }
}

export function detectFenceLanguage(code: string): string | null {
  const trimmed = code.trim()
  if (!trimmed) return null

  const lines = trimmed.split('\n')

  if (
    lines.some(
      (line) =>
        /^diff --git /.test(line) ||
        /^--- (?:a\/|\S)/.test(line) ||
        /^\+\+\+ (?:b\/|\S)/.test(line) ||
        /^@@ -\d+(?:,\d+)? \+\d+/.test(line),
    )
  ) {
    return 'diff'
  }

  if (
    (trimmed.startsWith('{') && trimmed.endsWith('}')) ||
    (trimmed.startsWith('[') && trimmed.endsWith(']'))
  ) {
    try {
      JSON.parse(trimmed)
      return 'json'
    } catch {
      if (/"[^"]+"\s*:/.test(trimmed)) return 'json'
    }
  }

  if (/^<!DOCTYPE\b|^<(?:html|div|section|main|svg|table|head|body)\b/i.test(trimmed)) {
    return 'html'
  }

  if (
    /^(?:SELECT|INSERT\s+INTO|UPDATE\s+\w+\s+SET|DELETE\s+FROM|CREATE\s+(?:TABLE|INDEX)|ALTER\s+TABLE)\b/im.test(
      trimmed,
    )
  ) {
    return 'sql'
  }

  if (
    /\b(?:fn\s+\w+\s*\(|let\s+mut\s+\w+|impl(?:\s*<[^>]+>)?\s+\w+|pub\s+(?:fn|struct|enum|mod)\b)/.test(
      trimmed,
    )
  ) {
    return 'rs'
  }

  if (/^(?:def\s+\w+\s*\(|from\s+[\w.]+\s+import\s+|if\s+__name__\s*==)/m.test(trimmed)) {
    return 'py'
  }

  if (
    /^(?:import\s+.+\s+from\s+['"]|export\s+(?:interface|type|function|const|class)\s+)/m.test(
      trimmed,
    ) ||
    /\b(?:const|let)\s+\w+\s*=\s*/.test(trimmed)
  ) {
    return 'ts'
  }

  if (/^#!(?:\/usr\/bin\/env\s+|\/bin\/)(?:ba|z)?sh\b/.test(lines[0] ?? '')) {
    return 'sh'
  }

  const firstCodeLine = lines.find((line) => {
    const t = line.trim()
    return t.length > 0 && !t.startsWith('#')
  })?.trim()
  if (firstCodeLine) {
    if (firstCodeLine.startsWith('$ ')) return 'sh'
    const firstWord = /^([A-Za-z0-9._-]+)(?:\s|$)/.exec(firstCodeLine)?.[1]
    if (
      firstWord &&
      [
        'npm',
        'pnpm',
        'node',
        'cargo',
        'git',
        'curl',
        'docker',
        'pytest',
        'export',
        'mkdir',
        'cd',
      ].includes(firstWord) &&
      firstCodeLine.includes(' ')
    ) {
      return 'sh'
    }
  }

  const yamlLines = lines.filter((line) => /^[A-Za-z0-9_.-]+:\s*(?:\S|$)/.test(line)).length
  if (yamlLines >= 2 && !trimmed.includes('{') && !trimmed.includes(';')) {
    return 'yaml'
  }

  return null
}

const MARKDOWN_SKIP_RE =
  /```[\s\S]*?```|~~~[\s\S]*?~~~|`[^`\n]+`|!?\[[^\]]*\]\([^)\n]*\)|(?:https?|file|mailto|wss?):\/\/\S+/g

const BARE_PATH_RE =
  /(?<![A-Za-z0-9_/:.`-])((?:\.\/)?[a-z][A-Za-z0-9_-]*(?:\/[A-Za-z0-9._-]+)+\.[A-Za-z0-9]+(?::\d+(?:-\d+)?)?)(?![A-Za-z0-9_/`-])/g

function linkifyPlainTextSegment(segment: string): string {
  return segment.replace(BARE_PATH_RE, (full, candidate: string) => {
    const first = candidate.replace(/^\.\//, '').split('/')[0] ?? ''
    if (!first || first.includes('.')) return full
    const target = parseWorkspacePathTarget(candidate, false)
    if (!target || target.isDirectory) return full
    return `[${candidate}](${candidate})`
  })
}

export function linkifyBareWorkspacePaths(markdown: string): string {
  if (!markdown || !markdown.includes('/')) return markdown
  let out = ''
  let lastIndex = 0
  for (const match of markdown.matchAll(MARKDOWN_SKIP_RE)) {
    const index = match.index ?? 0
    if (index > lastIndex) {
      out += linkifyPlainTextSegment(markdown.slice(lastIndex, index))
    }
    out += match[0]
    lastIndex = index + match[0].length
  }
  if (lastIndex < markdown.length) {
    out += linkifyPlainTextSegment(markdown.slice(lastIndex))
  }
  return out
}

export function formatFileTabLabels(
  tabs: ReadonlyArray<{ id: string; path: string; kind: 'file' | 'directory' }>,
): Record<string, string> {
  const baseNames = tabs.map((tab) => {
    const parts = tab.path.split('/').filter(Boolean)
    const base = parts[parts.length - 1] ?? tab.path
    return { tab, parts, base: tab.kind === 'directory' ? `${base}/` : base }
  })

  const counts = new Map<string, number>()
  for (const item of baseNames) {
    counts.set(item.base, (counts.get(item.base) ?? 0) + 1)
  }

  const labels: Record<string, string> = {}
  for (const item of baseNames) {
    if ((counts.get(item.base) ?? 0) > 1 && item.parts.length >= 2) {
      const parent = item.parts[item.parts.length - 2]
      labels[item.tab.id] = `${parent}/${item.base}`
    } else {
      labels[item.tab.id] = item.base
    }
  }
  return labels
}
