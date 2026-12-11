// Line diff, unified diff, and receipt layout for the execution panel.
// Highlights old and new documents separately and keeps word-level marks
// when language-specific syntax highlighting is unavailable.

import {
  highlightCode,
  isLanguageSupported,
  languageFromPath,
  normalizeLanguage,
  type HighlightToken,
} from './highlight.ts'

export type DiffSegment = {
  text: string
  changed: boolean
}

export type DiffLine = {
  type: 'add' | 'remove' | 'context' | 'header'
  content: string
  segments?: DiffSegment[]
  tokens?: HighlightToken[]
}

export type ReceiptPiece =
  | { kind: 'text'; text: string }
  | { kind: 'code'; path: string; language: string; code: string; hidden: number }
  | { kind: 'diff'; path: string; lines: DiffLine[] }
  | {
      kind: 'command'
      command: string
      cwd?: string
      exitCode?: number
      ok?: boolean
      stdout?: string
      stderr?: string
      stdoutLanguage?: string
      truncated?: boolean
    }

const MAX_DIFF_LINES = 500
const MAX_CODE_LINES = 400
const MAX_LINE_CELLS = 250_000
const MAX_WORD_CELLS = 4_000

function splitIntoLines(text: string): string[] {
  if (!text) return []
  return text.replace(/\r\n/g, '\n').split('\n')
}

function splitIntoWords(text: string): string[] {
  const result: string[] = []
  let current = ''
  let inWord = false
  for (const char of text) {
    const isWordChar = /\w/.test(char)
    if (isWordChar) {
      if (!inWord && current) {
        result.push(current)
        current = ''
      }
      inWord = true
      current += char
    } else {
      if (inWord && current) {
        result.push(current)
        current = ''
      }
      inWord = false
      current += char
    }
  }
  if (current) result.push(current)
  return result
}

function computeWordLevelDiff(oldLine: string, newLine: string): { oldSegments: DiffSegment[]; newSegments: DiffSegment[] } {
  const oldWords = splitIntoWords(oldLine)
  const newWords = splitIntoWords(newLine)
  const m = oldWords.length
  const n = newWords.length
  if (m * n > MAX_WORD_CELLS) {
    const changed = oldLine !== newLine
    return {
      oldSegments: oldLine ? [{ text: oldLine, changed }] : [],
      newSegments: newLine ? [{ text: newLine, changed }] : [],
    }
  }
  const dp: number[][] = Array.from({ length: m + 1 }, () => Array(n + 1).fill(0))
  for (let i = m - 1; i >= 0; i -= 1) {
    for (let j = n - 1; j >= 0; j -= 1) {
      if (oldWords[i] === newWords[j]) dp[i][j] = dp[i + 1][j + 1] + 1
      else dp[i][j] = Math.max(dp[i + 1][j], dp[i][j + 1])
    }
  }
  const oldInLcs = new Set<number>()
  const newInLcs = new Set<number>()
  let i = 0
  let j = 0
  while (i < m && j < n) {
    if (oldWords[i] === newWords[j]) {
      oldInLcs.add(i)
      newInLcs.add(j)
      i += 1
      j += 1
    } else if (dp[i + 1][j] >= dp[i][j + 1]) i += 1
    else j += 1
  }
  const build = (words: string[], inLcs: Set<number>): DiffSegment[] => {
    if (words.length === 0) return []
    const segments: DiffSegment[] = []
    let currentText = ''
    let currentChanged: boolean | null = null
    for (let idx = 0; idx < words.length; idx += 1) {
      const changed = !inLcs.has(idx)
      if (currentChanged === null) {
        currentText = words[idx]
        currentChanged = changed
      } else if (changed === currentChanged) currentText += words[idx]
      else {
        segments.push({ text: currentText, changed: currentChanged })
        currentText = words[idx]
        currentChanged = changed
      }
    }
    if (currentText) segments.push({ text: currentText, changed: currentChanged ?? false })
    return segments
  }
  return { oldSegments: build(oldWords, oldInLcs), newSegments: build(newWords, newInLcs) }
}

export function attachWordDiff(lines: DiffLine[]): DiffLine[] {
  const copy = lines.map((line) => ({ ...line }))
  for (let idx = 0; idx < copy.length - 1; idx += 1) {
    const curr = copy[idx]
    const next = copy[idx + 1]
    if (curr.type === 'remove' && next.type === 'add' && !curr.segments && !next.segments && !curr.tokens && !next.tokens) {
      const { oldSegments, newSegments } = computeWordLevelDiff(diffLineCode(curr), diffLineCode(next))
      curr.segments = oldSegments
      next.segments = newSegments
    }
  }
  return copy
}

export function buildLineDiff(originalText: string, updatedText: string): DiffLine[] {
  const originalLines = splitIntoLines(originalText)
  const updatedLines = splitIntoLines(updatedText)
  if (originalLines.length === 0 && updatedLines.length === 0) return []
  const m = originalLines.length
  const n = updatedLines.length
  const diff: DiffLine[] = []
  if (m * n > MAX_LINE_CELLS) {
    for (const line of originalLines) diff.push({ type: 'remove', content: `-${line}` })
    for (const line of updatedLines) diff.push({ type: 'add', content: `+${line}` })
    return capDiff(attachWordDiff(diff))
  }
  const dp: number[][] = Array.from({ length: m + 1 }, () => Array(n + 1).fill(0))
  for (let i = m - 1; i >= 0; i -= 1) {
    for (let j = n - 1; j >= 0; j -= 1) {
      if (originalLines[i] === updatedLines[j]) dp[i][j] = dp[i + 1][j + 1] + 1
      else dp[i][j] = Math.max(dp[i + 1][j], dp[i][j + 1])
    }
  }
  let i = 0
  let j = 0
  while (i < m && j < n) {
    if (originalLines[i] === updatedLines[j]) {
      diff.push({ type: 'context', content: ` ${originalLines[i]}` })
      i += 1
      j += 1
    } else if (dp[i + 1][j] >= dp[i][j + 1]) {
      diff.push({ type: 'remove', content: `-${originalLines[i]}` })
      i += 1
    } else {
      diff.push({ type: 'add', content: `+${updatedLines[j]}` })
      j += 1
    }
  }
  while (i < m) {
    diff.push({ type: 'remove', content: `-${originalLines[i]}` })
    i += 1
  }
  while (j < n) {
    diff.push({ type: 'add', content: `+${updatedLines[j]}` })
    j += 1
  }
  return capDiff(attachWordDiff(diff))
}

function capDiff(lines: DiffLine[]): DiffLine[] {
  if (lines.length <= MAX_DIFF_LINES) return lines
  return [
    ...lines.slice(0, MAX_DIFF_LINES),
    { type: 'header', content: `… ${lines.length - MAX_DIFF_LINES} more lines` },
  ]
}

export function diffLinePrefix(line: DiffLine): string {
  if (line.type === 'add') return '+'
  if (line.type === 'remove') return '-'
  if (line.type === 'context') return ' '
  return ''
}

export function diffLineCode(line: DiffLine): string {
  const { content, type } = line
  if (type === 'add' || type === 'remove') {
    return content.startsWith(type === 'add' ? '+' : '-') ? content.slice(1) : content
  }
  if (type === 'context') return content.startsWith(' ') ? content.slice(1) : content
  return content
}

function highlightDiffLines(lines: DiffLine[], language: string): DiffLine[] | null {
  const oldCode: string[] = []
  const newCode: string[] = []
  const positions = lines.map((line) => {
    const code = diffLineCode(line)
    if (line.type === 'context') {
      const position = { oldIndex: oldCode.length, newIndex: newCode.length }
      oldCode.push(code)
      newCode.push(code)
      return position
    }
    if (line.type === 'remove') {
      const position = { oldIndex: oldCode.length, newIndex: -1 }
      oldCode.push(code)
      return position
    }
    if (line.type === 'add') {
      const position = { oldIndex: -1, newIndex: newCode.length }
      newCode.push(code)
      return position
    }
    return { oldIndex: -1, newIndex: -1 }
  })
  const oldTokens = oldCode.length > 0 ? highlightCode(oldCode.join('\n'), language) : null
  const newTokens = newCode.length > 0 ? highlightCode(newCode.join('\n'), language) : null
  if (oldTokens && oldTokens.length !== oldCode.length) return null
  if (newTokens && newTokens.length !== newCode.length) return null
  return lines.map((line, index) => {
    const { oldIndex, newIndex } = positions[index]
    let tokens: HighlightToken[] | undefined
    if ((line.type === 'add' || line.type === 'context') && newTokens) tokens = newTokens[newIndex]
    else if (line.type === 'remove' && oldTokens) tokens = oldTokens[oldIndex]
    if (!tokens) return line
    const next: DiffLine = { type: line.type, content: line.content, tokens }
    return next
  })
}

export function presentDiff(lines: DiffLine[], path: string | null | undefined): DiffLine[] {
  const language = languageFromPath(path)
  const size = lines.reduce((sum, line) => sum + line.content.length, 0)
  if (language && isLanguageSupported(language) && size <= 80_000) {
    const highlighted = highlightDiffLines(lines, language)
    if (highlighted) return highlighted
  }
  return attachWordDiff(lines.map((line) => ({ ...line, tokens: undefined })))
}

type RawFile = { path: string; raw: string[] }

function cleanGitPath(path: string): string {
  const trimmed = path.trim().replace(/^"|"$/g, '')
  if (!trimmed || trimmed === '/dev/null') return ''
  return trimmed.replace(/^(?:a|b)\//, '')
}

function pathFromGitHeader(line: string): string {
  const match = /^diff --git (.+?) (.+)$/.exec(line)
  if (!match) return ''
  return cleanGitPath(match[2])
}

function isHunk(line: string): boolean {
  return /^@@ -\d+(?:,\d+)? \+\d+(?:,\d+)? @@/.test(line)
}

function isDiffMeta(line: string): boolean {
  return (
    line.startsWith('diff --git ') ||
    line.startsWith('index ') ||
    line.startsWith('--- ') ||
    line.startsWith('+++ ') ||
    line.startsWith('old mode ') ||
    line.startsWith('new mode ') ||
    line.startsWith('deleted file mode ') ||
    line.startsWith('new file mode ') ||
    line.startsWith('similarity index ') ||
    line.startsWith('rename ') ||
    line.startsWith('copy ') ||
    line.startsWith('Binary files ')
  )
}

function isDiffContinuation(line: string): boolean {
  if (line === '--- stdout' || line === '--- stderr') return false
  if (isDiffMeta(line) || isHunk(line)) return true
  if (line.startsWith('\\')) return true
  return line.startsWith('+') || line.startsWith('-') || line.startsWith(' ')
}

function classifyDiffLine(line: string): DiffLine | null {
  if (!line.length) return { type: 'context', content: ' ' }
  if (isHunk(line) || line.startsWith('\\')) return { type: 'header', content: line }
  if (line.startsWith('+++') || line.startsWith('---') || line.startsWith('diff --git ') || line.startsWith('index ')) return null
  if (line.startsWith('old mode ') || line.startsWith('new mode ') || line.startsWith('deleted file mode ') || line.startsWith('new file mode ') || line.startsWith('similarity index ') || line.startsWith('rename ') || line.startsWith('copy ') || line.startsWith('Binary files ')) {
    return null
  }
  if (line.startsWith('+')) return { type: 'add', content: line }
  if (line.startsWith('-')) return { type: 'remove', content: line }
  if (line.startsWith(' ')) return { type: 'context', content: line }
  return { type: 'context', content: ` ${line}` }
}

export function parseUnifiedFiles(diffText: string): { path: string; lines: DiffLine[] }[] {
  const rows = splitIntoLines(diffText)
  const files: RawFile[] = []
  let current: RawFile | null = null
  const ensure = () => {
    if (!current) {
      current = { path: '', raw: [] }
      files.push(current)
    }
    return current
  }
  for (const line of rows) {
    if (line.startsWith('diff --git ')) {
      current = { path: pathFromGitHeader(line), raw: [] }
      files.push(current)
      continue
    }
    if (line.startsWith('+++ ')) {
      const file = ensure()
      const next = cleanGitPath(line.slice(4))
      if (next) file.path = next
      continue
    }
    if (line.startsWith('--- ')) {
      const file = ensure()
      if (!file.path) {
        const next = cleanGitPath(line.slice(4))
        if (next) file.path = next
      }
      continue
    }
    const classified = classifyDiffLine(line)
    if (classified) ensure().raw.push(line)
  }
  return files
    .map((file) => ({
      path: file.path,
      lines: file.raw.flatMap((line) => {
        const classified = classifyDiffLine(line)
        return classified ? [classified] : []
      }),
    }))
    .filter((file) => file.lines.some((line) => line.type === 'add' || line.type === 'remove' || line.type === 'header'))
}

function asRecord(value: unknown): Record<string, unknown> | null {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return null
  return value as Record<string, unknown>
}

function readJsonValue(text: string): { value: unknown; length: number } | null {
  const start = text.search(/\S/)
  if (start < 0) return null
  const open = text[start]
  if (open !== '{' && open !== '[') return null
  let depth = 0
  let inString = false
  let escaped = false
  for (let i = start; i < text.length; i += 1) {
    const c = text[i]
    if (inString) {
      if (escaped) escaped = false
      else if (c === '\\') escaped = true
      else if (c === '"') inString = false
      continue
    }
    if (c === '"') inString = true
    else if (c === '{' || c === '[') depth += 1
    else if (c === '}' || c === ']') {
      depth -= 1
      if (depth === 0) {
        const slice = text.slice(start, i + 1)
        try {
          return { value: JSON.parse(slice) as unknown, length: i + 1 }
        } catch {
          return null
        }
      }
    }
  }
  return null
}

type ToolSplit = { name: string; args: unknown; jsonText: string; result: string }

function splitToolBody(body: string): ToolSplit | null {
  const nl = body.indexOf('\n')
  if (nl <= 0) return null
  const name = body.slice(0, nl).trim()
  if (!/^[\w.:-]{1,80}$/.test(name)) return null
  const rest = body.slice(nl + 1)
  const parsed = readJsonValue(rest)
  if (!parsed) return null
  return {
    name,
    args: parsed.value,
    jsonText: rest.slice(0, parsed.length).trim(),
    result: rest.slice(parsed.length).replace(/^\r?\n/, ''),
  }
}

type RunNode = { id: string; name: string; arguments: unknown }

function runNodes(args: unknown): RunNode[] | null {
  const row = asRecord(args)
  if (!row || !Array.isArray(row.nodes) || row.nodes.length === 0) return null
  const nodes: RunNode[] = []
  for (const item of row.nodes) {
    const node = asRecord(item)
    if (!node) return null
    const id = typeof node.id === 'string' ? node.id : ''
    const name = typeof node.name === 'string' ? node.name : ''
    if (!id || !name) return null
    nodes.push({ id, name, arguments: node.arguments ?? {} })
  }
  return nodes
}

function splitRunSections(result: string, nodes: RunNode[]): { prelude: string; bodies: string[] } | null {
  const lines = result.split('\n')
  const bodies: string[] = []
  let cursor = 0
  let prelude = ''
  for (let index = 0; index < nodes.length; index += 1) {
    const node = nodes[index]
    let found = -1
    for (let line = cursor; line < lines.length - 1; line += 1) {
      if (lines[line] === node.id && lines[line + 1] === node.name) {
        found = line
        break
      }
    }
    if (found < 0) return null
    if (index === 0) prelude = lines.slice(cursor, found).join('\n')
    const next = nodes[index + 1]
    let end = lines.length
    if (next) {
      for (let line = found + 2; line < lines.length - 1; line += 1) {
        if (lines[line] === next.id && lines[line + 1] === next.name) {
          end = line
          break
        }
      }
    }
    bodies.push(lines.slice(found + 2, end).join('\n'))
    cursor = end
  }
  return { prelude, bodies }
}

function codePiece(path: string, code: string, language = languageFromPath(path) ?? ''): ReceiptPiece | null {
  const normalized = code.replace(/\n$/, '')
  if (!normalized.trim()) return null
  const lines = normalized.split('\n')
  if (lines.length <= MAX_CODE_LINES) {
    return { kind: 'code', path, language, code: normalized, hidden: 0 }
  }
  return {
    kind: 'code',
    path,
    language,
    code: lines.slice(0, MAX_CODE_LINES).join('\n'),
    hidden: lines.length - MAX_CODE_LINES,
  }
}

function diffPiece(path: string, lines: DiffLine[]): ReceiptPiece | null {
  if (lines.length === 0) return null
  return { kind: 'diff', path, lines: presentDiff(lines, path) }
}

function textPiece(text: string): ReceiptPiece | null {
  if (!text.trim()) return null
  return { kind: 'text', text: text.replace(/\n$/, '') }
}

function compact(pieces: Array<ReceiptPiece | null>): ReceiptPiece[] {
  return pieces.filter((piece): piece is ReceiptPiece => piece !== null)
}

function looksLikeDiffStart(line: string, lines: string[], index: number): boolean {
  if (line.startsWith('diff --git ')) return true
  if (!isHunk(line)) return false
  for (let next = index + 1; next < Math.min(lines.length, index + 8); next += 1) {
    const row = lines[next]
    if (!row) continue
    if (row.startsWith('+') || row.startsWith('-') || row.startsWith(' ') || isHunk(row)) return true
    return false
  }
  return false
}

function decorate(text: string): ReceiptPiece[] {
  if (!text.trim()) return []
  const lines = text.split('\n')
  const pieces: ReceiptPiece[] = []
  let buf: string[] = []
  const flush = () => {
    const value = buf.join('\n')
    buf = []
    const piece = textPiece(value)
    if (piece) pieces.push(piece)
  }
  for (let i = 0; i < lines.length; i += 1) {
    const line = lines[i]
    const fence = /^```([\w.+#-]*)\s*$/.exec(line)
    if (fence) {
      flush()
      const code: string[] = []
      i += 1
      while (i < lines.length && !lines[i].startsWith('```')) {
        code.push(lines[i])
        i += 1
      }
      const language = normalizeLanguage(fence[1]) ?? ''
      const piece = codePiece('', code.join('\n'), language)
      if (piece) pieces.push(piece)
      continue
    }
    if (looksLikeDiffStart(line, lines, i)) {
      flush()
      const block: string[] = []
      while (i < lines.length) {
        const current = lines[i]
        if (block.length > 0 && current === '') {
          const next = lines[i + 1] ?? ''
          if (!isDiffContinuation(next)) break
        }
        if (block.length > 0 && !isDiffContinuation(current)) break
        block.push(current)
        i += 1
      }
      i -= 1
      const files = parseUnifiedFiles(block.join('\n'))
      if (files.length === 0) {
        const piece = textPiece(block.join('\n'))
        if (piece) pieces.push(piece)
      } else {
        for (const file of files) {
          const piece = diffPiece(file.path, file.lines)
          if (piece) pieces.push(piece)
        }
      }
      continue
    }
    buf.push(line)
  }
  flush()
  return pieces
}

function firstStringProp(row: Record<string, unknown> | null, keys: readonly string[]): string {
  if (!row) return ''
  for (const key of keys) {
    const val = row[key]
    if (typeof val === 'string' && val.trim()) return val
  }
  return ''
}

function editPairs(args: unknown): Array<{ path: string; oldText: string; newText: string }> {
  const row = asRecord(args)
  if (!row) return []
  const path = firstStringProp(row, ['path', 'Path', 'file_path', 'TargetFile', 'AbsolutePath'])
  if (typeof row.old_string === 'string' && typeof row.new_string === 'string') {
    return [{ path, oldText: row.old_string, newText: row.new_string }]
  }
  if (typeof row.Target === 'string' && typeof row.Replacement === 'string') {
    return [{ path, oldText: row.Target, newText: row.Replacement }]
  }
  if (Array.isArray(row.Edits)) {
    const out: Array<{ path: string; oldText: string; newText: string }> = []
    for (const item of row.Edits) {
      const editRow = asRecord(item)
      if (editRow && typeof editRow.Target === 'string' && typeof editRow.Replacement === 'string') {
        const itemPath = firstStringProp(editRow, ['path', 'Path', 'file_path', 'TargetFile']) || path
        out.push({
          path: itemPath,
          oldText: editRow.Target,
          newText: editRow.Replacement,
        })
      }
    }
    return out
  }
  return []
}

type ParsedShellResult = {
  cwd?: string
  exitCode?: number
  ok?: boolean
  stdout?: string
  stderr?: string
  stdoutLanguage?: string
  truncated?: boolean
}

function unescapeJsonFragment(raw: string, startAfterQuote: number): {
  value: string
  closed: boolean
  nextIndex: number
} {
  let out = ''
  let i = startAfterQuote
  while (i < raw.length) {
    const ch = raw[i]
    if (ch === '"') {
      return { value: out, closed: true, nextIndex: i + 1 }
    }
    if (ch === '\\') {
      if (i + 1 >= raw.length) {
        return { value: out, closed: false, nextIndex: raw.length }
      }
      const next = raw[i + 1]
      if (next === 'n') {
        out += '\n'
        i += 2
        continue
      }
      if (next === 'r') {
        i += 2
        continue
      }
      if (next === 't') {
        out += '\t'
        i += 2
        continue
      }
      if (next === '"' || next === '\\' || next === '/') {
        out += next
        i += 2
        continue
      }
      if (next === 'b') {
        out += '\b'
        i += 2
        continue
      }
      if (next === 'f') {
        out += '\f'
        i += 2
        continue
      }
      if (next === 'u' && i + 5 < raw.length) {
        const hex = raw.slice(i + 2, i + 6)
        if (/^[0-9a-fA-F]{4}$/.test(hex)) {
          out += String.fromCharCode(Number.parseInt(hex, 16))
          i += 6
          continue
        }
      }
      out += next
      i += 2
      continue
    }
    out += ch
    i += 1
  }
  return { value: out, closed: false, nextIndex: raw.length }
}

function parseTopLevelPartialJson(text: string): {
  fields: Record<string, unknown>
  truncated: boolean
} | null {
  const start = text.search(/\S/)
  if (start < 0 || text[start] !== '{') return null
  const fields: Record<string, unknown> = {}
  let i = start + 1
  let closedObject = false
  let truncatedValue = false

  while (i < text.length) {
    while (i < text.length && (/\s/.test(text[i]) || text[i] === ',')) i += 1
    if (i >= text.length) break
    if (text[i] === '}') {
      closedObject = true
      break
    }
    if (text[i] !== '"') break
    const keyRes = unescapeJsonFragment(text, i + 1)
    if (!keyRes.closed) {
      truncatedValue = true
      break
    }
    const key = keyRes.value
    i = keyRes.nextIndex
    while (i < text.length && /\s/.test(text[i])) i += 1
    if (text[i] !== ':') break
    i += 1
    while (i < text.length && /\s/.test(text[i])) i += 1
    if (i >= text.length) {
      truncatedValue = true
      break
    }
    const ch = text[i]
    if (ch === '"') {
      const valRes = unescapeJsonFragment(text, i + 1)
      fields[key] = valRes.value
      i = valRes.nextIndex
      if (!valRes.closed) {
        truncatedValue = true
        break
      }
    } else if (text.startsWith('true', i)) {
      fields[key] = true
      i += 4
    } else if (text.startsWith('false', i)) {
      fields[key] = false
      i += 5
    } else if (text.startsWith('null', i)) {
      fields[key] = null
      i += 4
    } else if (ch === '{' || ch === '[') {
      const parsed = readJsonValue(text.slice(i))
      if (!parsed) {
        truncatedValue = true
        break
      }
      fields[key] = parsed.value
      i += parsed.length
    } else {
      const numMatch = /^-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?/.exec(text.slice(i))
      if (!numMatch) {
        truncatedValue = true
        break
      }
      fields[key] = Number(numMatch[0])
      i += numMatch[0].length
    }
  }

  return { fields, truncated: truncatedValue || !closedObject }
}

function normalizeShellOutput(raw: string): { text: string; language?: string; looksTruncatedJson: boolean } {
  const cleaned = raw.replace(/\n$/, '')
  const trimmed = cleaned.trim()
  if (!trimmed) return { text: '', looksTruncatedJson: false }

  if (trimmed.startsWith('{') || trimmed.startsWith('[')) {
    try {
      const parsed = JSON.parse(trimmed) as unknown
      return { text: JSON.stringify(parsed, null, 2), language: 'json', looksTruncatedJson: false }
    } catch {
      if (/^[\[{][\s\S]*"[\w.-]+"\s*:/.test(trimmed)) {
        return { text: cleaned, language: 'json', looksTruncatedJson: true }
      }
    }
  }
  return { text: cleaned, looksTruncatedJson: false }
}

function parseShellResult(result: string): ParsedShellResult | null {
  const trimmed = result.trim()
  if (!trimmed.startsWith('{')) return null

  let fields: Record<string, unknown> | null = null
  let truncated = false

  const parsedFull = readJsonValue(trimmed)
  const fullRecord = parsedFull && parsedFull.length === trimmed.length ? asRecord(parsedFull.value) : null
  if (fullRecord) {
    fields = fullRecord
  } else {
    const partial = parseTopLevelPartialJson(trimmed)
    if (!partial) return null
    fields = partial.fields
    truncated = partial.truncated
  }

  const hasShellKeys =
    'stdout' in fields ||
    'stderr' in fields ||
    'exit_code' in fields ||
    'exitCode' in fields ||
    ('ok' in fields && 'cwd' in fields)
  if (!hasShellKeys) return null

  const cwd = typeof fields.cwd === 'string' && fields.cwd.trim() ? fields.cwd.trim() : undefined
  const exitRaw = fields.exit_code ?? fields.exitCode
  const exitCode = typeof exitRaw === 'number' && Number.isFinite(exitRaw) ? exitRaw : undefined
  const ok = typeof fields.ok === 'boolean' ? fields.ok : exitCode !== undefined ? exitCode === 0 : undefined

  const rawStdout = typeof fields.stdout === 'string' ? fields.stdout : ''
  const rawStderr = typeof fields.stderr === 'string' ? fields.stderr.replace(/\n$/, '') : ''

  const normalizedStdout = normalizeShellOutput(rawStdout)

  return {
    cwd,
    exitCode,
    ok,
    stdout: normalizedStdout.text || undefined,
    stderr: rawStderr.trim() ? rawStderr : undefined,
    stdoutLanguage: normalizedStdout.language,
    truncated: truncated || normalizedStdout.looksTruncatedJson || undefined,
  }
}

function formatPrettyJson(value: unknown, fallback: string): string {
  if (value !== undefined && value !== null && typeof value === 'object') {
    try {
      return JSON.stringify(value, null, 2)
    } catch {
      return fallback
    }
  }
  return fallback
}

function isWriteToolName(name: string): boolean {
  const norm = name.replace(/^system_/, '').trim().toLowerCase()
  return norm === 'write' || norm === 'write_file' || norm === 'write_to_file'
}

function piecesForCall(name: string, args: unknown, result: string, jsonText: string): ReceiptPiece[] {
  const lower = name.toLowerCase()
  const row = asRecord(args)
  const path = firstStringProp(row, ['path', 'Path', 'file_path', 'TargetFile', 'AbsolutePath'])
  const edits =
    lower === 'edit' ||
    lower === 'edit_file' ||
    lower === 'system_edit_file' ||
    lower === 'replace_file_content' ||
    lower === 'multi_replace_file_content' ||
    lower !== 'system_run'
      ? editPairs(args)
      : []
  if (edits.length > 0) {
    return compact([
      ...edits.map((edit) => diffPiece(edit.path, buildLineDiff(edit.oldText, edit.newText))),
      ...decorate(result),
    ])
  }
  const writeContent =
    typeof row?.content === 'string'
      ? row.content
      : typeof row?.Content === 'string'
        ? row.Content
        : typeof row?.CodeContent === 'string'
          ? row.CodeContent
          : undefined
  if (
    (lower === 'write' ||
      lower === 'write_file' ||
      lower === 'system_write_file' ||
      lower === 'write_to_file') &&
    writeContent !== undefined
  ) {
    return compact([codePiece(path, writeContent), ...decorate(result)])
  }
  if (
    lower === 'read' ||
    lower === 'read_file' ||
    lower === 'read_temp' ||
    lower === 'system_read_file' ||
    lower === 'system_read_temp' ||
    lower === 'view_file' ||
    lower === 'view_file_outline' ||
    lower === 'view_code_item'
  ) {
    if (!result.trim()) {
      return compact([path ? textPiece(`读取 ${path}`) : null])
    }
    const binary = result.trim()
    if (/ is binary, \d+ bytes$/.test(binary)) return compact([textPiece(binary)])
    const marked = result.match(/^\[truncated, file is \d+ bytes\]\n/)
    const note = marked ? marked[0].trim() : ''
    const code = marked ? result.slice(marked[0].length) : result
    return compact([textPiece(note), codePiece(path, code)])
  }
  const shellCmd = firstStringProp(row, ['command', 'CommandLine', 'cmd'])
  const isShellTool =
    lower === 'bash' ||
    lower === 'shell' ||
    lower === 'sh' ||
    lower === 'terminal' ||
    lower === 'system_terminal' ||
    lower === 'exec' ||
    lower === 'run_command' ||
    (row !== null && Boolean(shellCmd) && Object.keys(row).length <= 4)

  if (isShellTool) {
    const command = shellCmd
    const argCwdStr = firstStringProp(row, ['cwd', 'Cwd'])
    const argCwd = argCwdStr || undefined
    const structured = parseShellResult(result)
    if (structured) {
      return [
        {
          kind: 'command',
          command,
          cwd: structured.cwd ?? argCwd,
          exitCode: structured.exitCode,
          ok: structured.ok,
          stdout: structured.stdout,
          stderr: structured.stderr,
          stdoutLanguage: structured.stdoutLanguage,
          truncated: structured.truncated,
        },
      ]
    }
    const decorated = decorate(result)
    if (decorated.some((piece) => piece.kind === 'diff' || piece.kind === 'code')) {
      return compact([
        command ? { kind: 'command', command, cwd: argCwd } : null,
        ...decorated,
      ])
    }
    const plainOut = result.replace(/\n$/, '')
    if (command || plainOut.trim()) {
      return [
        {
          kind: 'command',
          command,
          cwd: argCwd,
          stdout: plainOut.trim() ? plainOut : undefined,
        },
      ]
    }
    return []
  }

  const prettyArgs = formatPrettyJson(args, jsonText)
  const trimmedResult = result.trim()
  const parsedResult = trimmedResult.startsWith('{') || trimmedResult.startsWith('[')
    ? readJsonValue(trimmedResult)
    : null
  const resultPieces: Array<ReceiptPiece | null> =
    parsedResult && parsedResult.length === trimmedResult.length
      ? [codePiece('返回', JSON.stringify(parsedResult.value, null, 2), 'json')]
      : decorate(result)

  return compact([prettyArgs ? codePiece('参数', prettyArgs, 'json') : null, ...resultPieces])
}

export function receiptPieces(body: string): ReceiptPiece[] {
  const split = splitToolBody(body)
  if (!split) {
    const shellOnly = parseShellResult(body)
    if (shellOnly) {
      return [
        {
          kind: 'command',
          command: '',
          cwd: shellOnly.cwd,
          exitCode: shellOnly.exitCode,
          ok: shellOnly.ok,
          stdout: shellOnly.stdout,
          stderr: shellOnly.stderr,
          stdoutLanguage: shellOnly.stdoutLanguage,
          truncated: shellOnly.truncated,
        },
      ]
    }
    const pieces = decorate(body)
    return pieces.length > 0 ? pieces : compact([textPiece(body)])
  }
  if (split.name === 'system_run') {
    const nodes = runNodes(split.args)
    const sections = nodes ? splitRunSections(split.result, nodes) : null
    if (nodes && sections) {
      const pieces = compact([textPiece(sections.prelude)])
      nodes.forEach((node, index) => {
        pieces.push(...piecesForCall(node.name, node.arguments, sections.bodies[index] ?? '', ''))
      })
      if (pieces.length > 0) return pieces
    }
  }
  const pieces = piecesForCall(split.name, split.args, split.result, split.jsonText)
  return pieces.length > 0 ? pieces : compact([textPiece(body)])
}

export type TurnChangedFileBlock =
  | { kind: 'diff'; lines: DiffLine[] }
  | { kind: 'code'; language: string; code: string; hidden: number }

export type TurnChangedFile = {
  path: string
  fileName: string
  dirPath: string
  extLabel: string
  added: number
  removed: number
  editCount: number
  kind: 'edit' | 'write'
  blocks: TurnChangedFileBlock[]
}

export type TurnChangedFilesSummary = {
  files: TurnChangedFile[]
  totalAdded: number
  totalRemoved: number
}

function normalizeChangedPath(rawPath: string): string {
  return rawPath.trim().replace(/\\/g, '/').replace(/\/{2,}/g, '/')
}

function splitChangedPath(normalized: string): {
  fileName: string
  dirPath: string
  extLabel: string
} {
  const lastSlash = normalized.lastIndexOf('/')
  const fileName = lastSlash >= 0 ? normalized.slice(lastSlash + 1) : normalized
  const rawDir = lastSlash > 0 ? normalized.slice(0, lastSlash) : lastSlash === 0 ? '/' : ''
  const dirPath = rawDir.replace(/^\/(?:home|Users)\/[^/]+(?=\/|$)/, '~')
  const dot = fileName.lastIndexOf('.')
  const extLabel =
    dot > 0 && dot < fileName.length - 1 ? fileName.slice(dot).toUpperCase() : ''
  return { fileName, dirPath, extLabel }
}

export function extractTurnChangedFiles(
  steps: ReadonlyArray<{ id?: string; body: string; liveOutput?: string; failed?: boolean }>,
): TurnChangedFilesSummary {
  const byPath = new Map<string, TurnChangedFile>()

  const recordPieces = (pieces: ReceiptPiece[], allowWriteCode: boolean, touchedInStep: Set<string>) => {
    for (const piece of pieces) {
      if (piece.kind === 'diff' && piece.path.trim()) {
        const path = normalizeChangedPath(piece.path)
        let added = 0
        let removed = 0
        for (const line of piece.lines) {
          if (line.type === 'add') added += 1
          else if (line.type === 'remove') removed += 1
        }
        let entry = byPath.get(path)
        if (!entry) {
          const { fileName, dirPath, extLabel } = splitChangedPath(path)
          entry = {
            path,
            fileName,
            dirPath,
            extLabel,
            added: 0,
            removed: 0,
            editCount: 0,
            kind: 'edit',
            blocks: [],
          }
          byPath.set(path, entry)
        }
        entry.added += added
        entry.removed += removed
        entry.kind = 'edit'
        entry.blocks.push({ kind: 'diff', lines: piece.lines })
        if (!touchedInStep.has(path)) {
          entry.editCount += 1
          touchedInStep.add(path)
        }
      } else if (allowWriteCode && piece.kind === 'code' && piece.path.trim()) {
        const path = normalizeChangedPath(piece.path)
        const added = piece.code ? piece.code.split('\n').length : 0
        let entry = byPath.get(path)
        if (!entry) {
          const { fileName, dirPath, extLabel } = splitChangedPath(path)
          entry = {
            path,
            fileName,
            dirPath,
            extLabel,
            added: 0,
            removed: 0,
            editCount: 0,
            kind: 'write',
            blocks: [],
          }
          byPath.set(path, entry)
        }
        entry.added += added
        entry.blocks.push({
          kind: 'code',
          language: piece.language,
          code: piece.code,
          hidden: piece.hidden,
        })
        if (!touchedInStep.has(path)) {
          entry.editCount += 1
          touchedInStep.add(path)
        }
      }
    }
  }

  for (const step of steps) {
    if (step.failed || !step.body || !step.body.trim()) continue
    const touchedInStep = new Set<string>()
    const split = splitToolBody(step.body)
    if (split?.name === 'system_run') {
      const nodes = runNodes(split.args)
      const sections = nodes ? splitRunSections(split.result, nodes) : null
      if (nodes && sections) {
        for (let i = 0; i < nodes.length; i += 1) {
          const node = nodes[i]
          const nodePieces = piecesForCall(node.name, node.arguments, sections.bodies[i] ?? '', '')
          recordPieces(nodePieces, isWriteToolName(node.name), touchedInStep)
        }
        continue
      }
    }
    const pieces = receiptPieces(step.body)
    const allowWriteCode = Boolean(split && isWriteToolName(split.name))
    recordPieces(pieces, allowWriteCode, touchedInStep)
  }

  const files = Array.from(byPath.values())
  let totalAdded = 0
  let totalRemoved = 0
  for (const file of files) {
    totalAdded += file.added
    totalRemoved += file.removed
  }
  return { files, totalAdded, totalRemoved }
}
