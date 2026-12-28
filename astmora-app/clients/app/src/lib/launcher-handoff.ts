export type PendingLauncherPrompt = {
  agentId: string
  sessionId: string
  message: string
  createdAt: number
}

const TTL_MS = 20_000
const pendingByKey = new Map<string, PendingLauncherPrompt>()

function normalizeSessionKey(agentId: string, sessionId: string): string {
  const clean = sessionId.trim()
  if (!clean || clean === 'main' || clean === `user:${agentId}`) return 'main'
  return clean
}

function makeKey(agentId: string, sessionId: string): string {
  return `${agentId.trim()}::${normalizeSessionKey(agentId, sessionId)}`
}

export function queueLauncherPrompt(input: {
  agentId: string
  sessionId: string
  message: string
}) {
  const agentId = input.agentId.trim()
  const message = input.message.trim()
  if (!agentId || !message) return
  const sessionId = normalizeSessionKey(agentId, input.sessionId)
  pendingByKey.set(makeKey(agentId, sessionId), {
    agentId,
    sessionId,
    message,
    createdAt: Date.now(),
  })
}

export function consumeLauncherPrompt(
  agentId: string,
  sessionId: string,
): PendingLauncherPrompt | null {
  const key = makeKey(agentId, sessionId)
  const entry = pendingByKey.get(key)
  if (!entry) return null
  pendingByKey.delete(key)
  if (Date.now() - entry.createdAt > TTL_MS) return null
  return entry
}
