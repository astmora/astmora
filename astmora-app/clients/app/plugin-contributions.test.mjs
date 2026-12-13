import assert from 'node:assert/strict'
import test from 'node:test'

import {
  collectPluginCommands,
  collectPluginComposerActions,
  collectPluginSlashCommands,
  collectPluginStatusBarItems,
  collectPluginWorkbenchPanels,
  interpolatePromptTemplate,
  isWorkbenchPluginTabId,
  makeWorkbenchPluginTabId,
  matchPluginSlashCommands,
  parsePluginSlashInput,
  parseWorkbenchPluginTabId,
} from './src/lib/plugin-contributions.ts'

const SAMPLE_PLUGINS = [
  {
    manifest: {
      id: 'alpha-ext',
      name: 'Alpha 扩展',
      version: '1.2.0',
      icon: 'puzzle',
      contributes: {
        commands: [
          {
            id: 'open-inspector',
            title: '打开检查器',
            category: 'Alpha',
            action: { type: 'open_panel', target: 'inspector' },
          },
          {
            id: 'sync-now',
            title: '立即同步',
            action: { type: 'rpc', method: 'sync' },
          },
        ],
        slash_commands: [
          {
            name: 'alpha',
            title: 'Alpha 助手',
            description: '处理 Alpha 请求',
            arg_hint: '<查询>',
            action: { type: 'run_prompt', prompt: '请处理 Alpha：{{args}}' },
          },
        ],
        workbench_panels: [
          {
            id: 'inspector',
            title: '检查器',
            html_entry: 'ui/inspector.html',
            bridge_scopes: ['storage', 'rpc'],
            default_width: 480,
          },
        ],
        status_bar: [
          {
            id: 'pill',
            side: 'right',
            priority: 60,
            label: 'Alpha',
            tone: 'ok',
            command: 'open-inspector',
          },
        ],
        composer_actions: [
          {
            id: 'quick',
            label: 'Alpha',
            command: 'open-inspector',
          },
        ],
      },
    },
    status: { enabled: true },
  },
  {
    manifest: {
      id: 'disabled-ext',
      name: '已停用扩展',
      version: '1.0.0',
      contributes: {
        commands: [
          {
            id: 'hidden',
            title: '不应出现',
            action: { type: 'open_ui' },
          },
        ],
        slash_commands: [
          {
            name: 'secret',
            title: '停用命令',
            description: '不可用',
            action: { type: 'run_prompt', prompt: 'nope' },
          },
        ],
        workbench_panels: [
          {
            id: 'hidden-panel',
            title: '停用面板',
            html_entry: 'ui/hidden.html',
          },
        ],
        status_bar: [
          {
            id: 'hidden-pill',
            side: 'left',
            label: '隐藏',
          },
        ],
        composer_actions: [
          {
            id: 'hidden-btn',
            label: '隐藏',
            command: 'hidden',
          },
        ],
      },
    },
    status: { enabled: false },
  },
]

test('collectors expose only enabled plugin contributions generically', () => {
  const cmds = collectPluginCommands(SAMPLE_PLUGINS)
  assert.equal(cmds.length, 2)
  assert.equal(cmds[0].key, 'alpha-ext:open-inspector')
  assert.equal(cmds[1].action.type, 'rpc')

  const slashes = collectPluginSlashCommands(SAMPLE_PLUGINS)
  assert.equal(slashes.length, 1)
  assert.equal(slashes[0].cmd, '/alpha')

  const panels = collectPluginWorkbenchPanels(SAMPLE_PLUGINS)
  assert.equal(panels.length, 1)
  assert.equal(panels[0].tabId, 'plugin:alpha-ext:inspector')
  assert.equal(panels[0].htmlEntry, 'ui/inspector.html')
  assert.equal(panels[0].defaultWidth, 480)

  const statusItems = collectPluginStatusBarItems(SAMPLE_PLUGINS)
  assert.equal(statusItems.length, 1)
  assert.equal(statusItems[0].slotId, 'plugin:alpha-ext:pill')
  assert.equal(statusItems[0].tone, 'ok')

  const composerActions = collectPluginComposerActions(SAMPLE_PLUGINS)
  assert.equal(composerActions.length, 1)
  assert.equal(composerActions[0].command, 'open-inspector')
})

test('slash command matching, parsing, and prompt interpolation work cleanly', () => {
  assert.equal(matchPluginSlashCommands(SAMPLE_PLUGINS, '/al').length, 1)
  assert.equal(matchPluginSlashCommands(SAMPLE_PLUGINS, '/sec').length, 0)
  assert.equal(matchPluginSlashCommands(SAMPLE_PLUGINS, '//alpha').length, 0)

  const parsed = parsePluginSlashInput(SAMPLE_PLUGINS, '/alpha 查看状态')
  assert.ok(parsed)
  assert.equal(parsed.command.pluginId, 'alpha-ext')
  assert.equal(parsed.arg, '查看状态')
  assert.equal(
    interpolatePromptTemplate(parsed.command.action.prompt ?? '', parsed.arg),
    '请处理 Alpha：查看状态',
  )
  assert.equal(interpolatePromptTemplate('分析任务', 'BUG-42'), '分析任务\n\nBUG-42')
})

test('workbench plugin tab id helpers round-trip cleanly', () => {
  const id = makeWorkbenchPluginTabId('my-ext', 'main')
  assert.equal(id, 'plugin:my-ext:main')
  assert.equal(isWorkbenchPluginTabId(id), true)
  assert.equal(isWorkbenchPluginTabId('process'), false)
  assert.deepEqual(parseWorkbenchPluginTabId(id), { pluginId: 'my-ext', panelId: 'main' })
  assert.equal(parseWorkbenchPluginTabId('plugin:bad'), null)
})
