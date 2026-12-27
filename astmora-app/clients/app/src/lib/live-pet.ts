export type ControlMode = 'guide' | 'dry_run' | 'background' | 'drive'

export type PetAction =
  | 'show'
  | 'hide'
  | 'open_workbench'
  | 'toggle_pip'
  | 'toggle_live_hud'
  | 'expand_wing'
  | 'collapse_wing'
  | 'screenshot'
  | 'emergency_stop'
  | 'menu'
  | 'drag'
  | 'quit'

export type LiveControlState = {
  human_takeover?: boolean
  owner?: string
  control_mode?: ControlMode | string
  pause_reason?: string | null
}

export type ConfirmRequest = {
  confirm_id: string
  device_id: string
  display_id: number
  category: string
  summary: string
  command: string
  timeout_secs: number
  expires_at_ms: number
}

export type LivePlannerEventPayload = {
  type?: string
  phase?: string
  message?: string
  index?: number
  line?: string
  ok?: boolean
  elapsed_ms?: number
  total_lines?: number
  executed_lines?: number
}

export type LiveCommandResultPayload = {
  source?: string
  executed_lines?: number
  reply?: string
  summary?: string
  target_device_id?: string
  target_device_name?: string
  target_switched?: boolean
  clocks?: { total_ms?: number }
  steps?: Array<{ dry_run?: boolean }>
}

export const LIVE_MODE_META: Array<{
  id: 'background' | 'drive'
  label: string
  shortLabel: string
  hint: string
  badgeClass: string
}> = [
  {
    id: 'background',
    label: '隔离屏',
    shortLabel: '隔',
    hint: '多智能体常驻隔离屏，不抢主屏鼠标',
    badgeClass: 'border-indigo-400/50 bg-indigo-500/20 text-indigo-200',
  },
  {
    id: 'drive',
    label: '主屏幕',
    shortLabel: '主',
    hint: '直接操控当前物理主屏幕',
    badgeClass: 'border-cyan-400/50 bg-cyan-500/20 text-cyan-200',
  },
]

export function modeBadgeMeta(mode?: string) {
  return LIVE_MODE_META.find((m) => m.id === mode) ?? LIVE_MODE_META[0]
}

export function isTauriPetRuntime(): boolean {
  if (typeof window === 'undefined') return false
  const g = window as unknown as {
    __TAURI__?: { core?: { invoke?: unknown } }
    __TAURI_INTERNALS__?: { invoke?: unknown }
  }
  return (
    typeof g.__TAURI__?.core?.invoke === 'function' ||
    typeof g.__TAURI_INTERNALS__?.invoke === 'function'
  )
}

export async function invokePetAction(action: PetAction): Promise<boolean> {
  if (typeof window === 'undefined') return false
  const g = window as unknown as {
    __TAURI__?: { core?: { invoke?: (c: string, a?: Record<string, unknown>) => Promise<unknown> } }
    __TAURI_INTERNALS__?: { invoke?: (c: string, a?: Record<string, unknown>) => Promise<unknown> }
  }
  const fn = g.__TAURI__?.core?.invoke ?? g.__TAURI_INTERNALS__?.invoke
  if (typeof fn !== 'function') return false
  try {
    await fn('desktop_pet_control', { action })
    return true
  } catch {
    return false
  }
}

export function normalizeControlMode(raw?: string | null): ControlMode {
  switch (raw?.trim().toLowerCase()) {
    case 'drive':
    case 'main':
      return 'drive'
    default:
      return 'background'
  }
}
