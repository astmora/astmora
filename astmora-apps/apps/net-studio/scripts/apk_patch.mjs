/**
 * Zero-dependency Android APK Debug-Patch Pipeline for Astmora Net Studio.
 *
 * Patches an Android APK (or split APK set pulled from ADB) for non-root HTTPS capture:
 * 1. Injects a clean `network_security_config.xml` trusting `system`, `user`, and (optionally)
 *    the current Net Studio Root CA embedded directly as `@raw/astmora_net_studio_ca` — so even
 *    on an unrooted Android 7–17 phone without manually installing a user CA, HTTPS works out of
 *    the box, while stripping any existing `<pin-set>` certificate pins.
 * 2. Patches binary `resources.arsc` (by appending isolated new type chunks — zero mutation of
 *    existing sparse/compact/obfuscated resource types) and binary `AndroidManifest.xml` (AXML)
 *    to wire `android:networkSecurityConfig`, optional `android:usesCleartextTraffic="true"`,
 *    and optional `android:debuggable="true"`.
 * 3. Rebuilds the APK ZIP by copying untouched entries verbatim (no recompression of `.dex`/`.so`),
 *    keeping `resources.arsc` uncompressed (`STORED`) as required on Android 11+, strips old
 *    `META-INF` signatures, runs `zipalign` (with 16 KB `.so` page alignment when supported), and
 *    signs with a persistent local debug keystore via `apksigner` (v1/v2/v3).
 */

import { execFile } from 'node:child_process'
import crypto from 'node:crypto'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import zlib from 'node:zlib'

import { validatePackageName, validateSerial } from './adb.mjs'

// ---------------------------------------------------------------------------
// Constants (AOSP ResourceTypes.h)
// ---------------------------------------------------------------------------

const RES_STRING_POOL_TYPE = 0x0001
const RES_TABLE_TYPE = 0x0002
const RES_XML_TYPE = 0x0003
const RES_XML_START_NAMESPACE_TYPE = 0x0100
const RES_XML_END_NAMESPACE_TYPE = 0x0101
const RES_XML_START_ELEMENT_TYPE = 0x0102
const RES_XML_END_ELEMENT_TYPE = 0x0103
const RES_XML_RESOURCE_MAP_TYPE = 0x0180
const RES_TABLE_PACKAGE_TYPE = 0x0200
const RES_TABLE_TYPE_TYPE = 0x0201
const RES_TABLE_TYPE_SPEC_TYPE = 0x0202

const STRING_POOL_SORTED_FLAG = 0x00000001
const STRING_POOL_UTF8_FLAG = 0x00000100

const TYPE_REFERENCE = 0x01
const TYPE_STRING = 0x03
const TYPE_INT_DEC = 0x10
const TYPE_INT_BOOLEAN = 0x12

const ANDROID_NS_URI = 'http://schemas.android.com/apk/res/android'
const ATTR_DEBUGGABLE = 0x0101000f
const ATTR_MIN_SDK_VERSION = 0x0101020c
const ATTR_VERSION_CODE = 0x0101021b
const ATTR_VERSION_NAME = 0x0101021c
const ATTR_TARGET_SDK_VERSION = 0x01010270
const ATTR_USES_CLEARTEXT_TRAFFIC = 0x010104ec
const ATTR_NETWORK_SECURITY_CONFIG = 0x01010527

const PATCHED_NSC_PATH = 'res/xml/astmora_net_studio_nsc.xml'
const PATCHED_NSC_KEY = 'astmora_net_studio_nsc'
const PATCHED_CA_PATH = 'res/raw/astmora_net_studio_ca.pem'
const PATCHED_CA_KEY = 'astmora_net_studio_ca'

const KEYSTORE_ALIAS = 'astmora-debug'
const KEYSTORE_PASS = 'astmora-debug-key'

// ---------------------------------------------------------------------------
// CRC-32 (IEEE 802.3)
// ---------------------------------------------------------------------------

const CRC32_TABLE = (() => {
  const tbl = new Uint32Array(256)
  for (let i = 0; i < 256; i += 1) {
    let c = i
    for (let k = 0; k < 8; k += 1) {
      c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1
    }
    tbl[i] = c >>> 0
  }
  return tbl
})()

function crc32(buf) {
  let c = 0xffffffff
  for (let i = 0; i < buf.length; i += 1) {
    c = CRC32_TABLE[(c ^ buf[i]) & 0xff] ^ (c >>> 8)
  }
  return (c ^ 0xffffffff) >>> 0
}

function pad4(buf) {
  const rem = buf.length & 3
  if (rem === 0) return buf
  return Buffer.concat([buf, Buffer.alloc(4 - rem)])
}

// ---------------------------------------------------------------------------
// Pure-Node Fast ZIP Reader / Writer (zero-recompression passthrough)
// ---------------------------------------------------------------------------

const ZIP_LOCAL_SIG = 0x04034b50
const ZIP_CD_SIG = 0x02014b50
const ZIP_EOCD_SIG = 0x06054b50

function isSignatureEntry(name) {
  const upper = String(name || '').toUpperCase()
  if (!upper.startsWith('META-INF/')) return false
  const rest = upper.slice('META-INF/'.length)
  if (!rest || rest.includes('/')) return false
  return (
    rest === 'MANIFEST.MF' ||
    rest.endsWith('.SF') ||
    rest.endsWith('.RSA') ||
    rest.endsWith('.DSA') ||
    rest.endsWith('.EC') ||
    rest.startsWith('SIG-')
  )
}

export function readZipEntries(buf) {
  if (!Buffer.isBuffer(buf) || buf.length < 22) {
    throw new Error('无效的 APK/ZIP 文件（文件过小）')
  }
  const minPos = Math.max(0, buf.length - 65557)
  let eocdPos = -1
  for (let i = buf.length - 22; i >= minPos; i -= 1) {
    if (buf.readUInt32LE(i) === ZIP_EOCD_SIG) {
      const commentLen = buf.readUInt16LE(i + 20)
      if (i + 22 + commentLen === buf.length) {
        eocdPos = i
        break
      }
    }
  }
  if (eocdPos < 0) {
    throw new Error('无效的 APK/ZIP 文件（未找到 End of Central Directory）')
  }

  const totalEntries = buf.readUInt16LE(eocdPos + 10)
  const cdSize = buf.readUInt32LE(eocdPos + 12)
  const cdOffset = buf.readUInt32LE(eocdPos + 16)
  if (cdOffset + cdSize > buf.length) {
    throw new Error('无效的 APK/ZIP 文件（Central Directory 越界）')
  }

  const entries = []
  let pos = cdOffset
  for (let i = 0; i < totalEntries; i += 1) {
    if (pos + 46 > buf.length || buf.readUInt32LE(pos) !== ZIP_CD_SIG) {
      throw new Error(`无效的 ZIP Central Directory 条目 #${i}`)
    }
    const versionMadeBy = buf.readUInt16LE(pos + 4)
    const versionNeeded = buf.readUInt16LE(pos + 6)
    const flags = buf.readUInt16LE(pos + 8)
    const method = buf.readUInt16LE(pos + 10)
    const dosTime = buf.readUInt16LE(pos + 12)
    const dosDate = buf.readUInt16LE(pos + 14)
    const entryCrc = buf.readUInt32LE(pos + 16)
    let compressedSize = buf.readUInt32LE(pos + 20)
    let uncompressedSize = buf.readUInt32LE(pos + 24)
    const nameLen = buf.readUInt16LE(pos + 28)
    const extraLen = buf.readUInt16LE(pos + 30)
    const commentLen = buf.readUInt16LE(pos + 32)
    const internalAttr = buf.readUInt16LE(pos + 36)
    const externalAttr = buf.readUInt32LE(pos + 38)
    let localHeaderOffset = buf.readUInt32LE(pos + 42)

    const name = buf.subarray(pos + 46, pos + 46 + nameLen).toString('utf8')
    const extra = buf.subarray(pos + 46 + nameLen, pos + 46 + nameLen + extraLen)

    // Handle ZIP64 extra field if any size/offset is 0xFFFFFFFF
    if (
      compressedSize === 0xffffffff ||
      uncompressedSize === 0xffffffff ||
      localHeaderOffset === 0xffffffff
    ) {
      let ep = 0
      while (ep + 4 <= extra.length) {
        const headerId = extra.readUInt16LE(ep)
        const dataSize = extra.readUInt16LE(ep + 2)
        ep += 4
        if (headerId === 0x0001) {
          let z = ep
          if (uncompressedSize === 0xffffffff && z + 8 <= ep + dataSize) {
            uncompressedSize = Number(extra.readBigUInt64LE(z))
            z += 8
          }
          if (compressedSize === 0xffffffff && z + 8 <= ep + dataSize) {
            compressedSize = Number(extra.readBigUInt64LE(z))
            z += 8
          }
          if (localHeaderOffset === 0xffffffff && z + 8 <= ep + dataSize) {
            localHeaderOffset = Number(extra.readBigUInt64LE(z))
          }
          break
        }
        ep += dataSize
      }
    }

    if (localHeaderOffset + 30 > buf.length || buf.readUInt32LE(localHeaderOffset) !== ZIP_LOCAL_SIG) {
      throw new Error(`无效的 ZIP Local Header: ${name}`)
    }
    const localNameLen = buf.readUInt16LE(localHeaderOffset + 26)
    const localExtraLen = buf.readUInt16LE(localHeaderOffset + 28)
    const dataStart = localHeaderOffset + 30 + localNameLen + localExtraLen
    const dataEnd = dataStart + compressedSize
    if (dataEnd > buf.length) {
      throw new Error(`ZIP 条目数据越界: ${name}`)
    }

    entries.push({
      name,
      versionMadeBy,
      versionNeeded: Math.max(versionNeeded, 20),
      flags: flags & ~0x0008, // clear data-descriptor bit; we always write exact sizes in LFH
      method,
      dosTime,
      dosDate,
      crc32: entryCrc,
      compressedSize,
      uncompressedSize,
      internalAttr,
      externalAttr,
      compressedData: buf.subarray(dataStart, dataEnd),
    })

    pos += 46 + nameLen + extraLen + commentLen
  }

  return entries
}

export function extractZipEntryData(entry) {
  if (entry.method === 0) return Buffer.from(entry.compressedData)
  if (entry.method === 8) return zlib.inflateRawSync(entry.compressedData)
  throw new Error(`不支持的 ZIP 压缩方式 (${entry.method}): ${entry.name}`)
}

export function makeZipEntry(name, rawBuf, { store = false } = {}) {
  const data = Buffer.isBuffer(rawBuf) ? rawBuf : Buffer.from(rawBuf)
  const method = store ? 0 : 8
  const compressedData = store ? data : zlib.deflateRawSync(data, { level: 6 })
  return {
    name,
    versionMadeBy: 20,
    versionNeeded: 20,
    flags: 0x0800, // UTF-8 filename
    method,
    dosTime: 0,
    dosDate: 0x5421, // 2022-01-01 deterministic DOS date
    crc32: crc32(data),
    compressedSize: compressedData.length,
    uncompressedSize: data.length,
    internalAttr: 0,
    externalAttr: 0,
    compressedData,
  }
}

export function writeZipBuffer(entries) {
  const parts = []
  const cdParts = []
  let offset = 0

  for (const e of entries) {
    const nameBuf = Buffer.from(e.name, 'utf8')
    const lfh = Buffer.alloc(30)
    lfh.writeUInt32LE(ZIP_LOCAL_SIG, 0)
    lfh.writeUInt16LE(e.versionNeeded || 20, 4)
    lfh.writeUInt16LE((e.flags || 0) & ~0x0008, 6)
    lfh.writeUInt16LE(e.method, 8)
    lfh.writeUInt16LE(e.dosTime || 0, 10)
    lfh.writeUInt16LE(e.dosDate || 0x5421, 12)
    lfh.writeUInt32LE(e.crc32 >>> 0, 14)
    lfh.writeUInt32LE(e.compressedSize >>> 0, 18)
    lfh.writeUInt32LE(e.uncompressedSize >>> 0, 22)
    lfh.writeUInt16LE(nameBuf.length, 26)
    lfh.writeUInt16LE(0, 28)

    parts.push(lfh, nameBuf, e.compressedData)

    const cd = Buffer.alloc(46)
    cd.writeUInt32LE(ZIP_CD_SIG, 0)
    cd.writeUInt16LE(e.versionMadeBy || 20, 4)
    cd.writeUInt16LE(e.versionNeeded || 20, 6)
    cd.writeUInt16LE((e.flags || 0) & ~0x0008, 8)
    cd.writeUInt16LE(e.method, 10)
    cd.writeUInt16LE(e.dosTime || 0, 12)
    cd.writeUInt16LE(e.dosDate || 0x5421, 14)
    cd.writeUInt32LE(e.crc32 >>> 0, 16)
    cd.writeUInt32LE(e.compressedSize >>> 0, 20)
    cd.writeUInt32LE(e.uncompressedSize >>> 0, 24)
    cd.writeUInt16LE(nameBuf.length, 28)
    cd.writeUInt16LE(0, 30)
    cd.writeUInt16LE(0, 32)
    cd.writeUInt16LE(0, 34)
    cd.writeUInt16LE(e.internalAttr || 0, 36)
    cd.writeUInt32LE(e.externalAttr || 0, 38)
    cd.writeUInt32LE(offset >>> 0, 42)
    cdParts.push(cd, nameBuf)

    offset += 30 + nameBuf.length + e.compressedData.length
  }

  const cdBuf = Buffer.concat(cdParts)
  const eocd = Buffer.alloc(22)
  eocd.writeUInt32LE(ZIP_EOCD_SIG, 0)
  eocd.writeUInt16LE(0, 4)
  eocd.writeUInt16LE(0, 6)
  eocd.writeUInt16LE(entries.length & 0xffff, 8)
  eocd.writeUInt16LE(entries.length & 0xffff, 10)
  eocd.writeUInt32LE(cdBuf.length >>> 0, 12)
  eocd.writeUInt32LE(offset >>> 0, 16)
  eocd.writeUInt16LE(0, 20)

  return Buffer.concat([...parts, cdBuf, eocd])
}

// ---------------------------------------------------------------------------
// Android ResStringPool Reader & Appender (UTF-8 & UTF-16LE lossless)
// ---------------------------------------------------------------------------

function readUtf8PoolLength(buf, offset) {
  const b0 = buf[offset]
  if ((b0 & 0x80) === 0) return { len: b0, bytes: 1 }
  return { len: ((b0 & 0x7f) << 8) | buf[offset + 1], bytes: 2 }
}

function writeUtf8PoolLength(len) {
  if (len < 0x80) return Buffer.from([len])
  return Buffer.from([((len >> 8) & 0x7f) | 0x80, len & 0xff])
}

function readUtf16PoolLength(buf, offset) {
  const u0 = buf.readUInt16LE(offset)
  if ((u0 & 0x8000) === 0) return { len: u0, bytes: 2 }
  const u1 = buf.readUInt16LE(offset + 2)
  return { len: ((u0 & 0x7fff) << 16) | u1, bytes: 4 }
}

function encodePoolString(str, isUtf8) {
  const text = String(str)
  if (isUtf8) {
    const utf8 = Buffer.from(text, 'utf8')
    return Buffer.concat([
      writeUtf8PoolLength(text.length),
      writeUtf8PoolLength(utf8.length),
      utf8,
      Buffer.from([0x00]),
    ])
  }
  const lenPrefix =
    text.length < 0x8000
      ? (() => {
          const b = Buffer.alloc(2)
          b.writeUInt16LE(text.length, 0)
          return b
        })()
      : (() => {
          const b = Buffer.alloc(4)
          b.writeUInt16LE(((text.length >> 16) & 0x7fff) | 0x8000, 0)
          b.writeUInt16LE(text.length & 0xffff, 2)
          return b
        })()
  return Buffer.concat([lenPrefix, Buffer.from(text, 'utf16le'), Buffer.from([0x00, 0x00])])
}

export function parseStringPool(chunkBuf) {
  const type = chunkBuf.readUInt16LE(0)
  const headerSize = chunkBuf.readUInt16LE(2)
  const size = chunkBuf.readUInt32LE(4)
  if (type !== RES_STRING_POOL_TYPE || headerSize < 28 || size > chunkBuf.length) {
    throw new Error('无效的 Android ResStringPool 块')
  }
  const stringCount = chunkBuf.readUInt32LE(8)
  const styleCount = chunkBuf.readUInt32LE(12)
  const flags = chunkBuf.readUInt32LE(16)
  const stringsStart = chunkBuf.readUInt32LE(20)
  const stylesStart = chunkBuf.readUInt32LE(24)
  const isUtf8 = Boolean(flags & STRING_POOL_UTF8_FLAG)

  const offsets = new Array(stringCount)
  for (let i = 0; i < stringCount; i += 1) {
    offsets[i] = chunkBuf.readUInt32LE(headerSize + i * 4)
  }

  const strings = new Array(stringCount)
  for (let i = 0; i < stringCount; i += 1) {
    let p = stringsStart + offsets[i]
    if (isUtf8) {
      const charLen = readUtf8PoolLength(chunkBuf, p)
      p += charLen.bytes
      const byteLen = readUtf8PoolLength(chunkBuf, p)
      p += byteLen.bytes
      strings[i] = chunkBuf.subarray(p, p + byteLen.len).toString('utf8')
    } else {
      const charLen = readUtf16PoolLength(chunkBuf, p)
      p += charLen.bytes
      strings[i] = chunkBuf.subarray(p, p + charLen.len * 2).toString('utf16le')
    }
  }

  return {
    headerSize,
    size,
    stringCount,
    styleCount,
    flags,
    isUtf8,
    stringsStart,
    stylesStart,
    offsets,
    strings,
  }
}

/**
 * Losslessly appends `extraStrings` to the end of an existing ResStringPool chunk.
 * Existing string bytes, indices, and style spans remain completely untouched.
 */
export function appendStringsToPool(chunkBuf, extraStrings) {
  if (!extraStrings || extraStrings.length === 0) return chunkBuf
  const info = parseStringPool(chunkBuf)
  const oldHeader = chunkBuf.subarray(0, info.headerSize)
  const oldStringOffsetsBuf = chunkBuf.subarray(info.headerSize, info.headerSize + info.stringCount * 4)
  const oldStyleOffsetsBuf =
    info.styleCount > 0
      ? chunkBuf.subarray(
          info.headerSize + info.stringCount * 4,
          info.headerSize + (info.stringCount + info.styleCount) * 4,
        )
      : Buffer.alloc(0)

  const hasStyles = info.styleCount > 0 && info.stylesStart > 0
  const oldStringDataEnd = hasStyles ? info.stylesStart : info.size
  const oldStringData =
    info.stringCount > 0 && info.stringsStart > 0 && oldStringDataEnd >= info.stringsStart
      ? chunkBuf.subarray(info.stringsStart, oldStringDataEnd)
      : Buffer.alloc(0)
  const oldStyleData = hasStyles ? chunkBuf.subarray(info.stylesStart, info.size) : Buffer.alloc(0)

  const newOffsetsBuf = Buffer.alloc(extraStrings.length * 4)
  const newEncodedChunks = []
  let cursor = oldStringData.length
  for (let i = 0; i < extraStrings.length; i += 1) {
    newOffsetsBuf.writeUInt32LE(cursor >>> 0, i * 4)
    const enc = encodePoolString(extraStrings[i], info.isUtf8)
    newEncodedChunks.push(enc)
    cursor += enc.length
  }

  const combinedStringData = pad4(Buffer.concat([oldStringData, ...newEncodedChunks]))
  const newStringCount = info.stringCount + extraStrings.length
  const newStringsStart = info.headerSize + (newStringCount + info.styleCount) * 4
  const newStylesStart = hasStyles ? newStringsStart + combinedStringData.length : 0
  const combinedStyleData = hasStyles ? pad4(oldStyleData) : Buffer.alloc(0)
  const newSize = newStringsStart + combinedStringData.length + combinedStyleData.length

  const newHeader = Buffer.from(oldHeader)
  newHeader.writeUInt16LE(RES_STRING_POOL_TYPE, 0)
  newHeader.writeUInt16LE(info.headerSize, 2)
  newHeader.writeUInt32LE(newSize >>> 0, 4)
  newHeader.writeUInt32LE(newStringCount >>> 0, 8)
  newHeader.writeUInt32LE(info.styleCount >>> 0, 12)
  // Appending breaks alphabetical sort order if SORTED_FLAG was set.
  newHeader.writeUInt32LE((info.flags & ~STRING_POOL_SORTED_FLAG) >>> 0, 16)
  newHeader.writeUInt32LE(newStringsStart >>> 0, 20)
  newHeader.writeUInt32LE(newStylesStart >>> 0, 24)

  return Buffer.concat([
    newHeader,
    oldStringOffsetsBuf,
    newOffsetsBuf,
    oldStyleOffsetsBuf,
    combinedStringData,
    combinedStyleData,
  ])
}

function buildFreshUtf8StringPool(strings) {
  const headerSize = 28
  const offsetsBuf = Buffer.alloc(strings.length * 4)
  const dataParts = []
  let cursor = 0
  for (let i = 0; i < strings.length; i += 1) {
    offsetsBuf.writeUInt32LE(cursor >>> 0, i * 4)
    const enc = encodePoolString(strings[i], true)
    dataParts.push(enc)
    cursor += enc.length
  }
  const stringData = pad4(Buffer.concat(dataParts))
  const stringsStart = headerSize + strings.length * 4
  const totalSize = stringsStart + stringData.length
  const header = Buffer.alloc(headerSize)
  header.writeUInt16LE(RES_STRING_POOL_TYPE, 0)
  header.writeUInt16LE(headerSize, 2)
  header.writeUInt32LE(totalSize >>> 0, 4)
  header.writeUInt32LE(strings.length >>> 0, 8)
  header.writeUInt32LE(0, 12)
  header.writeUInt32LE(STRING_POOL_UTF8_FLAG, 16)
  header.writeUInt32LE(stringsStart >>> 0, 20)
  header.writeUInt32LE(0, 24)
  return Buffer.concat([header, offsetsBuf, stringData])
}

// ---------------------------------------------------------------------------
// Binary XML Encoder for `network_security_config.xml`
// ---------------------------------------------------------------------------

function buildXmlStartElementChunk({ nameIdx, lineNumber = 1, attributes = [] }) {
  const attrSize = 20
  const chunkSize = 16 + 20 + attributes.length * attrSize
  const buf = Buffer.alloc(chunkSize)
  // ResXMLTree_node header (16 bytes)
  buf.writeUInt16LE(RES_XML_START_ELEMENT_TYPE, 0)
  buf.writeUInt16LE(16, 2)
  buf.writeUInt32LE(chunkSize >>> 0, 4)
  buf.writeUInt32LE(lineNumber >>> 0, 8)
  buf.writeInt32LE(-1, 12) // comment
  // ResXMLTree_attrExt (20 bytes)
  buf.writeInt32LE(-1, 16) // ns
  buf.writeInt32LE(nameIdx, 20) // name
  buf.writeUInt16LE(20, 24) // attributeStart
  buf.writeUInt16LE(attrSize, 26) // attributeSize
  buf.writeUInt16LE(attributes.length, 28) // attributeCount
  buf.writeUInt16LE(0, 30) // idIndex
  buf.writeUInt16LE(0, 32) // classIndex
  buf.writeUInt16LE(0, 34) // styleIndex

  for (let i = 0; i < attributes.length; i += 1) {
    const a = attributes[i]
    const off = 36 + i * attrSize
    buf.writeInt32LE(a.ns ?? -1, off)
    buf.writeInt32LE(a.nameIdx, off + 4)
    buf.writeInt32LE(a.rawValue ?? -1, off + 8)
    buf.writeUInt16LE(8, off + 12) // Res_value.size
    buf.writeUInt8(0, off + 14) // res0
    buf.writeUInt8(a.dataType, off + 15)
    buf.writeUInt32LE(a.data >>> 0, off + 16)
  }
  return buf
}

function buildXmlEndElementChunk({ nameIdx, lineNumber = 1 }) {
  const buf = Buffer.alloc(24)
  buf.writeUInt16LE(RES_XML_END_ELEMENT_TYPE, 0)
  buf.writeUInt16LE(16, 2)
  buf.writeUInt32LE(24, 4)
  buf.writeUInt32LE(lineNumber >>> 0, 8)
  buf.writeInt32LE(-1, 12)
  buf.writeInt32LE(-1, 16) // ns
  buf.writeInt32LE(nameIdx, 20)
  return buf
}

/**
 * Generates compiled Android binary XML (AXML) for a capture-friendly `network_security_config.xml`.
 * Trusts `system`, `user`, and (if `embedCaResId` is set) `@raw/astmora_net_studio_ca`.
 */
export function encodeNetworkSecurityConfigAxml({ embedCaResId = 0, allowCleartext = true } = {}) {
  const strings = [
    'network-security-config', // 0
    'base-config', // 1
    'cleartextTrafficPermitted', // 2
    'trust-anchors', // 3
    'certificates', // 4
    'src', // 5
    'system', // 6
    'user', // 7
    'debug-overrides', // 8
  ]
  const pool = buildFreshUtf8StringPool(strings)

  const certNodes = (lineStart) => {
    const out = [
      buildXmlStartElementChunk({
        nameIdx: 4,
        lineNumber: lineStart,
        attributes: [{ nameIdx: 5, rawValue: 6, dataType: TYPE_STRING, data: 6 }],
      }),
      buildXmlEndElementChunk({ nameIdx: 4, lineNumber: lineStart }),
      buildXmlStartElementChunk({
        nameIdx: 4,
        lineNumber: lineStart + 1,
        attributes: [{ nameIdx: 5, rawValue: 7, dataType: TYPE_STRING, data: 7 }],
      }),
      buildXmlEndElementChunk({ nameIdx: 4, lineNumber: lineStart + 1 }),
    ]
    if (embedCaResId) {
      out.push(
        buildXmlStartElementChunk({
          nameIdx: 4,
          lineNumber: lineStart + 2,
          attributes: [{ nameIdx: 5, rawValue: -1, dataType: TYPE_REFERENCE, data: embedCaResId >>> 0 }],
        }),
        buildXmlEndElementChunk({ nameIdx: 4, lineNumber: lineStart + 2 }),
      )
    }
    return out
  }

  const bodyChunks = [
    pool,
    buildXmlStartElementChunk({ nameIdx: 0, lineNumber: 2 }),
    buildXmlStartElementChunk({
      nameIdx: 1,
      lineNumber: 3,
      attributes: [
        {
          nameIdx: 2,
          rawValue: -1,
          dataType: TYPE_INT_BOOLEAN,
          data: allowCleartext ? 0xffffffff : 0x00000000,
        },
      ],
    }),
    buildXmlStartElementChunk({ nameIdx: 3, lineNumber: 4 }),
    ...certNodes(5),
    buildXmlEndElementChunk({ nameIdx: 3, lineNumber: 8 }),
    buildXmlEndElementChunk({ nameIdx: 1, lineNumber: 9 }),
    buildXmlStartElementChunk({ nameIdx: 8, lineNumber: 10 }),
    buildXmlStartElementChunk({ nameIdx: 3, lineNumber: 11 }),
    ...certNodes(12),
    buildXmlEndElementChunk({ nameIdx: 3, lineNumber: 15 }),
    buildXmlEndElementChunk({ nameIdx: 8, lineNumber: 16 }),
    buildXmlEndElementChunk({ nameIdx: 0, lineNumber: 17 }),
  ]

  const body = Buffer.concat(bodyChunks)
  const header = Buffer.alloc(8)
  header.writeUInt16LE(RES_XML_TYPE, 0)
  header.writeUInt16LE(8, 2)
  header.writeUInt32LE((8 + body.length) >>> 0, 4)
  return Buffer.concat([header, body])
}

// ---------------------------------------------------------------------------
// Binary `resources.arsc` Patcher (appends isolated new types — zero mutation
// of existing sparse/compact/obfuscated type chunks)
// ---------------------------------------------------------------------------

function buildSingleEntryTypeChunks({ typeId, keyStringIdx, globalFilePathIdx }) {
  // ResTable_typeSpec (20 bytes)
  const typeSpec = Buffer.alloc(20)
  typeSpec.writeUInt16LE(RES_TABLE_TYPE_SPEC_TYPE, 0)
  typeSpec.writeUInt16LE(16, 2)
  typeSpec.writeUInt32LE(20, 4)
  typeSpec.writeUInt8(typeId & 0xff, 8)
  typeSpec.writeUInt8(0, 9)
  typeSpec.writeUInt16LE(0, 10)
  typeSpec.writeUInt32LE(1, 12) // entryCount
  typeSpec.writeUInt32LE(0, 16) // flags[0]

  // ResTable_type (headerSize = 84 = 20 + 64-byte default ResTable_config)
  const headerSize = 84
  const entriesStart = headerSize + 4
  const totalSize = entriesStart + 16
  const typeChunk = Buffer.alloc(totalSize)
  typeChunk.writeUInt16LE(RES_TABLE_TYPE_TYPE, 0)
  typeChunk.writeUInt16LE(headerSize, 2)
  typeChunk.writeUInt32LE(totalSize >>> 0, 4)
  typeChunk.writeUInt8(typeId & 0xff, 8)
  typeChunk.writeUInt8(0, 9) // flags = 0 (standard, non-sparse, non-offset16)
  typeChunk.writeUInt16LE(0, 10)
  typeChunk.writeUInt32LE(1, 12) // entryCount
  typeChunk.writeUInt32LE(entriesStart >>> 0, 16)
  // ResTable_config (64 bytes, default config)
  typeChunk.writeUInt32LE(64, 20)
  // entryOffsets[0] = 0 (already 0)
  // ResTable_entry (8 bytes) at entriesStart
  typeChunk.writeUInt16LE(8, entriesStart) // size
  typeChunk.writeUInt16LE(0, entriesStart + 2) // flags
  typeChunk.writeUInt32LE(keyStringIdx >>> 0, entriesStart + 4)
  // Res_value (8 bytes) at entriesStart + 8
  typeChunk.writeUInt16LE(8, entriesStart + 8) // size
  typeChunk.writeUInt8(0, entriesStart + 10) // res0
  typeChunk.writeUInt8(TYPE_STRING, entriesStart + 11)
  typeChunk.writeUInt32LE(globalFilePathIdx >>> 0, entriesStart + 12)

  return Buffer.concat([typeSpec, typeChunk])
}

/**
 * Adds one or more file resources (`{ typeName, keyName, filePath }`) to `resources.arsc`
 * inside the app's primary `0x7f` package by appending isolated type IDs.
 * Returns `{ buffer, resourceIds }`.
 */
export function addFileResourcesToArsc(arscBuf, specs) {
  if (!Buffer.isBuffer(arscBuf) || arscBuf.length < 12) {
    throw new Error('无效的 resources.arsc 文件')
  }
  const tableType = arscBuf.readUInt16LE(0)
  const tableHeaderSize = arscBuf.readUInt16LE(2)
  const tableSize = arscBuf.readUInt32LE(4)
  if (tableType !== RES_TABLE_TYPE || tableSize > arscBuf.length) {
    throw new Error('无效的 resources.arsc 表头')
  }

  // Parse top-level chunks inside ResTable
  const topChunks = []
  let pos = tableHeaderSize
  let globalPoolIdx = -1
  let targetPkgIdx = -1
  while (pos + 8 <= tableSize) {
    const cType = arscBuf.readUInt16LE(pos)
    const cSize = arscBuf.readUInt32LE(pos + 4)
    if (cSize < 8 || pos + cSize > tableSize) {
      throw new Error(`resources.arsc 块越界 (offset=${pos}, size=${cSize})`)
    }
    const slice = arscBuf.subarray(pos, pos + cSize)
    if (cType === RES_STRING_POOL_TYPE && globalPoolIdx < 0) {
      globalPoolIdx = topChunks.length
    } else if (cType === RES_TABLE_PACKAGE_TYPE) {
      const pkgId = slice.readUInt32LE(8)
      if (pkgId === 0x7f || targetPkgIdx < 0) {
        targetPkgIdx = topChunks.length
      }
    }
    topChunks.push({ type: cType, buf: slice })
    pos += cSize
  }

  if (globalPoolIdx < 0 || targetPkgIdx < 0) {
    throw new Error('resources.arsc 缺少全局字符串池或主包 (0x7f) 块')
  }

  // 1. Append resource file paths to global string pool
  const oldGlobalInfo = parseStringPool(topChunks[globalPoolIdx].buf)
  const globalIndices = specs.map((_, i) => oldGlobalInfo.stringCount + i)
  topChunks[globalPoolIdx].buf = appendStringsToPool(
    topChunks[globalPoolIdx].buf,
    specs.map((s) => s.filePath),
  )

  // 2. Patch the target package chunk (typically 0x7f)
  const pkgBuf = topChunks[targetPkgIdx].buf
  const pkgHeaderSize = pkgBuf.readUInt16LE(2)
  const pkgId = pkgBuf.readUInt32LE(8)
  const typeStringsOff = pkgBuf.readUInt32LE(268)
  const lastPublicType = pkgBuf.readUInt32LE(272)
  const keyStringsOff = pkgBuf.readUInt32LE(276)
  const lastPublicKey = pkgBuf.readUInt32LE(280)
  const typeIdOffset = pkgHeaderSize >= 288 ? pkgBuf.readUInt32LE(284) : 0

  if (typeStringsOff < pkgHeaderSize || keyStringsOff < pkgHeaderSize) {
    throw new Error('resources.arsc Package 头部字符串偏移无效')
  }

  // Walk child chunks of ResTable_package
  const pkgChildren = []
  let maxTypeId = 0
  let typeStringsChildIdx = -1
  let keyStringsChildIdx = -1
  let pPos = pkgHeaderSize
  while (pPos + 8 <= pkgBuf.length) {
    const cType = pkgBuf.readUInt16LE(pPos)
    const cSize = pkgBuf.readUInt32LE(pPos + 4)
    if (cSize < 8 || pPos + cSize > pkgBuf.length) {
      throw new Error(`resources.arsc Package 子块越界 (offset=${pPos}, size=${cSize})`)
    }
    const cSlice = pkgBuf.subarray(pPos, pPos + cSize)
    if (pPos === typeStringsOff) typeStringsChildIdx = pkgChildren.length
    if (pPos === keyStringsOff) keyStringsChildIdx = pkgChildren.length
    if (cType === RES_TABLE_TYPE_SPEC_TYPE || cType === RES_TABLE_TYPE_TYPE) {
      const tid = cSlice.readUInt8(8)
      if (tid > maxTypeId) maxTypeId = tid
    }
    pkgChildren.push({ type: cType, buf: cSlice })
    pPos += cSize
  }

  if (typeStringsChildIdx < 0 || keyStringsChildIdx < 0) {
    throw new Error('resources.arsc Package 缺少 typeStrings 或 keyStrings 池')
  }

  const oldTypePoolInfo = parseStringPool(pkgChildren[typeStringsChildIdx].buf)
  const oldKeyPoolInfo = parseStringPool(pkgChildren[keyStringsChildIdx].buf)

  // Ensure typeStrings length covers maxTypeId - typeIdOffset before appending new types
  const requiredBaseTypes = Math.max(oldTypePoolInfo.stringCount, maxTypeId - typeIdOffset)
  const extraTypeNames = []
  for (let i = oldTypePoolInfo.stringCount; i < requiredBaseTypes; i += 1) {
    extraTypeNames.push(`astmora_pad_${i + 1}`)
  }

  const resourceIds = []
  const newTypeChunks = []
  const extraKeyNames = []

  for (let i = 0; i < specs.length; i += 1) {
    const spec = specs[i]
    const typePoolIndex = requiredBaseTypes + i
    const newTypeId = typeIdOffset + typePoolIndex + 1
    if (newTypeId > 255) {
      throw new Error('resources.arsc 资源类型数量已达上限 (255)')
    }
    extraTypeNames.push(spec.typeName)
    const keyIdx = oldKeyPoolInfo.stringCount + i
    extraKeyNames.push(spec.keyName)

    const resId = (((pkgId & 0xff) << 24) | ((newTypeId & 0xff) << 16)) >>> 0
    resourceIds.push(resId)
    newTypeChunks.push({
      type: RES_TABLE_TYPE_SPEC_TYPE,
      buf: buildSingleEntryTypeChunks({
        typeId: newTypeId,
        keyStringIdx: keyIdx,
        globalFilePathIdx: globalIndices[i],
      }),
    })
  }

  pkgChildren[typeStringsChildIdx].buf = appendStringsToPool(
    pkgChildren[typeStringsChildIdx].buf,
    extraTypeNames,
  )
  pkgChildren[keyStringsChildIdx].buf = appendStringsToPool(
    pkgChildren[keyStringsChildIdx].buf,
    extraKeyNames,
  )

  const finalPkgChildren = [...pkgChildren, ...newTypeChunks]

  // Recompute typeStrings & keyStrings offsets inside updated package chunk
  let cursor = pkgHeaderSize
  let newTypeStringsOff = typeStringsOff
  let newKeyStringsOff = keyStringsOff
  for (let i = 0; i < finalPkgChildren.length; i += 1) {
    if (i === typeStringsChildIdx) newTypeStringsOff = cursor
    if (i === keyStringsChildIdx) newKeyStringsOff = cursor
    cursor += finalPkgChildren[i].buf.length
  }

  const newPkgHeader = Buffer.from(pkgBuf.subarray(0, pkgHeaderSize))
  newPkgHeader.writeUInt32LE(cursor >>> 0, 4)
  newPkgHeader.writeUInt32LE(newTypeStringsOff >>> 0, 268)
  newPkgHeader.writeUInt32LE(
    Math.max(lastPublicType, oldTypePoolInfo.stringCount + extraTypeNames.length) >>> 0,
    272,
  )
  newPkgHeader.writeUInt32LE(newKeyStringsOff >>> 0, 276)
  newPkgHeader.writeUInt32LE(
    Math.max(lastPublicKey, oldKeyPoolInfo.stringCount + extraKeyNames.length) >>> 0,
    280,
  )

  topChunks[targetPkgIdx].buf = Buffer.concat([
    newPkgHeader,
    ...finalPkgChildren.map((c) => c.buf),
  ])

  const newTableHeader = Buffer.from(arscBuf.subarray(0, tableHeaderSize))
  const totalNewTableSize =
    tableHeaderSize + topChunks.reduce((acc, c) => acc + c.buf.length, 0)
  newTableHeader.writeUInt32LE(totalNewTableSize >>> 0, 4)

  return {
    buffer: Buffer.concat([newTableHeader, ...topChunks.map((c) => c.buf)]),
    resourceIds,
  }
}

// ---------------------------------------------------------------------------
// Binary `AndroidManifest.xml` (AXML) Inspector & Patcher
// ---------------------------------------------------------------------------

function readAxmlChunks(axmlBuf) {
  if (!Buffer.isBuffer(axmlBuf) || axmlBuf.length < 8) {
    throw new Error('无效的 AndroidManifest.xml (AXML)')
  }
  const type = axmlBuf.readUInt16LE(0)
  const headerSize = axmlBuf.readUInt16LE(2)
  const totalSize = axmlBuf.readUInt32LE(4)
  if (type !== RES_XML_TYPE || totalSize > axmlBuf.length) {
    throw new Error('无效的 AndroidManifest.xml 头部')
  }
  const chunks = []
  let pos = headerSize
  while (pos + 8 <= totalSize) {
    const cType = axmlBuf.readUInt16LE(pos)
    const cHeaderSize = axmlBuf.readUInt16LE(pos + 2)
    const cSize = axmlBuf.readUInt32LE(pos + 4)
    if (cSize < 8 || pos + cSize > totalSize) {
      throw new Error(`AndroidManifest.xml 块越界 (offset=${pos}, size=${cSize})`)
    }
    chunks.push({
      type: cType,
      headerSize: cHeaderSize,
      buf: axmlBuf.subarray(pos, pos + cSize),
    })
    pos += cSize
  }
  return { header: axmlBuf.subarray(0, headerSize), chunks }
}

function parseStartElementAttributes(chunkBuf) {
  const headerSize = chunkBuf.readUInt16LE(2)
  const ns = chunkBuf.readInt32LE(headerSize)
  const name = chunkBuf.readInt32LE(headerSize + 4)
  const attrStart = chunkBuf.readUInt16LE(headerSize + 8)
  const attrSize = chunkBuf.readUInt16LE(headerSize + 10)
  const attrCount = chunkBuf.readUInt16LE(headerSize + 12)
  const idIndex = chunkBuf.readUInt16LE(headerSize + 14)
  const classIndex = chunkBuf.readUInt16LE(headerSize + 16)
  const styleIndex = chunkBuf.readUInt16LE(headerSize + 18)

  const base = headerSize + attrStart
  const attrs = []
  for (let i = 0; i < attrCount; i += 1) {
    const off = base + i * attrSize
    attrs.push({
      ns: chunkBuf.readInt32LE(off),
      name: chunkBuf.readInt32LE(off + 4),
      rawValue: chunkBuf.readInt32LE(off + 8),
      valueSize: chunkBuf.readUInt16LE(off + 12),
      res0: chunkBuf.readUInt8(off + 14),
      dataType: chunkBuf.readUInt8(off + 15),
      data: chunkBuf.readUInt32LE(off + 16),
    })
  }
  return { headerSize, ns, name, attrStart, attrSize, idIndex, classIndex, styleIndex, attrs }
}

function rebuildStartElementChunk(origChunkBuf, parsed) {
  const { headerSize, attrStart, attrSize, idIndex, classIndex, styleIndex, attrs } = parsed
  const prefix = Buffer.from(origChunkBuf.subarray(0, headerSize + attrStart))
  const newSize = prefix.length + attrs.length * attrSize
  prefix.writeUInt32LE(newSize >>> 0, 4)
  prefix.writeUInt16LE(attrs.length, headerSize + 12)
  prefix.writeUInt16LE(idIndex, headerSize + 14)
  prefix.writeUInt16LE(classIndex, headerSize + 16)
  prefix.writeUInt16LE(styleIndex, headerSize + 18)

  const attrBuf = Buffer.alloc(attrs.length * attrSize)
  for (let i = 0; i < attrs.length; i += 1) {
    const a = attrs[i]
    const off = i * attrSize
    attrBuf.writeInt32LE(a.ns, off)
    attrBuf.writeInt32LE(a.name, off + 4)
    attrBuf.writeInt32LE(a.rawValue, off + 8)
    attrBuf.writeUInt16LE(a.valueSize || 8, off + 12)
    attrBuf.writeUInt8(a.res0 || 0, off + 14)
    attrBuf.writeUInt8(a.dataType, off + 15)
    attrBuf.writeUInt32LE(a.data >>> 0, off + 16)
  }
  return Buffer.concat([prefix, attrBuf])
}

export function inspectManifestAxml(axmlBuf) {
  const { chunks } = readAxmlChunks(axmlBuf)
  const poolChunk = chunks.find((c) => c.type === RES_STRING_POOL_TYPE)
  if (!poolChunk) throw new Error('AndroidManifest.xml 缺少字符串池')
  const pool = parseStringPool(poolChunk.buf)
  const resMapChunk = chunks.find((c) => c.type === RES_XML_RESOURCE_MAP_TYPE)
  const resIds = []
  if (resMapChunk) {
    const count = (resMapChunk.buf.length - resMapChunk.headerSize) / 4
    for (let i = 0; i < count; i += 1) {
      resIds.push(resMapChunk.buf.readUInt32LE(resMapChunk.headerSize + i * 4))
    }
  }

  const info = {
    packageName: '',
    versionCode: null,
    versionName: '',
    minSdkVersion: null,
    targetSdkVersion: null,
    debuggable: false,
    usesCleartextTraffic: null,
    networkSecurityConfigResId: 0,
  }

  let depth = 0
  for (const ch of chunks) {
    if (ch.type === RES_XML_START_ELEMENT_TYPE) {
      depth += 1
      const el = parseStartElementAttributes(ch.buf)
      const tag = pool.strings[el.name] || ''
      if (depth === 1 && tag === 'manifest') {
        for (const a of el.attrs) {
          const attrName = pool.strings[a.name] || ''
          const attrResId = a.name >= 0 && a.name < resIds.length ? resIds[a.name] : 0
          if (attrName === 'package' && a.ns === -1) {
            info.packageName = a.dataType === TYPE_STRING ? pool.strings[a.data] || '' : pool.strings[a.rawValue] || ''
          } else if (attrResId === ATTR_VERSION_CODE || attrName === 'versionCode') {
            if (a.dataType === TYPE_INT_DEC) info.versionCode = a.data
          } else if (attrResId === ATTR_VERSION_NAME || attrName === 'versionName') {
            if (a.dataType === TYPE_STRING) info.versionName = pool.strings[a.data] || ''
            else if (a.rawValue >= 0) info.versionName = pool.strings[a.rawValue] || ''
          }
        }
      } else if (depth === 2 && tag === 'uses-sdk') {
        for (const a of el.attrs) {
          const attrName = pool.strings[a.name] || ''
          const attrResId = a.name >= 0 && a.name < resIds.length ? resIds[a.name] : 0
          if (attrResId === ATTR_MIN_SDK_VERSION || attrName === 'minSdkVersion') {
            if (a.dataType === TYPE_INT_DEC) info.minSdkVersion = a.data
          } else if (attrResId === ATTR_TARGET_SDK_VERSION || attrName === 'targetSdkVersion') {
            if (a.dataType === TYPE_INT_DEC) info.targetSdkVersion = a.data
          }
        }
      } else if (depth === 2 && tag === 'application') {
        for (const a of el.attrs) {
          const attrName = pool.strings[a.name] || ''
          const attrResId = a.name >= 0 && a.name < resIds.length ? resIds[a.name] : 0
          if (attrResId === ATTR_DEBUGGABLE || attrName === 'debuggable') {
            info.debuggable = a.dataType === TYPE_INT_BOOLEAN ? a.data !== 0 : false
          } else if (attrResId === ATTR_USES_CLEARTEXT_TRAFFIC || attrName === 'usesCleartextTraffic') {
            if (a.dataType === TYPE_INT_BOOLEAN) info.usesCleartextTraffic = a.data !== 0
          } else if (attrResId === ATTR_NETWORK_SECURITY_CONFIG || attrName === 'networkSecurityConfig') {
            if (a.dataType === TYPE_REFERENCE) info.networkSecurityConfigResId = a.data >>> 0
          }
        }
      }
    } else if (ch.type === RES_XML_END_ELEMENT_TYPE) {
      depth -= 1
    }
  }

  return info
}

/**
 * Patches `<application>` inside binary `AndroidManifest.xml` (AXML):
 * - Sets `android:networkSecurityConfig="@0x..."`
 * - Optionally sets `android:usesCleartextTraffic="true"`
 * - Optionally sets `android:debuggable="true"`
 *
 * Uses zero-shift padding on `RES_XML_RESOURCE_MAP_TYPE` + string-pool appending so no existing
 * string index anywhere in the manifest is mutated.
 */
export function patchManifestAxml(
  axmlBuf,
  { networkSecurityConfigResId, allowCleartext = true, makeDebuggable = false } = {},
) {
  if (!networkSecurityConfigResId) {
    throw new Error('缺少 networkSecurityConfigResId')
  }
  const { header, chunks } = readAxmlChunks(axmlBuf)
  const poolChunkIdx = chunks.findIndex((c) => c.type === RES_STRING_POOL_TYPE)
  if (poolChunkIdx < 0) throw new Error('AndroidManifest.xml 缺少字符串池')
  const pool = parseStringPool(chunks[poolChunkIdx].buf)

  let resMapChunkIdx = chunks.findIndex((c) => c.type === RES_XML_RESOURCE_MAP_TYPE)
  const resIds = []
  if (resMapChunkIdx >= 0) {
    const ch = chunks[resMapChunkIdx]
    const count = (ch.buf.length - ch.headerSize) / 4
    for (let i = 0; i < count; i += 1) {
      resIds.push(ch.buf.readUInt32LE(ch.headerSize + i * 4))
    }
  }

  // Locate Android namespace string index
  let androidNsIdx = pool.strings.indexOf(ANDROID_NS_URI)
  if (androidNsIdx < 0) {
    for (const ch of chunks) {
      if (ch.type === RES_XML_START_NAMESPACE_TYPE) {
        const uriIdx = ch.buf.readInt32LE(ch.headerSize + 4)
        if (pool.strings[uriIdx] === ANDROID_NS_URI) {
          androidNsIdx = uriIdx
          break
        }
      }
    }
  }
  if (androidNsIdx < 0) {
    throw new Error('AndroidManifest.xml 缺少 android 命名空间声明')
  }

  const extraStrings = []
  let nextStringIdx = pool.stringCount

  const ensureAttrString = (attrName, resId) => {
    const existingResIdx = resIds.findIndex((id) => id === resId)
    if (existingResIdx >= 0) return existingResIdx
    // Pad resIds with 0 up to nextStringIdx so appending keeps all existing indices stable
    while (resIds.length < nextStringIdx) resIds.push(0)
    const idx = nextStringIdx
    nextStringIdx += 1
    extraStrings.push(attrName)
    resIds.push(resId >>> 0)
    return idx
  }

  const desiredAttrs = [
    {
      name: 'networkSecurityConfig',
      resId: ATTR_NETWORK_SECURITY_CONFIG,
      dataType: TYPE_REFERENCE,
      data: networkSecurityConfigResId >>> 0,
    },
  ]
  if (allowCleartext) {
    desiredAttrs.push({
      name: 'usesCleartextTraffic',
      resId: ATTR_USES_CLEARTEXT_TRAFFIC,
      dataType: TYPE_INT_BOOLEAN,
      data: 0xffffffff,
    })
  }
  if (makeDebuggable) {
    desiredAttrs.push({
      name: 'debuggable',
      resId: ATTR_DEBUGGABLE,
      dataType: TYPE_INT_BOOLEAN,
      data: 0xffffffff,
    })
  }

  const resolvedDesired = desiredAttrs.map((item) => ({
    ...item,
    nameIdx: ensureAttrString(item.name, item.resId),
  }))

  // Update string pool and resource map chunks
  if (extraStrings.length > 0) {
    chunks[poolChunkIdx].buf = appendStringsToPool(chunks[poolChunkIdx].buf, extraStrings)
    const mapSize = 8 + resIds.length * 4
    const newMapBuf = Buffer.alloc(mapSize)
    newMapBuf.writeUInt16LE(RES_XML_RESOURCE_MAP_TYPE, 0)
    newMapBuf.writeUInt16LE(8, 2)
    newMapBuf.writeUInt32LE(mapSize >>> 0, 4)
    for (let i = 0; i < resIds.length; i += 1) {
      newMapBuf.writeUInt32LE(resIds[i] >>> 0, 8 + i * 4)
    }
    if (resMapChunkIdx >= 0) {
      chunks[resMapChunkIdx].buf = newMapBuf
    } else {
      chunks.splice(poolChunkIdx + 1, 0, {
        type: RES_XML_RESOURCE_MAP_TYPE,
        headerSize: 8,
        buf: newMapBuf,
      })
    }
  }

  // Patch `<application>` START_ELEMENT
  let depth = 0
  let patchedApp = false
  let previousNscResId = 0
  for (let i = 0; i < chunks.length; i += 1) {
    const ch = chunks[i]
    if (ch.type === RES_XML_START_ELEMENT_TYPE) {
      depth += 1
      const parsed = parseStartElementAttributes(ch.buf)
      const tag = pool.strings[parsed.name] || ''
      if (depth === 2 && tag === 'application') {
        const resIdForAttr = (a) => (a.name >= 0 && a.name < resIds.length ? resIds[a.name] : 0)

        for (const want of resolvedDesired) {
          const existingIdx = parsed.attrs.findIndex(
            (a) =>
              resIdForAttr(a) === want.resId ||
              (a.ns === androidNsIdx && pool.strings[a.name] === want.name),
          )
          if (existingIdx >= 0) {
            if (want.resId === ATTR_NETWORK_SECURITY_CONFIG) {
              previousNscResId = parsed.attrs[existingIdx].data >>> 0
            }
            parsed.attrs[existingIdx] = {
              ns: androidNsIdx,
              name: want.nameIdx,
              rawValue: -1,
              valueSize: 8,
              res0: 0,
              dataType: want.dataType,
              data: want.data >>> 0,
            }
          } else {
            // Insert in ascending resId order among resource-backed attributes
            let insertAt = parsed.attrs.length
            for (let k = 0; k < parsed.attrs.length; k += 1) {
              const curId = resIdForAttr(parsed.attrs[k])
              if (curId === 0 || curId > want.resId) {
                insertAt = k
                break
              }
            }
            parsed.attrs.splice(insertAt, 0, {
              ns: androidNsIdx,
              name: want.nameIdx,
              rawValue: -1,
              valueSize: 8,
              res0: 0,
              dataType: want.dataType,
              data: want.data >>> 0,
            })
            // 1-based attribute indices shift right if insertion occurred at or before them
            const oneBasedInsert = insertAt + 1
            if (parsed.idIndex >= oneBasedInsert) parsed.idIndex += 1
            if (parsed.classIndex >= oneBasedInsert) parsed.classIndex += 1
            if (parsed.styleIndex >= oneBasedInsert) parsed.styleIndex += 1
          }
        }

        chunks[i].buf = rebuildStartElementChunk(ch.buf, parsed)
        patchedApp = true
        break
      }
    } else if (ch.type === RES_XML_END_ELEMENT_TYPE) {
      depth -= 1
    }
  }

  if (!patchedApp) {
    throw new Error('AndroidManifest.xml 中未找到 <application> 节点')
  }

  const totalSize = header.length + chunks.reduce((acc, c) => acc + c.buf.length, 0)
  const newHeader = Buffer.from(header)
  newHeader.writeUInt32LE(totalSize >>> 0, 4)

  return {
    buffer: Buffer.concat([newHeader, ...chunks.map((c) => c.buf)]),
    previousNscResId,
  }
}

// ---------------------------------------------------------------------------
// Core Pure-JS APK Patch Transform (Buffer -> Buffer, no subprocesses)
// ---------------------------------------------------------------------------

export function patchApkBuffer(
  apkBuf,
  { caCertPem = '', embedCa = true, allowCleartext = true, makeDebuggable = false } = {},
) {
  const entries = readZipEntries(apkBuf)
  const manifestEntry = entries.find((e) => e.name === 'AndroidManifest.xml')
  const arscEntry = entries.find((e) => e.name === 'resources.arsc')
  if (!manifestEntry) throw new Error('APK 缺少 AndroidManifest.xml')
  if (!arscEntry) throw new Error('APK 缺少 resources.arsc')

  const manifestRaw = extractZipEntryData(manifestEntry)
  const arscRaw = extractZipEntryData(arscEntry)
  const beforeManifest = inspectManifestAxml(manifestRaw)

  const shouldEmbedCa = Boolean(embedCa && caCertPem && String(caCertPem).trim())
  const specs = [
    { typeName: 'xml', keyName: PATCHED_NSC_KEY, filePath: PATCHED_NSC_PATH },
  ]
  if (shouldEmbedCa) {
    specs.push({ typeName: 'raw', keyName: PATCHED_CA_KEY, filePath: PATCHED_CA_PATH })
  }

  const arscRes = addFileResourcesToArsc(arscRaw, specs)
  const nscResId = arscRes.resourceIds[0]
  const caResId = shouldEmbedCa ? arscRes.resourceIds[1] : 0

  const nscAxmlBuf = encodeNetworkSecurityConfigAxml({
    embedCaResId: caResId,
    allowCleartext,
  })
  const manifestRes = patchManifestAxml(manifestRaw, {
    networkSecurityConfigResId: nscResId,
    allowCleartext,
    makeDebuggable,
  })
  const afterManifest = inspectManifestAxml(manifestRes.buffer)

  // Rebuild APK entries: strip old signatures, replace manifest & arsc, add NSC (+ CA)
  const outEntries = []
  for (const e of entries) {
    if (isSignatureEntry(e.name)) continue
    if (
      e.name === 'AndroidManifest.xml' ||
      e.name === 'resources.arsc' ||
      e.name === PATCHED_NSC_PATH ||
      (shouldEmbedCa && e.name === PATCHED_CA_PATH)
    ) {
      continue
    }
    outEntries.push(e)
  }

  outEntries.push(makeZipEntry('AndroidManifest.xml', manifestRes.buffer, { store: false }))
  // Android 11+ (R / targetSdk >= 30) requires resources.arsc to be STORED (uncompressed)
  outEntries.push(makeZipEntry('resources.arsc', arscRes.buffer, { store: true }))
  outEntries.push(makeZipEntry(PATCHED_NSC_PATH, nscAxmlBuf, { store: false }))
  if (shouldEmbedCa) {
    outEntries.push(makeZipEntry(PATCHED_CA_PATH, Buffer.from(String(caCertPem), 'utf8'), { store: false }))
  }

  return {
    buffer: writeZipBuffer(outEntries),
    manifestBefore: beforeManifest,
    manifestAfter: afterManifest,
    nscResId,
    caResId,
    embedCa: shouldEmbedCa,
    replacedPreviousNsc: manifestRes.previousNscResId !== 0,
    previousNscResId: manifestRes.previousNscResId,
  }
}

export function stripSignaturesFromApkBuffer(apkBuf) {
  const entries = readZipEntries(apkBuf).filter((e) => !isSignatureEntry(e.name))
  return writeZipBuffer(entries)
}

// ---------------------------------------------------------------------------
// Host Tool Discovery, Alignment, Signing & ADB Pull/Install Pipeline
// ---------------------------------------------------------------------------

function execFileAsync(cmd, args, timeoutMs = 120000) {
  return new Promise((resolve, reject) => {
    execFile(cmd, args, { timeout: timeoutMs, maxBuffer: 8 * 1024 * 1024 }, (err, stdout, stderr) => {
      if (err) {
        const msg = String(stderr || stdout || err.message || err).trim()
        reject(new Error(msg || `${cmd} failed`))
        return
      }
      resolve({ stdout: String(stdout || ''), stderr: String(stderr || '') })
    })
  })
}

function isExecutable(p) {
  if (!p) return false
  try {
    fs.accessSync(p, fs.constants.X_OK)
    return fs.statSync(p).isFile()
  } catch {
    return false
  }
}

function findInPath(bin) {
  const envPath = String(process.env.PATH || '')
  for (const dir of envPath.split(path.delimiter)) {
    if (!dir) continue
    const candidate = path.join(dir, bin)
    if (isExecutable(candidate)) return candidate
  }
  return ''
}

function compareSemverDesc(a, b) {
  const pa = String(a).split(/[^0-9]+/).filter(Boolean).map((n) => Number.parseInt(n, 10) || 0)
  const pb = String(b).split(/[^0-9]+/).filter(Boolean).map((n) => Number.parseInt(n, 10) || 0)
  const len = Math.max(pa.length, pb.length)
  for (let i = 0; i < len; i += 1) {
    const diff = (pb[i] || 0) - (pa[i] || 0)
    if (diff !== 0) return diff
  }
  return 0
}

export function discoverAndroidBuildTools() {
  const candidateDirs = []
  if (process.env.ANDROID_BUILD_TOOLS_DIR) {
    candidateDirs.push(process.env.ANDROID_BUILD_TOOLS_DIR)
  }

  const sdkRoots = [
    process.env.ANDROID_HOME,
    process.env.ANDROID_SDK_ROOT,
    path.join(os.homedir(), 'android-sdk'),
    path.join(os.homedir(), 'Android', 'Sdk'),
    '/opt/android-sdk',
    '/usr/lib/android-sdk',
  ].filter(Boolean)

  for (const root of sdkRoots) {
    const btRoot = path.join(root, 'build-tools')
    try {
      const versions = fs
        .readdirSync(btRoot)
        .filter((d) => fs.statSync(path.join(btRoot, d)).isDirectory())
        .sort(compareSemverDesc)
      for (const ver of versions) {
        candidateDirs.push(path.join(btRoot, ver))
      }
    } catch {
      // ignore
    }
  }

  let buildToolsDir = ''
  let zipalign = ''
  let apksigner = ''
  let aapt2 = ''

  for (const dir of candidateDirs) {
    const za = path.join(dir, 'zipalign')
    const as = path.join(dir, 'apksigner')
    if (isExecutable(za) && isExecutable(as)) {
      buildToolsDir = dir
      zipalign = za
      apksigner = as
      const a2 = path.join(dir, 'aapt2')
      if (isExecutable(a2)) aapt2 = a2
      break
    }
  }

  if (!zipalign) zipalign = findInPath('zipalign')
  if (!apksigner) apksigner = findInPath('apksigner')
  if (!aapt2) aapt2 = findInPath('aapt2')
  const keytool = findInPath('keytool')

  return {
    available: Boolean(zipalign && apksigner && keytool),
    buildToolsDir,
    zipalign,
    apksigner,
    aapt2,
    keytool,
  }
}

export class ApkDebugPatcher {
  constructor({ dataDir, ca }) {
    this.dataDir = dataDir
    this.ca = ca
    this.baseDir = path.join(dataDir, 'apk-patch')
    this.outputDir = path.join(this.baseDir, 'outputs')
    this.keystorePath = path.join(this.baseDir, 'astmora-debug.keystore')
  }

  getStatus() {
    const tools = discoverAndroidBuildTools()
    let recentOutputs = []
    try {
      if (fs.existsSync(this.outputDir)) {
        recentOutputs = fs
          .readdirSync(this.outputDir)
          .filter((name) => name.endsWith('.apk') || name.endsWith('.json'))
          .filter((name) => name.endsWith('.meta.json'))
          .map((name) => {
            try {
              const meta = JSON.parse(fs.readFileSync(path.join(this.outputDir, name), 'utf8'))
              return meta
            } catch {
              return null
            }
          })
          .filter(Boolean)
          .sort((a, b) => String(b.createdAt || '').localeCompare(String(a.createdAt || '')))
          .slice(0, 10)
      }
    } catch {
      recentOutputs = []
    }
    return {
      ...tools,
      keystoreExists: fs.existsSync(this.keystorePath),
      keystorePath: this.keystorePath,
      outputDir: this.outputDir,
      caHash: this.ca ? this.ca.getSubjectHashOld() : '',
      recentOutputs,
    }
  }

  async ensureDebugKeystore(tools) {
    fs.mkdirSync(this.baseDir, { recursive: true })
    if (fs.existsSync(this.keystorePath)) return this.keystorePath
    if (!tools.keytool) {
      throw new Error('宿主机未找到 keytool（需要安装 JDK）')
    }
    await execFileAsync(tools.keytool, [
      '-genkeypair',
      '-v',
      '-keystore',
      this.keystorePath,
      '-storetype',
      'PKCS12',
      '-alias',
      KEYSTORE_ALIAS,
      '-keyalg',
      'RSA',
      '-keysize',
      '2048',
      '-validity',
      '10000',
      '-storepass',
      KEYSTORE_PASS,
      '-keypass',
      KEYSTORE_PASS,
      '-dname',
      'CN=Astmora Net Studio Debug Signer, OU=Local Debug, O=Astmora, L=Local, ST=Local, C=CN',
    ])
    return this.keystorePath
  }

  async alignAndSign(tools, inputApkPath, outputApkPath) {
    const tmpAligned = `${outputApkPath}.aligned.tmp`
    try {
      // Prefer 16 KB page-alignment for Android 15+ devices; fall back to 4 KB (-p) on older zipalign.
      try {
        await execFileAsync(tools.zipalign, ['-P', '16', '-f', '4', inputApkPath, tmpAligned], 120000)
      } catch {
        await execFileAsync(tools.zipalign, ['-p', '-f', '4', inputApkPath, tmpAligned], 120000)
      }
      const ksPath = await this.ensureDebugKeystore(tools)
      await execFileAsync(
        tools.apksigner,
        [
          'sign',
          '--ks',
          ksPath,
          '--ks-key-alias',
          KEYSTORE_ALIAS,
          '--ks-pass',
          `pass:${KEYSTORE_PASS}`,
          '--key-pass',
          `pass:${KEYSTORE_PASS}`,
          '--v1-signing-enabled',
          'true',
          '--v2-signing-enabled',
          'true',
          '--v3-signing-enabled',
          'true',
          '--out',
          outputApkPath,
          tmpAligned,
        ],
        180000,
      )
    } finally {
      fs.rmSync(tmpAligned, { force: true })
      fs.rmSync(`${outputApkPath}.idsig`, { force: true })
    }
  }

  inspectLocalApk(apkPath) {
    const resolved = path.resolve(String(apkPath || '').trim())
    if (!resolved || !fs.existsSync(resolved) || !fs.statSync(resolved).isFile()) {
      throw new Error(`找不到 APK 文件: ${apkPath}`)
    }
    const buf = fs.readFileSync(resolved)
    const entries = readZipEntries(buf)
    const manifestEntry = entries.find((e) => e.name === 'AndroidManifest.xml')
    if (!manifestEntry) throw new Error('无效 APK：缺少 AndroidManifest.xml')
    const manifest = inspectManifestAxml(extractZipEntryData(manifestEntry))
    const hasNativeLibs = entries.some((e) => e.name.startsWith('lib/') && e.name.endsWith('.so'))
    const abis = Array.from(
      new Set(
        entries
          .filter((e) => e.name.startsWith('lib/') && e.name.endsWith('.so'))
          .map((e) => e.name.split('/')[1])
          .filter(Boolean),
      ),
    )
    return {
      apkPath: resolved,
      sizeBytes: buf.length,
      entryCount: entries.length,
      hasNativeLibs,
      abis,
      ...manifest,
    }
  }

  async pullPackageApksFromDevice(serial, packageName, workDir) {
    const cleanSerial = validateSerial(serial)
    const cleanPkg = validatePackageName(packageName)
    const { stdout } = await execFileAsync('adb', ['-s', cleanSerial, 'shell', 'pm', 'path', cleanPkg], 15000)
    const remotePaths = stdout
      .split(/\r?\n/)
      .map((line) => line.trim())
      .filter((line) => line.startsWith('package:'))
      .map((line) => line.slice('package:'.length).trim())
      .filter(Boolean)

    if (remotePaths.length === 0) {
      throw new Error(`设备 ${cleanSerial} 上未找到已安装的包: ${cleanPkg}`)
    }

    const pulled = []
    for (let i = 0; i < remotePaths.length; i += 1) {
      const rp = remotePaths[i]
      const baseName = path.basename(rp) || (i === 0 ? 'base.apk' : `split_${i}.apk`)
      const localPath = path.join(workDir, `${String(i).padStart(2, '0')}-${baseName}`)
      await execFileAsync('adb', ['-s', cleanSerial, 'pull', rp, localPath], 120000)
      pulled.push({ remotePath: rp, localPath, baseName })
    }

    // Ensure base APK (the one with <application> / AndroidManifest package) is first
    const baseIdx = pulled.findIndex((p) => p.baseName === 'base.apk')
    if (baseIdx > 0) {
      const [item] = pulled.splice(baseIdx, 1)
      pulled.unshift(item)
    }
    return pulled
  }

  async installApksOnDevice(serial, apkPaths, { packageName = '', reinstallClean = false } = {}) {
    const cleanSerial = validateSerial(serial)
    if (reinstallClean && packageName) {
      try {
        await execFileAsync('adb', ['-s', cleanSerial, 'uninstall', validatePackageName(packageName)], 30000)
      } catch {
        // ignore if not installed
      }
    }
    const args =
      apkPaths.length > 1
        ? ['-s', cleanSerial, 'install-multiple', '-r', '-t', ...apkPaths]
        : ['-s', cleanSerial, 'install', '-r', '-t', apkPaths[0]]
    try {
      const { stdout, stderr } = await execFileAsync('adb', args, 180000)
      return {
        installed: true,
        output: `${stdout}\n${stderr}`.trim(),
        signatureConflict: false,
      }
    } catch (err) {
      const msg = String(err?.message || err)
      const signatureConflict = /INSTALL_FAILED_UPDATE_INCOMPATIBLE|INSTALL_PARSE_FAILED_INCONSISTENT_CERTIFICATES/i.test(
        msg,
      )
      return {
        installed: false,
        output: msg,
        signatureConflict,
        hint: signatureConflict
          ? '目标设备上已安装原签名版本，请先卸载原版（或勾选「卸载原版后安装」）再安装调试重签包。'
          : '',
      }
    }
  }

  /**
   * End-to-end APK debug patcher.
   * Supports either:
   * - Local APK file (`apkPath`), OR
   * - Pulling an installed app (single or split APKs) directly from an ADB device (`serial` + `packageName`).
   */
  async patchApk({
    apkPath = '',
    serial = '',
    packageName = '',
    embedCa = true,
    allowCleartext = true,
    makeDebuggable = false,
    install = false,
    reinstallClean = false,
    outputPath = '',
  } = {}) {
    const tools = discoverAndroidBuildTools()
    if (!tools.available) {
      throw new Error(
        `宿主机缺少 APK 重打包工具（zipalign=${Boolean(tools.zipalign)} apksigner=${Boolean(tools.apksigner)} keytool=${Boolean(tools.keytool)}）。请安装 Android SDK build-tools 与 JDK。`,
      )
    }

    const workDir = fs.mkdtempSync(path.join(os.tmpdir(), 'astmora-apk-patch-'))
    fs.mkdirSync(this.outputDir, { recursive: true })

    try {
      let sourceFiles = []
      let sourceKind = 'local_file'
      if (apkPath && String(apkPath).trim()) {
        const resolved = path.resolve(String(apkPath).trim())
        if (!fs.existsSync(resolved) || !fs.statSync(resolved).isFile()) {
          throw new Error(`找不到本地 APK 文件: ${apkPath}`)
        }
        sourceFiles = [{ localPath: resolved, baseName: path.basename(resolved), remotePath: '' }]
      } else if (serial && packageName) {
        sourceKind = 'adb_pull'
        sourceFiles = await this.pullPackageApksFromDevice(serial, packageName, workDir)
      } else {
        throw new Error('请提供本地 apkPath，或同时提供 ADB 设备 serial 与 packageName')
      }

      const baseApkBuf = fs.readFileSync(sourceFiles[0].localPath)
      const caCertPem = this.ca ? this.ca.getCertPem() : ''
      const caHash = this.ca ? this.ca.getSubjectHashOld() : ''

      const patched = patchApkBuffer(baseApkBuf, {
        caCertPem,
        embedCa,
        allowCleartext,
        makeDebuggable,
      })

      const pkgSafe = (patched.manifestAfter.packageName || packageName || 'app').replace(/[^A-Za-z0-9._-]/g, '_')
      const stamp = new Date().toISOString().replace(/[:.]/g, '-').slice(0, 19)
      const runId = crypto.randomBytes(3).toString('hex')
      const baseOutDir =
        sourceFiles.length > 1
          ? path.join(this.outputDir, `${pkgSafe}-${stamp}-${runId}`)
          : this.outputDir
      fs.mkdirSync(baseOutDir, { recursive: true })

      const finalBasePath =
        outputPath && sourceFiles.length === 1
          ? path.resolve(outputPath)
          : path.join(baseOutDir, sourceFiles.length > 1 ? 'base-debug-capture.apk' : `${pkgSafe}-debug-capture-${stamp}.apk`)

      const unsignedBasePath = path.join(workDir, 'base-unsigned.apk')
      fs.writeFileSync(unsignedBasePath, patched.buffer)
      await this.alignAndSign(tools, unsignedBasePath, finalBasePath)

      const signedOutputs = [finalBasePath]

      // For split APKs, strip old signatures and re-sign every split with the exact same debug keystore
      for (let i = 1; i < sourceFiles.length; i += 1) {
        const splitSrc = sourceFiles[i]
        const strippedBuf = stripSignaturesFromApkBuffer(fs.readFileSync(splitSrc.localPath))
        const splitUnsigned = path.join(workDir, `split-${i}-unsigned.apk`)
        const splitOut = path.join(baseOutDir, `patched-${splitSrc.baseName}`)
        fs.writeFileSync(splitUnsigned, strippedBuf)
        await this.alignAndSign(tools, splitUnsigned, splitOut)
        signedOutputs.push(splitOut)
      }

      let installResult = null
      if (install) {
        if (!serial) throw new Error('勾选自动安装时必须指定目标 ADB 设备 serial')
        installResult = await this.installApksOnDevice(serial, signedOutputs, {
          packageName: patched.manifestAfter.packageName || packageName,
          reinstallClean,
        })
      }

      const resultMeta = {
        ok: true,
        createdAt: new Date().toISOString(),
        sourceKind,
        packageName: patched.manifestAfter.packageName || packageName,
        versionName: patched.manifestAfter.versionName,
        versionCode: patched.manifestAfter.versionCode,
        minSdkVersion: patched.manifestAfter.minSdkVersion,
        targetSdkVersion: patched.manifestAfter.targetSdkVersion,
        splitCount: signedOutputs.length,
        outputPath: finalBasePath,
        outputPaths: signedOutputs,
        outputSizeBytes: fs.statSync(finalBasePath).size,
        embedCa: patched.embedCa,
        caHash: patched.embedCa ? caHash : '',
        allowCleartext,
        makeDebuggable,
        nscResId: `0x${patched.nscResId.toString(16)}`,
        caResId: patched.caResId ? `0x${patched.caResId.toString(16)}` : '',
        replacedPreviousNsc: patched.replacedPreviousNsc,
        previousNscResId: patched.previousNscResId ? `0x${patched.previousNscResId.toString(16)}` : '',
        installResult,
      }

      const metaFile = path.join(this.outputDir, `${pkgSafe}-${stamp}-${runId}.meta.json`)
      fs.writeFileSync(metaFile, JSON.stringify(resultMeta, null, 2), 'utf8')

      return resultMeta
    } finally {
      fs.rmSync(workDir, { recursive: true, force: true })
    }
  }
}
