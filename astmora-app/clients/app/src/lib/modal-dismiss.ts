/**
 * Pure modal-dialog dismissal / focus helpers shared by hand-rolled modals.
 *
 * The 项目中心「新建项目」dialog (ProjectHubView) used to be a bare overlay div:
 * no `role="dialog"`, no Escape handling, no backdrop click, no focus restore —
 * a long form that could only be abandoned by scrolling to the bottom 「取消」
 * (工单 #17). These helpers keep the decision logic testable without a DOM
 * renderer, so the regression is guarded by `node --test` unit tests.
 */

export type DialogAriaProps = {
  role: 'dialog'
  'aria-modal': true
  'aria-labelledby': string
}

/** Stable id used by `aria-labelledby` → the dialog title heading. */
export const CREATE_PROJECT_DIALOG_TITLE_ID = 'project-create-dialog-title'

/** Query selector for keyboard-reachable elements inside a dialog. */
export const DIALOG_FOCUSABLE_SELECTOR = [
  'a[href]',
  'button:not([disabled])',
  'input:not([disabled])',
  'select:not([disabled])',
  'textarea:not([disabled])',
  '[tabindex]:not([tabindex="-1"])',
].join(',')

/** Escape closes the dialog unless an async task (创建/克隆中) is running. */
export function shouldDismissOnEscape(key: string, busy: boolean): boolean {
  return key === 'Escape' && !busy
}

/** Backdrop dismissal only when the click landed on the backdrop itself, not the panel. */
export function isBackdropClick(target: EventTarget | null, backdrop: EventTarget | null): boolean {
  return Boolean(target) && target === backdrop
}

/**
 * Focus-trap wrap-around: next index for Tab / Shift+Tab inside a dialog.
 * `-1` (focus outside the dialog) enters at the first / last element.
 */
export function nextFocusableIndex(current: number, count: number, shift: boolean): number {
  if (count <= 0) return -1
  if (current < 0) return shift ? count - 1 : 0
  return shift ? (current - 1 + count) % count : (current + 1) % count
}

/** ARIA props every hand-rolled modal container must spread onto its panel. */
export function dialogAriaProps(titleId: string): DialogAriaProps {
  return { role: 'dialog', 'aria-modal': true, 'aria-labelledby': titleId }
}

/** Elements that are rendered but not visible must not take part in the focus trap. */
export function isFocusableElement(el: Element | null): boolean {
  if (!el) return false
  if ((el as HTMLElement).hasAttribute?.('disabled')) return false
  return el.getClientRects().length > 0
}
