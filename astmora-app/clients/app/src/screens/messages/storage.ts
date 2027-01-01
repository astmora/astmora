import { useEffect, useState } from 'react'
import type { RightWorkbenchTab } from '@/components/right-workbench'
import { isWorkbenchPluginTabId } from '@/lib/plugin-contributions'

export const ROSTER_KEY = 'astmora-roster-open'
export const PROCESS_KEY = 'astmora-run-process'
export const WORKBENCH_TAB_KEY = 'astmora-workbench-tab'

export function readWorkbenchTab(): RightWorkbenchTab {
  try {
    const raw = localStorage.getItem(WORKBENCH_TAB_KEY)
    if (
      raw === 'assistant' ||
      raw === 'changes' ||
      raw === 'terminal' ||
      raw === 'browser' ||
      raw === 'screen' ||
      raw === 'files'
    )
      return raw
    if (raw && isWorkbenchPluginTabId(raw)) return raw
    return 'process'
  } catch {
    return 'process'
  }
}

export function writeWorkbenchTab(tab: RightWorkbenchTab, setTab: (value: RightWorkbenchTab) => void) {
  setTab(tab)
  try {
    localStorage.setItem(WORKBENCH_TAB_KEY, tab)
  } catch {
    // Tab state still persists for this session when storage is blocked.
  }
}

export function useIsDesktopXl() {
  const [matches, setMatches] = useState(() =>
    typeof window !== 'undefined' ? window.matchMedia('(min-width: 1280px)').matches : true,
  )

  useEffect(() => {
    const media = window.matchMedia('(min-width: 1280px)')
    const onChange = () => setMatches(media.matches)
    onChange()
    media.addEventListener('change', onChange)
    return () => media.removeEventListener('change', onChange)
  }, [])

  return matches
}


export function readProcessOpen() {
  try {
    return localStorage.getItem(PROCESS_KEY) === 'open'
  } catch {
    return false
  }
}

export function writeProcessOpen(open: boolean, setOpen: (value: boolean) => void) {
  setOpen(open)
  try {
    localStorage.setItem(PROCESS_KEY, open ? 'open' : 'closed')
  } catch {
    // The panel still toggles for this view when storage is blocked.
  }
}

export function readRosterOpen() {
  try {
    return localStorage.getItem(ROSTER_KEY) !== 'closed'
  } catch {
    return true
  }
}

export function writeRosterOpen(open: boolean, setOpen: (value: boolean) => void) {
  setOpen(open)
  try {
    localStorage.setItem(ROSTER_KEY, open ? 'open' : 'closed')
  } catch {
    // The list still toggles for this view when storage is blocked.
  }
  window.dispatchEvent(new CustomEvent('astmora:roster-changed', { detail: { open } }))
}

