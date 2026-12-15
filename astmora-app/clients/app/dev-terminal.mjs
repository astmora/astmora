// Vite dev fallback for `/api/terminal/*` when the upstream Rust server on :8000
// has not yet restarted with the new terminal routes. Proxies directly to :8000
// whenever upstream responds cleanly to `/api/terminal/sessions`.
import { spawn } from 'node:child_process'
import { createHash } from 'node:crypto'
import { existsSync, statSync } from 'node:fs'
import { dirname, resolve } from 'node:path'

const SCROLLBACK_LIMIT = 64 * 1024
const MAX_SESSIONS_PER_AGENT = 20
const MAX_SESSIONS_TOTAL = 64
const ID_PATTERN = /^[A-Za-z0-9._:-]{1,80}$/
const LOOPBACK = new Set(['127.0.0.1', '::1', '::ffff:127.0.0.1'])

const PYTHON_PTY_BRIDGE = `
import fcntl, os, pty, select, signal, struct, sys, termios

cols = int(sys.argv[1])
rows = int(sys.argv[2])
shell = sys.argv[3]
cwd = sys.argv[4]

master_fd, slave_fd = pty.openpty()
fcntl.ioctl(slave_fd, termios.TIOCSWINSZ, struct.pack('HHHH', rows, cols, 0, 0))

pid = os.fork()
if pid == 0:
    os.setsid()
    os.close(master_fd)
    fcntl.ioctl(slave_fd, termios.TIOCSCTTY, 0)
    os.dup2(slave_fd, 0)
    os.dup2(slave_fd, 1)
    os.dup2(slave_fd, 2)
    if slave_fd > 2:
        os.close(slave_fd)
    os.chdir(cwd)
    os.execv(shell, [shell])

os.close(slave_fd)
ctrl_fd = 3

def cleanup(_signum, _frame):
    try:
        os.killpg(pid, signal.SIGKILL)
    except Exception:
        pass
    sys.exit(0)

signal.signal(signal.SIGTERM, cleanup)
signal.signal(signal.SIGHUP, cleanup)

def write_all(fd, data):
    view = memoryview(data)
    while view:
        written = os.write(fd, view)
        view = view[written:]

def resize_pty(c, r):
    c = max(20, min(400, c))
    r = max(6, min(200, r))
    fcntl.ioctl(master_fd, termios.TIOCSWINSZ, struct.pack('HHHH', r, c, 0, 0))

ctrl_buf = b''
eof_stdin = False
while True:
    watch = [master_fd]
    if not eof_stdin:
        watch.append(0)
    watch.append(ctrl_fd)
    try:
        readable, _, _ = select.select(watch, [], [], 0.2)
    except InterruptedError:
        continue
    if master_fd in readable:
        try:
            chunk = os.read(master_fd, 4096)
        except OSError:
            chunk = b''
        if not chunk:
            break
        write_all(1, chunk)
    if 0 in readable:
        try:
            inp = os.read(0, 4096)
        except OSError:
            inp = b''
        if not inp:
            eof_stdin = True
        else:
            write_all(master_fd, inp)
    if ctrl_fd in readable:
        try:
            msg = os.read(ctrl_fd, 1024)
        except OSError:
            msg = b''
        if not msg:
            break
        ctrl_buf += msg
        while b'\\n' in ctrl_buf:
            line, ctrl_buf = ctrl_buf.split(b'\\n', 1)
            parts = line.decode('utf-8', 'ignore').strip().split()
            if len(parts) == 3 and parts[0] == 'RESIZE':
                try:
                    resize_pty(int(parts[1]), int(parts[2]))
                except Exception:
                    pass
    waited_pid, status = os.waitpid(pid, os.WNOHANG)
    if waited_pid == pid:
        # Drain residual pty output briefly after exit.
        for _ in range(5):
            r, _, _ = select.select([master_fd], [], [], 0.02)
            if not r:
                break
            try:
                chunk = os.read(master_fd, 4096)
            except OSError:
                break
            if not chunk:
                break
            write_all(1, chunk)
        sys.exit(os.waitstatus_to_exitcode(status))

_, status = os.waitpid(pid, 0)
sys.exit(os.waitstatus_to_exitcode(status))
`

function isPrivateAddress(address) {
  let value = (address ?? '').trim().toLowerCase()
  if (value.startsWith('::ffff:')) value = value.slice(7)
  const parts = value.split('.').map(Number)
  if (parts.length !== 4 || parts.some((part) => !Number.isInteger(part) || part < 0 || part > 255)) {
    return false
  }
  const [first, second] = parts
  return (
    first === 10 ||
    (first === 172 && second >= 16 && second <= 31) ||
    (first === 192 && second === 168)
  )
}

function isAllowedRequest(req, allowRemoteWrites) {
  const remote = req.socket?.remoteAddress ?? ''
  const allowedPeer = LOOPBACK.has(remote) || (allowRemoteWrites && isPrivateAddress(remote))
  if (!allowedPeer) return false
  const origin = req.headers?.origin
  if (!origin) return true
  try {
    return new URL(origin).host.toLowerCase() === String(req.headers?.host ?? '').toLowerCase()
  } catch {
    return false
  }
}

function validId(raw, fallback) {
  const value = String(raw ?? '').trim()
  if (!value || value.includes('..') || !ID_PATTERN.test(value)) return fallback
  return value
}

function pickShell() {
  const envShell = process.env.SHELL?.trim()
  if (envShell && existsSync(envShell)) return envShell
  if (existsSync('/bin/bash')) return '/bin/bash'
  return '/bin/sh'
}

function sanitizedEnv() {
  const env = {}
  for (const [key, value] of Object.entries(process.env)) {
    if (value === undefined) continue
    if (key.startsWith('ASTMORA_')) continue
    env[key] = value
  }
  env.TERM = 'xterm-256color'
  env.COLORTERM = 'truecolor'
  return env
}

function encodeWsFrame(opcode, payload) {
  const data = Buffer.isBuffer(payload) ? payload : Buffer.from(payload)
  const len = data.length
  let header
  if (len < 126) {
    header = Buffer.from([0x80 | opcode, len])
  } else if (len < 65536) {
    header = Buffer.allocUnsafe(4)
    header[0] = 0x80 | opcode
    header[1] = 126
    header.writeUInt16BE(len, 2)
  } else {
    header = Buffer.allocUnsafe(10)
    header[0] = 0x80 | opcode
    header[1] = 127
    header.writeBigUInt64BE(BigInt(len), 2)
  }
  return Buffer.concat([header, data])
}

function sendWsText(socket, obj) {
  if (!socket.writable) return
  socket.write(encodeWsFrame(0x1, Buffer.from(JSON.stringify(obj), 'utf8')))
}

function sendWsBinary(socket, buf) {
  if (!socket.writable || buf.length === 0) return
  socket.write(encodeWsFrame(0x2, buf))
}

function decodeWsFrames(buffer, onFrame) {
  let offset = 0
  while (offset + 2 <= buffer.length) {
    const byte1 = buffer[offset]
    const byte2 = buffer[offset + 1]
    const opcode = byte1 & 0x0f
    const masked = (byte2 & 0x80) !== 0
    let payloadLen = byte2 & 0x7f
    let cursor = offset + 2
    if (payloadLen === 126) {
      if (cursor + 2 > buffer.length) break
      payloadLen = buffer.readUInt16BE(cursor)
      cursor += 2
    } else if (payloadLen === 127) {
      if (cursor + 8 > buffer.length) break
      payloadLen = Number(buffer.readBigUInt64BE(cursor))
      cursor += 8
    }
    const maskBytes = masked ? 4 : 0
    if (cursor + maskBytes + payloadLen > buffer.length) break
    let payload = buffer.subarray(cursor + maskBytes, cursor + maskBytes + payloadLen)
    if (masked) {
      const mask = buffer.subarray(cursor, cursor + 4)
      const decoded = Buffer.allocUnsafe(payloadLen)
      for (let i = 0; i < payloadLen; i += 1) {
        decoded[i] = payload[i] ^ mask[i & 3]
      }
      payload = decoded
    }
    offset = cursor + maskBytes + payloadLen
    onFrame(opcode, payload)
  }
  return buffer.subarray(offset)
}

export function createDevTerminalHandler({ target = 'http://127.0.0.1:8000', appRoot, allowRemoteWrites = false }) {
  const sessions = new Map()
  const workspaceFallback = resolve(appRoot, '..', '..')
  let upstreamCache = { checkedAt: 0, supported: null, pending: null }

  async function upstreamSupportsTerminal() {
    const now = Date.now()
    if (upstreamCache.supported !== null && now - upstreamCache.checkedAt < (upstreamCache.supported ? 15_000 : 3_000)) {
      return upstreamCache.supported
    }
    if (upstreamCache.pending) return upstreamCache.pending
    upstreamCache.pending = (async () => {
      const controller = new AbortController()
      const timer = setTimeout(() => controller.abort(), 800)
      try {
        const res = await fetch(`${target}/api/terminal/sessions?agent=default`, {
          signal: controller.signal,
          headers: { accept: 'application/json' },
        })
        const contentType = res.headers.get('content-type') ?? ''
        const ok = res.ok && contentType.includes('application/json')
        upstreamCache = { checkedAt: Date.now(), supported: ok, pending: null }
        return ok
      } catch {
        upstreamCache = { checkedAt: Date.now(), supported: false, pending: null }
        return false
      } finally {
        clearTimeout(timer)
      }
    })()
    return upstreamCache.pending
  }

  async function resolveCwd(agentId) {
    const fallback = existsSync(workspaceFallback) ? workspaceFallback : process.cwd()
    try {
      const res = await fetch(`${target}/api/agent/${encodeURIComponent(agentId)}`)
      if (!res.ok) return fallback
      const data = await res.json()
      const candidate = typeof data?.workspace === 'string' ? data.workspace.trim() : ''
      if (!candidate) return fallback
      const abs = candidate.startsWith('/') ? candidate : resolve(dirname(workspaceFallback), candidate)
      if (existsSync(abs) && statSync(abs).isDirectory()) return abs
    } catch {
      // Fall back to project workspace.
    }
    return fallback
  }

  function killSession(session) {
    session.alive = false
    try {
      session.child?.kill('SIGKILL')
    } catch {
      // Already exited.
    }
  }

  function appendScrollback(session, chunk) {
    session.scrollback.push(chunk)
    session.scrollbackBytes += chunk.length
    while (session.scrollbackBytes > SCROLLBACK_LIMIT && session.scrollback.length > 0) {
      const head = session.scrollback.shift()
      session.scrollbackBytes -= head.length
    }
  }

  async function getOrSpawn(agentId, termId, title, cols, rows, forceRestart) {
    const key = `${agentId}\0${termId}`
    const existing = sessions.get(key)
    if (existing && !forceRestart && existing.alive) {
      return existing
    }
    if (existing) {
      killSession(existing)
      sessions.delete(key)
    } else {
      const agentCount = Array.from(sessions.values()).filter((s) => s.agentId === agentId).length
      if (agentCount >= MAX_SESSIONS_PER_AGENT) {
        throw new Error(`当前智能体最多同时保留 ${MAX_SESSIONS_PER_AGENT} 个终端`)
      }
      if (sessions.size >= MAX_SESSIONS_TOTAL) {
        throw new Error(`服务端最多同时保留 ${MAX_SESSIONS_TOTAL} 个终端会话`)
      }
    }

    const cwd = await resolveCwd(agentId)
    const shell = pickShell()
    const shellName = shell.split('/').pop() || 'sh'
    const child = spawn('python3', ['-c', PYTHON_PTY_BRIDGE, String(cols), String(rows), shell, cwd], {
      env: sanitizedEnv(),
      stdio: ['pipe', 'pipe', 'pipe', 'pipe'],
    })

    const session = {
      id: termId,
      agentId,
      title,
      cwd,
      shell: shellName,
      alive: true,
      exitCode: null,
      child,
      scrollback: [],
      scrollbackBytes: 0,
      subscribers: new Set(),
      writeInput(data) {
        if (!session.alive || !child.stdin?.writable) return
        child.stdin.write(data)
      },
      resize(nextCols, nextRows) {
        const ctrl = child.stdio?.[3]
        if (!session.alive || !ctrl || !ctrl.writable) return
        ctrl.write(`RESIZE ${Math.round(nextCols)} ${Math.round(nextRows)}\n`)
      },
    }

    child.stdout.on('data', (chunk) => {
      appendScrollback(session, chunk)
      for (const client of session.subscribers) sendWsBinary(client, chunk)
    })
    child.stderr.on('data', (chunk) => {
      appendScrollback(session, chunk)
      for (const client of session.subscribers) sendWsBinary(client, chunk)
    })
    child.on('close', (code) => {
      session.alive = false
      session.exitCode = typeof code === 'number' ? code : null
      for (const client of session.subscribers) {
        sendWsText(client, { type: 'exit', code: session.exitCode })
      }
    })
    sessions.set(key, session)
    return session
  }

  async function handleHttp(req, res) {
    if (!isAllowedRequest(req, allowRemoteWrites)) {
      res.writeHead(403, { 'content-type': 'application/json' })
      res.end(JSON.stringify({ error: 'terminal_forbidden' }))
      return
    }
    const parsed = new URL(req.url ?? '/', 'http://localhost')
    if (req.method === 'GET' && parsed.pathname === '/api/terminal/sessions') {
      const agentId = validId(parsed.searchParams.get('agent'), 'default')
      const list = Array.from(sessions.values())
        .filter((s) => s.agentId === agentId)
        .sort((a, b) => a.id.localeCompare(b.id))
        .map((s) => ({ id: s.id, title: s.title, cwd: s.cwd, alive: s.alive, exitCode: s.exitCode }))
      res.writeHead(200, { 'content-type': 'application/json', 'cache-control': 'no-store' })
      res.end(JSON.stringify({ sessions: list }))
      return
    }
    if (req.method === 'DELETE' && parsed.pathname.startsWith('/api/terminal/sessions/')) {
      const termId = validId(decodeURIComponent(parsed.pathname.slice('/api/terminal/sessions/'.length)), '')
      const agentId = validId(parsed.searchParams.get('agent'), 'default')
      const key = `${agentId}\0${termId}`
      const existing = sessions.get(key)
      let removed = false
      if (existing) {
        killSession(existing)
        sessions.delete(key)
        removed = true
      }
      res.writeHead(200, { 'content-type': 'application/json', 'cache-control': 'no-store' })
      res.end(JSON.stringify({ ok: true, removed }))
      return
    }
    res.writeHead(404, { 'content-type': 'application/json' })
    res.end(JSON.stringify({ error: 'not_found' }))
  }

  async function attachWs(socket, parsedUrl) {
    const agentId = validId(parsedUrl.searchParams.get('agent'), 'default')
    const termId = validId(parsedUrl.searchParams.get('term'), 'term-1')
    const title = (parsedUrl.searchParams.get('title') ?? '').trim().slice(0, 40) || termId
    let cols = Math.max(20, Math.min(400, Number(parsedUrl.searchParams.get('cols')) || 80))
    let rows = Math.max(6, Math.min(200, Number(parsedUrl.searchParams.get('rows')) || 24))
    const forceRestart = parsedUrl.searchParams.get('restart') === '1'

    let session
    const bindSession = (next) => {
      if (session) session.subscribers.delete(socket)
      session = next
      session.subscribers.add(socket)
      session.resize(cols, rows)
      sendWsText(socket, {
        type: 'ready',
        termId: session.id,
        agentId: session.agentId,
        cwd: session.cwd,
        shell: session.shell,
        alive: session.alive,
        exitCode: session.exitCode,
      })
      if (session.scrollback.length > 0) {
        sendWsBinary(socket, Buffer.concat(session.scrollback))
      }
      if (!session.alive) {
        sendWsText(socket, { type: 'exit', code: session.exitCode })
      }
    }

    try {
      bindSession(await getOrSpawn(agentId, termId, title, cols, rows, forceRestart))
    } catch (error) {
      sendWsText(socket, { type: 'error', message: error instanceof Error ? error.message : '启动终端失败' })
      socket.end()
      return
    }

    let pending = Buffer.alloc(0)
    socket.on('data', (chunk) => {
      pending = decodeWsFrames(Buffer.concat([pending, chunk]), (opcode, payload) => {
        if (opcode === 0x8) {
          if (socket.writable) socket.end(encodeWsFrame(0x8, Buffer.alloc(0)))
          return
        }
        if (opcode === 0x9) {
          if (socket.writable) socket.write(encodeWsFrame(0xA, payload))
          return
        }
        if (opcode === 0x2) {
          session?.writeInput(payload)
          return
        }
        if (opcode === 0x1) {
          try {
            const msg = JSON.parse(payload.toString('utf8'))
            if (msg?.type === 'input' && typeof msg.data === 'string') {
              session?.writeInput(Buffer.from(msg.data, 'utf8'))
            } else if (msg?.type === 'resize' && Number.isFinite(msg.cols) && Number.isFinite(msg.rows)) {
              cols = Number(msg.cols)
              rows = Number(msg.rows)
              session?.resize(cols, rows)
            } else if (msg?.type === 'restart') {
              if (Number.isFinite(msg.cols)) cols = Number(msg.cols)
              if (Number.isFinite(msg.rows)) rows = Number(msg.rows)
              void getOrSpawn(agentId, termId, title, cols, rows, true)
                .then(bindSession)
                .catch((error) => {
                  sendWsText(socket, {
                    type: 'error',
                    message: error instanceof Error ? error.message : '重启终端失败',
                  })
                })
            } else if (msg?.type === 'ping') {
              sendWsText(socket, { type: 'pong' })
            }
          } catch {
            // Ignore malformed text frames.
          }
        }
      })
    })
    socket.on('close', () => session?.subscribers.delete(socket))
    socket.on('error', () => session?.subscribers.delete(socket))
  }

  async function handleUpgrade(req, socket) {
    const supported = await upstreamSupportsTerminal()
    if (supported) return
    if (!isAllowedRequest(req, allowRemoteWrites)) {
      socket.write('HTTP/1.1 403 Forbidden\r\nConnection: close\r\n\r\n')
      socket.destroy()
      return
    }
    const key = req.headers['sec-websocket-key']
    if (typeof key !== 'string' || !key) {
      socket.write('HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n')
      socket.destroy()
      return
    }
    const accept = createHash('sha1')
      .update(`${key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11`)
      .digest('base64')
    socket.write(
      [
        'HTTP/1.1 101 Switching Protocols',
        'Upgrade: websocket',
        'Connection: Upgrade',
        `Sec-WebSocket-Accept: ${accept}`,
        '',
        '',
      ].join('\r\n'),
    )
    const parsedUrl = new URL(req.url ?? '/api/terminal/ws', 'http://localhost')
    void attachWs(socket, parsedUrl)
  }

  function closeAll() {
    for (const session of sessions.values()) killSession(session)
    sessions.clear()
  }

  return {
    upstreamSupportsTerminal,
    handleHttp,
    handleUpgrade,
    closeAll,
  }
}
