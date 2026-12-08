/**
 * Pure tab-switching logic for the credentials screen (凭证库 ⇄ 审计日志).
 *
 * Extracted so both the desktop `PaneHeader` switch and the mobile tab strip share
 * one source of truth, and so the "mobile dead-end" regression (工单 #16) can be
 * covered by unit tests instead of only by visual inspection.
 */

export type CredentialTab = 'vault' | 'audit'

export type CredentialTabState = {
  tab: CredentialTab
  /** Empty string means "全部凭证". */
  auditFilterId: string
}

export const CREDENTIAL_TAB_OPTIONS: ReadonlyArray<{ id: CredentialTab; label: string }> = [
  { id: 'vault', label: '凭证库' },
  { id: 'audit', label: '审计日志' },
]

/**
 * Top-level switch (desktop header + mobile strip).
 *
 * - 审计日志: always lands on 全部凭证 (explicit filter reset), matching the
 *   pre-existing desktop behaviour.
 * - 凭证库: keeps `auditFilterId` so returning to the vault never loses state,
 *   and re-entering the audit view from a card restores its own filter.
 */
export function switchCredentialTab(
  state: CredentialTabState,
  next: CredentialTab,
): CredentialTabState {
  if (next === 'audit') {
    return { tab: 'audit', auditFilterId: '' }
  }
  return { tab: 'vault', auditFilterId: state.auditFilterId }
}

/** Card-level 「日志」 entry: audit view scoped to a single credential. */
export function openCredentialAudit(
  _state: CredentialTabState,
  credentialId: string,
): CredentialTabState {
  return { tab: 'audit', auditFilterId: credentialId }
}

/** Audit-view 「← 返回凭证库」: back to the vault without touching any filter. */
export function backToCredentialVault(state: CredentialTabState): CredentialTabState {
  return { tab: 'vault', auditFilterId: state.auditFilterId }
}

/** Shared class names for the segmented tab buttons (desktop + mobile). */
export function credentialTabClassName(active: boolean, size: 'compact' | 'touch' = 'compact'): string {
  const base =
    size === 'touch'
      ? 'inline-flex h-8 items-center justify-center gap-1 rounded px-2 transition-colors'
      : 'inline-flex h-6 items-center gap-1 rounded px-2 transition-colors'
  return `${base} ${
    active ? 'bg-muted font-medium text-foreground' : 'text-muted-foreground hover:text-foreground'
  }`
}
