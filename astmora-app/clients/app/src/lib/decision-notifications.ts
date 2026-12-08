import { isTauriDesktop } from '../server-base'

type TauriInvoke = (command: string, args?: Record<string, unknown>) => Promise<unknown>

function getTauriInvoke(): TauriInvoke | null {
  if (typeof window === 'undefined') return null
  const win = window as unknown as {
    __TAURI_INTERNALS__?: { invoke?: TauriInvoke }
    __TAURI__?: { core?: { invoke?: TauriInvoke } }
  }
  return win.__TAURI_INTERNALS__?.invoke ?? win.__TAURI__?.core?.invoke ?? null
}

const browserNotifications = new Map<string, Notification>()
const notifiedKeys = new Set<string>()
let baseDocumentTitle: string | null = null

export function focusDesktopWindow() {
  // 受限上下文没有窗口控制授权，直接短路。
  if (!isTauriDesktop()) return
  const invoke = getTauriInvoke()
  if (invoke) {
    void invoke('desktop_focus_main_window').catch(() => {})
    return
  }
  if (typeof window !== 'undefined') {
    window.focus()
  }
}

export function notifyDecision(input: {
  key: string
  title: string
  body: string
  critical?: boolean
  onOpen?: () => void
}) {
  if (notifiedKeys.has(input.key)) return
  notifiedKeys.add(input.key)

  const title = input.title.trim() || 'Astmora 待决策'
  const body = input.body.trim() || '有操作需要你的确认'
  const invoke = getTauriInvoke()
  if (isTauriDesktop() && invoke) {
    void invoke('desktop_notify', {
      title,
      body,
      critical: Boolean(input.critical),
      requestAttention: true,
    }).catch(() => {})
    return
  }

  if (typeof window !== 'undefined' && 'Notification' in window && Notification.permission === 'granted') {
    try {
      const existing = browserNotifications.get(input.key)
      existing?.close()
      const notification = new Notification(title, {
        body,
        tag: input.key,
        requireInteraction: Boolean(input.critical),
      })
      browserNotifications.set(input.key, notification)
      notification.onclick = () => {
        focusDesktopWindow()
        notification.close()
        browserNotifications.delete(input.key)
        input.onOpen?.()
      }
      notification.onclose = () => {
        if (browserNotifications.get(input.key) === notification) {
          browserNotifications.delete(input.key)
        }
      }
    } catch {
      // Ignore Web Notification construction errors in restricted contexts.
    }
  }
}

export function dismissDecisionNotification(key: string) {
  notifiedKeys.delete(key)
  const existing = browserNotifications.get(key)
  if (existing) {
    try {
      existing.close()
    } catch {
      // ignore
    }
    browserNotifications.delete(key)
  }
}

export function canRequestBrowserNotificationPermission(): boolean {
  if (isTauriDesktop() || typeof window === 'undefined' || !('Notification' in window)) {
    return false
  }
  return Notification.permission === 'default'
}

export async function requestBrowserNotificationPermission(): Promise<NotificationPermission> {
  if (typeof window === 'undefined' || !('Notification' in window)) {
    return 'denied'
  }
  try {
    return await Notification.requestPermission()
  } catch {
    return 'denied'
  }
}

const BADGE_PREFIX_RE = /^\((?:待决策 \d+(?:\s*·\s*\d+\s*条新消息)?|\d+)\)\s+/
let latestDecisionCount = 0
let latestGroupUnreadCount = 0

function renderDocumentTitleBadge() {
  if (typeof document === 'undefined') return
  const cleanCurrent = document.title.replace(BADGE_PREFIX_RE, '')
  if (cleanCurrent) {
    baseDocumentTitle = cleanCurrent
  } else if (baseDocumentTitle === null) {
    baseDocumentTitle = 'Astmora'
  }
  const base = baseDocumentTitle || 'Astmora'
  if (latestDecisionCount > 0 && latestGroupUnreadCount > 0) {
    document.title = `(待决策 ${latestDecisionCount} · ${latestGroupUnreadCount} 条新消息) ${base}`
  } else if (latestDecisionCount > 0) {
    document.title = `(待决策 ${latestDecisionCount}) ${base}`
  } else if (latestGroupUnreadCount > 0) {
    document.title = `(${latestGroupUnreadCount}) ${base}`
  } else {
    document.title = base
  }
}

export function syncDocumentDecisionBadge(pendingCount: number) {
  latestDecisionCount = Math.max(0, Math.floor(pendingCount))
  renderDocumentTitleBadge()
}

export function syncDocumentGroupUnreadBadge(unreadCount: number) {
  latestGroupUnreadCount = Math.max(0, Math.floor(unreadCount))
  renderDocumentTitleBadge()
}

export function notifyGroupMessage(input: {
  key: string
  title: string
  body: string
  urgent?: boolean
  onOpen?: () => void
}) {
  if (notifiedKeys.has(input.key)) return
  notifiedKeys.add(input.key)
  if (notifiedKeys.size > 200) {
    const first = notifiedKeys.values().next().value
    if (first) notifiedKeys.delete(first)
  }

  const title = input.title.trim() || 'Astmora 群聊消息'
  const body = input.body.trim() || '收到一条新群聊消息'
  const invoke = getTauriInvoke()
  if (isTauriDesktop() && invoke) {
    void invoke('desktop_notify', {
      title,
      body,
      critical: Boolean(input.urgent),
      requestAttention: Boolean(input.urgent),
    }).catch(() => {})
    return
  }

  if (typeof window !== 'undefined' && 'Notification' in window && Notification.permission === 'granted') {
    try {
      const existing = browserNotifications.get(input.key)
      existing?.close()
      const notification = new Notification(title, {
        body,
        tag: input.key,
        requireInteraction: false,
      })
      browserNotifications.set(input.key, notification)
      notification.onclick = () => {
        focusDesktopWindow()
        notification.close()
        browserNotifications.delete(input.key)
        input.onOpen?.()
      }
      notification.onclose = () => {
        if (browserNotifications.get(input.key) === notification) {
          browserNotifications.delete(input.key)
        }
      }
    } catch {
      // Ignore Web Notification construction errors in restricted contexts.
    }
  }
}

let lastChimeAt = 0

export function playGroupMessageChime(urgent = false) {
  if (typeof window === 'undefined') return
  try {
    if (localStorage.getItem('astmora.group.sound') === '0') return
  } catch {
    // ignore
  }
  const now = Date.now()
  if (now - lastChimeAt < 1200) return
  lastChimeAt = now
  try {
    const AudioCtx =
      window.AudioContext ||
      (window as unknown as { webkitAudioContext?: typeof AudioContext }).webkitAudioContext
    if (!AudioCtx) return
    const ctx = new AudioCtx()
    if (ctx.state === 'suspended') {
      void ctx.resume().catch(() => {})
    }
    const t0 = ctx.currentTime
    const notes = urgent ? [659.25, 880] : [587.33, 783.99]
    notes.forEach((freq, idx) => {
      const osc = ctx.createOscillator()
      const gain = ctx.createGain()
      osc.type = 'sine'
      osc.frequency.setValueAtTime(freq, t0 + idx * 0.08)
      gain.gain.setValueAtTime(0.0001, t0 + idx * 0.08)
      gain.gain.exponentialRampToValueAtTime(urgent ? 0.07 : 0.045, t0 + idx * 0.08 + 0.015)
      gain.gain.exponentialRampToValueAtTime(0.0001, t0 + idx * 0.08 + 0.16)
      osc.connect(gain)
      gain.connect(ctx.destination)
      osc.start(t0 + idx * 0.08)
      osc.stop(t0 + idx * 0.08 + 0.18)
    })
    window.setTimeout(() => {
      void ctx.close().catch(() => {})
    }, 450)
  } catch {
    // Ignore autoplay/WebAudio restrictions.
  }
}
