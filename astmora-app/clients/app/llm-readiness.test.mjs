import assert from 'node:assert/strict'
import test from 'node:test'

import {
  classifyChatError,
  resolveLlmReadiness,
} from './src/lib/llm-readiness.ts'

test('resolveLlmReadiness：探测中返回 checking，不弹横幅', () => {
  assert.equal(
    resolveLlmReadiness({ providersPending: true, providersCount: 0, providersError: false }),
    'checking',
  )
})

test('resolveLlmReadiness：探测失败返回 unknown，绝不误报为未配置', () => {
  assert.equal(
    resolveLlmReadiness({ providersPending: false, providersCount: 0, providersError: true }),
    'unknown',
  )
})

test('resolveLlmReadiness：providers 非空即 ready', () => {
  assert.equal(
    resolveLlmReadiness({ providersPending: false, providersCount: 1, providersError: false }),
    'ready',
  )
})

test('resolveLlmReadiness：providers 空但有 env 兜底模型时 ready', () => {
  assert.equal(
    resolveLlmReadiness({
      providersPending: false,
      providersCount: 0,
      providersError: false,
      envModels: ['glm-5.3'],
    }),
    'ready',
  )
})

test('resolveLlmReadiness：providers 空但有可用 ACP 引擎时 ready', () => {
  assert.equal(
    resolveLlmReadiness({
      providersPending: false,
      providersCount: 0,
      providersError: false,
      acpAvailable: 1,
    }),
    'ready',
  )
})

test('resolveLlmReadiness：全部为空时 missing，触发引导横幅', () => {
  assert.equal(
    resolveLlmReadiness({ providersPending: false, providersCount: 0, providersError: false }),
    'missing',
  )
})

test('classifyChatError：401/密钥类错误映射为配置类指引并带设置入口', () => {
  const cases = [
    'upstream http 401: {"error":{"message":"Incorrect API key provided"}}',
    'invalid configuration: missing api key',
    'model not found: glm-5.3',
    'provider circuit open: openai',
  ]
  for (const raw of cases) {
    const result = classifyChatError(raw)
    assert.equal(result.kind, 'config', raw)
    assert.equal(result.action, 'settings', raw)
    assert.ok(result.message.includes('设置'), raw)
    assert.ok(!result.message.includes('401'), raw)
    assert.ok(!result.message.includes('reqwest'), raw)
  }
})

test('classifyChatError：网络类错误映射为网络指引，不裸露底层报错', () => {
  const cases = [
    'error sending request for url (https://api.openai.com/v1/chat/completions) error trying to connect: dns error: failed to lookup address information',
    'error sending request: connection refused (os error 111)',
    'upstream http 502: bad gateway',
    'stream stalled or failed: timeout',
  ]
  for (const raw of cases) {
    const result = classifyChatError(raw)
    assert.equal(result.kind, 'network', raw)
    assert.equal(result.action, 'network', raw)
    assert.ok(!result.message.includes('reqwest'), raw)
    assert.ok(!/http 5\d\d/.test(result.message), raw)
  }
})

test('classifyChatError：空错误与不可分类错误给出通用指引', () => {
  assert.equal(classifyChatError('').kind, 'other')
  assert.equal(classifyChatError('weird unknown failure').kind, 'other')
  assert.ok(classifyChatError('weird unknown failure').message.length > 0)
})

test('classifyChatError：超长错误截断到 120 字以内尾部省略', () => {
  const long = 'x'.repeat(500)
  const result = classifyChatError(long)
  assert.ok(result.message.length <= 140, String(result.message.length))
  assert.ok(result.message.endsWith('…'))
})

test('classifyChatError：ChatGPT 订阅共享限额与 OAuth 过期给出明确指引', () => {
  const cap = classifyChatError('upstream http 429: {"error":{"code":"subscription_sharing_usage_limit_exceeded"}}')
  assert.equal(cap.kind, 'config')
  assert.equal(cap.action, 'settings')
  assert.ok(cap.message.includes('App limits'))

  const expired = classifyChatError('OpenAI 登录已过期或被撤销，请重新登录')
  assert.equal(expired.kind, 'config')
  assert.equal(expired.action, 'settings')
})

test('classifyChatError：上游 HTTP 400 透出具体拒绝原因而非误报网络不通', () => {
  const res = classifyChatError('upstream http 400: {"detail":"Instructions are required"}')
  assert.equal(res.kind, 'other')
  assert.ok(res.message.includes('HTTP 400'))
  assert.ok(res.message.includes('Instructions are required'))

  const unreachable = classifyChatError('upstream unreachable: connect probe failed for 127.0.0.1:15721: connection refused')
  assert.equal(unreachable.kind, 'network')
  assert.ok(unreachable.message.includes('127.0.0.1:15721'))
})

test('classifyChatError：上游 HTTP 403 携带具体拒绝原因时透出原文（兼容拼接 SSE 尾部的响应）', () => {
  const clientRestricted = classifyChatError(
    'upstream http 403: {"error":{"message":"This account only allows Codex official clients","type":"forbidden_error"}}event: response.failed\ndata: {"type":"response.failed"}\n\n',
  )
  assert.equal(clientRestricted.kind, 'config')
  assert.equal(clientRestricted.action, 'settings')
  assert.ok(clientRestricted.message.includes('HTTP 403'))
  assert.ok(clientRestricted.message.includes('This account only allows Codex official clients'))
  assert.ok(!clientRestricted.message.includes('event: response.failed'))

  const bareForbidden = classifyChatError('upstream http 403: Forbidden')
  assert.equal(bareForbidden.kind, 'config')
  assert.equal(bareForbidden.action, 'settings')
  assert.ok(bareForbidden.message.includes('检查 API 渠道与密钥'))

  const invalidKey403 = classifyChatError('upstream http 403: {"error":{"message":"Invalid API key"}}')
  assert.equal(invalidKey403.kind, 'config')
  assert.equal(invalidKey403.action, 'settings')
  assert.ok(invalidKey403.message.includes('检查 API 渠道与密钥'))
})
