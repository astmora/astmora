import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'

import {
  APPS_SECTION_STORAGE_KEY,
  countItemsByAppsSection,
  defaultKindForAppsSection,
  filterGroupsForAppsSection,
  itemMatchesAppsSection,
  readStoredAppsSection,
  writeStoredAppsSection,
} from './src/lib/apps-sections.ts'

const appsScreenSource = readFileSync(new URL('./src/screens/apps.tsx', import.meta.url), 'utf8')
const appItemModalSource = readFileSync(
  new URL('./src/components/apps/app-item-modal.tsx', import.meta.url),
  'utf8',
)

function createMemoryStorage(initial = {}) {
  const map = new Map(Object.entries(initial))
  return {
    getItem(key) {
      return map.has(key) ? map.get(key) : null
    },
    setItem(key, value) {
      map.set(key, String(value))
    },
  }
}

test('itemMatchesAppsSection and countItemsByAppsSection separate workbench, web, local, and workspace items', () => {
  const items = [
    { kind: 'web' },
    { kind: 'web' },
    { kind: 'local' },
    { kind: 'route' },
    { kind: 'agent' },
  ]
  assert.deepEqual(countItemsByAppsSection(items, 3), {
    workbench: 3,
    web: 2,
    local: 1,
    workspace: 2,
    all: 8,
  })

  assert.equal(itemMatchesAppsSection('web', 'workbench'), false)
  assert.equal(itemMatchesAppsSection('web', 'web'), true)
  assert.equal(itemMatchesAppsSection('local', 'web'), false)
  assert.equal(itemMatchesAppsSection('local', 'local'), true)
  assert.equal(itemMatchesAppsSection('web', 'local'), false)
  assert.equal(itemMatchesAppsSection('route', 'workspace'), true)
  assert.equal(itemMatchesAppsSection('agent', 'workspace'), true)
  assert.equal(itemMatchesAppsSection('web', 'workspace'), false)
  assert.equal(itemMatchesAppsSection('local', 'all'), true)
})

test('filterGroupsForAppsSection hides groups with no items in active section', () => {
  const groups = [
    { id: 'g_daily', name: '常用应用' },
    { id: 'g_bookmarks', name: 'GitHub 书签' },
    { id: 'g_ws', name: '工作台' },
  ]
  const items = [
    { group_id: 'g_daily', kind: 'local' },
    { group_id: 'g_daily', kind: 'web' },
    { group_id: 'g_bookmarks', kind: 'web' },
    { group_id: 'g_ws', kind: 'route' },
  ]

  assert.deepEqual(
    filterGroupsForAppsSection(groups, items, 'web').map((g) => g.id),
    ['g_daily', 'g_bookmarks'],
  )
  assert.deepEqual(
    filterGroupsForAppsSection(groups, items, 'local').map((g) => g.id),
    ['g_daily'],
  )
  assert.deepEqual(
    filterGroupsForAppsSection(groups, items, 'workspace').map((g) => g.id),
    ['g_ws'],
  )
  assert.deepEqual(
    filterGroupsForAppsSection(groups, items, 'all').map((g) => g.id),
    ['g_daily', 'g_bookmarks', 'g_ws'],
  )
})

test('readStoredAppsSection defaults to all and persists user selection', () => {
  const storage = createMemoryStorage()
  assert.equal(readStoredAppsSection(storage), 'all')

  writeStoredAppsSection('workbench', storage)
  assert.equal(storage.getItem(APPS_SECTION_STORAGE_KEY), 'workbench')
  assert.equal(readStoredAppsSection(storage), 'workbench')

  writeStoredAppsSection('local', storage)
  assert.equal(storage.getItem(APPS_SECTION_STORAGE_KEY), 'local')
  assert.equal(readStoredAppsSection(storage), 'local')

  assert.equal(readStoredAppsSection(createMemoryStorage({ [APPS_SECTION_STORAGE_KEY]: 'bogus' })), 'all')
  assert.equal(defaultKindForAppsSection('local'), 'local')
  assert.equal(defaultKindForAppsSection('web'), 'web')
  assert.equal(defaultKindForAppsSection('workbench'), 'web')
  assert.equal(defaultKindForAppsSection('workspace'), 'route')
})

test('AppsScreen and AppItemModal wire section switcher and defaultKind cleanly', () => {
  assert.match(appsScreenSource, /aria-label="应用大类切换"/)
  assert.match(appsScreenSource, /工作台应用/)
  assert.match(appsScreenSource, /网页书签/)
  assert.match(appsScreenSource, /本地应用/)
  assert.match(appsScreenSource, /defaultKind=\{defaultKindForAppsSection\(activeSection\)\}/)
  assert.match(appItemModalSource, /defaultKind\?:\s*AppKind/)
})
