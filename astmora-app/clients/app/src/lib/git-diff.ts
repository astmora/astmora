export type GitDiffLine = {
  kind: 'context' | 'add' | 'delete'
  old_line?: number
  new_line?: number
  text: string
}

export type GitDiffHunk = {
  header: string
  old_start: number
  old_count: number
  new_start: number
  new_count: number
  lines: GitDiffLine[]
}

export type GitDiffFile = {
  path: string
  old_path?: string
  status: 'modified' | 'added' | 'deleted' | 'renamed' | 'untracked' | 'conflicted'
  staged: boolean
  additions: number
  deletions: number
  is_binary: boolean
  hunks: GitDiffHunk[]
}

export type RenderedDiffLine = {
  type: 'add' | 'remove' | 'context' | 'header'
  content: string
}

export function gitDiffFileToLines(
  file: GitDiffFile,
  maxLines = 400,
): { lines: RenderedDiffLine[]; truncated: boolean } {
  if (file.is_binary) {
    return {
      lines: [{ type: 'header', content: '二进制文件（跳过逐行差异预览）' }],
      truncated: false,
    }
  }
  const lines: RenderedDiffLine[] = []
  let truncated = false
  for (const hunk of file.hunks) {
    if (lines.length >= maxLines) {
      truncated = true
      break
    }
    if (hunk.header) {
      lines.push({ type: 'header', content: hunk.header })
    }
    for (const line of hunk.lines) {
      if (lines.length >= maxLines) {
        truncated = true
        break
      }
      lines.push({
        type: line.kind === 'delete' ? 'remove' : line.kind,
        content: line.text,
      })
    }
    if (truncated) break
  }
  return { lines, truncated }
}
