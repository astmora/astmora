import { apiUrl } from '@/server-base'

export * from '@/lib/password-manager'

export type PasswordMatchTotp = {
  code: string
  remaining_secs: number
  period: number
}

export type BrowserPasswordMatch = {
  id: string
  name: string
  kind: string
  system: string
  base_url: string
  allowed_hosts: string[]
  username: string
  has_password: boolean
  has_totp: boolean
  totp?: PasswordMatchTotp | null
  require_approval: boolean
  use_count: number
  last_used_at?: string | null
}

export type BrowserLoginFormInfo = {
  ok: boolean
  url: string
  host: string
  title: string
  username: string
  has_username_input: boolean
  has_password_input: boolean
  has_password_value: boolean
  has_totp_input: boolean
}

export type PasswordCsvImportResult = {
  ok: boolean
  imported_count: number
  skipped_count: number
  total_parsed: number
}

async function readApiJson<T>(url: string, init?: RequestInit): Promise<T> {
  const response = await fetch(url, {
    ...init,
    headers: {
      Accept: 'application/json',
      ...(init?.body ? { 'Content-Type': 'application/json' } : {}),
      ...(init?.headers ?? {}),
    },
  })
  const text = await response.text()
  let parsed: unknown = null
  if (text) {
    try {
      parsed = JSON.parse(text)
    } catch {
      parsed = null
    }
  }
  if (!response.ok) {
    const msg =
      parsed &&
      typeof parsed === 'object' &&
      'error' in parsed &&
      typeof (parsed as { error?: unknown }).error === 'string'
        ? (parsed as { error: string }).error
        : text.trim() || `请求失败 (HTTP ${response.status})`
    throw new Error(msg)
  }
  return parsed as T
}

export async function fetchBrowserPasswordMatches(opts: {
  url?: string
  agentId?: string
  tabId?: string
}): Promise<{ host: string; url: string; matches: BrowserPasswordMatch[] }> {
  const params = new URLSearchParams()
  if (opts.url) params.set('url', opts.url)
  if (opts.agentId) params.set('agent_id', opts.agentId)
  if (opts.tabId) params.set('tab_id', opts.tabId)
  const res = await readApiJson<{
    ok: boolean
    host: string
    url: string
    matches: BrowserPasswordMatch[]
  }>(apiUrl(`/api/browser/passwords/matches?${params.toString()}`))
  return {
    host: res.host || '',
    url: res.url || '',
    matches: Array.isArray(res.matches) ? res.matches : [],
  }
}

export async function detectBrowserLoginForm(opts: {
  agentId?: string
  tabId?: string
}): Promise<BrowserLoginFormInfo> {
  return readApiJson<BrowserLoginFormInfo>(apiUrl('/api/browser/passwords/detect-form'), {
    method: 'POST',
    body: JSON.stringify({
      agent_id: opts.agentId,
      tab_id: opts.tabId,
    }),
  })
}

export async function autofillBrowserPassword(opts: {
  credentialId: string
  agentId?: string
  tabId?: string
  mode?: 'login' | 'username' | 'password' | 'totp'
  submit?: boolean
}): Promise<{ ok: boolean; host: string; filled_fields: string[] }> {
  return readApiJson(apiUrl('/api/browser/passwords/fill'), {
    method: 'POST',
    body: JSON.stringify({
      credential_id: opts.credentialId,
      agent_id: opts.agentId,
      tab_id: opts.tabId,
      mode: opts.mode ?? 'login',
      submit: Boolean(opts.submit),
    }),
  })
}

export async function saveBrowserCurrentPassword(opts: {
  agentId?: string
  tabId?: string
  credentialId?: string
  name?: string
  username?: string
  password?: string
  totpSecret?: string
  allowAgentAutofill?: boolean
}): Promise<{ ok: boolean; updated: boolean; credential: { id: string; name: string } }> {
  return readApiJson(apiUrl('/api/browser/passwords/save-current'), {
    method: 'POST',
    body: JSON.stringify({
      agent_id: opts.agentId,
      tab_id: opts.tabId,
      credential_id: opts.credentialId,
      name: opts.name,
      username: opts.username,
      password: opts.password,
      totp_secret: opts.totpSecret,
      allow_agent_autofill: Boolean(opts.allowAgentAutofill),
    }),
  })
}

export async function fillGeneratedBrowserPassword(opts: {
  agentId?: string
  tabId?: string
  length?: number
  includeSymbols?: boolean
  saveToVault?: boolean
  name?: string
  username?: string
  allowAgentAutofill?: boolean
}): Promise<{ ok: boolean; filled_count: number; host: string }> {
  return readApiJson(apiUrl('/api/browser/passwords/fill-generated'), {
    method: 'POST',
    body: JSON.stringify({
      agent_id: opts.agentId,
      tab_id: opts.tabId,
      length: opts.length ?? 20,
      include_symbols: opts.includeSymbols ?? true,
      save_to_vault: opts.saveToVault ?? true,
      name: opts.name,
      username: opts.username,
      allow_agent_autofill: Boolean(opts.allowAgentAutofill),
    }),
  })
}

export async function fetchCredentialTotp(id: string): Promise<PasswordMatchTotp> {
  return readApiJson<PasswordMatchTotp>(
    apiUrl(`/api/credentials/${encodeURIComponent(id)}/totp`),
  )
}

export async function importPasswordsCsv(opts: {
  content: string
  filename?: string
  skipDuplicates?: boolean
  allowAgentAutofill?: boolean
}): Promise<PasswordCsvImportResult> {
  return readApiJson<PasswordCsvImportResult>(apiUrl('/api/credentials/import-csv'), {
    method: 'POST',
    body: JSON.stringify({
      content: opts.content,
      filename: opts.filename,
      skip_duplicates: opts.skipDuplicates ?? true,
      allow_agent_autofill: Boolean(opts.allowAgentAutofill),
    }),
  })
}
