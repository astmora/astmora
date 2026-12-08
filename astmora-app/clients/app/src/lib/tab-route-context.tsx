import { useRouterState } from '@tanstack/react-router'
import { createContext, useContext, useMemo, type ReactNode } from 'react'

import {
  validateRouteSearchForKey,
  type KeepAliveRouteKey,
  type RouteSearchMap,
} from '@/lib/route-search'
import type { KeepAliveSlot } from '@/lib/workspace-tabs-store'

export type TabRouteContextValue = {
  tabId: string
  routeKey: KeepAliveRouteKey
  pathname: string
  search: Record<string, unknown>
  active: boolean
}

const TabRouteContext = createContext<TabRouteContextValue | null>(null)

export function TabRouteProvider({
  slot,
  active,
  children,
}: {
  slot: KeepAliveSlot
  active: boolean
  children: ReactNode
}) {
  const value = useMemo<TabRouteContextValue>(
    () => ({
      tabId: slot.tabId,
      routeKey: slot.routeKey,
      pathname: slot.pathname,
      search: slot.search,
      active,
    }),
    [active, slot.pathname, slot.routeKey, slot.search, slot.tabId],
  )
  return <TabRouteContext.Provider value={value}>{children}</TabRouteContext.Provider>
}

export function useIsTabActive(): boolean {
  const ctx = useContext(TabRouteContext)
  return ctx ? ctx.active : true
}

/**
 * Tab-scoped replacement for TanStack Router's strict `useSearch({ from })`.
 * Inside a kept-alive `<Activity>` slot, reads that slot's own search snapshot so hidden
 * tabs never throw route-mismatch errors or react to another tab's search parameters.
 */
export function useTabRouteSearch<K extends KeepAliveRouteKey>(routeKey: K): RouteSearchMap[K] {
  const ctx = useContext(TabRouteContext)
  const fallbackSearch = useRouterState({
    select: (state) => (ctx ? null : state.location.search),
  })
  const rawSearch = ctx ? ctx.search : fallbackSearch
  return useMemo(() => validateRouteSearchForKey(routeKey, rawSearch), [routeKey, rawSearch])
}
