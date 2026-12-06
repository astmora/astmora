import { useEffect, useRef, useState } from 'react'

type Watcher = {
  visible: boolean
  notify: (visible: boolean, reduced: boolean) => void
}

const watchers = new Map<Element, Watcher>()
let observer: IntersectionObserver | undefined
let reducedMotionQuery: MediaQueryList | undefined

function currentReducedMotion(): boolean {
  if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') return false
  return (reducedMotionQuery ?? window.matchMedia('(prefers-reduced-motion: reduce)')).matches
}

function notifyAll() {
  const docHidden = typeof document !== 'undefined' ? document.hidden : false
  const reduced = currentReducedMotion()
  for (const watcher of watchers.values()) {
    watcher.notify(watcher.visible && !docHidden, reduced)
  }
}

function watchElement(element: Element, notify: Watcher['notify']): () => void {
  if (watchers.size === 0 && typeof window !== 'undefined') {
    if (typeof window.matchMedia === 'function') {
      reducedMotionQuery = window.matchMedia('(prefers-reduced-motion: reduce)')
      reducedMotionQuery.addEventListener('change', notifyAll)
    }
    if (typeof document !== 'undefined') {
      document.addEventListener('visibilitychange', notifyAll)
    }
  }

  if (!observer && typeof IntersectionObserver !== 'undefined') {
    observer = new IntersectionObserver((entries) => {
      const docHidden = typeof document !== 'undefined' ? document.hidden : false
      const reduced = currentReducedMotion()
      for (const entry of entries) {
        const watcher = watchers.get(entry.target)
        if (watcher && watcher.visible !== entry.isIntersecting) {
          watcher.visible = entry.isIntersecting
          watcher.notify(watcher.visible && !docHidden, reduced)
        }
      }
    })
  }

  watchers.set(element, { visible: true, notify })
  notify(typeof document !== 'undefined' ? !document.hidden : true, currentReducedMotion())
  observer?.observe(element)

  return () => {
    observer?.unobserve(element)
    watchers.delete(element)
    if (watchers.size === 0) {
      observer?.disconnect()
      observer = undefined
      if (typeof document !== 'undefined') {
        document.removeEventListener('visibilitychange', notifyAll)
      }
      reducedMotionQuery?.removeEventListener('change', notifyAll)
      reducedMotionQuery = undefined
    }
  }
}

/**
 * Shares a single IntersectionObserver, page visibility listener, and reduced-motion
 * listener across every animated avatar on the page.
 */
export function useAvatarMotionVisibility(enabled: boolean) {
  const ref = useRef<HTMLSpanElement | null>(null)
  const [state, setState] = useState<{ visible: boolean; reducedMotion: boolean }>(() => ({
    visible: typeof document !== 'undefined' ? !document.hidden : true,
    reducedMotion: currentReducedMotion(),
  }))

  useEffect(() => {
    const el = ref.current
    if (!enabled || !el) return
    return watchElement(el, (visible, reducedMotion) => {
      setState((prev) =>
        prev.visible === visible && prev.reducedMotion === reducedMotion
          ? prev
          : { visible, reducedMotion },
      )
    })
  }, [enabled])

  return { ref, visible: state.visible, reducedMotion: state.reducedMotion }
}
