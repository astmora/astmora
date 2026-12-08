import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'

import { getTagTone } from './src/lib/tag-colors.ts'
import {
  WORKBENCH_THEMES,
  isLightTheme,
  nextCycleTheme,
  resolveIsDarkTheme,
} from './src/lib/theme-presets.ts'

const read = (rel) => readFileSync(new URL(rel, import.meta.url), 'utf8')

test('theme presets include warm ivory light theme and resolve dark mode accurately', () => {
  const ivory = WORKBENCH_THEMES.find((item) => item.id === 'ivory')
  assert.ok(ivory, 'ivory theme should be registered in WORKBENCH_THEMES')
  assert.equal(ivory.tone, 'light')

  assert.equal(isLightTheme('light'), true)
  assert.equal(isLightTheme('ivory'), true)
  assert.equal(isLightTheme('dark'), false)
  assert.equal(isLightTheme('system'), false)

  assert.equal(resolveIsDarkTheme('light', true), false)
  assert.equal(resolveIsDarkTheme('ivory', true), false)
  assert.equal(resolveIsDarkTheme('ivory', false), false)
  assert.equal(resolveIsDarkTheme('dark', false), true)
  assert.equal(resolveIsDarkTheme('midnight', false), true)
  assert.equal(resolveIsDarkTheme('system', true), true)
  assert.equal(resolveIsDarkTheme('system', false), false)

  assert.equal(nextCycleTheme('light'), 'dark')
  assert.equal(nextCycleTheme('ivory'), 'dark')
  assert.equal(nextCycleTheme('dark'), 'system')
  assert.equal(nextCycleTheme('system'), 'light')
})

test('tag color helper is deterministic and trims/lowercases consistently', () => {
  const a = getTagTone('Architecture')
  const b = getTagTone('  architecture  ')
  assert.deepEqual(a, b)
  assert.match(a.dot, /^bg-/)
  assert.match(a.pill, /border-/)
})

test('index.css defines ivory light theme tokens, soft list selection tokens, and prose polish', () => {
  const css = read('./src/index.css')
  assert.match(css, /:root\[data-theme='ivory'\]\s*\{/)
  assert.match(css, /--list-selected:/)
  assert.match(css, /--list-selected-border:/)
  assert.match(css, /--prose-heading-accent:/)
  assert.match(css, /\.library-prose blockquote:not\(\[data-callout\]\)/)
  assert.match(css, /\.library-prose \[data-code-block='true'\] pre/)
})

test('markdown callouts, code blocks, and doc previews expose refined craft surfaces', () => {
  const chatMd = read('./src/components/chat-markdown-body.tsx')
  const codeMd = read('./src/components/markdown-code.tsx')
  const docMd = read('./src/components/markdown-doc.tsx')

  assert.match(chatMd, /export const CALLOUT_META/)
  assert.match(chatMd, /export function extractCallout/)
  assert.match(chatMd, /data-callout=\{callout\.kind\.toLowerCase\(\)\}/)
  assert.match(chatMd, /--prose-heading-accent/)

  assert.match(codeMd, /data-code-block="true"/)
  assert.match(codeMd, /Terminal/)
  assert.match(codeMd, /FileCode/)

  assert.match(docMd, /extractCallout/)
  assert.match(docMd, /CALLOUT_META/)
  assert.match(docMd, /rounded-xl border border-border\/80/)
})

test('messages roster and library workspace use soft tinted selection, floating sidebar, and editor metadata pills', () => {
  const messages = read('./src/screens/messages.tsx')
  const sidebar = read('./src/components/library/LibrarySidebar.tsx')
  const docsView = read('./src/components/library/LibraryDocsView.tsx')
  const docEditor = read('./src/components/library/LibraryDocEditor.tsx')
  const settings = read('./src/screens/settings.tsx')

  assert.match(messages, /bg-\[var\(--list-selected\)\]/)
  assert.match(settings, /浅色主题变体/)
  assert.match(settings, /LIGHT_VARIANTS/)

  assert.match(sidebar, /rounded-2xl border border-border\/80/)
  assert.match(sidebar, /getTagTone/)

  assert.match(docsView, /getTagTone/)
  assert.match(docsView, /rounded-2xl border border-border\/80/)

  assert.match(docEditor, /data-doc-meta-pills="true"/)
  assert.match(docEditor, /aria-label="编辑视图切换"/)
  assert.match(docEditor, /createMarkdownCodeComponents/)
  assert.match(docEditor, /extractCallout/)
})
