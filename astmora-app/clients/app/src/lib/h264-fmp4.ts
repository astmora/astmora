/**
 * Pure TypeScript Annex-B H.264 parser, avcC builder, and single-allocation low-latency fMP4
 * (ISO BMFF) muxer.
 *
 * Powers both:
 * - WebCodecs `VideoDecoder` (AVCC length-prefixed chunks + `avcC` description)
 * - MediaSource Extensions (MSE) so plain LAN HTTP (`http://192.168.x.x:3000`, non-secure context)
 *   still decodes hardware H.264 natively at 30–60fps without falling back to slow JPEG snapshots.
 */

export interface ParsedH264Au {
  sps: Uint8Array | null
  pps: Uint8Array | null
  avccSample: Uint8Array
  hasIdr: boolean
  hasVcl: boolean
}

function findStartCode(data: Uint8Array, from: number): [number, number] | null {
  const len = data.length
  let i = from
  while (i + 2 < len) {
    const z = data.indexOf(0, i)
    if (z === -1 || z + 2 >= len) return null
    if (data[z + 1] === 0) {
      if (data[z + 2] === 1) {
        return [z, 3]
      }
      if (z + 3 < len && data[z + 2] === 0 && data[z + 3] === 1) {
        return [z, 4]
      }
    }
    i = z + 1
  }
  return null
}

export function splitAnnexBNals(data: Uint8Array): Uint8Array[] {
  const nals: Uint8Array[] = []
  const first = findStartCode(data, 0)
  if (!first) {
    return nals
  }
  let start = first[0] + first[1]
  while (start < data.length) {
    const next = findStartCode(data, start)
    if (!next) {
      if (start < data.length) {
        nals.push(data.subarray(start))
      }
      break
    }
    if (next[0] > start) {
      nals.push(data.subarray(start, next[0]))
    }
    start = next[0] + next[1]
  }
  return nals
}

export function parseAnnexBAu(
  annexB: Uint8Array,
  scratch?: { buf: Uint8Array },
): ParsedH264Au {
  const nals = splitAnnexBNals(annexB)
  let sps: Uint8Array | null = null
  let pps: Uint8Array | null = null
  let hasIdr = false
  let hasVcl = false
  const sampleNals: Uint8Array[] = []
  let totalBytes = 0

  for (const rawNal of nals) {
    // Strip H.264 Annex-B trailing_zero_8bits (0x00 CBR stuffing after RBSP stop bit;
    // valid H.264 NAL units always end with a non-zero rbsp_trailing_bits byte).
    let trimmedLen = rawNal.length
    while (trimmedLen > 1 && rawNal[trimmedLen - 1] === 0) {
      trimmedLen -= 1
    }
    const nal = trimmedLen === rawNal.length ? rawNal : rawNal.subarray(0, trimmedLen)
    if (nal.length === 0) continue
    const nalType = nal[0] & 0x1f
    if (nalType === 7) {
      if (!sps) sps = nal
      continue
    }
    if (nalType === 8) {
      if (!pps) pps = nal
      continue
    }
    if (nalType === 9 || nalType === 12) {
      // AUD (9) and Filler Data (12 / 0xFF CBR stuffing) are not written into avc1 samples.
      continue
    }
    if (nalType === 5) {
      hasIdr = true
      hasVcl = true
    } else if (nalType === 1) {
      hasVcl = true
    }
    sampleNals.push(nal)
    totalBytes += 4 + nal.length
  }

  let outBuf: Uint8Array
  if (scratch) {
    if (scratch.buf.length < totalBytes) {
      let nextCap = Math.max(65536, scratch.buf.length || 65536)
      while (nextCap < totalBytes) nextCap *= 2
      scratch.buf = new Uint8Array(nextCap)
    }
    outBuf = scratch.buf.subarray(0, totalBytes)
  } else {
    outBuf = new Uint8Array(totalBytes)
  }
  const view = new DataView(outBuf.buffer, outBuf.byteOffset, totalBytes)
  let offset = 0
  for (const nal of sampleNals) {
    view.setUint32(offset, nal.length, false)
    offset += 4
    outBuf.set(nal, offset)
    offset += nal.length
  }

  return { sps, pps, avccSample: outBuf, hasIdr, hasVcl }
}

export function bytesEqual(a: Uint8Array | null, b: Uint8Array | null): boolean {
  if (a === b) return true
  if (!a || !b || a.length !== b.length) return false
  for (let i = 0; i < a.length; i++) {
    if (a[i] !== b[i]) return false
  }
  return true
}

function hex2(v: number): string {
  return (v & 0xff).toString(16).padStart(2, '0')
}

export function codecStringFromSps(sps: Uint8Array): string {
  if (sps.length < 4) {
    return 'avc1.42e01f'
  }
  return `avc1.${hex2(sps[1])}${hex2(sps[2])}${hex2(sps[3])}`
}

export function buildAvcCRecord(sps: Uint8Array, pps: Uint8Array): Uint8Array {
  const profileIdc = sps.length > 1 ? sps[1] : 0x42
  // ISO/IEC 14496-15 §5.3.3.1.2: High / High10 / High422 / High444 profiles require
  // chroma_format_idc, bit_depth_luma_minus8, bit_depth_chroma_minus8, and numOfSpsExt.
  const needsHighExt =
    profileIdc === 100 || profileIdc === 110 || profileIdc === 122 || profileIdc === 144
  const out = new Uint8Array(11 + sps.length + pps.length + (needsHighExt ? 4 : 0))
  out[0] = 1 // configurationVersion
  out[1] = profileIdc // AVCProfileIndication
  out[2] = sps.length > 2 ? sps[2] : 0xe0 // profile_compatibility
  out[3] = sps.length > 3 ? sps[3] : 0x1f // AVCLevelIndication
  out[4] = 0xff // 6 reserved bits (1) + lengthSizeMinusOne (3 -> 4 bytes)
  out[5] = 0xe1 // 3 reserved bits (1) + numOfSequenceParameterSets (1)
  out[6] = (sps.length >> 8) & 0xff
  out[7] = sps.length & 0xff
  out.set(sps, 8)
  const ppsPos = 8 + sps.length
  out[ppsPos] = 1 // numOfPictureParameterSets
  out[ppsPos + 1] = (pps.length >> 8) & 0xff
  out[ppsPos + 2] = pps.length & 0xff
  out.set(pps, ppsPos + 3)
  if (needsHighExt) {
    const extPos = ppsPos + 3 + pps.length
    out[extPos] = 0xfd // 6 reserved bits (1) + chroma_format_idc = 1 (4:2:0)
    out[extPos + 1] = 0xf8 // 5 reserved bits (1) + bit_depth_luma_minus8 = 0 (8-bit)
    out[extPos + 2] = 0xf8 // 5 reserved bits (1) + bit_depth_chroma_minus8 = 0 (8-bit)
    out[extPos + 3] = 0x00 // numOfSequenceParameterSetExt = 0
  }
  return out
}

export function concatBytes(parts: Uint8Array[]): Uint8Array {
  if (parts.length === 1) return parts[0]
  let total = 0
  for (const p of parts) total += p.length
  const out = new Uint8Array(total)
  let off = 0
  for (const p of parts) {
    out.set(p, off)
    off += p.length
  }
  return out
}

function box(type: string, ...payloads: Uint8Array[]): Uint8Array {
  let size = 8
  for (const p of payloads) size += p.length
  const out = new Uint8Array(size)
  const view = new DataView(out.buffer)
  view.setUint32(0, size, false)
  out[4] = type.charCodeAt(0)
  out[5] = type.charCodeAt(1)
  out[6] = type.charCodeAt(2)
  out[7] = type.charCodeAt(3)
  let off = 8
  for (const p of payloads) {
    out.set(p, off)
    off += p.length
  }
  return out
}

function fullBox(
  type: string,
  version: number,
  flags: number,
  ...payloads: Uint8Array[]
): Uint8Array {
  const vf = new Uint8Array(4)
  vf[0] = version & 0xff
  vf[1] = (flags >> 16) & 0xff
  vf[2] = (flags >> 8) & 0xff
  vf[3] = flags & 0xff
  return box(type, vf, ...payloads)
}

function u32be(v: number): Uint8Array {
  const b = new Uint8Array(4)
  new DataView(b.buffer).setUint32(0, v >>> 0, false)
  return b
}

function asciiBytes(s: string): Uint8Array {
  const b = new Uint8Array(s.length)
  for (let i = 0; i < s.length; i++) {
    b[i] = s.charCodeAt(i) & 0xff
  }
  return b
}

const IDENTITY_MATRIX = new Uint8Array([
  0x00, 0x01, 0x00, 0x00, 0, 0, 0, 0, 0, 0, 0, 0,
  0, 0, 0, 0, 0x00, 0x01, 0x00, 0x00, 0, 0, 0, 0,
  0, 0, 0, 0, 0, 0, 0, 0, 0x40, 0x00, 0x00, 0x00,
])

export function buildFmp4InitSegment(
  sps: Uint8Array,
  pps: Uint8Array,
  width: number,
  height: number,
  timescale = 90000,
): Uint8Array {
  const w = Math.max(2, width & ~1)
  const h = Math.max(2, height & ~1)

  const ftyp = box(
    'ftyp',
    asciiBytes('isom'),
    u32be(0x00000200),
    asciiBytes('isomiso5iso6avc1mp41'),
  )

  const mvhdBody = new Uint8Array(96)
  const mvhdView = new DataView(mvhdBody.buffer)
  mvhdView.setUint32(8, timescale, false)
  mvhdView.setUint32(16, 0x00010000, false)
  mvhdView.setUint16(20, 0x0100, false)
  mvhdBody.set(IDENTITY_MATRIX, 32)
  mvhdView.setUint32(92, 2, false)
  const mvhd = fullBox('mvhd', 0, 0, mvhdBody)

  const tkhdBody = new Uint8Array(80)
  const tkhdView = new DataView(tkhdBody.buffer)
  tkhdView.setUint32(8, 1, false)
  tkhdBody.set(IDENTITY_MATRIX, 36)
  tkhdView.setUint32(72, (w << 16) >>> 0, false)
  tkhdView.setUint32(76, (h << 16) >>> 0, false)
  const tkhd = fullBox('tkhd', 0, 0x000003, tkhdBody)

  const mdhdBody = new Uint8Array(20)
  const mdhdView = new DataView(mdhdBody.buffer)
  mdhdView.setUint32(8, timescale, false)
  mdhdView.setUint16(16, 0x55c4, false)
  const mdhd = fullBox('mdhd', 0, 0, mdhdBody)

  const hdlr = fullBox(
    'hdlr',
    0,
    0,
    new Uint8Array(4),
    asciiBytes('vide'),
    new Uint8Array(12),
    asciiBytes('VideoHandler\0'),
  )

  const vmhd = fullBox('vmhd', 0, 1, new Uint8Array(8))

  const urlBox = fullBox('url ', 0, 1)
  const dref = fullBox('dref', 0, 0, u32be(1), urlBox)
  const dinf = box('dinf', dref)

  const avc1Header = new Uint8Array(78)
  const avc1View = new DataView(avc1Header.buffer)
  avc1View.setUint16(6, 1, false)
  avc1View.setUint16(24, w, false)
  avc1View.setUint16(26, h, false)
  avc1View.setUint32(28, 0x00480000, false)
  avc1View.setUint32(32, 0x00480000, false)
  avc1View.setUint16(40, 1, false)
  avc1View.setUint16(74, 0x0018, false)
  avc1View.setInt16(76, -1, false)
  const avcC = box('avcC', buildAvcCRecord(sps, pps))
  const pasp = box('pasp', u32be(1), u32be(1))
  // Declare BT.709 limited-range colorimetry (`nclx`, primaries=1, transfer=1, matrix=1, full=0)
  // matching `xrgb8_to_nv12_bt709` so hardware decoders (e.g. Intel QSV without VUI) render
  // exact BT.709 colors without BT.601 green/brightness shift.
  const colrBody = new Uint8Array([0x00, 0x01, 0x00, 0x01, 0x00, 0x01, 0x00])
  const colr = box('colr', asciiBytes('nclx'), colrBody)
  const avc1 = box('avc1', avc1Header, avcC, pasp, colr)
  const stsd = fullBox('stsd', 0, 0, u32be(1), avc1)

  const stts = fullBox('stts', 0, 0, u32be(0))
  const stsc = fullBox('stsc', 0, 0, u32be(0))
  const stsz = fullBox('stsz', 0, 0, u32be(0), u32be(0))
  const stco = fullBox('stco', 0, 0, u32be(0))
  const stbl = box('stbl', stsd, stts, stsc, stsz, stco)

  const minf = box('minf', vmhd, dinf, stbl)
  const mdia = box('mdia', mdhd, hdlr, minf)
  const trak = box('trak', tkhd, mdia)

  const trex = fullBox(
    'trex',
    0,
    0,
    u32be(1),
    u32be(1),
    u32be(0),
    u32be(0),
    u32be(0),
  )
  const mvex = box('mvex', trex)
  const moov = box('moov', mvhd, trak, mvex)

  return concatBytes([ftyp, moov])
}

export function buildFmp4MediaSegment(
  sequenceNumber: number,
  baseDecodeTime: bigint,
  durationTicks: number,
  avccSample: Uint8Array,
  isKeyframe: boolean,
): Uint8Array {
  const sampleLen = avccSample.length
  const out = new Uint8Array(108 + sampleLen)
  const v = new DataView(out.buffer)

  // moof (size = 100)
  v.setUint32(0, 100, false)
  v.setUint32(4, 0x6d6f6f66, false)
  // mfhd (size = 16)
  v.setUint32(8, 16, false)
  v.setUint32(12, 0x6d666864, false)
  v.setUint32(16, 0, false)
  v.setUint32(20, sequenceNumber >>> 0, false)
  // traf (size = 76)
  v.setUint32(24, 76, false)
  v.setUint32(28, 0x74726166, false)
  // tfhd (size = 16, flags = default-base-is-moof)
  v.setUint32(32, 16, false)
  v.setUint32(36, 0x74666864, false)
  v.setUint32(40, 0x00020000, false)
  v.setUint32(44, 1, false)
  // tfdt (size = 20, version 1, 64-bit baseDecodeTime)
  v.setUint32(48, 20, false)
  v.setUint32(52, 0x74666474, false)
  v.setUint32(56, 0x01000000, false)
  v.setBigUint64(60, baseDecodeTime, false)
  // trun (size = 32, flags = data-offset | duration | size | flags)
  v.setUint32(68, 32, false)
  v.setUint32(72, 0x7472756e, false)
  v.setUint32(76, 0x00000701, false)
  v.setUint32(80, 1, false)
  v.setInt32(84, 108, false)
  v.setUint32(88, Math.max(1, Math.round(durationTicks)), false)
  v.setUint32(92, sampleLen, false)
  v.setUint32(96, isKeyframe ? 0x02000000 : 0x01010000, false)
  // mdat
  v.setUint32(100, 8 + sampleLen, false)
  v.setUint32(104, 0x6d646174, false)
  out.set(avccSample, 108)
  return out
}
