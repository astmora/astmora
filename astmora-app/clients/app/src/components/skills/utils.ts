export const HUB_ID = 'intelligence-hub'

export type PackDetailTab = 'skills' | 'prompt' | 'quality'

export function messageOf(error: unknown, fallback: string) {
  return error instanceof Error && error.message ? error.message : fallback
}

export function packBaseId(spec: string): string {
  const bracket = spec.indexOf('[')
  return (bracket >= 0 ? spec.slice(0, bracket) : spec).trim()
}

export function basenameOf(filePath: string): string {
  const normalized = filePath.replaceAll('\\', '/')
  return normalized.slice(normalized.lastIndexOf('/') + 1) || filePath
}

export function triggerLabel(trigger: string): string {
  if (trigger === 'proactive_pulse') return '主动定时'
  if (trigger === 'condition_probe') return '条件触发'
  return '按需对话'
}
