import assert from 'node:assert/strict'
import fs from 'node:fs'
import path from 'node:path'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const rootDir = path.dirname(fileURLToPath(import.meta.url))

function readSrc(relPath) {
  return fs.readFileSync(path.join(rootDir, relPath), 'utf8')
}

test('default Hub URL points to https://hub.astmora.ai and auth gate covers all login methods', () => {
  const serverBase = readSrc('src/server-base.ts')
  assert.match(serverBase, /export const DEFAULT_MESH_HUB_URL = 'https:\/\/hub\.astmora\.ai'/)
  assert.match(serverBase, /fetchAccountAuthStatus/)
  assert.match(serverBase, /sendHubEmailCode/)
  assert.match(serverBase, /loginWithHubEmailCode/)
  assert.match(serverBase, /registerHubAccount/)
  assert.match(serverBase, /startHubOAuth/)
  assert.match(serverBase, /pollHubOAuth/)
  assert.match(serverBase, /account_login_required/)

  const mainSrc = readSrc('src/main.tsx')
  assert.match(mainSrc, /<AuthGateScreen/)
  assert.match(mainSrc, /fetchAccountAuthStatus/)
  assert.match(mainSrc, /AUTH_STATE_CHANGED_EVENT/)

  const gateSrc = readSrc('src/components/auth-gate-screen.tsx')
  assert.match(gateSrc, /邮箱验证码/)
  assert.match(gateSrc, /密码登录/)
  assert.match(gateSrc, /注册账号/)
  assert.match(gateSrc, /Google/)
  assert.match(gateSrc, /GitHub/)
  assert.match(gateSrc, /sendHubEmailCode/)
  assert.match(gateSrc, /loginWithHubEmailCode/)
  assert.match(gateSrc, /registerHubAccount/)
  assert.match(gateSrc, /startHubOAuth/)
  assert.match(gateSrc, /pollHubOAuth/)
})
