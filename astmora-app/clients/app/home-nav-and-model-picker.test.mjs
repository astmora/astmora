import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'

import {
  acpActiveModelSummary,
  acpDefaultModeValue,
  acpModelOptions,
  acpPermissionOptions,
  acpProviderOptions,
  formatModelEngineButtonSummary,
  isRemoteAcpDevice,
} from './src/lib/model-engine.ts'

const read = (rel) => readFileSync(new URL(rel, import.meta.url), 'utf8')

test('model-engine helpers summarize API, shared API, local ACP, and cross-device ACP accurately', () => {
  assert.equal(isRemoteAcpDevice(''), false)
  assert.equal(isRemoteAcpDevice('local'), false)
  assert.equal(isRemoteAcpDevice('server'), false)
  assert.equal(isRemoteAcpDevice('node-mac'), true)

  const acpAgents = [
    {
      id: 'antigravity',
      name: 'Antigravity',
      available: true,
      currentMode: 'default',
      currentModel: 'gemini-4-neon-high',
      modes: [
        { id: 'default', name: 'Default' },
        { id: 'plan', name: 'Plan' },
      ],
      models: [
        { id: 'gemini-4-neon-high', name: 'Gemini Neon (High)' },
        { id: 'gemini-4-neon-xhigh', name: 'Gemini Neon (XHigh)' },
      ],
    },
    {
      id: 'codex',
      name: 'Codex',
      available: false,
      currentMode: '',
      currentModel: '',
      modes: [],
      models: [],
    },
  ]

  assert.deepEqual(acpProviderOptions('', acpAgents), [['antigravity', 'Antigravity']])
  assert.deepEqual(acpProviderOptions('codex', acpAgents), [
    ['antigravity', 'Antigravity'],
    ['codex', 'Codex（未安装）'],
  ])
  assert.equal(acpDefaultModeValue('antigravity', acpAgents), 'default')
  assert.deepEqual(acpPermissionOptions('antigravity', acpAgents), [
    ['default', 'Default'],
    ['plan', 'Plan'],
  ])
  assert.equal(
    acpActiveModelSummary('gemini-4-neon-xhigh', 'antigravity', acpAgents),
    'Gemini Neon (XHigh)',
  )
  assert.equal(acpActiveModelSummary('', 'antigravity', acpAgents), 'Gemini Neon (High)')
  assert.equal(acpModelOptions('', 'antigravity', acpAgents)[0][1], '默认 (Gemini Neon (High))')

  // Plain API model
  const apiRes = formatModelEngineButtonSummary({
    model: 'MiniMax-M4',
    apiProviders: [{ id: 'astmora-official', name: '官方渠道', vendor: '', models: ['MiniMax-M4'] }],
    acpAgent: '',
    acpModel: '',
    acpDevice: '',
    acpAgents,
    clients: [],
  })
  assert.deepEqual(apiRes, {
    label: 'MiniMax-M4',
    title: '模型与引擎 · MiniMax-M4',
    isAcp: false,
    isSharedOrRemote: false,
  })

  // Shared API model
  const sharedRes = formatModelEngineButtonSummary({
    model: 'share~peer1~prov~claude-opus-5-5',
    apiModels: [
      {
        id: 'share~peer1~prov~claude-opus-5-5',
        providerId: 'share.peer1',
        upstreamModel: 'claude-opus-5-5',
        protocol: 'openai_chat',
        contextTokens: 200_000,
        vendor: 'anthropic',
      },
    ],
    apiProviders: [
      {
        id: 'share.peer1',
        name: 'MacStudio · 算力分享',
        vendor: '',
        models: ['share~peer1~prov~claude-opus-5-5'],
      },
    ],
    acpAgent: '',
    acpModel: '',
    acpDevice: '',
    acpAgents,
    clients: [],
  })
  assert.equal(sharedRes.label, 'claude-opus-5-5 · MacStudio')
  assert.equal(sharedRes.isSharedOrRemote, true)

  // Cross-device ACP compute share
  const crossRes = formatModelEngineButtonSummary({
    model: 'glm-5.3',
    apiProviders: [],
    acpAgent: 'antigravity',
    acpModel: 'gemini-4-neon-xhigh',
    acpDevice: 'node-mac',
    acpAgents,
    agentDevice: 'node-linux',
    clients: [
      { id: 'node-mac', name: 'MacBook', online: true, acpAgents: [] },
      { id: 'node-linux', name: 'Linux工作站', online: true, acpAgents: [] },
    ],
  })
  assert.equal(crossRes.label, 'Gemini Neon (XHigh) · MacBook → Linux工作站')
  assert.equal(crossRes.isAcp, true)
  assert.equal(crossRes.isSharedOrRemote, true)
})

test('HomeLauncher shares ModelEngineDialog with Messages without the old 14-model cap', () => {
  const home = read('./src/screens/home.tsx')
  const messages = read('./src/screens/messages.tsx')
  const dialog = read('./src/components/model-engine-dialog.tsx')

  assert.match(home, /<ModelEngineDialog/)
  assert.match(home, /formatModelEngineButtonSummary/)
  assert.match(home, /saveWindowAcp/)
  assert.doesNotMatch(home, /\.slice\(0,\s*14\)/)
  assert.doesNotMatch(home, /模型引擎/)

  assert.match(messages, /<ModelEngineDialog/)
  assert.match(messages, /formatModelEngineButtonSummary/)

  assert.match(dialog, /groupModelsByPrefix/)
  assert.match(dialog, /API 渠道/)
  assert.match(dialog, /ACP 提供商/)
  assert.match(dialog, /搜索模型…/)
})

test('AppSidebar separates Command Center (/home) and Messages (/) and eliminates split navigation', () => {
  const sidebar = read('./src/components/layout/app-sidebar.tsx')
  const shell = read('./src/shell.tsx')
  const rail = read('./src/components/home/conversation-rail.tsx')
  const home = read('./src/screens/home.tsx')

  // Separate top-level icons with non-overlapping active states
  assert.doesNotMatch(sidebar, /active=\{homeActive \|\| messagesActive\}/)
  assert.match(sidebar, /to="\/home"[\s\S]*?active=\{homeActive\}[\s\S]*?icon=\{Home\}/)
  assert.match(sidebar, /to="\/"[\s\S]*?active=\{messagesActive\}[\s\S]*?icon=\{MessageSquare\}/)
  assert.doesNotMatch(sidebar, /经典消息工作台/)

  // Shell tracks both /home rail and / roster open state for titlebar parity
  assert.match(shell, /messagesRosterOpen/)
  assert.match(shell, /astmora:home-rail-changed/)
  assert.match(shell, /astmora:open-home-rail/)
  assert.match(shell, /astmora:close-home-rail/)

  // Home launcher and rail route directly into unified / messages workbench and surface collapsed-rail reopen
  assert.match(home, /ensureMessagesRoster\(\)/)
  assert.match(home, /展开会话栏/)
  assert.match(rail, /收起会话栏/)
  assert.match(rail, /消息工作台/)
  assert.match(rail, /服务通知/)
  assert.match(rail, /makeGroupAgentParam/)
})
