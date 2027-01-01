import type { GitDiffFile, GitDiffHunk, GitDiffLine } from '../lib/git-diff'
import type {
  RemoteAgentHistoryMessage,
  RemoteAgentSessionItem,
} from '../lib/mesh-remote-agent'
import type { LlmProtocol, RunEvent, TokenUsage } from '../lib/runtime-stream'
import { isTauriDesktop } from '../server-base'

export type {
  GitDiffFile,
  GitDiffHunk,
  GitDiffLine,
  LlmProtocol,
  RemoteAgentHistoryMessage,
  RemoteAgentSessionItem,
  RunEvent,
  TokenUsage,
}

export type Row = Record<string, unknown>

export const jsonHeaders = { accept: 'application/json' }

export function clientType(): 'browser' | 'desktop' {
  return isTauriDesktop() ? 'desktop' : 'browser'
}

export function isWindowVisible(): boolean {
  if (typeof document === 'undefined') return false
  return !document.hidden
}

export function isWindowFocused(): boolean {
  if (typeof document === 'undefined') return false
  if (document.hidden) return false
  return typeof document.hasFocus !== 'function' || document.hasFocus()
}

export async function readError(response: Response, fallback: string) {
  const text = (await response.text()).trim()
  if (text) {
    try {
      const parsed = JSON.parse(text) as { message?: unknown; error?: unknown }
      const msg =
        (typeof parsed.message === 'string' && parsed.message.trim()) ||
        (typeof parsed.error === 'string' && parsed.error.trim()) ||
        ''
      if (msg) return msg
    } catch {
      // plain-text error body
    }
    return text
  }
  return fallback
}

export async function fetchWithTimeout(
  url: string,
  init: RequestInit,
  timeoutMs = 15_000,
  timeoutMessage = '请求超时，请检查本地服务或 Mesh 连接状态后重试',
): Promise<Response> {
  const controller = new AbortController()
  const timer = globalThis.setTimeout(() => controller.abort(), timeoutMs)
  try {
    return await fetch(url, { ...init, signal: controller.signal })
  } catch (err) {
    if (err instanceof DOMException && err.name === 'AbortError') {
      throw new Error(timeoutMessage)
    }
    throw err
  } finally {
    globalThis.clearTimeout(timer)
  }
}


export function stringList(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((item): item is string => typeof item === 'string' && item.length > 0) : []
}


/** The sockets that carry the run frames of this page. */
export const liveSockets = new Set<WebSocket>()

export function closeAllLiveSockets() {
  const sockets = Array.from(liveSockets)
  liveSockets.clear()
  for (const socket of sockets) {
    try {
      if (socket.readyState === WebSocket.CONNECTING) {
        socket.onopen = () => socket.close()
      } else if (
        socket.readyState === WebSocket.OPEN ||
        socket.readyState === WebSocket.CLOSING
      ) {
        socket.close()
      }
    } catch {
      // ignore socket shutdown errors
    }
  }
}

/**
 * Ask the server for the copy it keeps of the run that is running now. The
 * thinking of a turn lives in that copy, so a page that reloads mid-turn gets
 * the part it missed back instead of an empty thinking block.
 */

export async function readIssueError(response: Response, fallback: string) {
  const text = (await response.text()).trim()
  if (!text) return fallback
  try {
    const body = JSON.parse(text) as { error?: unknown; message?: unknown }
    if (typeof body.error === 'string' && body.error.trim()) return body.error
    if (typeof body.message === 'string' && body.message.trim()) return body.message
  } catch {
    return text
  }
  return text
}


export function asStringList(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((item): item is string => typeof item === 'string') : []
}

export function asStringRecord(raw: unknown): Record<string, string> {
  if (!raw || typeof raw !== 'object') return {}
  const out: Record<string, string> = {}
  for (const [k, v] of Object.entries(raw as Row)) {
    if (typeof v === 'string') out[k] = v
  }
  return out
}

export function asStringArray(raw: unknown): string[] {
  return Array.isArray(raw) ? raw.filter((v): v is string => typeof v === 'string') : []
}

