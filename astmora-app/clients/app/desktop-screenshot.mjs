// Linux desktop screenshot. Same path as the desktop shell
// (clients/desktop platform::capture_linux_region): on Wayland, slurp selects
// a region and grim captures those pixels. This is not a page redraw.
import { spawn } from 'node:child_process'
import { mkdtemp, readFile, rm, stat } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'

const IMAGE_BYTES = 8 * 1024 * 1024
const CAPTURE_MS = 180_000
const LOOPBACK = new Set(['127.0.0.1', '::1', '::ffff:127.0.0.1'])
const GEOMETRY = /^-?\d+,-?\d+ \d+x\d+$/

let busy = false

export function parseSlurpGeometry(output) {
  const geometry = Buffer.isBuffer(output) ? output.toString('utf8') : String(output ?? '')
  const trimmed = geometry.trim()
  if (!GEOMETRY.test(trimmed)) throw new Error('slurp 未返回有效选区')
  return trimmed
}

function runCommand(command, args, { signal, env } = {}) {
  return new Promise((resolve, reject) => {
    let child
    try {
      child = spawn(command, args, {
        env,
        stdio: ['ignore', 'pipe', 'pipe'],
      })
    } catch (error) {
      reject(error)
      return
    }
    const stdout = []
    const stderr = []
    let settled = false
    const finish = (fn, value) => {
      if (settled) return
      settled = true
      signal?.removeEventListener('abort', onAbort)
      fn(value)
    }
    const onAbort = () => {
      child.kill('SIGKILL')
    }
    if (signal) {
      if (signal.aborted) {
        child.kill('SIGKILL')
      } else {
        signal.addEventListener('abort', onAbort, { once: true })
      }
    }
    child.stdout?.on('data', (chunk) => stdout.push(chunk))
    child.stderr?.on('data', (chunk) => stderr.push(chunk))
    child.on('error', (error) => finish(reject, error))
    child.on('close', (code) => {
      finish(resolve, {
        code: code ?? 1,
        stdout: Buffer.concat(stdout),
        stderr: Buffer.concat(stderr),
      })
    })
  })
}

async function readNonempty(path) {
  const info = await stat(path).catch(() => null)
  if (!info || info.size < 1) return null
  return readFile(path)
}

function pngOrRaw(bytes) {
  if (!bytes || bytes.length < 8) throw new Error('没有截到画面')
  if (bytes.length > IMAGE_BYTES) throw new Error('图片超过 8 MB')
  return bytes
}

/**
 * @returns {Promise<Buffer | null>} PNG bytes, or null when the person cancels.
 */
export async function captureDesktopRegion({
  env = process.env,
  run = runCommand,
  signal,
} = {}) {
  if (env.WAYLAND_DISPLAY) {
    let selection
    try {
      selection = await run('slurp', ['-d'], { signal, env })
    } catch (error) {
      if (error?.code !== 'ENOENT') {
        throw new Error(`启动 slurp 选区失败：${error?.message || error}`)
      }
      selection = null
    }
    if (selection) {
      if (selection.code !== 0) return null
      const geometry = parseSlurpGeometry(selection.stdout)
      let shot
      try {
        shot = await run('grim', ['-g', geometry, '-'], { signal, env })
      } catch (error) {
        if (error?.code === 'ENOENT') throw new Error('Niri 截图需要安装 grim')
        throw new Error(`启动 grim 截图失败：${error?.message || error}`)
      }
      if (shot.code !== 0 || shot.stdout.length < 8) throw new Error('grim 未生成有效截图')
      return pngOrRaw(shot.stdout)
    }
  }

  const directory = await mkdtemp(join(tmpdir(), 'astmora-shot-'))
  const path = join(directory, 'region.png')
  const candidates = [
    ['gnome-screenshot', ['-a', '-f', path]],
    ['spectacle', ['-r', '-b', '-n', '-o', path]],
    ['import', [path]],
  ]
  try {
    for (const [command, args] of candidates) {
      let result
      try {
        result = await run(command, args, { signal, env })
      } catch (error) {
        if (error?.code === 'ENOENT') continue
        throw new Error(`启动截图工具失败：${error?.message || error}`)
      }
      if (result.code === 0) {
        const bytes = await readNonempty(path)
        if (bytes) return pngOrRaw(bytes)
      }
      return null
    }
  } finally {
    await rm(directory, { recursive: true, force: true })
  }
  throw new Error('未检测到可用的区域截图工具')
}

function sendJson(res, status, error) {
  res.statusCode = status
  res.setHeader('content-type', 'application/json; charset=utf-8')
  res.end(JSON.stringify({ error }))
}

function sameOrigin(req) {
  const origin = req.headers?.origin
  if (!origin || typeof origin !== 'string') return false
  try {
    return new URL(origin).host.toLowerCase() === String(req.headers.host || '').toLowerCase()
  } catch {
    return false
  }
}

export async function handleDesktopScreenshot(req, res) {
  if (req.headers['x-astmora-screenshot'] !== '1') {
    sendJson(res, 400, '截图请求不对')
    return
  }
  const address = req.socket?.remoteAddress || ''
  if (!LOOPBACK.has(address) || !sameOrigin(req)) {
    sendJson(res, 403, '这一下只能在这台电脑上截图')
    return
  }
  if (busy) {
    sendJson(res, 409, '已经在截图')
    return
  }
  busy = true
  const controller = new AbortController()
  const timer = setTimeout(() => controller.abort(), CAPTURE_MS)
  const onClose = () => {
    if (!res.writableEnded) controller.abort()
  }
  res.on('close', onClose)
  try {
    const bytes = await captureDesktopRegion({ signal: controller.signal })
    if (res.writableEnded || res.destroyed) return
    if (controller.signal.aborted) {
      sendJson(res, 504, '截图超时')
      return
    }
    if (!bytes) {
      res.statusCode = 204
      res.end()
      return
    }
    res.statusCode = 200
    res.setHeader('content-type', 'image/png')
    res.setHeader('content-length', String(bytes.length))
    res.end(bytes)
  } catch (error) {
    if (res.writableEnded || res.destroyed) return
    if (controller.signal.aborted) {
      sendJson(res, 504, '截图超时')
      return
    }
    const message = error instanceof Error && error.message ? error.message : '没有截到画面'
    sendJson(res, message === '图片超过 8 MB' ? 413 : 502, message)
  } finally {
    clearTimeout(timer)
    res.off?.('close', onClose)
    busy = false
  }
}
