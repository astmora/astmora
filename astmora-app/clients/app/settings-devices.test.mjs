import assert from 'node:assert/strict'
import { existsSync, readFileSync } from 'node:fs'
import test from 'node:test'

import {
  DEFAULT_SETTINGS_TAB,
  isLegacyDevicesRoutePath,
  migrateStoredTabLocation,
  parseSettingsTab,
  resolveSettingsTabTitle,
  SETTINGS_TAB_LABELS,
} from './src/lib/settings-tabs.ts'

const read = (rel) => readFileSync(new URL(rel, import.meta.url), 'utf8')

test('settings tabs default to devices and parse all valid tabs', () => {
  assert.equal(DEFAULT_SETTINGS_TAB, 'devices')
  assert.equal(parseSettingsTab('devices'), 'devices')
  assert.equal(parseSettingsTab('network'), 'network')
  assert.equal(parseSettingsTab('host'), 'host')
  assert.equal(parseSettingsTab('channels'), 'channels')
  assert.equal(parseSettingsTab('models'), 'models')
  assert.equal(parseSettingsTab('security'), 'security')
  assert.equal(parseSettingsTab('general'), 'general')
  assert.equal(parseSettingsTab('advanced'), 'advanced')
  assert.equal(parseSettingsTab('unknown'), undefined)
  assert.equal(parseSettingsTab(undefined), undefined)
  assert.equal(SETTINGS_TAB_LABELS.devices, '设备管理')
  assert.equal(SETTINGS_TAB_LABELS.network, '网络管理')
})

test('resolveSettingsTabTitle formats tab-specific desktop tab titles', () => {
  assert.equal(resolveSettingsTabTitle({}), '设置')
  assert.equal(resolveSettingsTabTitle({ tab: 'devices' }), '设置 · 设备管理')
  assert.equal(resolveSettingsTabTitle({ tab: 'host' }), '设置 · 访问与存储')
  assert.equal(resolveSettingsTabTitle({ tab: 'models' }), '设置 · 模型与引擎')
  assert.equal(resolveSettingsTabTitle({ tab: 'invalid' }), '设置')
})

test('legacy /devices paths are recognized and migrated to /settings?tab=devices', () => {
  assert.equal(isLegacyDevicesRoutePath('/devices'), true)
  assert.equal(isLegacyDevicesRoutePath('/devices/'), true)
  assert.equal(isLegacyDevicesRoutePath('/settings?tab=devices'), true)
  assert.equal(isLegacyDevicesRoutePath('/settings'), false)

  assert.deepEqual(migrateStoredTabLocation('/devices', {}), {
    pathname: '/settings',
    search: { tab: 'devices' },
  })
  assert.deepEqual(migrateStoredTabLocation('/settings', { tab: 'models' }), {
    pathname: '/settings',
    search: { tab: 'models' },
  })
})

test('standalone devices screen is removed and /devices redirects to /settings?tab=devices', () => {
  assert.equal(existsSync(new URL('./src/screens/devices.tsx', import.meta.url)), false)

  const mainSource = read('./src/main.tsx')
  assert.doesNotMatch(mainSource, /screens\/devices/)
  assert.match(mainSource, /path:\s*'\/devices'/)
  assert.match(mainSource, /redirect\(\{\s*to:\s*'\/settings',\s*search:\s*\{\s*tab:\s*'devices'\s*\},\s*replace:\s*true,?\s*\}\)/s)
})

test('sidebar no longer exposes a standalone /devices entry', () => {
  const sidebarSource = read('./src/components/layout/app-sidebar.tsx')
  assert.doesNotMatch(sidebarSource, /to="\/devices"/)
  assert.doesNotMatch(sidebarSource, /\|\s*'\/devices'/)
  assert.doesNotMatch(sidebarSource, /MonitorSmartphone/)
})

test('settings screen owns all device management sections with no redundant /devices links', () => {
  const settingsSource = read('./src/screens/settings.tsx')
  assert.doesNotMatch(settingsSource, /to="\/devices"/)
  assert.match(settingsSource, /\{activeTab === 'devices' &&/)
  assert.match(settingsSource, /<DeviceHostsHub\s*\/>/)
  assert.match(settingsSource, /<ComputeShareCard\s*\/>/)
  assert.match(settingsSource, /<DeviceManager\s*\/>/)
  assert.match(settingsSource, /<ClientManager\s*\/>/)

  // Ensure DeviceHostsHub is not duplicated in the host tab
  const hostSectionStart = settingsSource.indexOf("{activeTab === 'host' &&")
  const channelsSectionStart = settingsSource.indexOf("{activeTab === 'channels' &&")
  assert.ok(hostSectionStart > 0 && channelsSectionStart > hostSectionStart)
  const hostSection = settingsSource.slice(hostSectionStart, channelsSectionStart)
  assert.doesNotMatch(hostSection, /DeviceHostsHub/)
  assert.match(hostSection, /<WebAccessCard\s*\/>/)
  assert.match(hostSection, /<WebDavCard\s*\/>/)
  assert.match(hostSection, /<VaultStorageCard\s*\/>/)
})

test('in-app navigation entries route directly to /settings?tab=devices', () => {
  const commandMenu = read('./src/components/command-menu.tsx')
  assert.doesNotMatch(commandMenu, /to:\s*'\/devices'/)
  assert.match(commandMenu, /to:\s*'\/settings',\s*search:\s*\{\s*tab:\s*'devices'\s*\}/)

  const spaceSwitcher = read('./src/components/host-space-switcher.tsx')
  assert.match(spaceSwitcher, /to:\s*'\/settings',\s*search:\s*\{\s*tab:\s*'devices'\s*\}/)

  const messages = read('./src/screens/messages.tsx')
  assert.doesNotMatch(messages, /to:\s*'\/devices'/)
  assert.match(messages, /onOpenDevices=\{\(\) => void navigate\(\{ to: '\/settings', search: \{ tab: 'devices' \} \}\)\}/)

  const home = read('./src/screens/home.tsx')
  assert.doesNotMatch(home, /to:\s*'\/devices'/)
  assert.match(home, /value="\/settings\?tab=devices"/)

  const apps = read('./src/screens/apps.tsx')
  assert.doesNotMatch(apps, /to:\s*'\/devices'/)
  assert.match(apps, /isLegacyDevicesRoutePath\(path\)/)
})
