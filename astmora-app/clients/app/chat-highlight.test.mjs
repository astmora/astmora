import assert from 'node:assert/strict'
import test from 'node:test'

import {
  classifyInlineSyntax,
  detectFenceLanguage,
  formatFileTabLabels,
  linkifyBareWorkspacePaths,
  parseWorkspacePathTarget,
} from './src/lib/inline-code-semantics.ts'

test('parses recognized files, multi-segment paths, directories, and line anchors cleanly', () => {
  assert.deepEqual(parseWorkspacePathTarget('server.js'), {
    raw: 'server.js',
    path: 'server.js',
    displayDir: '',
    displayBase: 'server.js',
    isDirectory: false,
    lineStart: undefined,
    lineEnd: undefined,
  })

  assert.deepEqual(parseWorkspacePathTarget('package.json'), {
    raw: 'package.json',
    path: 'package.json',
    displayDir: '',
    displayBase: 'package.json',
    isDirectory: false,
    lineStart: undefined,
    lineEnd: undefined,
  })

  assert.deepEqual(parseWorkspacePathTarget('bench-shop/server.js'), {
    raw: 'bench-shop/server.js',
    path: 'bench-shop/server.js',
    displayDir: 'bench-shop/',
    displayBase: 'server.js',
    isDirectory: false,
    lineStart: undefined,
    lineEnd: undefined,
  })

  assert.deepEqual(parseWorkspacePathTarget('bench-shop/lib/store.js:42'), {
    raw: 'bench-shop/lib/store.js:42',
    path: 'bench-shop/lib/store.js',
    displayDir: 'bench-shop/lib/',
    displayBase: 'store.js',
    isDirectory: false,
    lineStart: 42,
    lineEnd: undefined,
  })

  assert.deepEqual(parseWorkspacePathTarget('domains/orders/'), {
    raw: 'domains/orders/',
    path: 'domains/orders',
    displayDir: 'domains/',
    displayBase: 'orders/',
    isDirectory: true,
  })

  assert.deepEqual(parseWorkspacePathTarget('AGENTS.md#L10-L20'), {
    raw: 'AGENTS.md#L10-L20',
    path: 'AGENTS.md',
    displayDir: '',
    displayBase: 'AGENTS.md',
    isDirectory: false,
    lineStart: 10,
    lineEnd: 20,
  })

  assert.deepEqual(
    parseWorkspacePathTarget('/home/alex/workspace/projects/astmora/README.md'),
    {
      raw: '/home/alex/workspace/projects/astmora/README.md',
      path: 'projects/astmora/README.md',
      displayDir: 'projects/astmora/',
      displayBase: 'README.md',
      isDirectory: false,
      lineStart: undefined,
      lineEnd: undefined,
    },
  )
})

test('rejects env placeholders, signals, routes, addresses, and js member accesses from file targets', () => {
  assert.equal(parseWorkspacePathTarget('DATA_DIR/shop.json'), null)
  assert.equal(parseWorkspacePathTarget('PUBLIC_DIR/index.html'), null)
  assert.equal(parseWorkspacePathTarget('SIGINT/SIGTERM'), null)
  assert.equal(parseWorkspacePathTarget('TCP/IP'), null)
  assert.equal(parseWorkspacePathTarget('GET /'), null)
  assert.equal(parseWorkspacePathTarget('GET /api/orders/:id'), null)
  assert.equal(parseWorkspacePathTarget('/api/orders'), null)
  assert.equal(parseWorkspacePathTarget('pass 26 / fail 0'), null)
  assert.equal(parseWorkspacePathTarget('127.0.0.1:8701'), null)
  assert.equal(parseWorkspacePathTarget('process.env'), null)
  assert.equal(parseWorkspacePathTarget('t.after'), null)
})

test('classifies inline syntax cleanly without tagging plain words', () => {
  assert.equal(classifyInlineSyntax('server.js').kind, 'file')
  assert.equal(classifyInlineSyntax('domains/orders/').kind, 'file')
  assert.deepEqual(classifyInlineSyntax('PORT=0'), {
    kind: 'env',
    name: 'PORT',
    value: '0',
  })
  assert.deepEqual(classifyInlineSyntax('GET /api/orders/:id'), {
    kind: 'route',
    method: 'GET',
    route: '/api/orders/:id',
  })
  assert.deepEqual(classifyInlineSyntax('/api/dashboard'), {
    kind: 'route',
    method: '',
    route: '/api/dashboard',
  })
  assert.equal(classifyInlineSyntax('node --test').kind, 'sh')
  assert.equal(classifyInlineSyntax('cd multi-domain-erp && node --test test/customers.test.js').kind, 'sh')
  assert.equal(classifyInlineSyntax('{ "error": "..." }').kind, 'json')
  assert.equal(classifyInlineSyntax('createOrdersDomain(dataDir,{catalog,customers})').kind, 'js')
  assert.equal(classifyInlineSyntax('listCustomers({ q })').kind, 'js')
  assert.equal(classifyInlineSyntax('>=1000').kind, 'js')
  assert.equal(classifyInlineSyntax('127.0.0.1').kind, 'js')
  assert.equal(classifyInlineSyntax('8721').kind, 'js')

  assert.equal(classifyInlineSyntax('HOST').kind, 'plain')
  assert.equal(classifyInlineSyntax('PORT').kind, 'plain')
  assert.equal(classifyInlineSyntax('SIGINT').kind, 'plain')
  assert.equal(classifyInlineSyntax('pending').kind, 'plain')
  assert.equal(classifyInlineSyntax('paid').kind, 'plain')
  assert.equal(classifyInlineSyntax('gold').kind, 'plain')
})

test('detects language for unlabelled fenced code blocks without false positives', () => {
  assert.equal(
    detectFenceLanguage('--- a/server.js\n+++ b/server.js\n@@ -1,2 +1,2 @@\n-old\n+new'),
    'diff',
  )
  assert.equal(detectFenceLanguage('{ "error": "not found", "ok": false }'), 'json')
  assert.equal(detectFenceLanguage('$ node --test bench-shop/test.js'), 'sh')
  assert.equal(detectFenceLanguage('pub fn handle_chat(id: &str) -> bool {\n  true\n}'), 'rs')
  assert.equal(
    detectFenceLanguage("import { useState } from 'react'\nconst [open, setOpen] = useState(false)"),
    'ts',
  )
  assert.equal(
    detectFenceLanguage('bench-shop/\n├── server.js\n└── lib/\n    └── store.js'),
    null,
  )
  assert.equal(detectFenceLanguage('第一行普通文本说明\n第二行普通文本说明'), null)
})

test('linkifies bare multi-segment workspace paths as markdown links without touching code, urls, or mime types', () => {
  assert.equal(
    linkifyBareWorkspacePaths('• bench-shop/server.js: HTTP 入口；查看 bench-shop/lib/store.js:42'),
    '• [bench-shop/server.js](bench-shop/server.js): HTTP 入口；查看 [bench-shop/lib/store.js:42](bench-shop/lib/store.js:42)',
  )
  assert.equal(
    linkifyBareWorkspacePaths(
      '保留 `already/backticked.js`、[link](bench-shop/server.js)、http://localhost:8000/app.js、github.com/org/repo.js、text/html、text/javascript、DATA_DIR/products.json 和 SIGINT/SIGTERM',
    ),
    '保留 `already/backticked.js`、[link](bench-shop/server.js)、http://localhost:8000/app.js、github.com/org/repo.js、text/html、text/javascript、DATA_DIR/products.json 和 SIGINT/SIGTERM',
  )
  assert.equal(
    linkifyBareWorkspacePaths('```text\nbench-shop/server.js\n```\n接着看 bench-shop/package.json'),
    '```text\nbench-shop/server.js\n```\n接着看 [bench-shop/package.json](bench-shop/package.json)',
  )
})

test('formats file tab labels and disambiguates duplicate basenames', () => {
  assert.deepEqual(
    formatFileTabLabels([
      { id: ':agents/mall-programmer/server.mjs', path: 'agents/mall-programmer/server.mjs', kind: 'file' },
      { id: ':agents/mall-programmer/src', path: 'agents/mall-programmer/src', kind: 'directory' },
      { id: ':agents/programmer/domains/orders/index.js', path: 'agents/programmer/domains/orders/index.js', kind: 'file' },
      { id: ':agents/programmer/domains/catalog/index.js', path: 'agents/programmer/domains/catalog/index.js', kind: 'file' },
    ]),
    {
      ':agents/mall-programmer/server.mjs': 'server.mjs',
      ':agents/mall-programmer/src': 'src/',
      ':agents/programmer/domains/orders/index.js': 'orders/index.js',
      ':agents/programmer/domains/catalog/index.js': 'catalog/index.js',
    },
  )
})
