import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'

import {
  buildPasswordCsvImportToast,
  extractHostForPasswordMatch,
  formatTotpDisplay,
  isBrowserPasswordSupportedUrl,
} from './src/lib/password-manager.ts'

const appWebviewPaneSource = readFileSync(
  new URL('./src/components/apps/app-webview-pane.tsx', import.meta.url),
  'utf8',
)
const workbenchBrowserSource = readFileSync(
  new URL('./src/components/workbench-browser-pane.tsx', import.meta.url),
  'utf8',
)
const credentialsScreenSource = readFileSync(
  new URL('./src/screens/credentials.tsx', import.meta.url),
  'utf8',
)
const serverHttpModSource = readFileSync(
  new URL('../../server/src/http/routes.rs', import.meta.url),
  'utf8',
)

test('extractHostForPasswordMatch and isBrowserPasswordSupportedUrl restrict to http/https hosts', () => {
  assert.equal(extractHostForPasswordMatch('https://GitHub.com/login'), 'github.com')
  assert.equal(extractHostForPasswordMatch('http://192.168.1.50:8080/'), '192.168.1.50')
  assert.equal(extractHostForPasswordMatch('javascript:alert(1)'), '')
  assert.equal(extractHostForPasswordMatch('about:blank'), '')
  assert.equal(isBrowserPasswordSupportedUrl('https://chat.deepseek.com/'), true)
  assert.equal(isBrowserPasswordSupportedUrl('file:///etc/passwd'), false)
})

test('formatTotpDisplay groups 6 and 8 digit codes cleanly', () => {
  assert.equal(formatTotpDisplay('123456'), '123 456')
  assert.equal(formatTotpDisplay('12345678'), '1234 5678')
  assert.equal(formatTotpDisplay('999'), '999')
})

test('buildPasswordCsvImportToast formats counts accurately', () => {
  assert.equal(
    buildPasswordCsvImportToast({ imported_count: 10, skipped_count: 2 }),
    '已加密导入 10 条密码（跳过 2 条重复）',
  )
  assert.equal(
    buildPasswordCsvImportToast({ imported_count: 5, skipped_count: 0 }),
    '已加密导入 5 条网站密码，可在内置浏览器一键填充',
  )
  assert.equal(
    buildPasswordCsvImportToast({ imported_count: 0, skipped_count: 3 }),
    '未发现新增密码（已跳过 3 条重复或无效记录）',
  )
})

test('built-in password manager UI and HTTP routes are wired across browsers and vault', () => {
  assert.match(appWebviewPaneSource, /<BrowserPasswordPopover\b/)
  assert.match(workbenchBrowserSource, /<BrowserPasswordPopover\b/)
  assert.match(credentialsScreenSource, /<PasswordCsvImportModal\b/)
  assert.match(credentialsScreenSource, /导入密码 CSV/)

  assert.match(serverHttpModSource, /\/api\/browser\/passwords\/matches/)
  assert.match(serverHttpModSource, /\/api\/browser\/passwords\/fill/)
  assert.match(serverHttpModSource, /\/api\/browser\/passwords\/detect-form/)
  assert.match(serverHttpModSource, /\/api\/browser\/passwords\/save-current/)
  assert.match(serverHttpModSource, /\/api\/browser\/passwords\/fill-generated/)
  assert.match(serverHttpModSource, /\/api\/credentials\/\{id\}\/totp/)
  assert.match(serverHttpModSource, /\/api\/credentials\/import-csv/)
})
