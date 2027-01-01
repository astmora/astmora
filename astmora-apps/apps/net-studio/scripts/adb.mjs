/**
 * Zero-dependency ADB Mobile Capture Bridge for Astmora Net Studio.
 *
 * Uses `execFile('adb', args)` (no shell interpolation of user input) to:
 * - Discover connected USB & wireless ADB Android devices (+ mDNS services)
 * - Probe root availability and Astmora Magisk/Zygisk modules (`astmora_ca_trust`, `astmora_unpin`)
 * - 1-click enable phone capture via `adb reverse tcp:<port> tcp:<port>` + global http_proxy
 * - 1-click push local Root CA `.crt` to `/sdcard/Download/` (non-root user cert flow)
 * - 1-click install/remove local Root CA into Android System Trust Store via `astmora_ca_trust` (root flow)
 * - Manage `astmora_unpin` per-package authorization whitelist & inspect target App capture readiness
 * - Cleanly restore `http_proxy :0` and remove reverse port on stop or service exit
 */

import { execFile } from 'node:child_process'
import crypto from 'node:crypto'
import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

const SUITE_MOD_DIR = '/data/adb/modules/astmora_capture'
const SUITE_CA_SERVICE = `${SUITE_MOD_DIR}/ca-service.sh`
const SUITE_UNPIN_SERVICE = `${SUITE_MOD_DIR}/unpin-service.sh`
const CA_TRUST_MOD_DIR = '/data/adb/modules/astmora_ca_trust'
const CA_TRUST_SERVICE = `${CA_TRUST_MOD_DIR}/service.sh`
const CA_TRUST_CERTS_DIR = '/data/adb/astmora-ca/certs'
const UNPIN_MOD_DIR = '/data/adb/modules/astmora_unpin'
const UNPIN_SERVICE = `${UNPIN_MOD_DIR}/service.sh`
const IPTABLES_CHAIN = 'ASTMORA_NS_CAP'
const DEFAULT_TRANSPARENT_PORTS = [80, 443, 8080]

const MODULE_ARTIFACTS = {
  capture: {
    kind: 'capture',
    moduleId: 'astmora_capture',
    filename: 'astmora-capture.zip',
    title: 'Astmora Capture 合集模块（推荐）',
    description: '系统 CA 注入 + 平台层白名单 Unpin 二合一（Unpin 默认空白名单不生效，一次刷入）',
    hasCa: true,
    hasUnpin: true,
  },
  'ca-trust': {
    kind: 'ca-trust',
    moduleId: 'astmora_ca_trust',
    filename: 'astmora-ca-trust.zip',
    title: 'Astmora CA Trust（纯系统 CA 版）',
    description: '纯 Shell 挂载系统信任库，不加载任何 Zygisk .so，侵入面最小',
    hasCa: true,
    hasUnpin: false,
  },
  unpin: {
    kind: 'unpin',
    moduleId: 'astmora_unpin',
    filename: 'astmora-unpin.zip',
    title: 'Astmora Unpin（独立平台层 Unpin）',
    description: '仅平台层 TLS Pinning 放宽（Zygisk，默认拒绝空白名单）',
    hasCa: false,
    hasUnpin: true,
  },
}

const THIS_DIR = path.dirname(fileURLToPath(import.meta.url))
const BUNDLED_MODULES_DIR = path.resolve(THIS_DIR, '../assets/modules')

export function resolveModuleArtifact(kind = 'capture') {
  const key = String(kind || 'capture').trim().toLowerCase()
  const meta = MODULE_ARTIFACTS[key]
  if (!meta) {
    throw new Error(`未知模块类型: ${kind}（支持 capture / ca-trust / unpin）`)
  }
  const filePath = path.join(BUNDLED_MODULES_DIR, meta.filename)
  let available = false
  let sizeBytes = 0
  try {
    const st = fs.statSync(filePath)
    if (st.isFile()) {
      available = true
      sizeBytes = st.size
    }
  } catch {
    // not bundled yet
  }
  return { ...meta, path: filePath, available, sizeBytes }
}

export function listModuleArtifacts() {
  return ['capture', 'ca-trust', 'unpin'].map((k) => {
    const a = resolveModuleArtifact(k)
    return {
      kind: a.kind,
      moduleId: a.moduleId,
      filename: a.filename,
      title: a.title,
      description: a.description,
      hasCa: a.hasCa,
      hasUnpin: a.hasUnpin,
      available: a.available,
      sizeBytes: a.sizeBytes,
    }
  })
}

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

export function validateSerial(serial) {
  const s = String(serial || '').trim()
  if (!s || s.length > 160 || /[\s;&|`$'"\\<>()!{}[\]]/.test(s)) {
    throw new Error('无效的 ADB 设备序列号')
  }
  return s
}

/**
 * Matches `unpin_valid_target` in `zygisk-unpin/module/common.sh`:
 * `<pkg>` or `<pkg>:<proc>`, each pkg segment starts with a letter and uses `[A-Za-z0-9_]`,
 * optional process suffix uses `[A-Za-z0-9_.-]` and cannot start with `.` or `-`.
 */
export function validateUnpinTarget(target) {
  const t = String(target || '').trim()
  if (!t || t.length > 200) {
    throw new Error('无效的目标包名/进程名')
  }
  const parts = t.split(':')
  if (parts.length > 2) {
    throw new Error(`目标格式非法（最多允许一个冒号）: ${t}`)
  }
  const pkg = parts[0]
  const proc = parts.length === 2 ? parts[1] : null
  const segs = pkg.split('.')
  if (!pkg || segs.some((seg) => !/^[A-Za-z][A-Za-z0-9_]*$/.test(seg))) {
    throw new Error(`包名格式非法: ${t}`)
  }
  if (proc !== null && !/^[A-Za-z0-9_][A-Za-z0-9_.-]*$/.test(proc)) {
    throw new Error(`进程后缀格式非法: ${t}`)
  }
  return t
}

export function validatePackageName(pkg) {
  const p = String(pkg || '').trim()
  if (!p || p.includes(':')) {
    throw new Error(`包名格式非法: ${pkg}`)
  }
  return validateUnpinTarget(p)
}

export function normalizeTransparentPorts(rawPorts) {
  const list = Array.isArray(rawPorts)
    ? rawPorts
    : typeof rawPorts === 'string' && rawPorts.trim()
      ? rawPorts.split(/[\s,]+/)
      : DEFAULT_TRANSPARENT_PORTS
  const ports = []
  for (const item of list) {
    const n = Number.parseInt(String(item).trim(), 10)
    if (Number.isInteger(n) && n >= 1 && n <= 65535 && !ports.includes(n)) {
      ports.push(n)
    }
  }
  if (ports.length === 0) {
    throw new Error('透明抓包至少需要一个有效 TCP 端口（1-65535）')
  }
  if (ports.length > 16) {
    throw new Error('透明抓包端口数不能超过 16 个')
  }
  return ports
}

export function buildTransparentIptablesScript({ phonePort, ports, targetUid = null }) {
  const p = Number(phonePort)
  if (!Number.isInteger(p) || p < 1024 || p > 65535) {
    throw new Error(`无效的透明转发端口: ${phonePort}`)
  }
  const cleanPorts = normalizeTransparentPorts(ports)
  const uidNum = targetUid !== null && targetUid !== undefined ? Number.parseInt(String(targetUid), 10) : null
  if (uidNum !== null && (!Number.isInteger(uidNum) || uidNum < 10000 || uidNum > 999999)) {
    throw new Error(`无效的应用 UID: ${targetUid}`)
  }
  const lines = [
    'set -e',
    `iptables -t nat -D OUTPUT -j ${IPTABLES_CHAIN} 2>/dev/null || true`,
    `iptables -t nat -F ${IPTABLES_CHAIN} 2>/dev/null || true`,
    `iptables -t nat -N ${IPTABLES_CHAIN} 2>/dev/null || true`,
    // Never intercept root (astmora-server), shell (adbd reverse), loopback, or private/LAN subnets
    `iptables -t nat -A ${IPTABLES_CHAIN} -m owner --uid-owner 0 -j RETURN`,
    `iptables -t nat -A ${IPTABLES_CHAIN} -m owner --uid-owner 2000 -j RETURN`,
    `iptables -t nat -A ${IPTABLES_CHAIN} -d 127.0.0.0/8 -j RETURN`,
    `iptables -t nat -A ${IPTABLES_CHAIN} -d 10.0.0.0/8 -j RETURN`,
    `iptables -t nat -A ${IPTABLES_CHAIN} -d 172.16.0.0/12 -j RETURN`,
    `iptables -t nat -A ${IPTABLES_CHAIN} -d 192.168.0.0/16 -j RETURN`,
  ]
  const uidClause = uidNum !== null ? `-m owner --uid-owner ${uidNum} ` : ''
  for (const dport of cleanPorts) {
    lines.push(`iptables -t nat -A ${IPTABLES_CHAIN} -p tcp ${uidClause}--dport ${dport} -j REDIRECT --to-ports ${p}`)
  }
  lines.push(`iptables -t nat -A OUTPUT -j ${IPTABLES_CHAIN}`)
  return lines.join('\n')
}

export function buildTransparentCleanupScript() {
  return [
    `iptables -t nat -D OUTPUT -j ${IPTABLES_CHAIN} 2>/dev/null || true`,
    `iptables -t nat -F ${IPTABLES_CHAIN} 2>/dev/null || true`,
    `iptables -t nat -X ${IPTABLES_CHAIN} 2>/dev/null || true`,
  ].join('\n')
}

export function parseCaTrustStatus(rawText, expectedHash = '') {
  const text = String(rawText || '')
  const overlayMatch = /overlay=(yes|no)/.exec(text)
  const blockedMatch = /blocked=(yes|no)/.exec(text)
  const baseMatch = /base=(\d+)/.exec(text)
  const stageMatch = /stage=(\d+)/.exec(text)
  const addedMatch = /added=(\d+)/.exec(text)

  const targets = []
  const addedCerts = []
  let inAdded = false
  for (const rawLine of text.split(/\r?\n/)) {
    const line = rawLine.trim()
    if (!line) continue
    const targetMatch = /^(\/\S+)\s+overlay=(yes|no)(.*)$/.exec(line)
    if (targetMatch) {
      targets.push({
        path: targetMatch[1],
        overlay: targetMatch[2] === 'yes',
        note: targetMatch[3].trim(),
      })
      continue
    }
    if (line.startsWith('追加的证书')) {
      inAdded = true
      continue
    }
    if (inAdded) {
      if (/^[0-9a-f]{8}\.\d+$/.test(line)) {
        addedCerts.push(line)
      } else if (!line.startsWith('(') && !line.startsWith('（')) {
        inAdded = false
      }
    }
  }

  const headerOverlay = overlayMatch ? overlayMatch[1] === 'yes' : false
  const targetsAllMounted = targets.length === 0 ? true : targets.every((t) => t.overlay)
  const overlayActive = headerOverlay && targetsAllMounted

  const hashPrefix = expectedHash ? `${expectedHash}.` : ''
  const certInstalled = Boolean(
    overlayActive && hashPrefix && addedCerts.some((name) => name.startsWith(hashPrefix)),
  )

  return {
    overlayActive,
    headerOverlay,
    targets,
    blocked: blockedMatch ? blockedMatch[1] === 'yes' : false,
    baseCount: baseMatch ? Number.parseInt(baseMatch[1], 10) : 0,
    stageCount: stageMatch ? Number.parseInt(stageMatch[1], 10) : 0,
    addedCount: addedMatch ? Number.parseInt(addedMatch[1], 10) : addedCerts.length,
    addedCerts,
    expectedHash: expectedHash || '',
    certInstalled,
  }
}

export function parseUnpinStatus(rawText) {
  const text = String(rawText || '')
  const targets = []
  let inTargets = false
  let zygiskHint = ''
  let hasArm64 = false
  for (const rawLine of text.split(/\r?\n/)) {
    const line = rawLine.trim()
    if (!line) continue
    if (line.startsWith('arm64-v8a:') && line.includes('有')) {
      hasArm64 = true
    } else if (line.startsWith('检测到 Zygisk 实现模块:')) {
      zygiskHint = line.replace('检测到 Zygisk 实现模块:', '').trim()
    } else if (line.startsWith('白名单条目数:')) {
      inTargets = true
    } else if (inTargets) {
      if (line.startsWith('- ')) {
        const entry = line.slice(2).trim()
        if (entry) targets.push(entry)
      } else if (!line.startsWith('（') && !line.startsWith('(')) {
        inTargets = false
      }
    }
  }
  return {
    hasArm64,
    zygiskHint,
    targets,
  }
}

export function parseDeviceProbeOutput(stdout, expectedHash = '') {
  const sections = {}
  let currentKey = ''
  for (const rawLine of String(stdout || '').split(/\r?\n/)) {
    const line = rawLine.replace(/\r$/, '')
    const marker = /^===([A-Z0-9_]+)===$/.exec(line)
    if (marker) {
      currentKey = marker[1]
      sections[currentKey] = []
      continue
    }
    if (currentKey) {
      sections[currentKey].push(line)
    }
  }
  const getText = (key) => (sections[key] || []).join('\n').trim()

  const props = getText('PROPS').split('|').map((s) => s.trim())
  const brand = props[0] || ''
  const model = props[1] || ''
  const androidVersion = props[2] || ''
  const sdkInt = Number.parseInt(props[3] || '', 10) || 0
  const rawProxy = props[4] || ''
  const httpProxy = rawProxy === 'null' || rawProxy === ':0' ? '' : rawProxy
  const hardwareSerial = props[5] || ''

  const rootAvailable = getText('ROOT') === 'yes'
  const vpnActive = getText('VPN') === 'yes'
  const transparentActive = getText('IPT_CAP') === 'yes'
  const caModInstalled = getText('CA_MOD') === 'yes'
  const caModId = getText('CA_MOD_ID') || (caModInstalled ? 'astmora_ca_trust' : '')
  const caInjecting = getText('CA_LOCK') === 'yes'
  const unpinModInstalled = getText('UNPIN_MOD') === 'yes'
  const unpinModId = getText('UNPIN_MOD_ID') || (unpinModInstalled ? 'astmora_unpin' : '')

  const caStatus = caModInstalled
    ? parseCaTrustStatus(getText('CA_STATUS'), expectedHash)
    : {
        overlayActive: false,
        blocked: false,
        baseCount: 0,
        stageCount: 0,
        addedCount: 0,
        addedCerts: [],
        expectedHash: expectedHash || '',
        certInstalled: false,
      }

  const certFiles = getText('CA_FILES')
    .split(/\r?\n/)
    .map((x) => x.trim())
    .filter((x) => /^[0-9a-f]{8}\.\d+$/.test(x))
  const certInDropDir = Boolean(expectedHash && certFiles.some((f) => f.startsWith(`${expectedHash}.`)))

  const unpinParsed = unpinModInstalled
    ? parseUnpinStatus(getText('UNPIN_STATUS'))
    : { hasArm64: false, zygiskHint: '', targets: [] }

  return {
    brand,
    model,
    androidVersion,
    sdkInt,
    httpProxy,
    hardwareSerial,
    vpnActive,
    transparentActive,
    rootAvailable,
    caTrust: {
      moduleInstalled: caModInstalled,
      moduleId: caModId,
      injecting: caInjecting,
      ...caStatus,
      certFiles,
      certInDropDir,
      certInstalled: caStatus.certInstalled,
    },
    unpin: {
      moduleInstalled: unpinModInstalled,
      moduleId: unpinModId,
      ...unpinParsed,
    },
  }
}

export function diagnoseAppCaptureReadiness({
  packageName,
  targetSdk = 0,
  minSdk = 0,
  debuggable = false,
  deviceSdk = 0,
  rootAvailable = false,
  caTrust = null,
  unpin = null,
}) {
  const recommendations = []
  const inUnpinWhitelist = Boolean(
    unpin?.targets?.some((t) => t === packageName || t.startsWith(`${packageName}:`)),
  )
  const systemCaReady = Boolean(caTrust?.moduleInstalled && caTrust?.overlayActive && caTrust?.certInstalled)
  const trustsUserCaByTargetSdk = targetSdk > 0 && targetSdk < 24

  let tier = 'nonroot_blocked'
  let summary = ''

  if (systemCaReady) {
    if (unpin?.moduleInstalled && inUnpinWhitelist) {
      tier = 'ready_root_unpin'
      summary = '系统 CA 已注入且目标 App 已在平台层 Unpin 白名单中，可直接解密常规 HTTPS 与平台 pin-set。'
    } else {
      tier = 'ready_root_ca'
      summary = '系统 CA 已注入，可直接解密普通 App 的 HTTPS；如遇 Pin verification failed，可按需加入 Unpin 白名单。'
      if (unpin?.moduleInstalled) {
        recommendations.push(`如抓包出现 Pin verification failed，可将 ${packageName} 加入 astmora_unpin 白名单并重启该 App。`)
      }
    }
  } else if (rootAvailable && caTrust?.moduleInstalled) {
    tier = 'needs_system_ca'
    summary = '已检测到 Root 与 astmora_ca_trust 模块，但尚未将当前 net-studio CA 注入系统信任库。'
    recommendations.push('点击「注入系统 CA」（adb.installSystemCa）一键把当前 net-studio CA 注入系统信任库。')
  } else if (trustsUserCaByTargetSdk) {
    tier = 'ready_nonroot_legacy'
    summary = `目标 App targetSdk=${targetSdk} (< 24)，Android 默认信任用户证书，无 Root 亦可解密常规 HTTPS。`
    recommendations.push('点击「推送用户 CA」（adb.pushCa）并在手机「设置 → 安全 → 加密与凭据 → 安装 CA 证书」完成安装。')
  } else {
    tier = 'nonroot_blocked'
    summary =
      deviceSdk >= 24 || targetSdk >= 24
        ? `目标 App targetSdk=${targetSdk || '未知'} (≥ 24)，Android 7+ 默认不信任用户证书；无 Root 仅能解密声明了 <certificates src="user"/> 的调试包，否则需要 Root + astmora_ca_trust。`
        : '尚未完成 CA 配置，建议先安装系统 CA（Root）或用户 CA（无 Root）。'
    if (rootAvailable) {
      recommendations.push('设备已 Root 但未安装 astmora_ca_trust 模块；可刷入 astmora-ca-trust.zip 后一键注入系统 CA。')
    } else {
      recommendations.push('若该 App 为自有应用，可在 network_security_config.xml 中增加 <certificates src="user"/> 后配合「推送用户 CA」。')
      recommendations.push('若无法修改目标 App，可将 net-studio 设为 passthrough_only 观察连接元数据（SNI / IP / 耗时），或在 Root 测试机上配合 astmora_ca_trust 使用。')
    }
  }

  recommendations.push('排障提示：Trust anchor not found = CA 未被信任；Pin verification failed = 证书固定；无流量/直连失败 = App 自建代理或走 Flutter BoringSSL / Cronet 等 Native 栈。')

  return {
    packageName,
    targetSdk,
    minSdk,
    debuggable,
    trustsUserCaByTargetSdk,
    systemCaReady,
    inUnpinWhitelist,
    tier,
    summary,
    recommendations,
  }
}

function transportPriority(dev) {
  const s = String(dev?.serial || '')
  let score = 0
  if (dev?.state === 'device') score += 100
  if (dev?.capturing || dev?.logcatCapturing) score += 50
  // Prefer direct USB > stable ip:port > ephemeral mDNS wireless TLS serial
  if (!s.includes(':') && !s.includes('._adb')) score += 30
  else if (/^\d+\.\d+\.\d+\.\d+:\d+$/.test(s)) score += 20
  else score += 10
  return score
}

/**
 * Deduplicates multiple ADB transports pointing to the exact same physical Android phone
 * (e.g. `198.51.100.42:5555` + `adb-ba258c18-8WEFfn._adb-tls-connect._tcp` sharing `ro.serialno`).
 */
export function deduplicateAdbDevices(devices = []) {
  const byKey = new Map()
  const order = []
  for (const dev of devices) {
    const hw = String(dev.hardwareSerial || '').trim()
    const key = hw ? `hw:${hw}` : `serial:${dev.serial}`
    if (!byKey.has(key)) {
      byKey.set(key, [])
      order.push(key)
    }
    byKey.get(key).push(dev)
  }
  return order.map((key) => {
    const group = byKey.get(key)
    if (group.length === 1) {
      return { ...group[0], aliasSerials: [] }
    }
    const sorted = [...group].sort((a, b) => transportPriority(b) - transportPriority(a))
    const primary = sorted[0]
    const aliasSerials = sorted.slice(1).map((d) => d.serial)
    return {
      ...primary,
      capturing: sorted.some((d) => d.capturing),
      logcatCapturing: sorted.some((d) => d.logcatCapturing),
      aliasSerials,
    }
  })
}

export class AdbCaptureBridge {
  constructor({ dataDir, ca, execAdb = runAdb }) {
    this.dataDir = dataDir
    this.ca = ca
    this.execAdb = execAdb
    this.activeSessions = new Map() // serial -> { serial, port, hostPort, startedAt, model, brand }
    this.pendingCaOps = new Map() // serial -> Promise (single-flight guard)
  }

  getExpectedCaHash() {
    if (this.ca && typeof this.ca.getSubjectHashOld === 'function') {
      try {
        return this.ca.getSubjectHashOld()
      } catch {
        return ''
      }
    }
    return ''
  }

  getExpectedCaSha1() {
    const pem = this.ca?.getCertPem ? this.ca.getCertPem() : ''
    if (!pem) return ''
    return crypto.createHash('sha1').update(pem, 'utf8').digest('hex')
  }

  async isAvailable() {
    try {
      await this.execAdb(['version'], 3000)
      return true
    } catch {
      return false
    }
  }

  async probeDevice(serial) {
    const s = validateSerial(serial)
    const expectedHash = this.getExpectedCaHash()
    const probeScript = [
      'echo "===PROPS==="',
      'printf "%s|%s|%s|%s|%s|%s\\n" "$(getprop ro.product.brand)" "$(getprop ro.product.model)" "$(getprop ro.build.version.release)" "$(getprop ro.build.version.sdk)" "$(settings get global http_proxy 2>/dev/null)" "$(getprop ro.serialno)"',
      'echo "===VPN==="',
      'if ip -4 addr show 2>/dev/null | grep -q "tun0"; then echo yes; else echo no; fi',
      'if su -c "id" >/dev/null 2>&1; then',
      '  echo "===ROOT==="; echo yes',
      '  su -c \'sh\' <<\'__ASTMORA_PROBE_EOF__\'',
      `  if iptables -t nat -C OUTPUT -j ${IPTABLES_CHAIN} 2>/dev/null; then echo "===IPT_CAP==="; echo yes; else echo "===IPT_CAP==="; echo no; fi`,
      '  CA_SVC=""; CA_MID=""',
      `  if [ -f "${SUITE_CA_SERVICE}" ]; then CA_SVC="${SUITE_CA_SERVICE}"; CA_MID="astmora_capture"; elif [ -f "${CA_TRUST_SERVICE}" ]; then CA_SVC="${CA_TRUST_SERVICE}"; CA_MID="astmora_ca_trust"; fi`,
      '  if [ -n "$CA_SVC" ]; then',
      '    echo "===CA_MOD==="; echo yes',
      '    echo "===CA_MOD_ID==="; echo "$CA_MID"',
      '    if [ -f "/data/adb/astmora-ca/state/sync.lock/pid" ] && kill -0 "$(cat /data/adb/astmora-ca/state/sync.lock/pid 2>/dev/null)" 2>/dev/null; then',
      '      echo "===CA_LOCK==="; echo yes',
      '    else',
      '      echo "===CA_LOCK==="; echo no',
      '    fi',
      '    echo "===CA_STATUS==="',
      '    sh "$CA_SVC" --status 2>/dev/null || true',
      '    echo "===CA_FILES==="',
      `    ls -1 "${CA_TRUST_CERTS_DIR}" 2>/dev/null || true`,
      '  else',
      '    echo "===CA_MOD==="; echo no',
      '  fi',
      '  UNPIN_SVC=""; UNPIN_MID=""',
      `  if [ -f "${SUITE_UNPIN_SERVICE}" ]; then UNPIN_SVC="${SUITE_UNPIN_SERVICE}"; UNPIN_MID="astmora_capture"; elif [ -f "${UNPIN_SERVICE}" ]; then UNPIN_SVC="${UNPIN_SERVICE}"; UNPIN_MID="astmora_unpin"; fi`,
      '  if [ -n "$UNPIN_SVC" ]; then',
      '    echo "===UNPIN_MOD==="; echo yes',
      '    echo "===UNPIN_MOD_ID==="; echo "$UNPIN_MID"',
      '    echo "===UNPIN_STATUS==="',
      '    sh "$UNPIN_SVC" --status 2>/dev/null || true',
      '  else',
      '    echo "===UNPIN_MOD==="; echo no',
      '  fi',
      '__ASTMORA_PROBE_EOF__',
      'else',
      '  echo "===ROOT==="; echo no',
      '  echo "===CA_MOD==="; echo no',
      '  echo "===UNPIN_MOD==="; echo no',
      'fi',
    ].join('\n')

    const { stdout } = await this.execAdb(['-s', s, 'shell', probeScript], 6000)
    return parseDeviceProbeOutput(stdout, expectedHash)
  }

  async listDevices() {
    const available = await this.isAvailable()
    if (!available) {
      return { available: false, devices: [], mdns: [], active: [] }
    }

    const { stdout } = await this.execAdb(['devices', '-l'], 5000)
    const lines = stdout.split(/\r?\n/).slice(1).map((l) => l.trim()).filter(Boolean)
    const rawItems = []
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
      rawItems.push({
        serial,
        state,
        hardwareSerial: '',
        aliasSerials: [],
        model: meta.model || '',
        product: meta.product || '',
        device: meta.device || '',
        brand: '',
        androidVersion: '',
        sdkInt: 0,
        httpProxy: '',
        vpnActive: false,
        transparentActive: false,
        rootAvailable: false,
        caTrust: {
          moduleInstalled: false,
          injecting: false,
          overlayActive: false,
          blocked: false,
          baseCount: 0,
          stageCount: 0,
          addedCount: 0,
          addedCerts: [],
          expectedHash: this.getExpectedCaHash(),
          certFiles: [],
          certInDropDir: false,
          certInstalled: false,
        },
        unpin: {
          moduleInstalled: false,
          hasArm64: false,
          zygiskHint: '',
          targets: [],
        },
        capturing: this.activeSessions.has(serial),
        captureMode: this.activeSessions.get(serial)?.mode || null,
        capturePackage: this.activeSessions.get(serial)?.packageName || '',
        capturePorts: this.activeSessions.get(serial)?.ports || null,
        capturePort: this.activeSessions.get(serial)?.port || null,
      })
    }

    await Promise.all(
      rawItems.map(async (item) => {
        if (item.state !== 'device') return
        try {
          const probed = await this.probeDevice(item.serial)
          item.brand = probed.brand
          if (probed.model) item.model = probed.model
          item.androidVersion = probed.androidVersion
          item.sdkInt = probed.sdkInt
          item.httpProxy = probed.httpProxy
          item.hardwareSerial = probed.hardwareSerial || ''
          item.vpnActive = probed.vpnActive
          item.transparentActive = probed.transparentActive
          item.rootAvailable = probed.rootAvailable
          item.caTrust = probed.caTrust
          item.unpin = probed.unpin
          if (probed.transparentActive && !item.capturing) {
            item.capturing = true
            item.captureMode = 'transparent'
          }
        } catch {
          // ignore transient probe errors
        }
      }),
    )

    const devices = deduplicateAdbDevices(rawItems)

    // Discover wireless ADB mDNS endpoints (non-fatal)
    const mdns = []
    try {
      const mOut = await this.execAdb(['mdns', 'services'], 4000)
      for (const line of mOut.stdout.split(/\r?\n/).slice(1)) {
        const trimmed = line.trim()
        if (!trimmed) continue
        const parts = trimmed.split(/\s+/)
        if (parts.length >= 3) {
          mdns.push({
            instance: parts[0],
            serviceType: parts[1],
            address: parts[2],
            alreadyConnected: rawItems.some((d) => d.serial === parts[2] || d.serial.startsWith(parts[0])),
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
    const { stdout, stderr } = await this.execAdb(['connect', clean], 8000)
    const msg = `${stdout} ${stderr}`.trim()
    const ok = /connected to|already connected/i.test(msg)
    return { ok, message: msg, state: await this.listDevices() }
  }

  async resolvePackageUid(serial, packageName) {
    const s = validateSerial(serial)
    const pkg = validatePackageName(packageName)
    const { stdout } = await this.execAdb(['-s', s, 'shell', 'dumpsys', 'package', pkg], 8000)
    const m = /(?:appId|userId)=(\d+)/.exec(stdout || '')
    if (!m) {
      throw new Error(`设备上未找到包名或其 UID: ${pkg}`)
    }
    return Number.parseInt(m[1], 10)
  }

  async startCapture(serial, phoneProxyPort, localTargetPort = null, options = {}) {
    const s = validateSerial(serial)
    const phonePort = Number(phoneProxyPort)
    const hostPort = Number(localTargetPort || phoneProxyPort)
    if (!Number.isInteger(phonePort) || phonePort < 1024 || phonePort > 65535) {
      throw new Error(`无效的代理端口: ${phoneProxyPort}`)
    }
    const mode = options?.mode === 'transparent' ? 'transparent' : 'proxy'
    const rawPkg = String(options?.packageName || '').trim()
    const cleanPkg = rawPkg ? validatePackageName(rawPkg) : ''
    let ports = null
    let targetUid = null

    await this.execAdb(['-s', s, 'reverse', `tcp:${phonePort}`, `tcp:${hostPort}`], 6000)

    if (mode === 'transparent') {
      const probed = await this.probeDevice(s)
      if (!probed.rootAvailable) {
        throw new Error('Root 透明抓包需要设备具备 Root 权限（无 Root 请使用常规代理模式）')
      }
      ports = normalizeTransparentPorts(options?.ports)
      if (cleanPkg) {
        targetUid = await this.resolvePackageUid(s, cleanPkg)
      }
      // Ensure system http_proxy is completely cleared so proxy-sensitive apps see no HTTP proxy at all
      await this.execAdb(
        [
          '-s',
          s,
          'shell',
          'settings put global http_proxy :0; settings delete global http_proxy; settings delete global global_http_proxy_host; settings delete global global_http_proxy_port; settings delete global global_http_proxy_exclusion_list',
        ],
        6000,
      )
      const iptScript = buildTransparentIptablesScript({ phonePort, ports, targetUid })
      await this.execAdb(
        ['-s', s, 'shell', `su -c 'sh' <<'__ASTMORA_IPT_START_EOF__'\n${iptScript}\n__ASTMORA_IPT_START_EOF__`],
        8000,
      )
    } else {
      // Remove any leftover transparent iptables chain if switching from transparent -> proxy
      try {
        const cleanup = buildTransparentCleanupScript()
        await this.execAdb(
          ['-s', s, 'shell', `su -c 'sh' <<'__ASTMORA_IPT_CLR_EOF__'\n${cleanup}\n__ASTMORA_IPT_CLR_EOF__`],
          5000,
        )
      } catch {
        // non-fatal (non-root devices don't have su)
      }
      // Set both legacy `http_proxy` and `global_http_proxy_host/port` so Android 10-17 ConnectivityService
      // propagates the proxy to Java ProxySelector / OkHttp / HttpURLConnection immediately.
      await this.execAdb(
        [
          '-s',
          s,
          'shell',
          `settings put global http_proxy 127.0.0.1:${phonePort}; settings put global global_http_proxy_host 127.0.0.1; settings put global global_http_proxy_port ${phonePort}`,
        ],
        6000,
      )
    }

    let brand = ''
    let model = ''
    try {
      const info = await this.execAdb(['-s', s, 'shell', 'getprop ro.product.brand; echo "|"; getprop ro.product.model'], 3000)
      const [b, m] = info.stdout.split('|').map((x) => x.trim())
      brand = b || ''
      model = m || ''
    } catch {
      // ignore
    }

    const session = {
      serial: s,
      mode,
      port: phonePort,
      hostPort,
      ports,
      packageName: cleanPkg,
      targetUid,
      startedAt: Date.now(),
      brand,
      model,
    }
    this.activeSessions.set(s, session)
    const state = await this.listDevices()
    const curDev = state.devices.find((d) => d.serial === s)
    const warning = curDev?.vpnActive
      ? mode === 'transparent'
        ? '检测到手机正在运行 VPN（tun0），部分流量可能先被 VPN 接管；若目标流量未命中，建议暂关手机 VPN。'
        : '检测到手机正在运行 VPN（tun0），Android 系统通常会优先走 VPN 隧道而忽略 global http_proxy；若抓不到 App 流量，请暂时关闭手机 VPN 或改用 Root 透明抓包 / Astmora Mesh。'
      : ''
    return {
      ok: true,
      session,
      warning,
      state,
    }
  }

  async stopCapture(serial) {
    const s = validateSerial(serial)
    const existing = this.activeSessions.get(s)
    const port = existing?.port
    try {
      const cleanup = buildTransparentCleanupScript()
      await this.execAdb(
        ['-s', s, 'shell', `su -c 'sh' <<'__ASTMORA_IPT_STOP_EOF__'\n${cleanup}\n__ASTMORA_IPT_STOP_EOF__`],
        6000,
      )
    } catch {
      // ignore if non-root or device disconnected
    }
    try {
      await this.execAdb(
        [
          '-s',
          s,
          'shell',
          'settings put global http_proxy :0; settings delete global http_proxy; settings delete global global_http_proxy_host; settings delete global global_http_proxy_port; settings delete global global_http_proxy_exclusion_list',
        ],
        6000,
      )
    } catch {
      // ignore if device already disconnected
    }
    if (port) {
      try {
        await this.execAdb(['-s', s, 'reverse', '--remove', `tcp:${port}`], 5000)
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
    await this.execAdb(['-s', s, 'push', tmpCrt, remotePath], 8000)

    // Best-effort open Android certificate installer / security settings
    let openedInstaller = false
    try {
      await this.execAdb(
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

  async installSystemCa(serial) {
    const s = validateSerial(serial)
    if (this.pendingCaOps.has(s)) {
      return await this.pendingCaOps.get(s)
    }
    const op = this._installSystemCaLocked(s)
    this.pendingCaOps.set(s, op)
    try {
      return await op
    } finally {
      this.pendingCaOps.delete(s)
    }
  }

  async _installSystemCaLocked(s) {
    const probed = await this.probeDevice(s)
    if (!probed.rootAvailable) {
      return {
        ok: false,
        serial: s,
        fallback: 'user_ca',
        reason: '设备未获取 Root 权限',
        hint: '无 Root 设备无法写入系统信任库，请改用「推送用户 CA」（仅对 targetSdk < 24 或声明了信任用户证书的 App 生效）。',
        state: await this.listDevices(),
      }
    }
    if (!probed.caTrust.moduleInstalled) {
      return {
        ok: false,
        serial: s,
        fallback: 'user_ca',
        reason: '设备尚未安装 astmora_capture 或 astmora_ca_trust 模块',
        hint: '请先安装 astmora-capture.zip（或 astmora-ca-trust.zip），再执行系统 CA 注入。',
        state: await this.listDevices(),
      }
    }

    const caServicePath = probed.caTrust.moduleId === 'astmora_capture' ? SUITE_CA_SERVICE : CA_TRUST_SERVICE

    if (probed.caTrust.injecting) {
      return {
        ok: true,
        pending: true,
        serial: s,
        subjectHashOld: this.getExpectedCaHash(),
        overlayActive: probed.caTrust.overlayActive,
        caTrust: probed.caTrust,
        hint: '设备后台已有系统 CA 注入任务在运行，请稍候 10-30 秒后点击「刷新设备」确认就绪状态。',
        state: await this.listDevices(),
      }
    }

    const hash = this.getExpectedCaHash()
    if (!/^[0-9a-f]{8}$/.test(hash)) {
      throw new Error(`无法计算合法的 CA subject_hash_old: ${hash}`)
    }
    const localPem = path.join(this.dataDir, 'ca', `astmora-net-studio-${hash}.pem`)
    fs.mkdirSync(path.dirname(localPem), { recursive: true })
    fs.writeFileSync(localPem, this.ca.getCertPem(), 'utf8')

    const remoteTmp = `/data/local/tmp/astmora-net-studio-${hash}.pem`
    await this.execAdb(['-s', s, 'push', localPem, remoteTmp], 8000)

    const syncFlag = probed.caTrust.overlayActive && !probed.caTrust.blocked ? '--sync' : '--force-inject'
    // Run service.sh detached on device and poll up to 12s so long 50+ namespace sweeps never trip
    // host RPC gateway timeouts (30s) or get killed mid-umount.
    const installScript = [
      'su -c \'sh\' <<\'__ASTMORA_INSTALL_CA_EOF__\'',
      'set -e',
      `SRC="${remoteTmp}"`,
      `DIR="${CA_TRUST_CERTS_DIR}"`,
      `HASH="${hash}"`,
      'mkdir -p "$DIR" /data/adb/astmora-ca/state',
      'chmod 0700 "$DIR" 2>/dev/null || true',
      'SRC_SUM=$(sha1sum "$SRC" 2>/dev/null | awk \'{print $1}\')',
      'TARGET=""',
      'for f in "$DIR/$HASH".*; do',
      '  [ -f "$f" ] || continue',
      '  S2=$(sha1sum "$f" 2>/dev/null | awk \'{print $1}\')',
      '  if [ -n "$SRC_SUM" ] && [ "$S2" = "$SRC_SUM" ]; then',
      '    TARGET="$(basename "$f")"',
      '    break',
      '  fi',
      'done',
      'if [ -z "$TARGET" ]; then',
      '  i=0',
      '  while [ "$i" -lt 32 ]; do',
      '    if [ ! -e "$DIR/$HASH.$i" ]; then',
      '      TARGET="$HASH.$i"',
      '      break',
      '    fi',
      '    i=$((i + 1))',
      '  done',
      'fi',
      'if [ -z "$TARGET" ]; then',
      '  rm -f "$SRC" 2>/dev/null || true',
      '  echo "ERR:no_free_slot"',
      '  exit 1',
      'fi',
      'cp -f "$SRC" "$DIR/$TARGET"',
      'chmod 0644 "$DIR/$TARGET"',
      'rm -f "$SRC" 2>/dev/null || true',
      'echo "CERT_FILE=$TARGET"',
      `nohup sh "${caServicePath}" ${syncFlag} >/data/adb/astmora-ca/state/last_rpc_inject.log 2>&1 </dev/null &`,
      'BG_PID=$!',
      'WAITED=0',
      'while kill -0 "$BG_PID" 2>/dev/null && [ "$WAITED" -lt 12 ]; do',
      '  sleep 1',
      '  WAITED=$((WAITED + 1))',
      'done',
      'if kill -0 "$BG_PID" 2>/dev/null; then',
      '  echo "PENDING=yes"',
      'else',
      '  echo "PENDING=no"',
      'fi',
      'echo "===CA_STATUS==="',
      `sh "${caServicePath}" --status`,
      '__ASTMORA_INSTALL_CA_EOF__',
    ].join('\n')

    const { stdout } = await this.execAdb(['-s', s, 'shell', installScript], 22000)
    const certMatch = /^CERT_FILE=([0-9a-f]{8}\.\d+)$/m.exec(stdout)
    const certFile = certMatch ? certMatch[1] : `${hash}.0`
    const pending = /^PENDING=yes$/m.test(stdout)
    const statusIdx = stdout.indexOf('===CA_STATUS===')
    const statusRaw = statusIdx >= 0 ? stdout.slice(statusIdx + '===CA_STATUS==='.length) : stdout
    const parsedStatus = parseCaTrustStatus(statusRaw, hash)

    const doneOk = parsedStatus.overlayActive && parsedStatus.certInstalled
    return {
      ok: doneOk || pending,
      pending,
      serial: s,
      subjectHashOld: hash,
      certFile,
      overlayActive: parsedStatus.overlayActive,
      caTrust: { ...parsedStatus, injecting: pending },
      hint: doneOk
        ? `已将 net-studio CA (${certFile}) 注入系统信任库（当前共 ${parsedStatus.stageCount} 张证书），新启动的 App 将自动信任。`
        : pending
          ? `net-studio CA (${certFile}) 已写入并正在设备后台完成全命名空间注入（约需 30-60 秒，可稍后点击「刷新设备」确认）。`
          : '证书已投放但系统信任库覆盖校验未通过，请查看 /data/adb/astmora-ca/logs/ca-trust.log。',
      state: await this.listDevices(),
    }
  }

  async removeSystemCa(serial, { removeAllByHash = false } = {}) {
    const s = validateSerial(serial)
    const probed = await this.probeDevice(s)
    if (!probed.rootAvailable || !probed.caTrust.moduleInstalled) {
      throw new Error('设备未 Root 或未安装 astmora_capture / astmora_ca_trust 模块')
    }
    const caServicePath = probed.caTrust.moduleId === 'astmora_capture' ? SUITE_CA_SERVICE : CA_TRUST_SERVICE
    const hash = this.getExpectedCaHash()
    const sha1 = this.getExpectedCaSha1()

    const syncFlag = probed.caTrust.overlayActive && !probed.caTrust.blocked ? '--sync' : '--force-inject'
    const removeScript = [
      'su -c \'sh\' <<\'__ASTMORA_REMOVE_CA_EOF__\'',
      'set -e',
      `DIR="${CA_TRUST_CERTS_DIR}"`,
      `HASH="${hash}"`,
      `WANT_SHA1="${removeAllByHash ? '' : sha1}"`,
      'REMOVED=0',
      'for f in "$DIR/$HASH".*; do',
      '  [ -f "$f" ] || continue',
      '  if [ -z "$WANT_SHA1" ]; then',
      '    rm -f "$f" && REMOVED=$((REMOVED + 1))',
      '  else',
      '    S2=$(sha1sum "$f" 2>/dev/null | awk \'{print $1}\')',
      '    if [ "$S2" = "$WANT_SHA1" ]; then',
      '      rm -f "$f" && REMOVED=$((REMOVED + 1))',
      '    fi',
      '  fi',
      'done',
      'echo "REMOVED=$REMOVED"',
      `nohup sh "${caServicePath}" ${syncFlag} >/data/adb/astmora-ca/state/last_rpc_inject.log 2>&1 </dev/null &`,
      'BG_PID=$!',
      'WAITED=0',
      'while kill -0 "$BG_PID" 2>/dev/null && [ "$WAITED" -lt 12 ]; do',
      '  sleep 1',
      '  WAITED=$((WAITED + 1))',
      'done',
      'if kill -0 "$BG_PID" 2>/dev/null; then echo "PENDING=yes"; else echo "PENDING=no"; fi',
      '__ASTMORA_REMOVE_CA_EOF__',
    ].join('\n')

    const { stdout } = await this.execAdb(['-s', s, 'shell', removeScript], 22000)
    const remMatch = /^REMOVED=(\d+)$/m.exec(stdout)
    const removedCount = remMatch ? Number.parseInt(remMatch[1], 10) : 0
    const pending = /^PENDING=yes$/m.test(stdout)
    return {
      ok: true,
      pending,
      serial: s,
      subjectHashOld: hash,
      removedCount,
      state: await this.listDevices(),
    }
  }

  async manageUnpin(serial, { action = 'status', target = '', forceStop = false } = {}) {
    const s = validateSerial(serial)
    const probed = await this.probeDevice(s)
    if (!probed.rootAvailable || !probed.unpin.moduleInstalled) {
      throw new Error('设备未 Root 或未安装 astmora_capture / astmora_unpin 模块')
    }
    const unpinServicePath = probed.unpin.moduleId === 'astmora_capture' ? SUITE_UNPIN_SERVICE : UNPIN_SERVICE

    const act = String(action || 'status').trim()
    let cleanTarget = ''
    let cmd = ''
    if (act === 'status' || act === 'list') {
      cmd = `sh "${unpinServicePath}" --status`
    } else if (act === 'add') {
      cleanTarget = validateUnpinTarget(target)
      cmd = `sh "${unpinServicePath}" --add "${cleanTarget}" && sh "${unpinServicePath}" --status`
    } else if (act === 'remove') {
      cleanTarget = validateUnpinTarget(target)
      cmd = `sh "${unpinServicePath}" --remove "${cleanTarget}" && sh "${unpinServicePath}" --status`
    } else if (act === 'clear') {
      cmd = `sh "${unpinServicePath}" --clear && sh "${unpinServicePath}" --status`
    } else {
      throw new Error(`不支持的 unpin 操作: ${act}`)
    }

    const { stdout } = await this.execAdb(['-s', s, 'shell', `su -c '${cmd}'`], 10000)
    const unpin = {
      moduleInstalled: true,
      moduleId: probed.unpin.moduleId || 'astmora_unpin',
      ...parseUnpinStatus(stdout),
    }

    let forcedStop = false
    if (forceStop && cleanTarget && (act === 'add' || act === 'remove')) {
      const basePkg = cleanTarget.split(':')[0]
      try {
        await this.execAdb(['-s', s, 'shell', 'am', 'force-stop', basePkg], 5000)
        forcedStop = true
      } catch {
        // non-fatal
      }
    }

    return {
      ok: true,
      serial: s,
      action: act,
      target: cleanTarget,
      forcedStop,
      unpin,
      state: await this.listDevices(),
    }
  }

  async inspectApp(serial, packageName) {
    const s = validateSerial(serial)
    const pkg = validatePackageName(packageName)
    const [probed, dumpRes] = await Promise.all([
      this.probeDevice(s),
      this.execAdb(['-s', s, 'shell', 'dumpsys', 'package', pkg], 8000),
    ])

    const dump = dumpRes.stdout || ''
    if (!dump.includes(`Package [${pkg}]`) && !dump.includes('targetSdk=')) {
      throw new Error(`设备上未找到包名: ${pkg}`)
    }
    const targetSdkMatch = /targetSdk=(\d+)/.exec(dump)
    const minSdkMatch = /minSdk=(\d+)/.exec(dump)
    const versionMatch = /versionName=([^\s\r\n]+)/.exec(dump)
    const debuggable = /pkgFlags=\[[^\]]*DEBUGGABLE/.test(dump) || /flags=\[[^\]]*DEBUGGABLE/.test(dump)

    const diagnosis = diagnoseAppCaptureReadiness({
      packageName: pkg,
      targetSdk: targetSdkMatch ? Number.parseInt(targetSdkMatch[1], 10) : 0,
      minSdk: minSdkMatch ? Number.parseInt(minSdkMatch[1], 10) : 0,
      debuggable,
      deviceSdk: probed.sdkInt,
      rootAvailable: probed.rootAvailable,
      caTrust: probed.caTrust,
      unpin: probed.unpin,
    })

    return {
      ok: true,
      serial: s,
      versionName: versionMatch ? versionMatch[1] : '',
      deviceSdk: probed.sdkInt,
      rootAvailable: probed.rootAvailable,
      ...diagnosis,
    }
  }

  listModuleArtifacts() {
    return listModuleArtifacts()
  }

  async pushModule(serial, kind = 'capture') {
    const s = validateSerial(serial)
    const art = resolveModuleArtifact(kind)
    if (!art.available) {
      throw new Error(`模块包缺失: ${art.filename}（请先运行 package-module.sh 构建）`)
    }
    const remotePath = `/sdcard/Download/${art.filename}`
    await this.execAdb(['-s', s, 'push', art.path, remotePath], 15000)
    return {
      ok: true,
      serial: s,
      kind: art.kind,
      moduleId: art.moduleId,
      filename: art.filename,
      remotePath,
      hint: `已推送 ${art.filename} 到手机 ${remotePath}，可在 Magisk / KernelSU / APatch → 模块 → 从本地安装 中刷入。`,
    }
  }

  async installModule(serial, kind = 'capture', { injectCaAfter = true } = {}) {
    const s = validateSerial(serial)
    const art = resolveModuleArtifact(kind)
    if (!art.available) {
      throw new Error(`模块包缺失: ${art.filename}`)
    }
    const probed = await this.probeDevice(s)
    if (!probed.rootAvailable) {
      const pushed = await this.pushModule(s, art.kind)
      return {
        ...pushed,
        ok: false,
        reason: '设备未获取 Root 权限，已改为推送到手机 Download 目录',
      }
    }

    const remoteTmp = `/data/local/tmp/${art.filename}`
    await this.execAdb(['-s', s, 'push', art.path, remoteTmp], 15000)

    const modDir = `/data/adb/modules/${art.moduleId}`
    const deployScript = [
      'su -c \'sh\' <<\'__ASTMORA_DEPLOY_MOD_EOF__\'',
      'set -e',
      `MOD="${modDir}"`,
      `ZIP="${remoteTmp}"`,
      'mkdir -p "$MOD"',
      'rm -rf "$MOD"/* 2>/dev/null || true',
      'unzip -o -q "$ZIP" -d "$MOD"',
      'rm -f "$ZIP" 2>/dev/null || true',
      'chmod 0755 "$MOD"',
      'for f in customize.sh post-fs-data.sh service.sh ca-service.sh unpin-service.sh action.sh uninstall.sh ns-inject.sh zygisk/arm64-v8a.so; do',
      '  [ -f "$MOD/$f" ] && chmod 0755 "$MOD/$f" || true',
      'done',
      ...(art.hasCa
        ? [
            'mkdir -p /data/adb/astmora-ca/certs /data/adb/astmora-ca/state /data/adb/astmora-ca/logs',
            'chmod 0700 /data/adb/astmora-ca /data/adb/astmora-ca/certs /data/adb/astmora-ca/state /data/adb/astmora-ca/logs',
          ]
        : []),
      ...(art.hasUnpin
        ? [
            'mkdir -p /data/adb/astmora-unpin/logs',
            'chmod 0700 /data/adb/astmora-unpin /data/adb/astmora-unpin/logs',
            'if [ -f /data/adb/astmora-unpin/targets ]; then',
            '  cp -f /data/adb/astmora-unpin/targets "$MOD/targets"',
            'elif [ ! -f "$MOD/targets" ]; then',
            '  printf "# Astmora Unpin 白名单（授权边界）\\n# 空文件 = 默认拒绝，不影响任何 App。\\n" > "$MOD/targets"',
            'fi',
            'chmod 0644 "$MOD/targets"',
            'chcon u:object_r:system_file:s0 "$MOD/targets" 2>/dev/null || true',
          ]
        : []),
      'echo "INSTALLED_OK=yes"',
      '__ASTMORA_DEPLOY_MOD_EOF__',
    ].join('\n')

    await this.execAdb(['-s', s, 'shell', deployScript], 20000)

    let caResult = null
    if (art.hasCa && injectCaAfter) {
      caResult = await this.installSystemCa(s)
    }

    const state = caResult?.state || (await this.listDevices())
    const notes = [`已部署模块 ${art.moduleId} (${art.filename}) 至 ${modDir}`]
    if (caResult?.hint) notes.push(caResult.hint)
    if (art.hasUnpin) notes.push('平台层 Unpin（Zygisk 原生库）默认空白名单，将在下次重启手机后由 Zygisk 加载')
    return {
      ok: true,
      serial: s,
      kind: art.kind,
      moduleId: art.moduleId,
      filename: art.filename,
      caResult,
      hint: notes.join('；'),
      state,
    }
  }

  async rescueNetwork(serial, { proxyPort = 18888 } = {}) {
    const s = validateSerial(serial)
    const session = this.activeSessions.get(s)
    const portsToRemove = new Set([Number(proxyPort) || 18888])
    if (session?.port) portsToRemove.add(Number(session.port))

    let httpProxyCleared = false
    try {
      await this.execAdb(
        [
          '-s',
          s,
          'shell',
          'settings put global http_proxy :0; settings delete global http_proxy; settings delete global global_http_proxy_host; settings delete global global_http_proxy_port; settings delete global global_http_proxy_exclusion_list',
        ],
        6000,
      )
      httpProxyCleared = true
    } catch {
      // ignore
    }

    let reverseRemoved = false
    for (const p of portsToRemove) {
      if (!Number.isInteger(p) || p < 1024 || p > 65535) continue
      try {
        await this.execAdb(['-s', s, 'reverse', '--remove', `tcp:${p}`], 4000)
        reverseRemoved = true
      } catch {
        // port might not have been mapped
      }
    }

    let iptablesCleared = false
    try {
      const cleanup = buildTransparentCleanupScript()
      await this.execAdb(
        ['-s', s, 'shell', `su -c 'sh' <<'__ASTMORA_RESCUE_IPT_EOF__'\n${cleanup}\n__ASTMORA_RESCUE_IPT_EOF__`],
        6000,
      )
      iptablesCleared = true
    } catch {
      // non-root device
    }

    this.activeSessions.delete(s)
    const state = await this.listDevices()
    return {
      ok: true,
      serial: s,
      httpProxyCleared,
      reverseRemoved,
      iptablesCleared,
      hint: `已执行网络急救还原：全局代理已清空${iptablesCleared ? '、iptables 透明抓包链已清理' : ''}、端口映射已移除。`,
      state,
    }
  }

  _meshBackupPath(serial) {
    const safe = String(serial || '').replace(/[^A-Za-z0-9_.-]/g, '_').slice(0, 100)
    return path.join(this.dataDir, `mesh-backup-${safe}.json`)
  }

  async getPhoneMeshStatus(serial) {
    const s = validateSerial(serial)
    const script = [
      'su -c \'sh\' <<\'__ASTMORA_PMESH_EOF__\'',
      'echo "===MESH_NET==="',
      'curl -sS --max-time 4 http://127.0.0.1:8000/api/mesh/network/status 2>/dev/null || echo "{}"',
      'echo ""',
      'echo "===MESH_SELF==="',
      'curl -sS --max-time 4 http://127.0.0.1:8000/api/mesh/status 2>/dev/null || echo "{}"',
      'echo ""',
      'echo "===VPN_INFO==="',
      'dumpsys connectivity 2>/dev/null | grep -i "InterfaceName: tun0" | head -3 || true',
      '__ASTMORA_PMESH_EOF__',
    ].join('\n')

    const { stdout } = await this.execAdb(['-s', s, 'shell', script], 10000)
    const extractSec = (name, nextName) => {
      const start = stdout.indexOf(`===${name}===`)
      if (start < 0) return ''
      const from = start + `===${name}===`.length
      const end = nextName ? stdout.indexOf(`===${nextName}===`, from) : stdout.length
      return (end >= 0 ? stdout.slice(from, end) : stdout.slice(from)).trim()
    }

    let netJson = {}
    let selfJson = {}
    try { netJson = JSON.parse(extractSec('MESH_NET', 'MESH_SELF') || '{}') } catch {}
    try { selfJson = JSON.parse(extractSec('MESH_SELF', 'VPN_INFO') || '{}') } catch {}
    const vpnLine = extractSec('VPN_INFO', null)

    let coexistingVpn = null
    if (vpnLine && /InterfaceName:\s*tun0/i.test(vpnLine)) {
      const pkgM = /VPN:([A-Za-z0-9_.-]+)/.exec(vpnLine)
      const uidM = /OwnerUid:\s*(\d+)/.exec(vpnLine)
      const dnsMatches = Array.from(vpnLine.matchAll(/DnsAddresses:\s*\[([^\]]+)\]/g))
        .flatMap((m) => m[1].split(','))
        .map((x) => x.replace(/^\s*\/?/, '').trim())
        .filter((x) => /^\d+\.\d+\.\d+\.\d+$/.test(x))
      const routeMatches = Array.from(vpnLine.matchAll(/(\d+\.\d+\.\d+\.\d+\/\d+)\s*->\s*0\.0\.0\.0\s+tun0/g)).map((m) => m[1])
      coexistingVpn = {
        interface: 'tun0',
        packageName: pkgM ? pkgM[1] : '',
        ownerUid: uidM ? Number.parseInt(uidM[1], 10) : null,
        dnsServers: Array.from(new Set(dnsMatches)),
        routes: Array.from(new Set(routeMatches)),
      }
    }

    const reachable = Boolean(netJson && netJson.ok)
    const backupFile = this._meshBackupPath(s)
    const hasBackup = fs.existsSync(backupFile)
    const cfg = netJson.config || {}
    return {
      ok: true,
      serial: s,
      reachable,
      accountHandle: selfJson.account_handle || '',
      deviceName: selfJson.device_name || '',
      meshIp: selfJson.mesh_ip || '',
      selfNodeId: netJson.self_node_id || selfJson.node_id || '',
      effectiveExitNodeId: netJson.effective_exit_node_id || '',
      effectiveExitNodeName: netJson.effective_exit_node_name || '',
      tunExitActive: Boolean(netJson.tun_exit_active),
      tunExitError: netJson.tun_exit_error || '',
      bypassChinaIps: Boolean(cfg.bypass_china_ips),
      bypassLan: Boolean(cfg.bypass_lan),
      excludeRoutes: Array.isArray(cfg.exclude_routes) ? cfg.exclude_routes : [],
      availableExitNodes: Array.isArray(netJson.available_exit_nodes) ? netJson.available_exit_nodes : [],
      coexistingVpn,
      hasBackup,
    }
  }

  async configureMeshCapture(serial, { action = 'enable', hostNodeId = '', hostDeviceName = '本机' } = {}) {
    const s = validateSerial(serial)
    const act = String(action || 'enable').trim().toLowerCase()
    const status = await this.getPhoneMeshStatus(s)
    if (!status.reachable) {
      throw new Error('无法连接手机本地 astmora-server (127.0.0.1:8000)，请确认手机已启动 Astmora 服务且具备 Root 权限')
    }

    const backupFile = this._meshBackupPath(s)

    if (act === 'enable') {
      const targetId = String(hostNodeId || '').trim()
      if (!/^[0-9a-f]{16,128}$/i.test(targetId)) {
        throw new Error('无效的本机 Mesh Node ID')
      }
      const seesHost = status.availableExitNodes.some((n) => n.node_id === targetId)
      if (!seesHost) {
        const acctHint = status.accountHandle ? `（手机当前登录账号：${status.accountHandle}）` : ''
        throw new Error(`手机 Mesh 列表中未发现本机节点${acctHint}，请确认手机与电脑登录同一 Astmora 账号且本机已开启出口宣告`)
      }

      if (!fs.existsSync(backupFile)) {
        fs.mkdirSync(path.dirname(backupFile), { recursive: true })
        fs.writeFileSync(
          backupFile,
          JSON.stringify(
            {
              savedAt: Date.now(),
              exit_node_id: status.effectiveExitNodeId || null,
              tun_exit_enabled: status.tunExitActive,
              bypass_china_ips: status.bypassChinaIps,
              bypass_lan: status.bypassLan,
              exclude_routes: status.excludeRoutes,
            },
            null,
            2,
          ),
          'utf8',
        )
      }

      const excludeSet = new Set(status.excludeRoutes || [])
      let bypassVpnUid = null
      if (status.coexistingVpn) {
        for (const r of status.coexistingVpn.routes || []) {
          if (r !== '0.0.0.0/0') excludeSet.add(r)
        }
        for (const dns of status.coexistingVpn.dnsServers || []) {
          excludeSet.add(`${dns}/32`)
        }
        excludeSet.add('8.8.8.8/32')
        excludeSet.add('1.1.1.1/32')
        if (Number.isInteger(status.coexistingVpn.ownerUid) && status.coexistingVpn.ownerUid >= 10000) {
          bypassVpnUid = status.coexistingVpn.ownerUid
        }
      }

      const patchPayload = JSON.stringify({
        exit_node_id: targetId,
        tun_exit_enabled: true,
        bypass_china_ips: false,
        bypass_lan: true,
        exclude_routes: Array.from(excludeSet),
      })

      const applyScript = [
        'su -c \'sh\' <<\'__ASTMORA_MESH_ON_EOF__\'',
        'set -e',
        `curl -fsS --max-time 8 -X POST http://127.0.0.1:8000/api/mesh/network/exit -H "content-type: application/json" -d '${patchPayload.replace(/'/g, '')}' >/dev/null`,
        ...(bypassVpnUid !== null
          ? [
              'ip rule del pref 5020 2>/dev/null || true',
              `ip rule add pref 5020 uidrange ${bypassVpnUid}-${bypassVpnUid} goto 5200`,
            ]
          : []),
        '__ASTMORA_MESH_ON_EOF__',
      ].join('\n')

      await this.execAdb(['-s', s, 'shell', applyScript], 12000)
      const next = await this.getPhoneMeshStatus(s)
      return {
        ok: true,
        action: 'enable',
        phoneMesh: next,
        hint: `已将手机 Mesh 出口切至 ${hostDeviceName} 并开启 TUN 抓包${bypassVpnUid ? `（已自动放行共存 VPN ${status.coexistingVpn?.packageName || `UID ${bypassVpnUid}`} 防止 DNS 冲突）` : ''}。`,
      }
    }

    if (act === 'restore') {
      let backup = {
        exit_node_id: null,
        tun_exit_enabled: false,
        bypass_china_ips: true,
        bypass_lan: true,
        exclude_routes: [],
      }
      if (fs.existsSync(backupFile)) {
        try {
          backup = { ...backup, ...JSON.parse(fs.readFileSync(backupFile, 'utf8')) }
        } catch {
          // use safe default
        }
      }
      const patchPayload = JSON.stringify({
        ...(backup.exit_node_id ? { exit_node_id: backup.exit_node_id } : {}),
        tun_exit_enabled: Boolean(backup.tun_exit_enabled),
        bypass_china_ips: backup.bypass_china_ips !== false,
        bypass_lan: backup.bypass_lan !== false,
        exclude_routes: Array.isArray(backup.exclude_routes) ? backup.exclude_routes : [],
      })
      const restoreScript = [
        'su -c \'sh\' <<\'__ASTMORA_MESH_OFF_EOF__\'',
        'set -e',
        'ip rule del pref 5020 2>/dev/null || true',
        `curl -fsS --max-time 8 -X POST http://127.0.0.1:8000/api/mesh/network/exit -H "content-type: application/json" -d '${patchPayload.replace(/'/g, '')}' >/dev/null`,
        '__ASTMORA_MESH_OFF_EOF__',
      ].join('\n')

      await this.execAdb(['-s', s, 'shell', restoreScript], 12000)
      try { fs.unlinkSync(backupFile) } catch {}
      const next = await this.getPhoneMeshStatus(s)
      return {
        ok: true,
        action: 'restore',
        phoneMesh: next,
        hint: `已恢复手机原 Mesh 出口配置（出口：${next.effectiveExitNodeName || '默认'}，TUN：${next.tunExitActive ? '开启' : '关闭'}）。`,
      }
    }

    throw new Error(`不支持的 Mesh 操作: ${act}（仅支持 enable / restore）`)
  }

  async stopAll() {
    const serials = Array.from(this.activeSessions.keys())
    for (const s of serials) {
      await this.stopCapture(s).catch(() => {})
    }
  }
}
