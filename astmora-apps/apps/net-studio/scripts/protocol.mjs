/**
 * Protocol decoders, body decompressor, schemaless Protobuf/gRPC inspector,
 * LLM/SSE stream reassembler, semantic JSON diff, HAR 1.2 exporter, and cURL builder.
 *
 * Zero external dependencies — Node.js built-ins only.
 */

import zlib from 'node:zlib'

export function decompressBody(buf, contentEncoding = '') {
  if (!buf || buf.length === 0) return Buffer.alloc(0)
  const enc = String(contentEncoding || '')
    .split(',')[0]
    .trim()
    .toLowerCase()
  if (!enc || enc === 'identity') return buf
  try {
    if (enc === 'gzip' || enc === 'x-gzip') return zlib.gunzipSync(buf)
    if (enc === 'deflate') {
      try {
        return zlib.inflateSync(buf)
      } catch {
        return zlib.inflateRawSync(buf)
      }
    }
    if (enc === 'br') return zlib.brotliDecompressSync(buf)
    if (enc === 'zstd' && typeof zlib.zstdDecompressSync === 'function') {
      return zlib.zstdDecompressSync(buf)
    }
  } catch {
    return buf
  }
  return buf
}

export function isLikelyUtf8Text(buf) {
  if (!buf || buf.length === 0) return true
  const sample = buf.subarray(0, Math.min(buf.length, 4096))
  let bad = 0
  for (let i = 0; i < sample.length; i += 1) {
    const b = sample[i]
    if (b === 0) return false
    if (b < 0x09 || (b > 0x0d && b < 0x20)) bad += 1
  }
  return bad / sample.length < 0.08
}

export function detectContentKind(contentType = '', buf = null) {
  const ct = String(contentType || '').toLowerCase()
  if (ct.includes('text/event-stream')) return 'sse'
  if (ct.includes('application/grpc') || ct.includes('protobuf') || ct.includes('x-protobuf')) {
    return 'protobuf'
  }
  if (ct.includes('json') || ct.includes('+json')) return 'json'
  if (ct.includes('html')) return 'html'
  if (ct.includes('xml')) return 'xml'
  if (ct.includes('javascript') || ct.includes('ecmascript')) return 'javascript'
  if (ct.includes('css')) return 'css'
  if (ct.includes('x-www-form-urlencoded')) return 'form'
  if (ct.includes('multipart/form-data')) return 'multipart'
  if (ct.startsWith('image/')) return 'image'
  if (ct.startsWith('text/')) return 'text'
  if (buf && buf.length > 0) {
    if (isLikelyUtf8Text(buf)) {
      const trimmed = buf.subarray(0, 64).toString('utf8').trimStart()
      if (trimmed.startsWith('{') || trimmed.startsWith('[')) return 'json'
      if (trimmed.startsWith('data:') || trimmed.startsWith('event:')) return 'sse'
      return 'text'
    }
    return 'binary'
  }
  return 'text'
}

export function formatHexDump(buf, maxBytes = 8192) {
  if (!buf || buf.length === 0) return ''
  const slice = buf.subarray(0, Math.min(buf.length, maxBytes))
  const lines = []
  for (let off = 0; off < slice.length; off += 16) {
    const chunk = slice.subarray(off, Math.min(off + 16, slice.length))
    const addr = off.toString(16).padStart(8, '0')
    const hexParts = []
    let ascii = ''
    for (let i = 0; i < 16; i += 1) {
      if (i < chunk.length) {
        const b = chunk[i]
        hexParts.push(b.toString(16).padStart(2, '0'))
        ascii += b >= 0x20 && b <= 0x7e ? String.fromCharCode(b) : '.'
      } else {
        hexParts.push('  ')
        ascii += ' '
      }
    }
    const leftHex = hexParts.slice(0, 8).join(' ')
    const rightHex = hexParts.slice(8).join(' ')
    lines.push(`${addr}  ${leftHex}  ${rightHex}  |${ascii}|`)
  }
  if (buf.length > maxBytes) {
    lines.push(`... (${buf.length - maxBytes} more bytes truncated)`)
  }
  return lines.join('\n')
}

// ---------------------------------------------------------------------------
// Schemaless Protobuf / gRPC wire-format decoder
// ---------------------------------------------------------------------------

function readVarint(buf, offset) {
  let result = 0n
  let shift = 0n
  let pos = offset
  while (pos < buf.length && shift < 70n) {
    const byte = buf[pos]
    pos += 1
    result |= BigInt(byte & 0x7f) << shift
    if ((byte & 0x80) === 0) {
      return { value: result, next: pos }
    }
    shift += 7n
  }
  return null
}

function tryDecodeProtobufBuffer(buf, depth = 0, maxDepth = 4) {
  if (!buf || buf.length === 0 || depth > maxDepth) return null
  const fields = []
  let pos = 0
  let count = 0
  while (pos < buf.length && count < 512) {
    const tagRes = readVarint(buf, pos)
    if (!tagRes) return null
    const tag = Number(tagRes.value)
    const fieldNum = tag >>> 3
    const wireType = tag & 0x07
    if (fieldNum <= 0 || fieldNum > 536870911) return null
    pos = tagRes.next
    count += 1

    if (wireType === 0) {
      const valRes = readVarint(buf, pos)
      if (!valRes) return null
      pos = valRes.next
      const numVal = valRes.value <= BigInt(Number.MAX_SAFE_INTEGER)
        ? Number(valRes.value)
        : valRes.value.toString()
      fields.push({ field: fieldNum, wireType: 'varint', value: numVal })
    } else if (wireType === 1) {
      if (pos + 8 > buf.length) return null
      const f64 = buf.readDoubleLE(pos)
      const u64 = buf.readBigUInt64LE(pos).toString()
      pos += 8
      fields.push({ field: fieldNum, wireType: 'fixed64', value: u64, double: f64 })
    } else if (wireType === 2) {
      const lenRes = readVarint(buf, pos)
      if (!lenRes) return null
      const len = Number(lenRes.value)
      pos = lenRes.next
      if (len < 0 || pos + len > buf.length) return null
      const slice = buf.subarray(pos, pos + len)
      pos += len
      let nested = null
      if (slice.length >= 2 && depth < maxDepth) {
        nested = tryDecodeProtobufBuffer(slice, depth + 1, maxDepth)
      }
      if (nested && nested.length > 0 && !isLikelyUtf8Text(slice)) {
        fields.push({ field: fieldNum, wireType: 'message', length: len, fields: nested })
      } else if (isLikelyUtf8Text(slice)) {
        const text = slice.toString('utf8')
        if (nested && nested.length > 0 && /[\x00-\x08\x0e-\x1f]/.test(text)) {
          fields.push({ field: fieldNum, wireType: 'message', length: len, fields: nested })
        } else {
          fields.push({ field: fieldNum, wireType: 'string', length: len, value: text })
        }
      } else if (nested && nested.length > 0) {
        fields.push({ field: fieldNum, wireType: 'message', length: len, fields: nested })
      } else {
        fields.push({
          field: fieldNum,
          wireType: 'bytes',
          length: len,
          hex: slice.subarray(0, 64).toString('hex') + (slice.length > 64 ? '...' : ''),
        })
      }
    } else if (wireType === 5) {
      if (pos + 4 > buf.length) return null
      const f32 = buf.readFloatLE(pos)
      const u32 = buf.readUInt32LE(pos)
      pos += 4
      fields.push({ field: fieldNum, wireType: 'fixed32', value: u32, float: f32 })
    } else {
      return null
    }
  }
  return pos === buf.length && fields.length > 0 ? fields : null
}

export function decodeProtobufSchemaless(buf, contentType = '') {
  if (!buf || buf.length === 0) return null
  // Handle gRPC length-prefixed frames: [compressed:1][len:4][payload:len]
  const ct = String(contentType || '').toLowerCase()
  if (ct.includes('application/grpc') && buf.length >= 5) {
    const messages = []
    let pos = 0
    while (pos + 5 <= buf.length && messages.length < 32) {
      const compressed = buf[pos]
      const len = buf.readUInt32BE(pos + 1)
      pos += 5
      if (pos + len > buf.length) break
      let payload = buf.subarray(pos, pos + len)
      pos += len
      if (compressed === 1) {
        payload = decompressBody(payload, 'gzip')
      }
      const decoded = tryDecodeProtobufBuffer(payload, 0, 4)
      messages.push({
        compressed: Boolean(compressed),
        length: len,
        fields: decoded || [],
      })
    }
    if (messages.length > 0) {
      return { framing: 'grpc', messages }
    }
  }
  const fields = tryDecodeProtobufBuffer(buf, 0, 4)
  if (!fields) return null
  return { framing: 'raw', fields }
}

// ---------------------------------------------------------------------------
// SSE & LLM / AI Traffic Reassembler (OpenAI / Anthropic / Gemini / MCP)
// ---------------------------------------------------------------------------

export function parseSseEvents(text) {
  if (!text) return []
  const events = []
  const blocks = String(text).replace(/\r\n/g, '\n').split('\n\n')
  for (const block of blocks) {
    if (!block.trim()) continue
    let eventName = 'message'
    let id = null
    const dataLines = []
    for (const rawLine of block.split('\n')) {
      if (rawLine.startsWith(':')) continue
      const colon = rawLine.indexOf(':')
      const field = colon === -1 ? rawLine : rawLine.slice(0, colon)
      let val = colon === -1 ? '' : rawLine.slice(colon + 1)
      if (val.startsWith(' ')) val = val.slice(1)
      if (field === 'event') eventName = val
      else if (field === 'id') id = val
      else if (field === 'data') dataLines.push(val)
    }
    if (dataLines.length === 0) continue
    const data = dataLines.join('\n')
    let json = null
    if (data && data !== '[DONE]') {
      try {
        json = JSON.parse(data)
      } catch {
        // non-json sse payload
      }
    }
    events.push({ event: eventName, id, data, json })
  }
  return events
}

export function extractAiMetadata({ url = '', contentType = '', reqBodyText = '', resBodyText = '', timings = null }) {
  let reqJson = null
  if (reqBodyText && reqBodyText.trim().startsWith('{')) {
    try {
      reqJson = JSON.parse(reqBodyText)
    } catch {
      reqJson = null
    }
  }

  const ct = String(contentType || '').toLowerCase()
  const lowerUrl = String(url || '').toLowerCase()
  const isSse = ct.includes('text/event-stream') || (resBodyText && /^\s*(?:event:|data:)/m.test(resBodyText.slice(0, 256)))

  const looksLikeLlm =
    Boolean(
      reqJson &&
        (typeof reqJson.model === 'string' ||
          Array.isArray(reqJson.messages) ||
          Array.isArray(reqJson.input) ||
          Array.isArray(reqJson.contents)),
    ) ||
    /\/(?:chat\/completions|responses|messages|generatecontent|streamgeneratecontent|embeddings|mcp)\b/i.test(lowerUrl)

  if (!isSse && !looksLikeLlm) return null

  const meta = {
    isAi: looksLikeLlm,
    isSse,
    provider: 'generic',
    model: reqJson?.model || null,
    stream: Boolean(reqJson?.stream || isSse),
    eventCount: 0,
    assistantText: '',
    reasoningText: '',
    toolCalls: [],
    usage: null,
    ttftMs: timings?.ttftMs ?? null,
    durationMs: timings?.totalMs ?? null,
    tokensPerSec: null,
    eventsPreview: [],
  }

  if (lowerUrl.includes('/messages') || reqJson?.anthropic_version) meta.provider = 'anthropic'
  else if (lowerUrl.includes('/responses')) meta.provider = 'openai_responses'
  else if (lowerUrl.includes('/chat/completions')) meta.provider = 'openai_chat'
  else if (lowerUrl.includes('generatecontent') || Array.isArray(reqJson?.contents)) meta.provider = 'gemini'
  else if (lowerUrl.includes('/mcp') || reqJson?.jsonrpc === '2.0') meta.provider = 'mcp'

  if (isSse && resBodyText) {
    const events = parseSseEvents(resBodyText)
    meta.eventCount = events.length
    meta.eventsPreview = events.slice(0, 80).map((ev, idx) => ({
      index: idx + 1,
      event: ev.event,
      data: ev.data.length > 400 ? `${ev.data.slice(0, 400)}...` : ev.data,
    }))

    const textParts = []
    const reasonParts = []
    const toolMap = new Map()

    for (const ev of events) {
      const j = ev.json
      if (!j || typeof j !== 'object') continue
      if (!meta.model && typeof j.model === 'string') meta.model = j.model
      if (!meta.model && typeof j.response?.model === 'string') meta.model = j.response.model
      if (!meta.model && typeof j.message?.model === 'string') meta.model = j.message.model

      // OpenAI Chat Completions delta
      if (Array.isArray(j.choices)) {
        meta.isAi = true
        if (meta.provider === 'generic') meta.provider = 'openai_chat'
        for (const ch of j.choices) {
          const delta = ch?.delta || ch?.message
          if (typeof delta?.content === 'string') textParts.push(delta.content)
          if (typeof delta?.reasoning_content === 'string') reasonParts.push(delta.reasoning_content)
          if (typeof delta?.reasoning === 'string') reasonParts.push(delta.reasoning)
          if (Array.isArray(delta?.tool_calls)) {
            for (const tc of delta.tool_calls) {
              const key = tc.index ?? tc.id ?? toolMap.size
              const cur = toolMap.get(key) || { id: tc.id || '', name: '', arguments: '' }
              if (tc.id) cur.id = tc.id
              if (tc.function?.name) cur.name += tc.function.name
              if (tc.function?.arguments) cur.arguments += tc.function.arguments
              toolMap.set(key, cur)
            }
          }
        }
      }

      // OpenAI Responses API SSE
      if (ev.event === 'response.output_text.delta' || j.type === 'response.output_text.delta') {
        meta.isAi = true
        meta.provider = 'openai_responses'
        if (typeof j.delta === 'string') textParts.push(j.delta)
      }
      if (
        ev.event === 'response.reasoning_summary_text.delta' ||
        j.type === 'response.reasoning_summary_text.delta' ||
        j.type === 'response.reasoning.delta'
      ) {
        meta.isAi = true
        if (typeof j.delta === 'string') reasonParts.push(j.delta)
      }
      if (j.type === 'response.function_call_arguments.delta') {
        const key = j.item_id || j.output_index || 0
        const cur = toolMap.get(key) || { id: j.item_id || '', name: j.name || '', arguments: '' }
        if (typeof j.delta === 'string') cur.arguments += j.delta
        toolMap.set(key, cur)
      }
      if (j.type === 'response.output_item.added' && j.item?.type === 'function_call') {
        const key = j.item.id || j.output_index || 0
        const cur = toolMap.get(key) || { id: j.item.id || '', name: '', arguments: '' }
        cur.name = j.item.name || cur.name
        toolMap.set(key, cur)
      }

      // Anthropic Messages SSE
      if (j.type === 'content_block_start' && j.content_block?.type === 'tool_use') {
        meta.isAi = true
        meta.provider = 'anthropic'
        const key = j.index ?? toolMap.size
        toolMap.set(key, {
          id: j.content_block.id || '',
          name: j.content_block.name || '',
          arguments: '',
        })
      }
      if (j.type === 'content_block_delta') {
        meta.isAi = true
        meta.provider = 'anthropic'
        if (j.delta?.type === 'text_delta' && typeof j.delta.text === 'string') {
          textParts.push(j.delta.text)
        } else if (j.delta?.type === 'thinking_delta' && typeof j.delta.thinking === 'string') {
          reasonParts.push(j.delta.thinking)
        } else if (j.delta?.type === 'input_json_delta' && typeof j.delta.partial_json === 'string') {
          const key = j.index ?? 0
          const cur = toolMap.get(key) || { id: '', name: '', arguments: '' }
          cur.arguments += j.delta.partial_json
          toolMap.set(key, cur)
        }
      }

      // Gemini SSE
      if (Array.isArray(j.candidates)) {
        meta.isAi = true
        meta.provider = 'gemini'
        for (const cand of j.candidates) {
          for (const part of cand?.content?.parts || []) {
            if (part.thought && typeof part.text === 'string') reasonParts.push(part.text)
            else if (typeof part.text === 'string') textParts.push(part.text)
            if (part.functionCall) {
              toolMap.set(toolMap.size, {
                id: '',
                name: part.functionCall.name || '',
                arguments: JSON.stringify(part.functionCall.args || {}),
              })
            }
          }
        }
      }

      // Usage extraction
      const usageObj = j.usage || j.response?.usage || j.message?.usage || j.usageMetadata
      if (usageObj && typeof usageObj === 'object') {
        meta.usage = normalizeUsage(usageObj)
      }
    }

    meta.assistantText = textParts.join('')
    meta.reasoningText = reasonParts.join('')
    meta.toolCalls = Array.from(toolMap.values())
  } else if (resBodyText && resBodyText.trim().startsWith('{')) {
    try {
      const j = JSON.parse(resBodyText)
      if (!meta.model && typeof j.model === 'string') meta.model = j.model
      if (Array.isArray(j.choices) && j.choices[0]?.message) {
        const msg = j.choices[0].message
        if (typeof msg.content === 'string') meta.assistantText = msg.content
        if (typeof msg.reasoning_content === 'string') meta.reasoningText = msg.reasoning_content
        if (Array.isArray(msg.tool_calls)) {
          meta.toolCalls = msg.tool_calls.map((tc) => ({
            id: tc.id || '',
            name: tc.function?.name || '',
            arguments: tc.function?.arguments || '',
          }))
        }
      } else if (Array.isArray(j.content)) {
        meta.assistantText = j.content
          .filter((b) => b.type === 'text')
          .map((b) => b.text)
          .join('')
        meta.reasoningText = j.content
          .filter((b) => b.type === 'thinking')
          .map((b) => b.thinking)
          .join('')
        meta.toolCalls = j.content
          .filter((b) => b.type === 'tool_use')
          .map((b) => ({ id: b.id || '', name: b.name || '', arguments: JSON.stringify(b.input || {}) }))
      } else if (typeof j.output_text === 'string') {
        meta.assistantText = j.output_text
      }
      const usageObj = j.usage || j.usageMetadata
      if (usageObj && typeof usageObj === 'object') {
        meta.usage = normalizeUsage(usageObj)
      }
    } catch {
      // ignore non-JSON
    }
  }

  if (meta.usage?.outputTokens && meta.durationMs && meta.durationMs > 0) {
    const genSec = Math.max(0.05, (meta.durationMs - (meta.ttftMs || 0)) / 1000)
    meta.tokensPerSec = Number((meta.usage.outputTokens / genSec).toFixed(1))
  }

  return meta
}

function normalizeUsage(u) {
  const inputTokens = u.prompt_tokens ?? u.input_tokens ?? u.promptTokenCount ?? 0
  const outputTokens = u.completion_tokens ?? u.output_tokens ?? u.candidatesTokenCount ?? 0
  const totalTokens = u.total_tokens ?? u.totalTokenCount ?? inputTokens + outputTokens
  const cachedTokens =
    u.prompt_tokens_details?.cached_tokens ??
    u.input_tokens_details?.cached_tokens ??
    u.cache_read_input_tokens ??
    u.cachedContentTokenCount ??
    0
  return { inputTokens, outputTokens, totalTokens, cachedTokens }
}

// ---------------------------------------------------------------------------
// cURL generator, HAR 1.2 exporter & Semantic Diff engine
// ---------------------------------------------------------------------------

function shellQuote(str) {
  return `'${String(str).replace(/'/g, `'\\''`)}'`
}

export function buildCurlCommand(flow) {
  const method = (flow.method || 'GET').toUpperCase()
  const parts = ['curl']
  if (method !== 'GET') parts.push('-X', method)
  parts.push(shellQuote(flow.url || `${flow.scheme || 'http'}://${flow.host}${flow.path || '/'}`))
  const headers = flow.reqHeaders || {}
  const skip = new Set(['content-length', 'host', 'connection', 'proxy-connection'])
  for (const [k, v] of Object.entries(headers)) {
    if (skip.has(k.toLowerCase())) continue
    if (Array.isArray(v)) {
      for (const item of v) parts.push('-H', shellQuote(`${k}: ${item}`))
    } else if (v !== undefined && v !== null) {
      parts.push('-H', shellQuote(`${k}: ${v}`))
    }
  }
  if (flow.reqBodyText) {
    parts.push('--data-raw', shellQuote(flow.reqBodyText))
  }
  return parts.join(' \\\n  ')
}

function cleanSnippetHeaders(headers = {}) {
  const skip = new Set(['content-length', 'host', 'connection', 'proxy-connection', 'accept-encoding'])
  const out = []
  for (const [k, v] of Object.entries(headers || {})) {
    if (skip.has(k.toLowerCase())) continue
    if (Array.isArray(v)) {
      out.push([k, v.join(', ')])
    } else if (v !== undefined && v !== null) {
      out.push([k, String(v)])
    }
  }
  return out
}

function pyStr(s) {
  return JSON.stringify(String(s ?? ''))
}

function ktStr(s) {
  return JSON.stringify(String(s ?? '')).replace(/\$/g, '\\$')
}

export function buildCodeSnippets(flow) {
  const curl = buildCurlCommand(flow)
  const method = String(flow.method || 'GET').toUpperCase()
  const url = String(flow.url || '')
  const headers = cleanSnippetHeaders(flow.reqHeaders)
  const body = String(flow.reqBodyText || '')
  const parsedJson = safeJsonParse(body)
  const hasBody = Boolean(body) && method !== 'GET' && method !== 'HEAD'

  // 1. JavaScript fetch
  const fetchOpts = [`  method: ${JSON.stringify(method)},`]
  if (headers.length > 0) {
    fetchOpts.push('  headers: {')
    for (const [k, v] of headers) {
      fetchOpts.push(`    ${JSON.stringify(k)}: ${JSON.stringify(v)},`)
    }
    fetchOpts.push('  },')
  }
  if (hasBody) {
    fetchOpts.push(
      parsedJson !== null
        ? `  body: JSON.stringify(${JSON.stringify(parsedJson, null, 2).split('\n').join('\n  ')}),`
        : `  body: ${JSON.stringify(body)},`,
    )
  }
  const fetchCode = `const res = await fetch(${JSON.stringify(url)}, {\n${fetchOpts.join('\n')}\n});\nconst text = await res.text();\nconsole.log(res.status, text);`

  // 2. Python requests
  const pyLines = ['import requests', '']
  pyLines.push(`url = ${pyStr(url)}`)
  if (headers.length > 0) {
    pyLines.push('headers = {')
    for (const [k, v] of headers) {
      pyLines.push(`    ${pyStr(k)}: ${pyStr(v)},`)
    }
    pyLines.push('}')
  }
  const pyArgs = [pyStr(method), 'url']
  if (headers.length > 0) pyArgs.push('headers=headers')
  if (hasBody) {
    if (parsedJson !== null) {
      pyLines.push(`payload = ${JSON.stringify(parsedJson, null, 4).replace(/\btrue\b/g, 'True').replace(/\bfalse\b/g, 'False').replace(/\bnull\b/g, 'None')}`)
      pyArgs.push('json=payload')
    } else {
      pyLines.push(`payload = ${pyStr(body)}`)
      pyArgs.push('data=payload')
    }
  }
  pyLines.push(`resp = requests.request(${pyArgs.join(', ')}, timeout=15)`)
  pyLines.push('print(resp.status_code, resp.text)')
  const pythonCode = pyLines.join('\n')

  // 3. Kotlin OkHttp
  const ct = String(flow.reqHeaders?.['content-type'] || (parsedJson !== null ? 'application/json; charset=utf-8' : 'text/plain; charset=utf-8'))
  const ktLines = [
    'import okhttp3.MediaType.Companion.toMediaType',
    'import okhttp3.OkHttpClient',
    'import okhttp3.Request',
    ...(hasBody ? ['import okhttp3.RequestBody.Companion.toRequestBody'] : []),
    '',
    'val client = OkHttpClient()',
  ]
  if (hasBody) {
    ktLines.push(`val body = ${ktStr(body)}.toRequestBody(${ktStr(ct)}.toMediaType())`)
  }
  ktLines.push('val request = Request.Builder()')
  ktLines.push(`    .url(${ktStr(url)})`)
  for (const [k, v] of headers) {
    ktLines.push(`    .addHeader(${ktStr(k)}, ${ktStr(v)})`)
  }
  ktLines.push(`    .method(${ktStr(method)}, ${hasBody ? 'body' : 'null'})`)
  ktLines.push('    .build()')
  ktLines.push('client.newCall(request).execute().use { resp ->')
  ktLines.push('    println("${resp.code} ${resp.body?.string()}")')
  ktLines.push('}')
  const kotlinCode = ktLines.join('\n')

  return {
    curl,
    fetch: fetchCode,
    python: pythonCode,
    kotlin: kotlinCode,
  }
}

export function buildHarExport(flows) {
  return {
    log: {
      version: '1.2',
      creator: { name: 'Astmora Net Studio', version: '1.0.0' },
      entries: flows.map((f) => {
        const reqHeaders = Object.entries(f.reqHeaders || {}).flatMap(([name, val]) =>
          Array.isArray(val) ? val.map((v) => ({ name, value: String(v) })) : [{ name, value: String(val) }],
        )
        const resHeaders = Object.entries(f.resHeaders || {}).flatMap(([name, val]) =>
          Array.isArray(val) ? val.map((v) => ({ name, value: String(v) })) : [{ name, value: String(val) }],
        )
        return {
          startedDateTime: new Date(f.startedAt || Date.now()).toISOString(),
          time: f.durationMs || 0,
          _source: {
            kind: f.sourceKind,
            peerId: f.peerId || null,
            peerName: f.peerName || null,
            mitmMode: f.mitmMode,
          },
          request: {
            method: f.method || 'GET',
            url: f.url || '',
            httpVersion: f.protocol === 'h2' ? 'HTTP/2.0' : 'HTTP/1.1',
            cookies: [],
            headers: reqHeaders,
            queryString: [],
            headersSize: -1,
            bodySize: f.reqSize || 0,
            ...(f.reqBodyText
              ? {
                  postData: {
                    mimeType: f.reqHeaders?.['content-type'] || 'application/octet-stream',
                    text: f.reqBodyText,
                  },
                }
              : {}),
          },
          response: {
            status: f.statusCode || 0,
            statusText: f.statusText || '',
            httpVersion: f.protocol === 'h2' ? 'HTTP/2.0' : 'HTTP/1.1',
            cookies: [],
            headers: resHeaders,
            content: {
              size: f.resSize || 0,
              mimeType: f.contentType || 'application/octet-stream',
              text: f.resBodyText || '',
            },
            redirectURL: f.resHeaders?.location || '',
            headersSize: -1,
            bodySize: f.resSize || 0,
          },
          cache: {},
          timings: {
            send: 0,
            wait: f.timings?.ttfbMs ?? f.durationMs ?? 0,
            receive: Math.max(0, (f.durationMs || 0) - (f.timings?.ttfbMs || 0)),
          },
        }
      }),
    },
  }
}

const VOLATILE_KEYS = new Set([
  'timestamp', 'ts', 'time', 'date', 'created', 'created_at', 'updated_at',
  'request_id', 'requestid', 'req_id', 'trace_id', 'traceid', 'x-request-id',
  'x-trace-id', 'etag', 'nonce', 'expires', 'age', 'cf-ray', 'x-amzn-requestid',
])

function diffJsonNodes(a, b, pathStr, out, volatileOut, depth = 0) {
  if (depth > 16 || out.length + volatileOut.length > 300) return
  if (a === b) return
  const keyName = pathStr.split('.').pop()?.replace(/\[\d+\]$/, '').toLowerCase() || ''
  const target = VOLATILE_KEYS.has(keyName) ? volatileOut : out

  if (a === null || b === null || typeof a !== typeof b || Array.isArray(a) !== Array.isArray(b)) {
    target.push({ path: pathStr || '$', kind: 'changed', before: a, after: b })
    return
  }
  if (Array.isArray(a)) {
    const maxLen = Math.max(a.length, b.length)
    for (let i = 0; i < maxLen; i += 1) {
      if (i >= a.length) target.push({ path: `${pathStr}[${i}]`, kind: 'added', after: b[i] })
      else if (i >= b.length) target.push({ path: `${pathStr}[${i}]`, kind: 'removed', before: a[i] })
      else diffJsonNodes(a[i], b[i], `${pathStr}[${i}]`, out, volatileOut, depth + 1)
    }
    return
  }
  if (typeof a === 'object') {
    const keys = new Set([...Object.keys(a), ...Object.keys(b)])
    for (const k of keys) {
      const nextPath = pathStr ? `${pathStr}.${k}` : k
      const dest = VOLATILE_KEYS.has(k.toLowerCase()) ? volatileOut : out
      if (!(k in a)) dest.push({ path: nextPath, kind: 'added', after: b[k] })
      else if (!(k in b)) dest.push({ path: nextPath, kind: 'removed', before: a[k] })
      else diffJsonNodes(a[k], b[k], nextPath, out, volatileOut, depth + 1)
    }
    return
  }
  target.push({ path: pathStr || '$', kind: 'changed', before: a, after: b })
}

function diffHeaderMaps(a = {}, b = {}) {
  const keys = new Set([...Object.keys(a), ...Object.keys(b)])
  const diffs = []
  const volatile = []
  for (const k of keys) {
    const va = Array.isArray(a[k]) ? a[k].join(', ') : String(a[k] ?? '')
    const vb = Array.isArray(b[k]) ? b[k].join(', ') : String(b[k] ?? '')
    if (va === vb) continue
    const dest = VOLATILE_KEYS.has(k.toLowerCase()) ? volatile : diffs
    if (!(k in a)) dest.push({ header: k, kind: 'added', after: vb })
    else if (!(k in b)) dest.push({ header: k, kind: 'removed', before: va })
    else dest.push({ header: k, kind: 'changed', before: va, after: vb })
  }
  return { diffs, volatile }
}

function safeJsonParse(text) {
  if (!text || typeof text !== 'string') return null
  const t = text.trim()
  if (!t.startsWith('{') && !t.startsWith('[')) return null
  try {
    return JSON.parse(t)
  } catch {
    return null
  }
}

export function diffFlows(flowA, flowB) {
  const reqHeaders = diffHeaderMaps(flowA.reqHeaders, flowB.reqHeaders)
  const resHeaders = diffHeaderMaps(flowA.resHeaders, flowB.resHeaders)
  const reqJsonA = safeJsonParse(flowA.reqBodyText)
  const reqJsonB = safeJsonParse(flowB.reqBodyText)
  const resJsonA = safeJsonParse(flowA.resBodyText)
  const resJsonB = safeJsonParse(flowB.resBodyText)

  const reqBodyDiff = []
  const reqBodyVolatile = []
  if (reqJsonA !== null && reqJsonB !== null) {
    diffJsonNodes(reqJsonA, reqJsonB, '', reqBodyDiff, reqBodyVolatile)
  } else if ((flowA.reqBodyText || '') !== (flowB.reqBodyText || '')) {
    reqBodyDiff.push({
      path: '$raw',
      kind: 'changed',
      before: (flowA.reqBodyText || '').slice(0, 500),
      after: (flowB.reqBodyText || '').slice(0, 500),
    })
  }

  const resBodyDiff = []
  const resBodyVolatile = []
  if (resJsonA !== null && resJsonB !== null) {
    diffJsonNodes(resJsonA, resJsonB, '', resBodyDiff, resBodyVolatile)
  } else if ((flowA.resBodyText || '') !== (flowB.resBodyText || '')) {
    resBodyDiff.push({
      path: '$raw',
      kind: 'changed',
      before: (flowA.resBodyText || '').slice(0, 500),
      after: (flowB.resBodyText || '').slice(0, 500),
    })
  }

  return {
    left: {
      id: flowA.id,
      seq: flowA.seq,
      method: flowA.method,
      url: flowA.url,
      statusCode: flowA.statusCode,
      durationMs: flowA.durationMs,
      resSize: flowA.resSize,
      peerName: flowA.peerName,
    },
    right: {
      id: flowB.id,
      seq: flowB.seq,
      method: flowB.method,
      url: flowB.url,
      statusCode: flowB.statusCode,
      durationMs: flowB.durationMs,
      resSize: flowB.resSize,
      peerName: flowB.peerName,
    },
    summary: {
      statusChanged: flowA.statusCode !== flowB.statusCode,
      durationDeltaMs: (flowB.durationMs || 0) - (flowA.durationMs || 0),
      sizeDeltaBytes: (flowB.resSize || 0) - (flowA.resSize || 0),
      reqHeaderDiffCount: reqHeaders.diffs.length,
      resHeaderDiffCount: resHeaders.diffs.length,
      reqBodyDiffCount: reqBodyDiff.length,
      resBodyDiffCount: resBodyDiff.length,
      ignoredVolatileCount:
        reqHeaders.volatile.length +
        resHeaders.volatile.length +
        reqBodyVolatile.length +
        resBodyVolatile.length,
    },
    reqHeaders,
    resHeaders,
    reqBody: { diffs: reqBodyDiff, volatile: reqBodyVolatile },
    resBody: { diffs: resBodyDiff, volatile: resBodyVolatile },
  }
}
