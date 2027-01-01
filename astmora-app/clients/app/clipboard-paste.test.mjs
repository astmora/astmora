import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'

import {
  canonicalImageMime,
  decodeHtmlClipboardImage,
  isLocalImageFileReference,
  isPasteShortcutKeyDown,
  isPureImageHtml,
  normalizePastedFile,
  pastedFiles,
  shouldFallbackToAsyncClipboardImage,
  splitValidAttachments,
} from './src/lib/clipboard-paste.ts'

const read = (rel) => readFileSync(new URL(rel, import.meta.url), 'utf8')

const SAMPLE_PNG_BASE64 =
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg=='

test('normalizePastedFile infers missing image MIME and normalizes generic names', () => {
  const generic = new File([new Uint8Array([1, 2, 3])], 'image.png', { type: 'image/png' })
  const renamed = normalizePastedFile(generic, 0)
  assert.match(renamed.name, /^pasted-image-\d{8}-\d{6}-1\.png$/)
  assert.equal(renamed.type, 'image/png')

  const missingType = new File([new Uint8Array([1, 2, 3])], 'diagram.WEBP', { type: '' })
  const inferred = normalizePastedFile(missingType, 0)
  assert.equal(inferred.name, 'diagram.WEBP')
  assert.equal(inferred.type, 'image/webp')

  assert.equal(canonicalImageMime('image/x-png'), 'image/png')
  assert.equal(canonicalImageMime('image/jpg; charset=binary'), 'image/jpeg')
})

test('pastedFiles prefers non-empty items, skips 0-byte image stubs, and falls back to files and HTML', () => {
  const stub = new File([], 'image.png', { type: 'image/png' })
  const real = new File([new Uint8Array([1, 2, 3, 4])], 'shot.png', { type: '' })
  const fromFallback = pastedFiles({
    items: [{ kind: 'file', type: 'image/png', getAsFile: () => stub }],
    files: [real],
    getData: () => '',
  })
  assert.equal(fromFallback.length, 1)
  assert.equal(fromFallback[0].name, 'shot.png')
  assert.equal(fromFallback[0].type, 'image/png')

  const itemFile = new File([new Uint8Array([9, 8, 7])], 'blob', { type: '' })
  const fromItems = pastedFiles({
    items: [{ kind: 'file', type: 'image/x-png', getAsFile: () => itemFile }],
    files: [],
    getData: () => '',
  })
  assert.equal(fromItems.length, 1)
  assert.equal(fromItems[0].type, 'image/png')
  assert.match(fromItems[0].name, /^pasted-image-.*\.png$/)
})

test('decodeHtmlClipboardImage extracts base64 images for empty or pure-image HTML without hijacking rich text', () => {
  const pureHtml = `<meta charset="utf-8"><img src="data:image/png;base64,${SAMPLE_PNG_BASE64}" alt="shot">`
  assert.equal(isPureImageHtml(pureHtml), true)

  const extractedWithPlain = decodeHtmlClipboardImage({
    getData: (fmt) => {
      if (fmt === 'text/plain') return 'https://example.com/shot.png'
      if (fmt === 'text/html') return pureHtml
      return ''
    },
  })
  assert.equal(extractedWithPlain.length, 1)
  assert.equal(extractedWithPlain[0].type, 'image/png')
  assert.ok(extractedWithPlain[0].size > 0)

  const richTextHtml = `<p>Hello world <img src="data:image/png;base64,${SAMPLE_PNG_BASE64}"></p>`
  assert.equal(isPureImageHtml(richTextHtml), false)
  const ignoredRichText = decodeHtmlClipboardImage({
    getData: (fmt) => {
      if (fmt === 'text/plain') return 'Hello world'
      if (fmt === 'text/html') return richTextHtml
      return ''
    },
  })
  assert.equal(ignoredRichText.length, 0)
})

test('shouldFallbackToAsyncClipboardImage handles empty paste, file URI paste, image MIME hints, and normal text', () => {
  assert.deepEqual(
    shouldFallbackToAsyncClipboardImage({
      types: [],
      getData: () => '',
    }),
    { shouldTry: true, preventDefault: false },
  )

  assert.deepEqual(
    shouldFallbackToAsyncClipboardImage({
      types: ['text/plain', 'text/uri-list'],
      getData: (fmt) => (fmt === 'text/plain' ? 'file:///home/maxen/Pictures/a.png' : ''),
    }),
    { shouldTry: true, preventDefault: true },
  )

  assert.deepEqual(
    shouldFallbackToAsyncClipboardImage({
      types: ['text/plain', 'image/png'],
      getData: (fmt) => (fmt === 'text/plain' ? 'image.png' : ''),
    }),
    { shouldTry: true, preventDefault: true },
  )

  // Plain path copied from a terminal without file-transfer/image MIME must paste as text.
  assert.deepEqual(
    shouldFallbackToAsyncClipboardImage({
      types: ['text/plain'],
      getData: (fmt) => (fmt === 'text/plain' ? '/home/maxen/Pictures/a.png' : ''),
    }),
    { shouldTry: false, preventDefault: false },
  )

  assert.equal(isLocalImageFileReference('file:///tmp/1.png\nfile:///tmp/2.webp'), true)
  assert.equal(isLocalImageFileReference('C:\\Users\\demo\\cap.jpg'), true)
  assert.equal(isLocalImageFileReference('/tmp/notes.txt'), false)
})

test('isPasteShortcutKeyDown supports Ctrl+V, Cmd+V, Chinese IME KeyV, and Shift+Insert', () => {
  assert.equal(
    isPasteShortcutKeyDown({
      ctrlKey: true,
      metaKey: false,
      altKey: false,
      shiftKey: false,
      key: 'v',
      code: 'KeyV',
    }),
    true,
  )
  assert.equal(
    isPasteShortcutKeyDown({
      ctrlKey: true,
      metaKey: false,
      altKey: false,
      shiftKey: false,
      key: 'Process',
      code: 'KeyV',
    }),
    true,
  )
  assert.equal(
    isPasteShortcutKeyDown({
      ctrlKey: false,
      metaKey: false,
      altKey: false,
      shiftKey: true,
      key: 'Insert',
      code: 'Insert',
    }),
    true,
  )
  assert.equal(
    isPasteShortcutKeyDown({
      ctrlKey: true,
      metaKey: false,
      altKey: true,
      shiftKey: false,
      key: 'v',
      code: 'KeyV',
    }),
    false,
  )
})

test('splitValidAttachments separates oversized files from valid uploads', () => {
  const ok = new File([new Uint8Array(10)], 'ok.png', { type: 'image/png' })
  const big = new File([new Uint8Array(20)], 'huge.png', { type: 'image/png' })
  const res = splitValidAttachments([ok, big], (f) => (f.size > 15 ? '图片超过 8 MB' : ''))
  assert.equal(res.valid.length, 1)
  assert.equal(res.valid[0].name, 'ok.png')
  assert.equal(res.error, 'huge.png：图片超过 8 MB')
})

test('all major Astmora chat composers wire the unified clipboard paste hook', () => {
  for (const rel of [
    './src/screens/messages/composer.tsx',
    './src/screens/home.tsx',
    './src/components/group-chat-pane.tsx',
    './src/components/world/world-chat-drawer.tsx',
    './src/components/kanban/topology-chat-pane.tsx',
    './src/components/apps/app-agent-drawer.tsx',
  ]) {
    const src = read(rel)
    assert.match(src, /useClipboardFilePaste/, `${rel} should use useClipboardFilePaste`)
    assert.match(src, /clipboardPaste\.handlePaste/, `${rel} should wire clipboardPaste.handlePaste`)
    assert.match(src, /clipboardPaste\.handleKeyDown/, `${rel} should wire clipboardPaste.handleKeyDown`)
  }
})
