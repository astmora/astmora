export const isTouchComposer =
  typeof window !== 'undefined' &&
  typeof window.matchMedia === 'function' &&
  window.matchMedia('(pointer: coarse)').matches

function vibrate(pattern: number | number[]) {
  if (!isTouchComposer || typeof navigator === 'undefined' || typeof navigator.vibrate !== 'function') return
  navigator.vibrate(pattern)
}

export function hapticLight() {
  vibrate(8)
}

export function hapticSelection() {
  vibrate(4)
}

export function hapticSuccess() {
  vibrate([10, 40, 18])
}

type WebBackHandler = () => boolean

const backHandlers: WebBackHandler[] = []

export function registerWebBackHandler(handler: WebBackHandler) {
  backHandlers.push(handler)
  return () => {
    const index = backHandlers.lastIndexOf(handler)
    if (index >= 0) backHandlers.splice(index, 1)
  }
}

const NON_TEXT_INPUT_TYPES = new Set([
  'button',
  'checkbox',
  'color',
  'file',
  'hidden',
  'image',
  'radio',
  'range',
  'reset',
  'submit',
])

const BLOCK_NATIVE_CONTEXTMENU_SELECTOR = [
  'canvas',
  'video',
  'button',
  'select',
  '[role="menu"]',
  '[role="menuitem"]',
  '[role="listbox"]',
  '[role="option"]',
  '[role="tab"]',
  '[data-block-native-contextmenu]',
].join(', ')

type MinimalElementLike = {
  tagName?: string
  isContentEditable?: boolean
  disabled?: boolean
  type?: string
  closest?: (selector: string) => unknown
  parentElement?: MinimalElementLike | null
}

type MinimalSelectionLike = {
  isCollapsed?: boolean
  rangeCount?: number
  toString: () => string
  containsNode?: (node: Node, allowPartialContainment?: boolean) => boolean
}

function asElementLike(target: unknown): MinimalElementLike | null {
  if (!target || typeof target !== 'object') return null
  const candidate = target as MinimalElementLike & { nodeType?: number }
  if (typeof candidate.closest === 'function') return candidate
  if (candidate.parentElement && typeof candidate.parentElement.closest === 'function') {
    return candidate.parentElement
  }
  return null
}

function isEditableElement(el: MinimalElementLike): boolean {
  const tag = (el.tagName || '').toUpperCase()
  if (tag === 'TEXTAREA') return !el.disabled
  if (tag === 'INPUT') {
    if (el.disabled) return false
    const inputType = (el.type || 'text').toLowerCase()
    return !NON_TEXT_INPUT_TYPES.has(inputType)
  }
  if (el.isContentEditable) return true
  if (typeof el.closest === 'function') {
    if (el.closest('textarea, [contenteditable=""], [contenteditable="true"], [contenteditable="plaintext-only"]')) {
      return true
    }
  }
  return false
}

/**
 * Global right-click policy for Astmora Web & Tauri Desktop shell.
 * Suppresses raw browser/WebView chrome menus ("Reload", "Inspect", "Print", etc.)
 * while preserving native Cut/Copy/Paste inside editable fields and on actively selected text.
 */
export function shouldAllowNativeContextMenu(
  target: unknown,
  selection?: MinimalSelectionLike | null,
  options?: { allowDevShift?: boolean; shiftKey?: boolean },
): boolean {
  if (options?.allowDevShift && options.shiftKey) return true

  const el = asElementLike(target)
  if (!el) return false

  if (typeof el.closest === 'function' && el.closest('[data-allow-native-contextmenu]')) {
    return true
  }

  if (isEditableElement(el)) {
    return true
  }

  if (typeof el.closest === 'function' && el.closest(BLOCK_NATIVE_CONTEXTMENU_SELECTOR)) {
    return false
  }

  if (selection && !selection.isCollapsed && selection.toString().trim().length > 0) {
    if (typeof selection.containsNode === 'function' && target && typeof target === 'object') {
      try {
        if (selection.containsNode(target as Node, true)) {
          return true
        }
      } catch {
        // Ignore cross-root / detached node containment checks.
      }
    }
  }

  return false
}

let contextMenuGuardInstalled = false
let touchInteractionInstalled = false

export function installContextMenuGuard() {
  if (contextMenuGuardInstalled || typeof document === 'undefined') return
  contextMenuGuardInstalled = true

  const allowDevShift = Boolean((import.meta as { env?: { DEV?: boolean } }).env?.DEV)

  document.addEventListener('contextmenu', (event) => {
    if (event.defaultPrevented) return
    const selection = typeof window !== 'undefined' ? window.getSelection?.() : null
    if (
      shouldAllowNativeContextMenu(event.target, selection, {
        allowDevShift,
        shiftKey: event.shiftKey,
      })
    ) {
      return
    }
    event.preventDefault()
  })
}

function spawnRipple(event: PointerEvent, button: HTMLButtonElement) {
  if (button.closest('[data-native-no-ripple]')) return
  const rect = button.getBoundingClientRect()
  const size = Math.max(rect.width, rect.height)
  const host = document.createElement('span')
  const dot = document.createElement('span')
  const x = event.clientX - rect.left - size / 2
  const y = event.clientY - rect.top - size / 2

  host.className = 'native-ripple-host'
  button.classList.add('native-ripple-button')
  dot.className = 'native-ripple'
  dot.style.left = `${Math.max(0, x)}px`
  dot.style.top = `${Math.max(0, y)}px`
  dot.style.width = `${size}px`
  dot.style.height = `${size}px`
  host.appendChild(dot)
  button.appendChild(host)
  dot.addEventListener(
    'animationend',
    () => {
      host.remove()
      if (!button.querySelector('.native-ripple-host')) button.classList.remove('native-ripple-button')
    },
    { once: true },
  )
  window.setTimeout(() => {
    host.remove()
    if (!button.querySelector('.native-ripple-host')) button.classList.remove('native-ripple-button')
  }, 650)
}

export function installWebInteraction() {
  installContextMenuGuard()
  if (!isTouchComposer || touchInteractionInstalled || typeof document === 'undefined') return
  touchInteractionInstalled = true
  document.addEventListener(
    'pointerdown',
    (event) => {
      const target = event.target
      const button = target instanceof Element ? target.closest('button') : null
      if (!button || button.disabled || button.closest('[aria-disabled="true"]')) return
      if (button.getAttribute('role') === 'option') hapticSelection()
      else hapticLight()
      spawnRipple(event, button)
    },
    { passive: true },
  )
}
