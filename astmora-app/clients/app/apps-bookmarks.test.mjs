import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'

import {
  buildBookmarkImportToast,
  filterBookmarksForImport,
  normalizeBookmarkDedupKey,
  summarizeBookmarkFolders,
} from './src/lib/apps-bookmarks.ts'

const appsScreenSource = readFileSync(new URL('./src/screens/apps.tsx', import.meta.url), 'utf8')
const bookmarkModalSource = readFileSync(
  new URL('./src/components/apps/bookmark-import-modal.tsx', import.meta.url),
  'utf8',
)
const appsApiSource = readFileSync(
  new URL('./src/components/apps/api.ts', import.meta.url),
  'utf8',
)

test('normalizeBookmarkDedupKey normalizes trailing slash, scheme case, and preserves paths', () => {
  assert.equal(
    normalizeBookmarkDedupKey('  HTTPS://GitHub.com/ '),
    normalizeBookmarkDedupKey('https://github.com'),
  )
  assert.notEqual(
    normalizeBookmarkDedupKey('https://example.com/a'),
    normalizeBookmarkDedupKey('https://example.com/b'),
  )
  assert.equal(
    normalizeBookmarkDedupKey('https://chat.deepseek.com/#/c/123'),
    normalizeBookmarkDedupKey('https://chat.deepseek.com#/c/123'),
  )
  assert.notEqual(
    normalizeBookmarkDedupKey('https://chat.deepseek.com/#/c/123'),
    normalizeBookmarkDedupKey('https://chat.deepseek.com/#/c/456'),
  )
  assert.equal(normalizeBookmarkDedupKey('   '), '')
})

test('summarizeBookmarkFolders counts total and non-duplicate bookmarks per folder', () => {
  const bookmarks = [
    { title: 'GitHub', url: 'https://github.com/', folder: '研发工具', folder_path: '书签栏 / 研发工具' },
    { title: 'Rust', url: 'https://www.rust-lang.org/', folder: '研发工具', folder_path: '书签栏 / 研发工具' },
    { title: 'DeepSeek', url: 'https://chat.deepseek.com/', folder: 'AI 工具', folder_path: '书签栏 / AI 工具' },
  ]
  const existing = new Set([normalizeBookmarkDedupKey('https://github.com')])
  assert.deepEqual(
    summarizeBookmarkFolders(bookmarks, existing, (b) => b.url),
    [
      { folder: '研发工具', total: 2, fresh: 1 },
      { folder: 'AI 工具', total: 1, fresh: 1 },
    ],
  )
})

test('filterBookmarksForImport filters by active folder and search query across title/url/path', () => {
  const bookmarks = [
    { title: 'GitHub', url: 'https://github.com/', folder: '研发工具', folder_path: '书签栏 / 研发工具' },
    { title: 'DeepSeek', url: 'https://chat.deepseek.com/', folder: 'AI 工具', folder_path: '书签栏 / AI 工具' },
    { title: '飞书文档', url: 'https://feishu.cn/drive', folder: '办公协作', folder_path: '书签栏 / 办公协作 / 文档' },
  ]
  assert.equal(filterBookmarksForImport(bookmarks, '', '全部').length, 3)
  assert.deepEqual(
    filterBookmarksForImport(bookmarks, '', 'AI 工具').map((b) => b.title),
    ['DeepSeek'],
  )
  assert.deepEqual(
    filterBookmarksForImport(bookmarks, '文档', '全部').map((b) => b.title),
    ['飞书文档'],
  )
  assert.deepEqual(
    filterBookmarksForImport(bookmarks, 'deepseek.com', '全部').map((b) => b.title),
    ['DeepSeek'],
  )
})

test('buildBookmarkImportToast formats imported, created groups, and skipped counts', () => {
  assert.equal(
    buildBookmarkImportToast({ imported_count: 12, skipped_count: 3, created_groups: [{}, {}] }),
    '已导入 12 个书签（新建 2 个分组，跳过 3 个重复）',
  )
  assert.equal(
    buildBookmarkImportToast({ imported_count: 5, skipped_count: 0, created_groups: [] }),
    '已导入 5 个书签，可直接点击内置打开',
  )
  assert.equal(
    buildBookmarkImportToast({ imported_count: 0, skipped_count: 4, created_groups: [] }),
    '未发现可导入的新书签（已跳过 4 个重复或无效链接）',
  )
})

test('AppsScreen and BookmarkImportModal wire local scan, file parse, import, and overlay guard', () => {
  assert.match(appsApiSource, /\/api\/apps\/bookmarks\/discover/)
  assert.match(appsApiSource, /\/api\/apps\/bookmarks\/parse-file/)
  assert.match(appsApiSource, /\/api\/apps\/bookmarks\/import/)

  assert.match(appsScreenSource, /<BookmarkImportModal\b/)
  assert.match(appsScreenSource, /bookmarkModalOpen/)
  assert.match(appsScreenSource, /导入书签/)

  assert.match(bookmarkModalSource, /discoverLocalBrowserBookmarks/)
  assert.match(bookmarkModalSource, /parseBookmarkFileContent/)
  assert.match(bookmarkModalSource, /importAppBookmarks/)
})
