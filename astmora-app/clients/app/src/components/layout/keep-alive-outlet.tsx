import { Outlet, useNavigate, useRouterState } from '@tanstack/react-router'
import {
  Activity,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  type ComponentType,
  type ReactNode,
} from 'react'

import { AppErrorBoundary } from '@/components/error-boundary'
import type { KeepAliveRouteKey } from '@/lib/route-search'
import { TabRouteProvider } from '@/lib/tab-route-context'
import {
  ensureWorkspaceTabsInitialized,
  normalizeWorkspaceSearch,
  serializeWorkspaceSearch,
  syncActiveTabLocation,
  useWorkspaceTabsState,
  type KeepAliveSlot,
} from '@/lib/workspace-tabs-store'

export type KeepAliveScreenRegistry = Record<KeepAliveRouteKey, ComponentType>

function KeepAliveSlotSurface({
  slot,
  active,
  children,
}: {
  slot: KeepAliveSlot
  active: boolean
  children: ReactNode
}) {
  const containerRef = useRef<HTMLDivElement | null>(null)
  const savedScrollRef = useRef<Map<Element, { top: number; left: number }>>(new Map())

  useEffect(() => {
    const root = containerRef.current
    if (!root) return
    const onScroll = (event: Event) => {
      if (root.clientHeight === 0 || root.clientWidth === 0) return
      const target = event.target
      if (!(target instanceof Element)) return
      if (target !== root && !root.contains(target)) return
      savedScrollRef.current.set(target, {
        top: target.scrollTop,
        left: target.scrollLeft,
      })
    }
    root.addEventListener('scroll', onScroll, { capture: true, passive: true })
    return () => {
      root.removeEventListener('scroll', onScroll, { capture: true })
    }
  }, [])

  useLayoutEffect(() => {
    if (!active) return
    const saved = savedScrollRef.current
    if (saved.size === 0) return
    const restore = () => {
      for (const [el, pos] of Array.from(saved.entries())) {
        if (!el.isConnected) {
          saved.delete(el)
          continue
        }
        if (el.scrollTop !== pos.top) el.scrollTop = pos.top
        if (el.scrollLeft !== pos.left) el.scrollLeft = pos.left
      }
    }
    restore()
    const frame = requestAnimationFrame(restore)
    return () => cancelAnimationFrame(frame)
  }, [active])

  const navigate = useNavigate()
  return (
    <TabRouteProvider slot={slot} active={active}>
      <div
        ref={containerRef}
        className="flex min-h-0 flex-1 flex-col overflow-hidden"
        data-keep-alive-slot={slot.key}
      >
        <AppErrorBoundary
          scope="screen"
          label={slot.routeKey}
          resetKeys={[slot.key, slot.search]}
          onGoHome={() => void navigate({ to: '/', search: { agent: '', window: '' } })}
        >
          {children}
        </AppErrorBoundary>
      </div>
    </TabRouteProvider>
  )
}

/**
 * Renders top-level workspace tabs inside React 19 `<Activity>` boundaries so switching
 * tabs preserves DOM, scroll positions, form drafts, filters, and web iframes while cleanly
 * running effect cleanups (keyboard shortcuts, native WebView hide/show, observers) when hidden.
 */
export function KeepAliveOutlet({ screens }: { screens: KeepAliveScreenRegistry }) {
  const location = useRouterState({ select: (state) => state.location })
  const normalizedSearch = useMemo(
    () => normalizeWorkspaceSearch(location.search),
    [location.search],
  )
  const searchKey = useMemo(
    () => serializeWorkspaceSearch(normalizedSearch),
    [normalizedSearch],
  )

  ensureWorkspaceTabsInitialized(location.pathname, normalizedSearch)
  const tabsState = useWorkspaceTabsState()

  useEffect(() => {
    syncActiveTabLocation(location.pathname, normalizedSearch)
  }, [location.pathname, searchKey, normalizedSearch])

  const hasActiveSlot = Boolean(
    tabsState.activeSlotKey &&
      tabsState.keepAliveSlots.some((slot) => slot.key === tabsState.activeSlotKey),
  )

  return (
    <>
      {tabsState.keepAliveSlots.map((slot) => {
        const Screen = screens[slot.routeKey]
        const active = slot.key === tabsState.activeSlotKey
        return (
          <Activity key={slot.key} mode={active ? 'visible' : 'hidden'} name={slot.key}>
            <KeepAliveSlotSurface slot={slot} active={active}>
              <Screen />
            </KeepAliveSlotSurface>
          </Activity>
        )
      })}
      {!hasActiveSlot && <Outlet />}
    </>
  )
}
