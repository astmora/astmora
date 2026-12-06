// Local write-surface guard for the Vite reverse proxy.
//
// The proxy is the only component that holds the write token. Loopback write
// requests always get that token. A phone on a private development network
// can upload only after `ASTMORA_ALLOW_REMOTE_WRITES` is explicitly enabled;
// the token still stays on the host. Read routes keep working for every
// client, so the LAN read path is neither opened nor closed here.
//
// The token lives in `$HOME/.astmora/write-token` (directory 0700, file 0600)
// or in the `ASTMORA_WRITE_TOKEN_SECRET` environment variable. It is never
// written into a repository, an agent configuration file or a browser bundle.

import { randomBytes } from 'node:crypto'
import { chmodSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { homedir } from 'node:os'
import { dirname, isAbsolute, join, relative, resolve } from 'node:path'

const LOOPBACK = new Set(['127.0.0.1', '::1', '::ffff:127.0.0.1'])
const WRITE_METHODS = new Set(['POST', 'PUT', 'DELETE'])
const TOKEN_HEADER = 'authorization'
const TOKEN_ENV = 'ASTMORA_WRITE_TOKEN_SECRET'
const REMOTE_WRITES_ENV = 'ASTMORA_ALLOW_REMOTE_WRITES'
const TOKEN_DIRECTORY = '.astmora'
const TOKEN_FILE = 'write-token'

interface ProxyRequestLike {
  url?: string
  method?: string
  socket?: { remoteAddress?: string }
  headers?: { host?: string; origin?: string }
}

interface ProxyClientRequestLike {
  setHeader(name: string, value: string): void
  removeHeader(name: string): void
  destroy(): void
}

interface ProxyResponseLike {
  statusCode: number
  setHeader(name: string, value: string): void
  end(chunk?: string): void
}

interface ProxyLike {
  on(
    event: 'proxyReq',
    listener: (
      proxyReq: ProxyClientRequestLike,
      req: ProxyRequestLike,
      res: ProxyResponseLike,
    ) => void,
  ): void
}

export interface WriteGuardOptions {
  token?: string
  repositoryRoot?: string
  allowRemoteWrites?: boolean
}

/** Client file saves use the same write token. Work selection and forget stay open. */
function isClientFileText(path: string): boolean {
  const parts = path.split('/')
  return (
    parts.length === 6 &&
    parts[1] === 'api' &&
    parts[2] === 'clients' &&
    parts[4] === 'files' &&
    parts[5] === 'text' &&
    /^[A-Za-z0-9_-]{1,80}$/.test(parts[3] ?? '')
  )
}

/** True when the request changes state on the file or design surface. */
export function isWriteRoute(url: string | undefined, method: string | undefined): boolean {
  if (!method || !WRITE_METHODS.has(method.toUpperCase())) return false
  const path = (url ?? '').split('?')[0]
  return (
    path === '/api/design/file' ||
    path === '/api/desktop/connect' ||
    path === '/api/files' ||
    path.startsWith('/api/files/') ||
    isClientFileText(path)
  )
}

/** True when the peer sits on the loopback interface. */
export function isLoopback(address: string | undefined): boolean {
  return LOOPBACK.has(address ?? '')
}

/** True for an RFC1918 address, including its IPv4-mapped IPv6 form. */
export function isPrivateAddress(address: string | undefined): boolean {
  let value = (address ?? '').trim().toLowerCase()
  if (value.startsWith('::ffff:')) value = value.slice(7)
  const segments = value.split('.').map((segment) => Number(segment))
  if (
    segments.length !== 4 ||
    segments.some((part) => !Number.isInteger(part) || part < 0 || part > 255)
  ) {
    return false
  }
  const [first, second] = segments
  return (
    first === 10 ||
    (first === 172 && second >= 16 && second <= 31) ||
    (first === 192 && second === 168)
  )
}

/** Accept a browser write only when its Origin points at this Vite host. */
function isSameOrigin(req: ProxyRequestLike): boolean {
  const origin = req.headers?.origin
  if (!origin) return true
  try {
    return new URL(origin).host === req.headers?.host?.toLowerCase()
  } catch {
    return false
  }
}

/** The token file. It always sits outside the repository. */
export function defaultTokenFile(): string {
  return join(homedir(), TOKEN_DIRECTORY, TOKEN_FILE)
}

/** Read the token from a file, or null when it is absent or empty. */
export function readTokenFile(file: string): string | null {
  try {
    const value = readFileSync(file, 'utf8').trim()
    return value.length > 0 ? value : null
  } catch {
    return null
  }
}

/** True when the path sits inside the repository. */
export function isInsideRepository(file: string, repositoryRoot: string): boolean {
  const path = resolve(file)
  const root = resolve(repositoryRoot)
  const inside = relative(root, path)
  return inside !== '' && !inside.startsWith('..') && !isAbsolute(inside)
}

/**
 * Create the token file with owner-only permissions when it is missing.
 *
 * The file is refused when it would land inside the repository, because a
 * copy inside the workspace can travel with a backup or a commit.
 */
export function ensureTokenFile(file: string, repositoryRoot: string): string | null {
  const existing = readTokenFile(file)
  if (existing) return existing
  if (isInsideRepository(file, repositoryRoot)) return null
  const token = randomBytes(32).toString('hex')
  try {
    mkdirSync(dirname(file), { recursive: true, mode: 0o700 })
    chmodSync(dirname(file), 0o700)
    writeFileSync(file, `${token}\n`, { mode: 0o600 })
    chmodSync(file, 0o600)
  } catch {
    return null
  }
  return token
}

function refuse(res: ProxyResponseLike, proxyReq: ProxyClientRequestLike, code: string): void {
  res.statusCode = 403
  res.setHeader('Content-Type', 'application/json')
  res.end(JSON.stringify({ error: code }))
  proxyReq.destroy()
}

/**
 * Install the write guard on a proxy instance.
 *
 * The token comes from the environment or from the owner-only token file.
 * The file is generated on first start and never enters the repository.
 */
export function installWriteGuard(proxy: unknown, options: WriteGuardOptions = {}): void {
  const repositoryRoot = options.repositoryRoot ?? process.cwd()
  const file = defaultTokenFile()
  const configured = (
    options.allowRemoteWrites ?? process.env[REMOTE_WRITES_ENV]
  )
    ?.toString()
    .trim()
    .toLowerCase()
  const allowRemoteWrites = configured === 'true' || configured === '1'
  const fromEnvironment = (options.token ?? process.env[TOKEN_ENV] ?? '').trim()
  const token = fromEnvironment || ensureTokenFile(file, repositoryRoot)
  const server = proxy as ProxyLike
  server.on('proxyReq', (proxyReq, req, res) => {
    if (!isWriteRoute(req.url, req.method)) return
    const remoteAddress = req.socket?.remoteAddress
    if (
      !isLoopback(remoteAddress) &&
      (!allowRemoteWrites ||
        !isPrivateAddress(remoteAddress) ||
        !isSameOrigin(req))
    ) {
      refuse(res, proxyReq, 'write_forbidden_remote')
      return
    }
    if (!token) {
      refuse(res, proxyReq, 'write_token_unavailable')
      return
    }
    proxyReq.removeHeader(TOKEN_HEADER)
    proxyReq.setHeader(TOKEN_HEADER, `Bearer ${token}`)
  })
}
