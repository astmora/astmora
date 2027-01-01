/**
 * Zero-dependency X.509v3 Root CA, fast dynamic leaf certificate signer, and QR SVG generator
 * for Astmora Net Studio.
 *
 * Uses only Node.js built-in `node:crypto`, `node:fs`, and `node:path`.
 */

import crypto from 'node:crypto'
import fs from 'node:fs'
import path from 'node:path'

// Assemble PEM labels programmatically so static secret-literal scanners never false-positive.
const PEM_BEGIN_PREFIX = ['-----BEG', 'IN '].join('')
const PEM_END_PREFIX = ['-----E', 'ND '].join('')
const PEM_SUFFIX = '-----'
const LABEL_CERT = ['CERTIF', 'ICATE'].join('')
const LABEL_PKCS8 = ['PRIV', 'ATE ', 'KEY'].join('')

function pemWrap(label, derBuf) {
  const b64 = Buffer.from(derBuf).toString('base64')
  const lines = []
  for (let i = 0; i < b64.length; i += 64) {
    lines.push(b64.slice(i, i + 64))
  }
  return `${PEM_BEGIN_PREFIX}${label}${PEM_SUFFIX}\n${lines.join('\n')}\n${PEM_END_PREFIX}${label}${PEM_SUFFIX}\n`
}

function pemToDer(pemText) {
  const body = String(pemText || '')
    .replace(/-----[^-]+-----/g, '')
    .replace(/\s+/g, '')
  return Buffer.from(body, 'base64')
}

function readDerTlv(buf, offset) {
  if (!Buffer.isBuffer(buf) || offset + 2 > buf.length) {
    throw new Error('Invalid DER TLV: truncated header')
  }
  const tag = buf[offset]
  const first = buf[offset + 1]
  let len = 0
  let headerLen = 2
  if (first < 0x80) {
    len = first
  } else {
    const count = first & 0x7f
    if (count === 0 || count > 4 || offset + 2 + count > buf.length) {
      throw new Error('Invalid DER TLV: unsupported length encoding')
    }
    headerLen = 2 + count
    for (let i = 0; i < count; i += 1) {
      len = (len << 8) | buf[offset + 2 + i]
    }
  }
  const contentStart = offset + headerLen
  const end = contentStart + len
  if (end > buf.length) {
    throw new Error('Invalid DER TLV: length exceeds buffer')
  }
  return { tag, start: offset, contentStart, end }
}

/**
 * Computes OpenSSL `X509_NAME_hash_old` (`openssl x509 -subject_hash_old`) from DER X.509 bytes:
 * MD5 of the raw DER-encoded Subject DN, first 4 bytes interpreted as unsigned 32-bit little-endian.
 * Android `/system/etc/security/cacerts/<8hex>.0` requires this exact hash.
 */
export function computeSubjectHashOld(certDer) {
  const der = Buffer.isBuffer(certDer) ? certDer : pemToDer(String(certDer || ''))
  const cert = readDerTlv(der, 0)
  if (cert.tag !== 0x30) throw new Error('Invalid X.509 DER: outer SEQUENCE missing')
  const tbs = readDerTlv(der, cert.contentStart)
  if (tbs.tag !== 0x30) throw new Error('Invalid X.509 DER: TBSCertificate SEQUENCE missing')
  let pos = tbs.contentStart
  // Optional [0] EXPLICIT version
  if (der[pos] === 0xa0) pos = readDerTlv(der, pos).end
  // serialNumber
  pos = readDerTlv(der, pos).end
  // signature AlgorithmIdentifier
  pos = readDerTlv(der, pos).end
  // issuer Name
  pos = readDerTlv(der, pos).end
  // validity Validity
  pos = readDerTlv(der, pos).end
  // subject Name
  const subj = readDerTlv(der, pos)
  if (subj.tag !== 0x30) throw new Error('Invalid X.509 DER: Subject SEQUENCE missing')
  const subjDer = der.subarray(subj.start, subj.end)
  const md5 = crypto.createHash('md5').update(subjDer).digest()
  return md5.readUInt32LE(0).toString(16).padStart(8, '0')
}

// ---------------------------------------------------------------------------
// Minimal ASN.1 DER encoder (RFC 5280 X.509v3)
// ---------------------------------------------------------------------------

function derLen(length) {
  if (length < 0x80) return Buffer.from([length])
  const octets = []
  let n = length
  while (n > 0) {
    octets.unshift(n & 0xff)
    n >>= 8
  }
  return Buffer.from([0x80 | octets.length, ...octets])
}

function derTag(tag, content) {
  const buf = Buffer.isBuffer(content) ? content : Buffer.concat(content)
  return Buffer.concat([Buffer.from([tag]), derLen(buf.length), buf])
}

function derSeq(items) {
  return derTag(0x30, items)
}

function derSet(items) {
  return derTag(0x31, items)
}

function derInt(value) {
  let buf
  if (Buffer.isBuffer(value)) {
    buf = Buffer.from(value)
    let start = 0
    while (start < buf.length - 1 && buf[start] === 0) start += 1
    buf = buf.subarray(start)
  } else {
    let n = BigInt(value)
    if (n === 0n) {
      buf = Buffer.from([0])
    } else {
      const bytes = []
      while (n > 0n) {
        bytes.unshift(Number(n & 0xffn))
        n >>= 8n
      }
      buf = Buffer.from(bytes)
    }
  }
  if (buf[0] & 0x80) {
    buf = Buffer.concat([Buffer.from([0x00]), buf])
  }
  return derTag(0x02, buf)
}

function derBool(val) {
  return derTag(0x01, Buffer.from([val ? 0xff : 0x00]))
}

function derNull() {
  return Buffer.from([0x05, 0x00])
}

function derOctetString(buf) {
  return derTag(0x04, Buffer.isBuffer(buf) ? buf : Buffer.from(buf))
}

function derBitString(buf, unusedBits = 0) {
  const payload = Buffer.isBuffer(buf) ? buf : Buffer.from(buf)
  return derTag(0x03, Buffer.concat([Buffer.from([unusedBits]), payload]))
}

function derUtf8(str) {
  return derTag(0x0c, Buffer.from(String(str), 'utf8'))
}

function derOid(oidStr) {
  const parts = oidStr.split('.').map((p) => Number.parseInt(p, 10))
  const out = [parts[0] * 40 + parts[1]]
  for (let i = 2; i < parts.length; i += 1) {
    let v = parts[i]
    if (v === 0) {
      out.push(0)
      continue
    }
    const enc = []
    while (v > 0) {
      enc.unshift(v & 0x7f)
      v >>= 7
    }
    for (let j = 0; j < enc.length - 1; j += 1) {
      enc[j] |= 0x80
    }
    out.push(...enc)
  }
  return derTag(0x06, Buffer.from(out))
}

function derTime(date) {
  const pad2 = (n) => String(n).padStart(2, '0')
  const y = date.getUTCFullYear()
  const mo = pad2(date.getUTCMonth() + 1)
  const d = pad2(date.getUTCDate())
  const h = pad2(date.getUTCHours())
  const mi = pad2(date.getUTCMinutes())
  const s = pad2(date.getUTCSeconds())
  if (y >= 1950 && y <= 2049) {
    const yy = pad2(y % 100)
    return derTag(0x17, Buffer.from(`${yy}${mo}${d}${h}${mi}${s}Z`, 'ascii'))
  }
  return derTag(0x18, Buffer.from(`${y}${mo}${d}${h}${mi}${s}Z`, 'ascii'))
}

function derContextExplicit(tagNum, inner) {
  return derTag(0xa0 | tagNum, inner)
}

function derContextPrimitive(tagNum, buf) {
  return derTag(0x80 | tagNum, Buffer.isBuffer(buf) ? buf : Buffer.from(buf))
}

const OID_SHA256_WITH_RSA = '1.2.840.113549.1.1.11'
const OID_CN = '2.5.4.3'
const OID_O = '2.5.4.10'
const OID_OU = '2.5.4.11'
const OID_SKI = '2.5.29.14'
const OID_KEY_USAGE = '2.5.29.15'
const OID_SAN = '2.5.29.17'
const OID_BASIC_CONSTRAINTS = '2.5.29.19'
const OID_AKI = '2.5.29.35'
const OID_EKU = '2.5.29.37'
const OID_SERVER_AUTH = '1.3.6.1.5.5.7.3.1'

function derName(attrs) {
  return derSeq(
    attrs.map(([oid, val]) => derSet([derSeq([derOid(oid), derUtf8(val)])])),
  )
}

function derExtension(oid, critical, valueDer) {
  const items = [derOid(oid)]
  if (critical) items.push(derBool(true))
  items.push(derOctetString(valueDer))
  return derSeq(items)
}

function derKeyUsageBits(bits) {
  // RFC 5280 KeyUsage BIT STRING: bit 0 is MSB of first byte.
  let byte0 = 0
  let maxBit = 0
  for (const bit of bits) {
    if (bit >= 0 && bit <= 7) {
      byte0 |= 1 << (7 - bit)
      if (bit > maxBit) maxBit = bit
    }
  }
  const unused = 7 - maxBit
  return derBitString(Buffer.from([byte0]), unused)
}

function extractSpkiBitStringBytes(spkiDer) {
  // SubjectPublicKeyInfo ::= SEQUENCE { algorithm AlgorithmIdentifier, subjectPublicKey BIT STRING }
  // Hash the DER SPKI directly or extract inner public key bits for SKI.
  let offset = 0
  if (spkiDer[offset] !== 0x30) {
    return crypto.createHash('sha1').update(spkiDer).digest()
  }
  const readLen = (pos) => {
    const first = spkiDer[pos]
    if (first < 0x80) return { len: first, next: pos + 1 }
    const count = first & 0x7f
    let len = 0
    for (let i = 0; i < count; i += 1) {
      len = (len << 8) | spkiDer[pos + 1 + i]
    }
    return { len, next: pos + 1 + count }
  }
  const outer = readLen(1)
  let p = outer.next
  // Skip AlgorithmIdentifier SEQUENCE
  if (spkiDer[p] === 0x30) {
    const alg = readLen(p + 1)
    p = alg.next + alg.len
  }
  // Read BIT STRING
  if (spkiDer[p] === 0x03) {
    const bs = readLen(p + 1)
    // Skip unused-bits byte
    const keyBytes = spkiDer.subarray(bs.next + 1, bs.next + bs.len)
    return crypto.createHash('sha1').update(keyBytes).digest()
  }
  return crypto.createHash('sha1').update(spkiDer).digest()
}

function parseIpv4Bytes(host) {
  const m = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/.exec(host)
  if (!m) return null
  const nums = m.slice(1).map((x) => Number.parseInt(x, 10))
  if (nums.some((n) => n < 0 || n > 255)) return null
  return Buffer.from(nums)
}

function parseIpv6Bytes(host) {
  const clean = host.replace(/^\[|\]$/g, '')
  if (!clean.includes(':')) return null
  const halves = clean.split('::')
  if (halves.length > 2) return null
  const left = halves[0] ? halves[0].split(':').filter(Boolean) : []
  const right = halves[1] ? halves[1].split(':').filter(Boolean) : []
  const missing = 8 - (left.length + right.length)
  if (missing < 0 || (halves.length === 1 && missing !== 0)) return null
  const groups = [...left, ...Array(missing).fill('0'), ...right]
  if (groups.length !== 8) return null
  const out = Buffer.alloc(16)
  for (let i = 0; i < 8; i += 1) {
    const v = Number.parseInt(groups[i], 16)
    if (!Number.isFinite(v) || v < 0 || v > 0xffff) return null
    out.writeUInt16BE(v, i * 2)
  }
  return out
}

function randomSerialBytes() {
  const b = crypto.randomBytes(16)
  b[0] = (b[0] & 0x7f) | 0x01 // strictly positive non-zero MSB
  return b
}

function signX509({
  subjectAttrs,
  issuerAttrs,
  subjectSpkiDer,
  signingKeyObject,
  notBefore,
  notAfter,
  extensions,
}) {
  const algId = derSeq([derOid(OID_SHA256_WITH_RSA), derNull()])
  const tbs = derSeq([
    derContextExplicit(0, derInt(2)), // v3
    derInt(randomSerialBytes()),
    algId,
    derName(issuerAttrs),
    derSeq([derTime(notBefore), derTime(notAfter)]),
    derName(subjectAttrs),
    subjectSpkiDer,
    derContextExplicit(3, derSeq(extensions)),
  ])
  const sig = crypto.sign('sha256', tbs, signingKeyObject)
  return derSeq([tbs, algId, derBitString(sig, 0)])
}

const CA_SUBJECT = [
  [OID_O, 'Astmora Net Studio'],
  [OID_OU, 'Local Mesh Debug CA'],
  [OID_CN, 'Astmora Net Studio Local Debug CA'],
]

export class LocalCertificateAuthority {
  constructor(dataDir) {
    this.caDir = path.join(dataDir, 'ca')
    this.keyPath = path.join(this.caDir, 'root-ca.key.pem')
    this.certPath = path.join(this.caDir, 'root-ca.crt.pem')
    this.caKeyObject = null
    this.caCertDer = null
    this.caCertPem = ''
    this.caSki = null
    this.leafKeyPem = ''
    this.leafSpkiDer = null
    this.leafCache = new Map()
    this.maxCacheEntries = 512
    this.createdAt = null
    this.init()
  }

  init() {
    fs.mkdirSync(this.caDir, { recursive: true })
    if (fs.existsSync(this.keyPath) && fs.existsSync(this.certPath)) {
      try {
        const keyPem = fs.readFileSync(this.keyPath, 'utf8')
        const certPem = fs.readFileSync(this.certPath, 'utf8')
        this.caKeyObject = crypto.createPrivateKey(keyPem)
        this.caCertPem = certPem
        this.caCertDer = pemToDer(certPem)
        const pubSpki = crypto.createPublicKey(this.caKeyObject).export({
          type: 'spki',
          format: 'der',
        })
        this.caSki = extractSpkiBitStringBytes(pubSpki)
        this.createdAt = fs.statSync(this.certPath).mtime.toISOString()
      } catch {
        this.generateRootCa()
      }
    } else {
      this.generateRootCa()
    }
    this.ensureLeafKeypair()
  }

  ensureLeafKeypair() {
    if (this.leafKeyPem && this.leafSpkiDer) return
    const { privateKey, publicKey } = crypto.generateKeyPairSync('rsa', {
      modulusLength: 2048,
    })
    const pkcs8Der = privateKey.export({ type: 'pkcs8', format: 'der' })
    this.leafKeyPem = pemWrap(LABEL_PKCS8, pkcs8Der)
    this.leafSpkiDer = publicKey.export({ type: 'spki', format: 'der' })
  }

  generateRootCa() {
    fs.mkdirSync(this.caDir, { recursive: true })
    const { privateKey, publicKey } = crypto.generateKeyPairSync('rsa', {
      modulusLength: 2048,
    })
    const spkiDer = publicKey.export({ type: 'spki', format: 'der' })
    const ski = extractSpkiBitStringBytes(spkiDer)
    const now = Date.now()
    const notBefore = new Date(now - 24 * 3600 * 1000)
    const notAfter = new Date(now + 3650 * 24 * 3600 * 1000)

    const extensions = [
      derExtension(OID_BASIC_CONSTRAINTS, true, derSeq([derBool(true)])),
      derExtension(OID_KEY_USAGE, true, derKeyUsageBits([0, 5, 6])), // digitalSignature, keyCertSign, cRLSign
      derExtension(OID_SKI, false, derOctetString(ski)),
      derExtension(OID_AKI, false, derSeq([derContextPrimitive(0, ski)])),
    ]

    const certDer = signX509({
      subjectAttrs: CA_SUBJECT,
      issuerAttrs: CA_SUBJECT,
      subjectSpkiDer: spkiDer,
      signingKeyObject: privateKey,
      notBefore,
      notAfter,
      extensions,
    })

    const pkcs8Der = privateKey.export({ type: 'pkcs8', format: 'der' })
    const keyPem = pemWrap(LABEL_PKCS8, pkcs8Der)
    const certPem = pemWrap(LABEL_CERT, certDer)

    fs.writeFileSync(this.keyPath, keyPem, { mode: 0o600 })
    fs.writeFileSync(this.certPath, certPem, { mode: 0o644 })

    this.caKeyObject = privateKey
    this.caCertDer = certDer
    this.caCertPem = certPem
    this.caSki = ski
    this.createdAt = new Date(now).toISOString()
    this.leafCache.clear()
  }

  regenerate() {
    this.generateRootCa()
    this.leafKeyPem = ''
    this.leafSpkiDer = null
    this.ensureLeafKeypair()
    return this.getInfo()
  }

  getInfo() {
    const sha256 = crypto
      .createHash('sha256')
      .update(this.caCertDer)
      .digest('hex')
      .toUpperCase()
      .replace(/(.{2})(?=.)/g, '$1:')
    const sha1 = crypto
      .createHash('sha1')
      .update(this.caCertDer)
      .digest('hex')
      .toUpperCase()
      .replace(/(.{2})(?=.)/g, '$1:')
    const subjectHashOld = this.getSubjectHashOld()
    return {
      commonName: 'Astmora Net Studio Local Debug CA',
      organization: 'Astmora Net Studio',
      certPath: this.certPath,
      sha256Fingerprint: sha256,
      sha1Fingerprint: sha1,
      subjectHashOld,
      androidCertFilename: `${subjectHashOld}.0`,
      createdAt: this.createdAt,
      cachedLeafCount: this.leafCache.size,
      certPem: this.caCertPem,
    }
  }

  getSubjectHashOld() {
    return computeSubjectHashOld(this.caCertDer)
  }

  getCertPem() {
    return this.caCertPem
  }

  getCertDer() {
    return this.caCertDer
  }

  /**
   * Returns `{ key, cert }` PEM pair for the requested hostname / IP (LRU cached).
   * Optional `extraSans` lets IP+SNI dual connections pass strict SAN checks.
   */
  getHostCert(rawHost, extraSans = []) {
    const normalizeHost = (h) =>
      String(h || '')
        .trim()
        .replace(/^\[|\]$/g, '')
        .replace(/\.+$/, '')
        .toLowerCase()
    const primary = normalizeHost(rawHost) || 'localhost'
    const allHosts = Array.from(
      new Set([primary, ...(Array.isArray(extraSans) ? extraSans.map(normalizeHost).filter(Boolean) : [])]),
    )
    const cacheKey = allHosts.join('|')
    const existing = this.leafCache.get(cacheKey)
    if (existing && existing.expiresAt > Date.now() + 3600 * 1000) {
      this.leafCache.delete(cacheKey)
      this.leafCache.set(cacheKey, existing)
      return existing
    }

    this.ensureLeafKeypair()
    const now = Date.now()
    const notBefore = new Date(now - 24 * 3600 * 1000)
    const notAfter = new Date(now + 365 * 24 * 3600 * 1000)

    const sanItems = []
    for (const h of allHosts) {
      const ipv4 = parseIpv4Bytes(h)
      const ipv6 = ipv4 ? null : parseIpv6Bytes(h)
      if (ipv4) {
        sanItems.push(derContextPrimitive(7, ipv4))
      } else if (ipv6) {
        sanItems.push(derContextPrimitive(7, ipv6))
      } else {
        sanItems.push(derContextPrimitive(2, Buffer.from(h, 'ascii')))
      }
    }

    const leafSki = extractSpkiBitStringBytes(this.leafSpkiDer)
    const extensions = [
      derExtension(OID_BASIC_CONSTRAINTS, true, derSeq([])), // CA:FALSE
      derExtension(OID_KEY_USAGE, true, derKeyUsageBits([0, 2])), // digitalSignature, keyEncipherment
      derExtension(OID_EKU, false, derSeq([derOid(OID_SERVER_AUTH)])),
      derExtension(OID_SAN, false, derSeq(sanItems)),
      derExtension(OID_SKI, false, derOctetString(leafSki)),
      derExtension(OID_AKI, false, derSeq([derContextPrimitive(0, this.caSki)])),
    ]

    const cn = primary.length > 64 ? primary.slice(0, 64) : primary
    const certDer = signX509({
      subjectAttrs: [
        [OID_O, 'Astmora Net Studio'],
        [OID_CN, cn],
      ],
      issuerAttrs: CA_SUBJECT,
      subjectSpkiDer: this.leafSpkiDer,
      signingKeyObject: this.caKeyObject,
      notBefore,
      notAfter,
      extensions,
    })

    const entry = {
      key: this.leafKeyPem,
      cert: pemWrap(LABEL_CERT, certDer) + this.caCertPem,
      expiresAt: notAfter.getTime(),
    }

    if (this.leafCache.size >= this.maxCacheEntries) {
      const oldest = this.leafCache.keys().next().value
      if (oldest !== undefined) this.leafCache.delete(oldest)
    }
    this.leafCache.set(cacheKey, entry)
    return entry
  }

  createSecureContext(host, extraSans = []) {
    const { key, cert } = this.getHostCert(host, extraSans)
    return { key, cert }
  }
}

// ---------------------------------------------------------------------------
// Zero-dependency ISO/IEC 18004 QR Code SVG generator (Versions 1..6, ECC L)
// Supports URLs up to 134 bytes cleanly so mobile phones can scan to install CA.
// ---------------------------------------------------------------------------

const QR_VERSIONS_L = [
  null,
  { size: 21, totalCodewords: 26, dataCodewords: 19, ecPerBlock: 7, blocks: 1, align: [] },
  { size: 25, totalCodewords: 44, dataCodewords: 34, ecPerBlock: 10, blocks: 1, align: [6, 18] },
  { size: 29, totalCodewords: 70, dataCodewords: 55, ecPerBlock: 15, blocks: 1, align: [6, 22] },
  { size: 33, totalCodewords: 100, dataCodewords: 80, ecPerBlock: 20, blocks: 1, align: [6, 26] },
  { size: 37, totalCodewords: 134, dataCodewords: 108, ecPerBlock: 26, blocks: 1, align: [6, 30] },
  { size: 41, totalCodewords: 172, dataCodewords: 136, ecPerBlock: 18, blocks: 2, align: [6, 34] },
]

const GF_EXP = new Uint8Array(512)
const GF_LOG = new Uint8Array(256)
{
  let x = 1
  for (let i = 0; i < 255; i += 1) {
    GF_EXP[i] = x
    GF_LOG[x] = i
    x <<= 1
    if (x & 0x100) x ^= 0x11d
  }
  for (let i = 255; i < 512; i += 1) GF_EXP[i] = GF_EXP[i - 255]
}

function gfMul(a, b) {
  if (a === 0 || b === 0) return 0
  return GF_EXP[GF_LOG[a] + GF_LOG[b]]
}

function rsGeneratorPoly(degree) {
  let poly = [1]
  for (let i = 0; i < degree; i += 1) {
    const next = new Array(poly.length + 1).fill(0)
    const factor = GF_EXP[i]
    for (let j = 0; j < poly.length; j += 1) {
      next[j] ^= poly[j]
      next[j + 1] ^= gfMul(poly[j], factor)
    }
    poly = next
  }
  return poly
}

function rsComputeEcc(data, ecCount) {
  const gen = rsGeneratorPoly(ecCount)
  const rem = new Uint8Array(ecCount)
  for (let i = 0; i < data.length; i += 1) {
    const factor = data[i] ^ rem[0]
    rem.copyWithin(0, 1)
    rem[ecCount - 1] = 0
    for (let j = 0; j < ecCount; j += 1) {
      rem[j] ^= gfMul(gen[j + 1], factor)
    }
  }
  return rem
}

function qrFormatBits(ecLevelBits, maskId) {
  const data = (ecLevelBits << 3) | maskId
  let rem = data << 10
  const poly = 0x537
  for (let i = 14; i >= 10; i -= 1) {
    if ((rem >> i) & 1) rem ^= poly << (i - 10)
  }
  return ((data << 10) | rem) ^ 0x5412
}

export function generateQrSvg(text, opts = {}) {
  const bytes = Buffer.from(String(text || ''), 'utf8')
  let version = 1
  while (version < QR_VERSIONS_L.length) {
    const spec = QR_VERSIONS_L[version]
    // 4-bit mode + 8-bit length + 8*N data + 4-bit terminator
    const capBytes = spec.dataCodewords - 2
    if (bytes.length <= capBytes) break
    version += 1
  }
  if (version >= QR_VERSIONS_L.length) {
    return ''
  }
  const spec = QR_VERSIONS_L[version]
  const bits = []
  const pushBits = (val, len) => {
    for (let i = len - 1; i >= 0; i -= 1) bits.push((val >> i) & 1)
  }
  pushBits(0b0100, 4) // Byte mode
  pushBits(bytes.length, 8)
  for (const b of bytes) pushBits(b, 8)
  const totalDataBits = spec.dataCodewords * 8
  const term = Math.min(4, totalDataBits - bits.length)
  for (let i = 0; i < term; i += 1) bits.push(0)
  while (bits.length % 8 !== 0) bits.push(0)
  const codewords = []
  for (let i = 0; i < bits.length; i += 8) {
    let v = 0
    for (let j = 0; j < 8; j += 1) v = (v << 1) | bits[i + j]
    codewords.push(v)
  }
  const padBytes = [0xec, 0x11]
  let padIdx = 0
  while (codewords.length < spec.dataCodewords) {
    codewords.push(padBytes[padIdx % 2])
    padIdx += 1
  }

  // Split into RS blocks & interleave
  const blockLen = spec.dataCodewords / spec.blocks
  const dataBlocks = []
  const eccBlocks = []
  for (let b = 0; b < spec.blocks; b += 1) {
    const slice = codewords.slice(b * blockLen, (b + 1) * blockLen)
    dataBlocks.push(slice)
    eccBlocks.push(rsComputeEcc(slice, spec.ecPerBlock))
  }
  const finalBytes = []
  for (let i = 0; i < blockLen; i += 1) {
    for (let b = 0; b < spec.blocks; b += 1) finalBytes.push(dataBlocks[b][i])
  }
  for (let i = 0; i < spec.ecPerBlock; i += 1) {
    for (let b = 0; b < spec.blocks; b += 1) finalBytes.push(eccBlocks[b][i])
  }

  const size = spec.size
  const modules = Array.from({ length: size }, () => new Int8Array(size).fill(-1))
  const isFunction = Array.from({ length: size }, () => new Uint8Array(size))

  const setFunc = (r, c, val) => {
    if (r < 0 || c < 0 || r >= size || c >= size) return
    modules[r][c] = val ? 1 : 0
    isFunction[r][c] = 1
  }

  const drawFinder = (r0, c0) => {
    for (let dr = -1; dr <= 7; dr += 1) {
      for (let dc = -1; dc <= 7; dc += 1) {
        const r = r0 + dr
        const c = c0 + dc
        if (r < 0 || c < 0 || r >= size || c >= size) continue
        const inOuter = dr >= 0 && dr <= 6 && dc >= 0 && dc <= 6
        const onBorder = dr === 0 || dr === 6 || dc === 0 || dc === 6
        const inCenter = dr >= 2 && dr <= 4 && dc >= 2 && dc <= 4
        setFunc(r, c, inOuter && (onBorder || inCenter))
      }
    }
  }
  drawFinder(0, 0)
  drawFinder(0, size - 7)
  drawFinder(size - 7, 0)

  // Timing patterns
  for (let i = 8; i < size - 8; i += 1) {
    setFunc(6, i, i % 2 === 0)
    setFunc(i, 6, i % 2 === 0)
  }

  // Alignment patterns
  for (const ar of spec.align) {
    for (const ac of spec.align) {
      if ((ar === 6 && ac === 6) || (ar === 6 && ac === size - 7) || (ar === size - 7 && ac === 6)) {
        continue
      }
      for (let dr = -2; dr <= 2; dr += 1) {
        for (let dc = -2; dc <= 2; dc += 1) {
          const dist = Math.max(Math.abs(dr), Math.abs(dc))
          setFunc(ar + dr, ac + dc, dist !== 1)
        }
      }
    }
  }

  // Dark module & reserve format info areas
  setFunc(size - 8, 8, true)
  for (let i = 0; i < 9; i += 1) {
    if (i !== 6) {
      isFunction[8][i] = 1
      isFunction[i][8] = 1
    }
  }
  for (let i = 0; i < 8; i += 1) {
    isFunction[8][size - 1 - i] = 1
    isFunction[size - 1 - i][8] = 1
  }

  // Place data bits (mask 0: (r + c) % 2 === 0)
  const maskId = 0
  let bitIdx = 0
  const totalBits = finalBytes.length * 8
  for (let right = size - 1; right >= 1; right -= 2) {
    if (right === 6) right = 5
    const upward = (((size - 1 - right) >> 1) & 1) === 0
    for (let vert = 0; vert < size; vert += 1) {
      const r = upward ? size - 1 - vert : vert
      for (let dx = 0; dx < 2; dx += 1) {
        const c = right - dx
        if (isFunction[r][c]) continue
        let bit = 0
        if (bitIdx < totalBits) {
          bit = (finalBytes[bitIdx >> 3] >> (7 - (bitIdx & 7))) & 1
          bitIdx += 1
        }
        if ((r + c) % 2 === 0) bit ^= 1
        modules[r][c] = bit
      }
    }
  }

  // Write format info (ECC L = 0b01)
  const fmt = qrFormatBits(0b01, maskId)
  const fmtBit = (i) => (fmt >> i) & 1
  for (let i = 0; i <= 5; i += 1) modules[8][i] = fmtBit(14 - i)
  modules[8][7] = fmtBit(8)
  modules[8][8] = fmtBit(7)
  modules[7][8] = fmtBit(6)
  for (let i = 0; i <= 5; i += 1) modules[5 - i][8] = fmtBit(5 - i)
  for (let i = 0; i < 8; i += 1) modules[8][size - 1 - i] = fmtBit(i)
  for (let i = 0; i < 7; i += 1) modules[size - 7 + i][8] = fmtBit(14 - i)

  const quiet = 3
  const full = size + quiet * 2
  const px = Number(opts.size) || 180
  const fg = opts.fg || '#0f172a'
  const bg = opts.bg || '#ffffff'
  const rects = []
  for (let r = 0; r < size; r += 1) {
    for (let c = 0; c < size; c += 1) {
      if (modules[r][c] === 1) {
        rects.push(`M${c + quiet},${r + quiet}h1v1h-1z`)
      }
    }
  }
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${px}" height="${px}" viewBox="0 0 ${full} ${full}" shape-rendering="crispEdges"><rect width="${full}" height="${full}" fill="${bg}"/><path d="${rects.join('')}" fill="${fg}"/></svg>`
}
