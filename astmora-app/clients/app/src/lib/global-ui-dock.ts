import { useSyncExternalStore } from 'react'

export type GlobalUiDockState = {
  copilotOpen: boolean
  uiLauncherOpen: boolean
}

let state: GlobalUiDockState = {
  copilotOpen: false,
  uiLauncherOpen: false,
}

const listeners = new Set<() => void>()

function emit() {
  for (const listener of listeners) {
    listener()
  }
}

export function getGlobalUiDockState(): GlobalUiDockState {
  return state
}

export function subscribeGlobalUiDock(listener: () => void): () => void {
  listeners.add(listener)
  return () => {
    listeners.delete(listener)
  }
}

export function useGlobalUiDockState(): GlobalUiDockState {
  return useSyncExternalStore(subscribeGlobalUiDock, getGlobalUiDockState, getGlobalUiDockState)
}

export function setGlobalCopilotDrawerOpen(open: boolean): void {
  if (state.copilotOpen === open && (!open || !state.uiLauncherOpen)) return
  state = {
    ...state,
    copilotOpen: open,
    ...(open ? { uiLauncherOpen: false } : {}),
  }
  emit()
}

export function toggleGlobalCopilotDrawer(): void {
  setGlobalCopilotDrawerOpen(!state.copilotOpen)
}

export function setUiLauncherOpen(open: boolean): void {
  if (state.uiLauncherOpen === open) return
  state = { ...state, uiLauncherOpen: open }
  emit()
}

export function toggleUiLauncher(): void {
  setUiLauncherOpen(!state.uiLauncherOpen)
}

export function resetGlobalUiDockForTests(): void {
  state = { copilotOpen: false, uiLauncherOpen: false }
  emit()
}
