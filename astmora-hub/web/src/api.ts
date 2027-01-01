export type AuthProvidersInfo = {
  password: boolean
  email_code: boolean
  google: boolean
  github: boolean
  require_email_register?: boolean
}

export type BillingConfig = {
  edition: 'personal_saas' | 'enterprise'
  billing_mode: 'free_all' | 'subscription'
  subscriptions_enabled: boolean
  default_plan_id: string
  free_all_effective_plan_id: string
  self_serve_checkout_enabled: boolean
  notice?: string | null
}

export type PlanLimits = {
  max_devices: number
  max_groups: number
  max_mesh_groups: number
  max_domain_routes: number
  max_file_bytes: number
  monthly_credits: number
}

export type BillingPlan = {
  id: string
  edition: 'personal_saas' | 'enterprise'
  name: string
  description: string
  price_monthly_cents: number
  price_yearly_cents: number
  currency: string
  limits: PlanLimits
  features: string[]
  sort_order: number
  is_public: boolean
  updated_at: string
}

export type EnterpriseLicensePayload = {
  id: string
  org_name: string
  edition: 'personal_saas' | 'enterprise'
  max_seats: number
  max_devices: number
  features: string[]
  issued_at: number
  expires_at: number
}

export type SignedEnterpriseLicense = {
  license: EnterpriseLicensePayload
  issuer_key: string
  signature: string
}

export type EnterpriseLicenseStatus = {
  installed: boolean
  valid: boolean
  expected_issuer_key: string
  license: SignedEnterpriseLicense | null
}

export type AdminAuthProfile = {
  username: string
  is_default_password: boolean
  auth_mode: 'session' | 'admin_key' | string
  updated_at: string
}

export type AdminLoginResponse = {
  ok: boolean
  token: string
  username: string
  is_default_password: boolean
  expires_at: number
}

export async function loginAdminWithPassword(
  username: string,
  password: string,
): Promise<AdminLoginResponse> {
  const res = await fetch('/api/v1/admin/auth/login', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ username, password }),
    cache: 'no-store',
  })
  let data: Record<string, unknown> | null = null
  try {
    data = (await res.json()) as Record<string, unknown>
  } catch {
    data = null
  }
  if (!res.ok) {
    const msg =
      (data && (String(data.message || '') || String(data.error || ''))) ||
      `HTTP ${res.status}`
    throw new HubApiError(res.status, msg)
  }
  return data as unknown as AdminLoginResponse
}

export type HubNetConfig = {
  enabled: boolean
  domain_suffix: string
  allow_self_claim_domain: boolean
}

export type PublicExtraRelay = {
  node_id: string
  name: string
  relay_url: string
  quic_port?: number | null
  scope: string
  region: string
  updated_at?: string
  expires_at?: string
}

export type PublicHubInfo = {
  version: string
  relay_url: string
  relay_quic_port?: number | null
  addr_ttl_secs: number
  allow_register: boolean
  anonymous_enroll: boolean
  requires_hub_key: boolean
  blob_backend?: string
  extra_relays?: PublicExtraRelay[]
  auth_providers?: AuthProvidersInfo
  edition?: 'personal_saas' | 'enterprise'
  billing?: BillingConfig
  web_remote_url?: string | null
  hubnet?: HubNetConfig
}

export type AdminOverview = {
  server_time: string
  hub: {
    public_hub_url: string
    public_domain_base?: string
    relay_url: string
    relay_quic_port?: number | null
    allow_register: boolean
    allow_anonymous_enroll: boolean
    addr_ttl_secs: number
    edition?: 'personal_saas' | 'enterprise'
    billing?: BillingConfig
    hubnet?: HubNetConfig
    auth_providers?: AuthProvidersInfo
  }
  stats: {
    total_accounts: number
    registered_accounts: number
    disabled_accounts: number
    paid_accounts?: number
    total_devices: number
    online_devices: number
    revoked_devices: number
    exit_nodes_online: number
    exit_nodes_total: number
    total_groups: number
    edge_relays_online: number
    edge_relays_total: number
    total_relays_online: number
    active_control_sessions: number
    domain_routes_total?: number
    domain_routes_enabled?: number
    pending_market_apps?: number
    total_market_apps?: number
    pending_store_packages?: number
    total_store_packages?: number
    audit_logs_total?: number
    gateway_upstreams_count?: number
    gateway_models_count?: number
  }
}

export type AdminRelay = {
  node_id: string
  name: string
  mesh_ip?: string | null
  relay_url: string
  quic_port?: number | null
  scope: 'global' | 'group' | string
  region: string
  updated_at: string
  expires_at: string
  online: boolean
  advertise_exit: boolean
  is_builtin: boolean
}

export type AdminDeviceGroupRef = {
  id: string
  name: string
  role: string
}

export type AdminDevice = {
  node_id: string
  name: string
  account_id: string
  account_handle: string
  account_auth_kind: string
  mesh_ip?: string | null
  mesh_domain?: string | null
  os: string
  arch: string
  app_version: string
  online: boolean
  relay_url?: string | null
  direct_addrs: string[]
  endpoint_expires_at?: string | null
  advertise_exit: boolean
  advertise_routes: string[]
  allow_jump_lan: boolean
  hubnet_allow_inbound?: boolean
  is_relay: boolean
  relay_scope?: string | null
  relay_region?: string | null
  groups: AdminDeviceGroupRef[]
  revoked_at?: string | null
  created_at: string
  last_seen_at: string
}

export type MeshGroupMember = {
  node_id: string
  account_id: string
  device_name?: string
  name?: string
  mesh_ip?: string | null
  role: string
  online: boolean
}

export type MeshGroupInvite = {
  id: string
  code?: string | null
  used_count?: number
  expires_at?: string | null
}

export type AdminMeshGroup = {
  id: string
  name: string
  description: string
  is_account_default: boolean
  owner_account_id?: string | null
  members: MeshGroupMember[]
  active_invite?: MeshGroupInvite | null
  created_at: string
}

export type AdminAccount = {
  id: string
  handle: string
  auth_kind: string
  email?: string | null
  display_name?: string | null
  created_at: string
  disabled_at?: string | null
  device_count: number
  online_device_count: number
  default_group_id?: string | null
  plan_id?: string
  subscription_status?: string
  subscription_period_end?: string | null
  credits_balance?: number
}

export type AdminControlSession = {
  id: string
  host_node_id: string
  host_name: string
  controller_node_id: string
  controller_name: string
  invite_kind: string
  status: string
  created_at: string
  expires_at: string
}

export type AdminAuditLog = {
  id: number
  actor_node_id?: string | null
  actor_name?: string | null
  action: string
  target: string
  detail_json: string
  created_at: string
}

export type AdminDomainRoute = {
  id: string
  slug: string
  fqdn: string
  node_id: string
  node_name?: string
  target_kind: string
  target_host?: string | null
  target_port: number
  enabled: boolean
  node_online?: boolean
  created_at: string
  updated_at: string
}

export type AdminGatewayConfig = {
  mode: 'embedded' | 'external'
  enabled: boolean
  router_url: string
  router_public_url: string
  router_admin_token_masked: string
  router_admin_token_configured: boolean
  internal_token_masked: string
  internal_token_configured: boolean
  default_model: string
  models: string[]
}

export type EmbeddedUpstreamView = {
  name: string
  base_url: string
  generic_url?: string
  responses_url?: string
  anthropic_url?: string
  api_key_masked: string
  models: string[]
  exclude_models?: string[]
  models_path?: string | null
  auth_mode?: 'bearer' | 'api_key' | string
  protocol?: 'openai' | 'anthropic' | 'responses' | null
  header_profile?: 'none' | 'grok_cli' | 'openai_codex' | 'browser' | string
  priority: number
  first_byte_timeout_ms?: number
  cooldown_ms?: number
  credential?: string | null
  credential_account?: string | null
  lock_models?: boolean
  exclusive?: boolean
  enabled?: boolean
  quota?: { provider?: string | null; quota_url?: string | null } | null
  healthy?: boolean
  cooling?: boolean
  consecutive_failures?: number
  last_latency_ms?: number | null
  hold?: boolean
  hold_status?: number | null
}

export type EmbeddedUpstreamInput = {
  name: string
  previous_name?: string
  base_url: string
  generic_url?: string
  responses_url?: string
  anthropic_url?: string
  api_key: string
  models: string[]
  exclude_models?: string[]
  models_path?: string | null
  auth_mode?: string
  protocol?: string | null
  header_profile?: string
  priority?: number
  first_byte_timeout_ms?: number
  cooldown_ms?: number
  credential?: string | null
  credential_account?: string | null
  lock_models?: boolean
  exclusive?: boolean
  enabled?: boolean
  quota?: { provider?: string | null; quota_url?: string | null } | null
}

export type GatewayUpstreamTestResult = {
  ok: boolean
  upstream: string
  model: string
  status?: number | null
  latency_ms: number
  held?: boolean
  error?: string | null
}

export type EmbeddedModelCatalogItem = {
  id: string
  provider: string
}

export type EmbeddedRouteHop = {
  upstream: string
  model: string
}

export type EmbeddedModelRoute = {
  public_model: string
  upstream: string
  upstream_model: string
  strategy: 'failover' | 'round_robin'
  hops?: EmbeddedRouteHop[]
}

export type EmbeddedModelPricingRule = {
  model: string
  input_credits_per_1k: number
  output_credits_per_1k: number
  cache_read_credits_per_1k?: number | null
}

export type EmbeddedGatewayPricing = {
  default_input_credits_per_1k: number
  default_output_credits_per_1k: number
  web_search_credits: number
  model_pricing: EmbeddedModelPricingRule[]
}

export type AdminGatewayStatus = {
  mode: 'embedded' | 'external'
  public_endpoint?: string
  config: AdminGatewayConfig
  active: boolean
  provisioned_accounts: number
  router_reachable: boolean
  router_status?: {
    upstreams?: Array<{ name: string; healthy?: boolean; hold?: boolean }>
    models_count?: number
    alerts?: Array<{ upstream?: string; level?: string; message?: string }>
    recommended_tier?: string
  } | null
  router_error?: string | null
  embedded?: {
    upstreams: EmbeddedUpstreamView[]
    models: string[]
    model_catalog?: EmbeddedModelCatalogItem[]
    model_routes?: EmbeddedModelRoute[]
    pricing: EmbeddedGatewayPricing
    alert_webhook?: string | null
    last_scan_unix?: number | null
    events?: Array<{
      id: number
      ts_ms: number
      level: 'info' | 'warning' | 'error' | string
      kind: string
      title: string
      detail: string
    }>
  }
}

export type GatewayApiKeyItem = {
  id: number
  name: string
  key_prefix: string
  created_at: number
  revoked: boolean
  daily_limit?: number | null
  monthly_limit?: number | null
  daily_token_limit?: number | null
  monthly_token_limit?: number | null
  today_count: number
  total_count: number
  today_tokens: number
  month_tokens: number
  external_account_id?: string | null
  credits_depleted: boolean
  credits_used: number
  plaintext?: string | null
}

export type GatewayUpstreamQuotaRow = {
  upstream: string
  base_url: string
  priority: number
  enabled?: boolean
  provider?: string | null
  status: string
  alert_level: 'ok' | 'warn' | 'critical' | 'exhausted' | string
  hold: boolean
  hold_status?: number | null
  snapshot?: {
    total?: number | null
    used?: number | null
    remaining?: number | null
    remaining_percent?: number | null
    unit?: string | null
    reset_at?: number | null
    window_label?: string | null
  } | null
  error?: string | null
  local_30d?: {
    upstream: string
    requests: number
    input_tokens: number
    output_tokens: number
    total_tokens: number
  } | null
}

export type AdminGatewayQuotasResponse = {
  upstreams: GatewayUpstreamQuotaRow[]
  alerts: Array<{ upstream: string; level: string; remaining_percent?: number | null }>
  depleted_upstreams: string[]
  recommended_tier: string
}

export type GatewayRequestLogRow = {
  id: number
  ts: number
  key_name: string
  model: string
  upstream: string
  path: string
  status?: number | null
  latency_ms: number
  failover_from?: string | null
  error?: string | null
  input_tokens: number
  output_tokens: number
  total_tokens: number
  credits_cost: number
  client_ip: string
  user_agent: string
}

export type GatewayRequestDetail = GatewayRequestLogRow & {
  request_body?: string | null
  response_body?: string | null
  request_truncated: boolean
  response_truncated: boolean
  body_stored: boolean
}

export type GatewayUsageDimRow = {
  dim: string
  requests: number
  avg_latency_ms: number
  input_tokens: number
  output_tokens: number
  total_tokens: number
}

export type AdminGatewayLogsResponse = {
  requests: GatewayRequestLogRow[]
  has_more?: boolean
  billing_mode?: string
  billing_enforced?: boolean
  totals: {
    requests: number
    failed_requests?: number
    input_tokens: number
    output_tokens: number
    total_tokens: number
  }
  by_model?: GatewayUsageDimRow[]
  by_upstream?: GatewayUsageDimRow[]
  by_key?: GatewayUsageDimRow[]
}

export class HubApiError extends Error {
  status: number
  constructor(status: number, message: string) {
    super(message)
    this.status = status
  }
}

export interface AdminMarketApp {
  id: string
  plugin_id: string
  owner_account_id: string
  owner_handle: string
  owner_display_name?: string | null
  owner_avatar_url?: string | null
  host_node_id: string
  host_device_name: string
  host_mesh_domain?: string | null
  host_mesh_ip?: string | null
  host_online: boolean
  host_hubnet_allow_inbound: boolean
  subdomain: string
  port: number
  access_url?: string | null
  name: string
  description: string
  category: string
  icon: string
  tags: string[]
  access_mode: string
  default_role: string
  review_account?: string | null
  review_instructions?: string | null
  review_status: 'pending' | 'approved' | 'rejected' | 'suspended' | string
  review_note?: string | null
  reviewed_at?: string | null
  created_at: string
  updated_at: string
}

export interface AdminStorePackagePermissions {
  network_domains: string[]
  filesystem_write: boolean
  exec_scripts: boolean
  credential_kinds: string[]
  bridge_scopes: string[]
}

export interface AdminStorePackage {
  id: string
  app_id: string
  version: string
  owner_account_id: string
  owner_handle: string
  owner_display_name?: string | null
  host_node_id?: string | null
  name: string
  description: string
  category: string
  icon: string
  tags: string[]
  runtime_kind: string
  has_native_ui: boolean
  permissions: AdminStorePackagePermissions
  min_core_version?: string | null
  package_sha256: string
  package_size_bytes: number
  changelog: string
  review_status: 'pending' | 'approved' | 'rejected' | 'suspended' | string
  review_note?: string | null
  reviewed_at?: string | null
  created_at: string
  updated_at: string
}

export function fmtBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return '0 B'
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`
  return `${(bytes / (1024 * 1024)).toFixed(2)} MB`
}

export async function fetchPublicHubInfo(): Promise<PublicHubInfo> {
  const res = await fetch('/api/v1/hub/info', { cache: 'no-store' })
  if (!res.ok) throw new HubApiError(res.status, `HTTP ${res.status}`)
  return (await res.json()) as PublicHubInfo
}

export async function adminApi<T>(
  adminKey: string,
  path: string,
  opts: RequestInit = {},
): Promise<T> {
  const headers = new Headers(opts.headers)
  headers.set('X-Astmora-Hub-Key', adminKey)
  if (opts.body && !headers.has('Content-Type')) {
    headers.set('Content-Type', 'application/json')
  }
  const res = await fetch(path, { ...opts, headers, cache: 'no-store' })
  let data: Record<string, unknown> | null = null
  try {
    data = (await res.json()) as Record<string, unknown>
  } catch {
    data = null
  }
  if (!res.ok) {
    const msg =
      (data && (String(data.message || '') || String(data.error || ''))) ||
      `HTTP ${res.status}`
    throw new HubApiError(res.status, msg)
  }
  return data as T
}

export function shortId(id?: string | null): string {
  if (!id) return '-'
  return id.length > 14 ? `${id.slice(0, 10)}…${id.slice(-4)}` : id
}

export function fmtTime(iso?: string | null): string {
  if (!iso) return '-'
  if (iso === 'permanent') return '常驻'
  const d = new Date(iso)
  if (Number.isNaN(d.getTime())) return iso
  return d.toLocaleString('zh-CN', { hour12: false })
}

export function relTime(iso?: string | null): string {
  if (!iso) return '-'
  if (iso === 'permanent') return '常驻'
  const d = new Date(iso)
  if (Number.isNaN(d.getTime())) return iso
  const diff = Math.round((d.getTime() - Date.now()) / 1000)
  const abs = Math.abs(diff)
  let txt: string
  if (abs < 60) txt = `${abs}s`
  else if (abs < 3600) txt = `${Math.floor(abs / 60)}m`
  else if (abs < 86400) txt = `${Math.floor(abs / 3600)}h`
  else txt = `${Math.floor(abs / 86400)}d`
  return diff >= 0 ? `${txt} 后到期` : `${txt} 前`
}
