/**
 * Zero-dependency ADB Mobile Capture Bridge for Astmora Net Studio.
 *
 * Uses `execFile('adb', args)` (no shell interpolation) to:
 * - Discover connected USB & wireless ADB Android devices (+ mDNS services)
 * - 1-click enable phone capture via `adb reverse tcp:<port> tcp:<port>` + global http_proxy
 * - 1-click push local Root CA `.crt` to `/sdcard/Download/astmora-net-studio-ca.crt`
 * - Cleanly restore `http_proxy :0` and remove reverse port on stop or service exit
 */

import { execFile } from 'node:child_process'
import fs from 'node:fs'
import path from 'node:path'

function runAdb(args, timeoutMs = 8000) {
  return new Promise((resolve, reject) => {
    execFile('adb', args, { timeout: timeoutMs, maxBuffer: 2 * 1024 * 1024 }, (err, stdout, stderr) => {
      if (err) {
        const msg = String(stderr || err.message || err).trim()
        reject(new Error(msg || `adb ${args[0] || ''} failed`))
        return
      }
      resolve({ stdout: String(stdout || ''), stderr: String(stderr || '') })
    })
  })
}

function validateSerial(serial) {
  const s = String(serial || '').trim()
  if (!s || s.length > 160 || /[\s;&|`$]/.test(s)) {
    throw new Error('无效的 ADB 设备序列号')
  }
  return s
}

export class AdbCaptureBridge {
  constructor({ dataDir, ca }) {
    this.dataDir = dataDir
    this.ca = ca
    this.activeSessions = new Map() // serial -> { serial, port, startedAt, model, brand }
  }

  async isAvailable() {
    try {
      await runAdb(['version'], 3000)
      return true
    } catch {
      return false
    }
  }

  async listDevices() {
    const available = await this.isAvailable()
    if (!available) {
      return { available: false, devices: [], mdns: [], active: [] }
    }

    const { stdout } = await runAdb(['devices', '-l'], 5000)
    const lines = stdout.split(/\r?\n/).slice(1).map((l) => l.trim()).filter(Boolean)
    const devices = []

    for (const line of lines) {
      const parts = line.split(/\s+/)
      if (parts.length < 2) continue
      const serial = parts[0]
      const state = parts[1]
      const meta = {}
      for (const tok of parts.slice(2)) {
        const eq = tok.indexOf(':')
        if (eq > 0) meta[tok.slice(0, eq)] = tok.slice(eq + 1)
      }
      const item = {
        serial,
        state,
        model: meta.model || '',
        product: meta.product || '',
        device: meta.device || '',
        brand: '',
        androidVersion: '',
        httpProxy: '',
        capturing: this.activeSessions.has(serial),
        capturePort: this.activeSessions.get(serial)?.port || null,
      }
      if (state === 'device') {
        try {
          const propOut = await runAdb(
            [
              '-s',
              serial,
              'shell',
              'getprop ro.product.brand; echo "|"; getprop ro.product.model; echo "|"; getprop ro.build.version.release; echo "|"; settings get global http_proxy',
            ],
            4000,
          )
          const segs = propOut.stdout.split('|').map((s) => s.trim())
          item.brand = segs[0] || ''
          if (segs[1]) item.model = segs[1]
          item.androidVersion = segs[2] || ''
          const rawProxy = segs[3] || ''
          item.httpProxy = rawProxy === 'null' || rawProxy === ':0' ? '' : rawProxy
        } catch {
          // ignore transient prop errors
        }
      }
      devices.push(item)
    }

    // Discover wireless ADB mDNS endpoints (non-fatal)
    const mdns = []
    try {
      const mOut = await runAdb(['mdns', 'services'], 4000)
      for (const line of mOut.stdout.split(/\r?\n/).slice(1)) {
        const trimmed = line.trim()
        if (!trimmed) continue
        const parts = trimmed.split(/\s+/)
        if (parts.length >= 3) {
          mdns.push({
            instance: parts[0],
            serviceType: parts[1],
            address: parts[2],
            alreadyConnected: devices.some((d) => d.serial === parts[2] || d.serial.startsWith(parts[0])),
          })
        }
      }
    } catch {
      // ignore if mdns unavailable
    }

    return {
      available: true,
      devices,
      mdns,
      active: Array.from(this.activeSessions.values()),
    }
  }

  async connectEndpoint(address) {
    const clean = validateSerial(address)
    const { stdout, stderr } = await runAdb(['connect', clean], 8000)
    const msg = `${stdout} ${stderr}`.trim()
    const ok = /connected to|already connected/i.test(msg)
    return { ok, message: msg, state: await this.listDevices() }
  }

  async startCapture(serial, phoneProxyPort, localTargetPort = null) {
    const s = validateSerial(serial)
    const phonePort = Number(phoneProxyPort)
    const hostPort = Number(localTargetPort || phoneProxyPort)
    if (!Number.isInteger(phonePort) || phonePort < 1024 || phonePort > 65535) {
      throw new Error(`无效的代理端口: ${phoneProxyPort}`)
    }
    await runAdb(['-s', s, 'reverse', `tcp:${phonePort}`, `tcp:${hostPort}`], 6000)
    await runAdb(['-s', s, 'shell', 'settings', 'put', 'global', 'http_proxy', `127.0.0.1:${phonePort}`], 6000)

    let brand = ''
    let model = ''
    try {
      const info = await runAdb(['-s', s, 'shell', 'getprop ro.product.brand; echo "|"; getprop ro.product.model'], 3000)
      const [b, m] = info.stdout.split('|').map((x) => x.trim())
      brand = b || ''
      model = m || ''
    } catch {
      // ignore
    }

    const session = { serial: s, port: phonePort, hostPort, startedAt: Date.now(), brand, model }
    this.activeSessions.set(s, session)
    return {
      ok: true,
      session,
      state: await this.listDevices(),
    }
  }

  async stopCapture(serial) {
    const s = validateSerial(serial)
    const existing = this.activeSessions.get(s)
    const port = existing?.port
    try {
      await runAdb(['-s', s, 'shell', 'settings', 'put', 'global', 'http_proxy', ':0'], 6000)
    } catch {
      // ignore if device already disconnected
    }
    if (port) {
      try {
        await runAdb(['-s', s, 'reverse', '--remove', `tcp:${port}`], 5000)
      } catch {
        // ignore
      }
    }
    this.activeSessions.delete(s)
    return {
      ok: true,
      serial: s,
      state: await this.listDevices(),
    }
  }

  async pushCaCert(serial) {
    const s = validateSerial(serial)
    // PEM format saved with `.crt` extension is accepted by Android 7-17 CertInstaller AND BoringSSL curl!
    const tmpCrt = path.join(this.dataDir, 'ca', 'astmora-net-studio-ca.crt')
    fs.mkdirSync(path.dirname(tmpCrt), { recursive: true })
    fs.writeFileSync(tmpCrt, this.ca.getCertPem(), 'utf8')
    const remotePath = '/sdcard/Download/astmora-net-studio-ca.crt'
    await runAdb(['-s', s, 'push', tmpCrt, remotePath], 8000)

    // Best-effort open Android certificate installer / security settings
    let openedInstaller = false
    try {
      await runAdb(
        ['-s', s, 'shell', 'am', 'start', '-a', 'android.settings.SECURITY_SETTINGS'],
        4000,
      )
      openedInstaller = true
    } catch {
      // non-fatal
    }
    return {
      ok: true,
      serial: s,
      remotePath,
      openedInstaller,
      hint: `证书已推送至手机 ${remotePath}。请在手机「设置 → 安全/更多设置 → 加密与凭据 → 安装证书 → CA 证书」中选择该文件安装。`,
    }
  }

  async stopAll() {
    const serials = Array.from(this.activeSessions.keys())
    for (const s of serials) {
      await this.stopCapture(s).catch(() => {})
    }
  }
}
