export function extractHostForPasswordMatch(rawUrl: string): string {
  const trimmed = rawUrl.trim()
  if (!trimmed) return ''
  try {
    const parsed = new URL(trimmed)
    if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') return ''
    return parsed.hostname.toLowerCase()
  } catch {
    return ''
  }
}

export function isBrowserPasswordSupportedUrl(rawUrl: string): boolean {
  return extractHostForPasswordMatch(rawUrl) !== ''
}

export function formatTotpDisplay(code: string): string {
  const clean = code.replace(/\s+/g, '')
  if (clean.length === 6) return `${clean.slice(0, 3)} ${clean.slice(3)}`
  if (clean.length === 8) return `${clean.slice(0, 4)} ${clean.slice(4)}`
  return clean
}

export function buildPasswordCsvImportToast(res: {
  imported_count: number
  skipped_count: number
}): string {
  if (res.imported_count === 0) {
    return res.skipped_count > 0
      ? `未发现新增密码（已跳过 ${res.skipped_count} 条重复或无效记录）`
      : '未导入任何密码记录'
  }
  return res.skipped_count > 0
    ? `已加密导入 ${res.imported_count} 条密码（跳过 ${res.skipped_count} 条重复）`
    : `已加密导入 ${res.imported_count} 条网站密码，可在内置浏览器一键填充`
}
