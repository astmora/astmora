import assert from 'node:assert/strict'
import test from 'node:test'

import {
  getGlobalUiDockState,
  resetGlobalUiDockForTests,
  setGlobalCopilotDrawerOpen,
  setUiLauncherOpen,
  toggleGlobalCopilotDrawer,
  toggleUiLauncher,
} from './src/lib/global-ui-dock.ts'
import {
  formatWorkbenchPagePrompt,
  getActivePageContext,
  getPageQuickPrompts,
  pageBindingKey,
  registerPageContextOverride,
  resetPageContextForTests,
  resolveDefaultAgentForPage,
  resolveRoutePageContext,
  splitInjectedPageContext,
  syncRoutePageContext,
} from './src/lib/page-context.ts'

test('resolveRoutePageContext resolves native routes and query details', () => {
  const libCtx = resolveRoutePageContext('/library', { tab: 'media' })
  assert.equal(libCtx.routeKind, 'library')
  assert.equal(libCtx.title, '资料库')
  assert.equal(libCtx.details['视图'], 'media')

  const projCtx = resolveRoutePageContext('/projects', { project: 'astmora', section: 'board' })
  assert.equal(projCtx.routeKind, 'projects')
  assert.equal(projCtx.title, '项目 · astmora')
  assert.equal(projCtx.details['项目'], 'astmora')
  assert.equal(projCtx.details['子页'], 'board')

  const appCtx = resolveRoutePageContext('/app', { id: 'comfyui-workflow' }, 'ComfyUI 创作台')
  assert.equal(appCtx.routeKind, 'embedded-app')
  assert.equal(appCtx.title, 'ComfyUI 创作台')
  assert.equal(appCtx.details['工作台应用'], 'comfyui-workflow')

  const webCtx = resolveRoutePageContext('/app', { id: 'app_github', type: 'web' }, 'GitHub')
  assert.equal(webCtx.routeKind, 'embedded-app')
  assert.equal(webCtx.title, 'GitHub')
  assert.equal(webCtx.details['固定网页'], 'app_github')
})

test('page context store merges embedded webview override and cleans up on unregister', () => {
  resetPageContextForTests()
  syncRoutePageContext('/app', { id: 'comfyui-workflow' })
  assert.equal(getActivePageContext().embedded, null)

  const unregister = registerPageContextOverride('embedded-webview:a900001', {
    title: 'ComfyUI 创作台',
    subtitle: '内网直连应用',
    embedded: {
      tabId: 'a900001',
      cdpTabId: 'cdp-42',
      title: 'ComfyUI 创作台',
      url: 'http://192.168.31.110:8188',
      viaLan: true,
      inCdpMode: true,
      activeLease: null,
    },
  })

  const active = getActivePageContext()
  assert.equal(active.title, 'ComfyUI 创作台')
  assert.equal(active.embedded?.url, 'http://192.168.31.110:8188')
  assert.equal(active.embedded?.inCdpMode, true)

  const prompts = getPageQuickPrompts(active)
  assert.ok(prompts.some((p) => p.includes('ComfyUI')))

  unregister()
  assert.equal(getActivePageContext().embedded, null)
})

test('formatWorkbenchPagePrompt injects current page metadata and CDP browser context', () => {
  const ctx = resolveRoutePageContext('/app', { id: 'comfyui-workflow' }, 'ComfyUI 创作台')
  ctx.embedded = {
    tabId: 'a900001',
    cdpTabId: 'cdp-42',
    title: 'ComfyUI 创作台',
    url: 'http://192.168.31.110:8188',
    inCdpMode: true,
    activeLease: null,
  }

  const withCdp = formatWorkbenchPagePrompt({
    question: '帮我看下当前画布',
    pageContext: ctx,
    leaseMode: 'interactive',
    browserContext: {
      ok: true,
      tab_id: 'cdp-42',
      url: 'http://192.168.31.110:8188/',
      title: 'ComfyUI',
      text: 'CheckpointLoaderSimple',
    },
  })
  assert.match(withCdp, /当前工作台页面：ComfyUI 创作台/)
  assert.match(withCdp, /http:\/\/192\.168\.31\.110:8188/)
  assert.match(withCdp, /允许操作此页授权/)
  assert.match(withCdp, /CheckpointLoaderSimple/)
  assert.match(withCdp, /帮我看下当前画布/)

  const disabled = formatWorkbenchPagePrompt({
    question: '纯提问',
    pageContext: ctx,
    includePageContext: false,
  })
  assert.equal(disabled, '纯提问')
})

test('global ui dock store toggles copilot drawer and closes launcher popover when opening copilot', () => {
  resetGlobalUiDockForTests()
  assert.deepEqual(getGlobalUiDockState(), { copilotOpen: false, uiLauncherOpen: false })

  toggleUiLauncher()
  assert.equal(getGlobalUiDockState().uiLauncherOpen, true)

  toggleGlobalCopilotDrawer()
  assert.deepEqual(getGlobalUiDockState(), { copilotOpen: true, uiLauncherOpen: false })

  setUiLauncherOpen(true)
  assert.equal(getGlobalUiDockState().uiLauncherOpen, true)

  setGlobalCopilotDrawerOpen(false)
  assert.equal(getGlobalUiDockState().copilotOpen, false)
})

test('resolveDefaultAgentForPage automatically binds ComfyUI page to comfyui-lead and projects to owners', () => {
  const agents = [
    { id: 'intelligence-hub', name: '智能中枢', is_hub: true, plugins: [] },
    { id: 'comfyui-lead', name: 'ComfyUI 创作负责人', plugins: ['comfyui-workflow'] },
    { id: 'proj-astmora', name: 'Astmora 项目负责人', ownedProjects: ['astmora'] },
  ]

  const comfyCtx = resolveRoutePageContext('/app', { id: 'comfyui-workflow' }, 'ComfyUI 创作台')
  assert.equal(pageBindingKey(comfyCtx), 'app:comfyui-workflow')
  const comfyBind = resolveDefaultAgentForPage(comfyCtx, agents, 'intelligence-hub')
  assert.equal(comfyBind?.agentId, 'comfyui-lead')
  assert.equal(comfyBind?.boundBy, 'app')

  const webCtx = resolveRoutePageContext('/app', { id: 'comfyui-workflow', type: 'web' }, 'External')
  assert.equal(pageBindingKey(webCtx), 'web:comfyui-workflow')
  const webBind = resolveDefaultAgentForPage(webCtx, agents, 'intelligence-hub')
  assert.equal(webBind?.agentId, 'intelligence-hub')

  const projCtx = resolveRoutePageContext('/projects', { project: 'astmora' })
  assert.equal(pageBindingKey(projCtx), 'project:astmora')
  const projBind = resolveDefaultAgentForPage(projCtx, agents, 'intelligence-hub')
  assert.equal(projBind?.agentId, 'proj-astmora')
  assert.equal(projBind?.boundBy, 'project')

  const libCtx = resolveRoutePageContext('/library', {})
  const libBind = resolveDefaultAgentForPage(libCtx, agents, 'intelligence-hub')
  assert.equal(libBind?.agentId, 'intelligence-hub')

  const homeAgentCtx = resolveRoutePageContext('/home', { agent: 'proj-astmora', window: 'chat-1' }, '重构讨论')
  assert.equal(homeAgentCtx.routeKind, 'chat')
  assert.equal(homeAgentCtx.title, '重构讨论')
  assert.equal(homeAgentCtx.details['当前智能体'], 'proj-astmora')
  assert.equal(homeAgentCtx.details['会话窗口'], 'chat-1')
  assert.equal(pageBindingKey(homeAgentCtx), 'chat:proj-astmora')
  assert.equal(resolveDefaultAgentForPage(homeAgentCtx, agents, 'intelligence-hub')?.agentId, 'proj-astmora')

  const homeGroupCtx = resolveRoutePageContext('/home', { group: 'lgrp_123' }, '研发协作群')
  assert.equal(homeGroupCtx.routeKind, 'chat')
  assert.equal(homeGroupCtx.title, '研发协作群')
  assert.equal(pageBindingKey(homeGroupCtx), 'group:lgrp_123')
})

test('splitInjectedPageContext separates workbench page header from clean user question', () => {
  const ctx = resolveRoutePageContext('/app', { id: 'comfyui-workflow' }, 'ComfyUI 创作台')
  const formatted = formatWorkbenchPagePrompt({
    question: '检查当前模型列表',
    pageContext: ctx,
  })
  const parsed = splitInjectedPageContext(formatted)
  assert.ok(parsed)
  assert.equal(parsed.pageTitle, 'ComfyUI 创作台')
  assert.equal(parsed.userQuestion, '检查当前模型列表')
  assert.match(parsed.contextBlock, /ComfyUI 创作台/)
  assert.equal(splitInjectedPageContext('普通消息没有前缀'), null)
})
