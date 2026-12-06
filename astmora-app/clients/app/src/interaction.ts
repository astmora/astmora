export const isTouchComposer =
  typeof window.matchMedia === 'function' &&
  window.matchMedia('(pointer: coarse)').matches

function vibrate(pattern: number | number[]) {
  if (!isTouchComposer || typeof navigator.vibrate !== 'function') return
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
  if (!isTouchComposer) return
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
