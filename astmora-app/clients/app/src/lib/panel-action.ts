/**
 * Shared failure contract for Tauri `desktop_panel_browser` actions.
 *
 * Resolve-channel failures (`Ok(json!({"ok": false, ...}))` in Rust) resolve the
 * invoke promise normally, so `.catch()` never fires — every call site must check the
 * payload inside `.then` as well. Reject-channel failures (`Err(String)`) still reject.
 */
export type PanelActionFailure = {
  ok: false
  code?: string
  action?: string
  label?: string
  hint?: string
  detail?: string
}

export const PANEL_NOT_READY_HINT = '标签页尚未就绪，请重试'

export const isPanelActionFailure = (result: unknown): result is PanelActionFailure =>
  Boolean(result && typeof result === 'object' && (result as { ok?: unknown }).ok === false)

/** Visible Chinese hint for a failed panel action — never swallow it silently. */
export const panelFailureHint = (result: unknown, fallback = PANEL_NOT_READY_HINT): string => {
  if (isPanelActionFailure(result)) {
    if (typeof result.hint === 'string' && result.hint.trim()) return result.hint
    if (result.code === 'tab_gone') return '标签页视图已关闭或被回收，请重新打开'
    return PANEL_NOT_READY_HINT
  }
  return fallback
}

export type PanelInvoke = <T = unknown>(
  cmd: string,
  args?: Record<string, unknown>,
) => Promise<T>

/**
 * Sanitized, refusal-tolerant `desktop_panel_browser` front.
 *
 * - The caller may pass its own invoke (main window) or none (we locate the global one).
 * - `authorized: false` covers restricted contexts (panel webview has no desktop command
 *   authorization by design): reject immediately instead of spraying console errors.
 * - Reject-channel failures (`Err(String)`) keep the raw message for the visible hint.
 */
export async function panelBrowserAction<T = unknown>(
  args: Record<string, unknown>,
  options: {
    invoke?: PanelInvoke | null
    authorized?: boolean
    refusalMessage?: string
  } = {},
): Promise<T> {
  const { invoke, authorized, refusalMessage = '桌面原生命令在当前上下文不可用' } = options
  const fn =
    invoke ??
    (() => {
      if (typeof window === 'undefined') return null
      const win = window as unknown as {
        __TAURI__?: { core?: { invoke?: PanelInvoke } }
        __TAURI_INTERNALS__?: { invoke?: PanelInvoke } }
      const found = win.__TAURI__?.core?.invoke ?? win.__TAURI_INTERNALS__?.invoke
      return typeof found === 'function' ? found : null
    })()
  if (authorized === false || !fn) {
    throw new Error(refusalMessage)
  }
  return fn<T>('desktop_panel_browser', args)
}
