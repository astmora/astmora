import { useQuery } from '@tanstack/react-query'
import { useNavigate } from '@tanstack/react-router'
import {
  forwardRef,
  useCallback,
  useEffect,
  useImperativeHandle,
  useMemo,
  useRef,
  useState,
} from 'react'
import {
  ArrowUp,
  AudioLines,
  Brain,
  ChevronDown,
  CircleStop,
  CornerDownRight,
  Globe,
  Loader2,
  Paperclip,
  Scan,
  ShieldAlert,
  ShieldCheck,
  Terminal,
  Trash2,
  X,
  Zap,
} from 'lucide-react'
import {
  acpDefaultModeValue,
  acpPermissionOptions,
  formatModelEngineButtonSummary,
  ModelEngineDialog,
} from '@/components/model-engine-dialog'
import { fetchPlugins } from '@/components/plugins/api'
import {
  dispatchPluginToast,
  matchPluginSlashCommands,
  parsePluginSlashInput,
  PLUGIN_CHAT_COMPOSE_EVENT,
  type ResolvedPluginSlashCommand,
} from '@/lib/plugin-contributions'
import { executePluginAction } from '@/lib/plugin-runtime-host'
import { randomUuid } from '@/lib/random-id'
import {
  getSlashArgMode,
  matchSlashCommands,
  parseSlashInput,
  type SlashCommandId,
} from '@/lib/slash-commands'
import {
  attachmentLimitMessage,
  composeAttachmentMessage,
  uploadChatFile,
  type AcpAgentOption,
  type Agent,
  type ApiModelMeta,
  type ApiProviderGroup,
  type SecurityPermissionMode,
} from '../../api'
import type { WorkClient } from '../../client'
import { Face } from '../../face'
import { isTouchComposer } from '../../interaction'
import { displayName, sortAgents, subtitle } from '../../people'
import {
  captureShellRegion,
  captureViewport,
  desktopPayloadToFile,
  screenshotName,
  SHELL_SCREENSHOT_UNAVAILABLE,
  usesDesktopShellScreenshot,
  type DesktopImagePayload,
  type ScreenshotCrop,
} from '../../screenshot'
import { isTauriDesktop } from '../../server-base'
import {
  insertTextIntoInput,
  useClipboardFilePaste,
} from '@/lib/use-clipboard-file-paste'
import { nextFrame, ScreenshotSelectLayer } from './screenshot-layer'
import { MenuSelect } from './switcher-sheet'
import {
  effortLabel,
  queueLabel,
  securityModeLabel,
  type PendingAttachment,
  type QueuedSend,
} from './turn-utils'

import {
  ComposerSendChoiceDialog,
  type ComposerHandle,
  type SlashPopupItem,
} from './composer-dialogs'
export type { ComposerHandle, SlashPopupItem }

export const Composer = forwardRef<
  ComposerHandle,
  {
    name: string
    ready: boolean
    busy: boolean
    queue: QueuedSend[]
    pendingSteers?: string[]
    agents?: Agent[]
    onSlashCommand?: (id: SlashCommandId, arg: string) => void
    model: string
    defaultModel?: string
    models: string[]
    apiModels?: ApiModelMeta[]
    apiProviders: ApiProviderGroup[]
    apiRefreshing?: boolean
    onRefreshApi?: () => void
    onOpenSettings?: () => void
    effort: string
    securityMode: SecurityPermissionMode
    onSecurityMode: (mode: SecurityPermissionMode) => void
    agentDevice: string
    clients: WorkClient[]
    onRefreshPeers?: () => void
    onOpenDevices?: () => void
    acpDevice: string
    acpAgent: string
    acpMode: string
    acpModel: string
    localAcpAgents: AcpAgentOption[]
    acpAgents: AcpAgentOption[]
    acpProbing?: boolean
    onRefreshAcp?: (provider: string, deviceId?: string) => void
    lastAcpProvider?: string
    acpDisabled?: boolean
    onAcpAgent: (value: string, deviceId?: string) => void
    onAcpMode: (value: string) => void
    onAcpModel: (value: string) => void
    onSend: (message: string) => void
    onEnqueue: (message: string) => void
    onSteer?: (message: string) => void
    onSendNow: (message: string) => void
    onSendQueued: (id: string) => void
    onRemoveQueued: (id: string) => void
    onStop: () => void
    onOpenVoice?: () => void
    onModel: (value: string) => void
    onEffort: (value: string) => void
    onError?: (message: string) => void
  }
>(function Composer(
  { name, ready, busy, queue, pendingSteers = [], agents = [], onSlashCommand, model, defaultModel, models, apiModels, apiProviders, apiRefreshing, onRefreshApi, onOpenSettings, effort, securityMode, onSecurityMode, agentDevice, clients, onRefreshPeers, onOpenDevices, acpDevice, acpAgent, acpMode, acpModel, localAcpAgents, acpAgents, acpProbing, onRefreshAcp, lastAcpProvider, acpDisabled, onAcpAgent, onAcpMode, onAcpModel, onSend, onEnqueue, onSteer, onSendNow, onSendQueued, onRemoveQueued, onStop, onOpenVoice, onModel, onEffort, onError },
  ref,
) {
  const navigate = useNavigate()
  const pluginsQuery = useQuery({
    queryKey: ['plugins'],
    queryFn: fetchPlugins,
    staleTime: 20_000,
    retry: false,
  })
  const installedPlugins = pluginsQuery.data?.plugins ?? []
  const [draft, setDraft] = useState('')
  const [files, setFiles] = useState<PendingAttachment[]>([])
  const [uploading, setUploading] = useState(false)
  const [choiceOpen, setChoiceOpen] = useState(false)
  const [engineModalOpen, setEngineModalOpen] = useState(false)
  const [shooting, setShooting] = useState(false)
  const [selecting, setSelecting] = useState(false)
  const [slashIndex, setSlashIndex] = useState(0)
  const [slashDismissed, setSlashDismissed] = useState(false)
  const slashListRef = useRef<HTMLDivElement>(null)
  const draftRef = useRef<HTMLTextAreaElement>(null)
  const fileRef = useRef<HTMLInputElement>(null)
  const filesRef = useRef(files)
  const shotLock = useRef(false)
  const delivering = useRef(false)
  const alive = useRef(true)
  filesRef.current = files

  const openEnginePicker = useCallback(() => {
    setEngineModalOpen(true)
  }, [])

  useImperativeHandle(
    ref,
    () => ({
      blur: () => draftRef.current?.blur(),
      insertContext: (text: string, incomingFiles?: File[]) => {
        if (incomingFiles && incomingFiles.length > 0) {
          addFiles(incomingFiles)
        }
        const trimmed = text.trim()
        if (trimmed) {
          setDraft((prev) => (prev.trim() ? `${prev.trimEnd()}\n\n${trimmed}` : trimmed))
        }
        requestAnimationFrame(() => draftRef.current?.focus())
      },
      openEngineModal: openEnginePicker,
    }),
    [openEnginePicker],
  )

  const slashPopupItems = useMemo<SlashPopupItem[]>(() => {
    if (!onSlashCommand || !draft.startsWith('/') || draft.startsWith('//') || draft.includes('\n')) {
      return []
    }
    const argMode = getSlashArgMode(draft)
    if (argMode.kind === 'agent') {
      const needle = argMode.query
      const resolveName = (item: Agent) => {
        const peerName = item.deviceId
          ? (clients.find((c) => c.id === item.deviceId)?.name ?? '')
          : ''
        return displayName(item, peerName)
      }
      return sortAgents(agents)
        .filter((item) => {
          if (!needle) return true
          return [resolveName(item), item.id, item.roleName, subtitle(item)]
            .join(' ')
            .toLowerCase()
            .includes(needle)
        })
        .slice(0, 10)
        .map((item) => ({
          kind: 'agent',
          key: `agent:${item.id}`,
          agent: item,
          title: resolveName(item),
          description: subtitle(item) || item.id,
        }))
    }
    if (argMode.kind === 'device') {
      const needle = argMode.query
      const entries: SlashPopupItem[] = [
        {
          kind: 'device',
          key: 'device:server',
          value: 'server',
          title: 'Server（本机服务端）',
          description: '切回在服务端本机执行工具与命令',
        },
        ...clients.map((client) => ({
          kind: 'device' as const,
          key: `device:${client.id}`,
          value: client.id,
          title: client.name || client.id,
          description: `${client.os || client.kind || 'device'} · ${client.id}`,
        })),
      ]
      return entries.filter((entry) =>
        !needle
          ? true
          : `${entry.title} ${entry.description}`.toLowerCase().includes(needle),
      )
    }
    if (argMode.kind === 'mode') {
      const needle = argMode.query
      const modes: SlashPopupItem[] = [
        {
          kind: 'mode',
          key: 'mode:read_only',
          value: 'read_only',
          title: 'read_only（只读）',
          description: '禁止写入文件与执行破坏性命令',
        },
        {
          kind: 'mode',
          key: 'mode:workspace_write',
          value: 'workspace_write',
          title: 'workspace_write（工作区写入）',
          description: '允许在工作区读写文件，高危命令需审批',
        },
        {
          kind: 'mode',
          key: 'mode:danger_full_access',
          value: 'danger_full_access',
          title: 'danger_full_access（完全权限）',
          description: '跳过常规审批，直接执行所有操作',
        },
      ]
      return modes.filter((entry) =>
        !needle
          ? true
          : `${entry.title} ${entry.description}`.toLowerCase().includes(needle),
      )
    }
    return [
      ...matchSlashCommands(draft).map((spec) => ({
        kind: 'command' as const,
        key: `cmd:${spec.id}`,
        cmd: spec.cmd,
        argHint: spec.argHint,
        title: spec.title,
        description: spec.description,
        shortcut: spec.shortcut,
        commandId: spec.id,
      })),
      ...matchPluginSlashCommands(installedPlugins, draft).map((pc) => ({
        kind: 'plugin-command' as const,
        key: `plugin-slash:${pc.key}`,
        cmd: pc.cmd,
        argHint: pc.argHint,
        title: pc.title,
        description: pc.description,
        pluginName: pc.pluginName,
        command: pc,
      })),
    ]
  }, [agents, clients, draft, installedPlugins, onSlashCommand])

  const slashPopupOpen = ready && !uploading && !slashDismissed && slashPopupItems.length > 0

  useEffect(() => {
    setSlashIndex(0)
    setSlashDismissed(false)
  }, [draft])

  useEffect(() => {
    if (!slashPopupOpen) return
    const activeEl = slashListRef.current?.querySelector<HTMLElement>('[data-slash-active="true"]')
    activeEl?.scrollIntoView({ block: 'nearest' })
  }, [slashIndex, slashPopupOpen])

  function runPluginSlashCommand(command: ResolvedPluginSlashCommand, arg: string) {
    setDraft('')
    setSlashDismissed(false)
    onError?.('')
    void executePluginAction(command.pluginId, command.action, {
      navigate: (opts) => navigate(opts as never),
      plugins: installedPlugins,
      args: arg,
      onSendPrompt: (text) => {
        if (busy) onEnqueue(text)
        else onSend(text)
      },
      onInsertPrompt: (text) => {
        setDraft((prev) => (prev.trim() ? `${prev.trimEnd()}\n\n${text}` : text))
        requestAnimationFrame(() => draftRef.current?.focus())
      },
    }).catch((err: unknown) => {
      const msg = err instanceof Error ? err.message : '执行插件斜杠命令失败'
      onError?.(msg)
      dispatchPluginToast(msg, 'error')
    })
  }

  function runSlashPopupItem(item: SlashPopupItem) {
    if (item.kind === 'plugin-command') {
      if (item.argHint) {
        setDraft(`${item.cmd} `)
        requestAnimationFrame(() => draftRef.current?.focus())
        return
      }
      runPluginSlashCommand(item.command, '')
      requestAnimationFrame(() => draftRef.current?.focus())
      return
    }
    if (!onSlashCommand) return
    setDraft('')
    setSlashDismissed(false)
    onError?.('')
    if (item.kind === 'command') {
      onSlashCommand(item.commandId, '')
    } else if (item.kind === 'agent') {
      onSlashCommand('agents', item.agent.id)
    } else if (item.kind === 'device') {
      onSlashCommand('device', item.value)
    } else if (item.kind === 'mode') {
      onSlashCommand('mode', item.value)
    }
    requestAnimationFrame(() => draftRef.current?.focus())
  }

  function autocompleteSlashItem(item: SlashPopupItem) {
    if (item.kind === 'command' || item.kind === 'plugin-command') {
      setDraft(item.argHint ? `${item.cmd} ` : item.cmd)
    } else if (item.kind === 'agent') {
      setDraft(`/agent ${item.agent.id}`)
    } else if (item.kind === 'device') {
      setDraft(`/device ${item.value}`)
    } else if (item.kind === 'mode') {
      setDraft(`/mode ${item.value}`)
    }
    requestAnimationFrame(() => draftRef.current?.focus())
  }

  useEffect(() => {
    const onPluginCompose = (event: Event) => {
      if (!ready) return
      const detail = (event as CustomEvent<{ mode?: string; text?: string }>).detail
      const text = typeof detail?.text === 'string' ? detail.text.trim() : ''
      if (!text) return
      if (detail?.mode === 'send') {
        if (busy) onEnqueue(text)
        else onSend(text)
      } else {
        setDraft((prev) => (prev.trim() ? `${prev.trimEnd()}\n\n${text}` : text))
        requestAnimationFrame(() => draftRef.current?.focus())
      }
    }
    window.addEventListener(PLUGIN_CHAT_COMPOSE_EVENT, onPluginCompose)
    return () => window.removeEventListener(PLUGIN_CHAT_COMPOSE_EVENT, onPluginCompose)
  }, [busy, onEnqueue, onSend, ready])

  useEffect(() => {
    alive.current = true
    return () => {
      alive.current = false
      for (const item of filesRef.current) {
        if (item.preview) URL.revokeObjectURL(item.preview)
      }
    }
  }, [])

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      const target = event.target
      if (target instanceof HTMLElement && target.closest('[role="listbox"], [role="dialog"]')) return
      if (!(event.ctrlKey || event.metaKey) || event.key.toLowerCase() !== 'l') return
      event.preventDefault()
      draftRef.current?.focus()
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [])

  const takeScreenshotRef = useRef<() => void>(() => {})

  const addFilesRef = useRef<(list: File[] | FileList) => void>(() => {})
  addFilesRef.current = addFiles

  useEffect(() => {
    if (!isTauriDesktop() || typeof window === 'undefined') return
    const listen = (
      window as Window & {
        __TAURI__?: {
          event?: {
            listen?: <T = unknown>(
              event: string,
              cb: (ev: { payload?: T }) => void,
            ) => Promise<() => void>
          }
        }
      }
    ).__TAURI__?.event?.listen
    if (typeof listen !== 'function') return
    let cancelled = false
    const unlisteners: Array<() => void> = []
    void Promise.all([
      listen('desktop://screenshot-requested', () => {
        takeScreenshotRef.current()
      }),
      listen<DesktopImagePayload>('desktop://screenshot-captured', (ev) => {
        const payload = ev?.payload
        if (!payload?.data_base64) return
        try {
          const file = desktopPayloadToFile(payload, screenshotName())
          addFilesRef.current([file])
        } catch {
          // ignore malformed screenshot payload
        }
      }),
    ])
      .then((fns) => {
        if (cancelled) {
          for (const fn of fns) fn()
        } else {
          unlisteners.push(...fns)
        }
      })
      .catch(() => {})
    return () => {
      cancelled = true
      for (const fn of unlisteners) fn()
    }
  }, [])

  function takeScreenshot() {
    if (shotLock.current || selecting || shooting) return
    if (!ready || uploading) return
    onError?.('')
    if (usesDesktopShellScreenshot()) {
      void captureFromShell()
      return
    }
    setSelecting(true)
  }
  takeScreenshotRef.current = takeScreenshot

  async function captureFromShell() {
    if (shotLock.current) return
    shotLock.current = true
    setShooting(true)
    onError?.('')
    try {
      const file = await captureShellRegion()
      if (!alive.current || !file) return
      addFiles([file])
    } catch (caught) {
      if (!alive.current) return
      if (caught instanceof Error && caught.message === SHELL_SCREENSHOT_UNAVAILABLE) {
        setSelecting(true)
        return
      }
      onError?.(caught instanceof Error && caught.message ? caught.message : '没有截到画面')
    } finally {
      shotLock.current = false
      if (alive.current) setShooting(false)
    }
  }

  const clipboardPaste = useClipboardFilePaste({
    enabled: ready && !uploading,
    onFiles: (incoming) => addFiles(incoming),
    onError,
    onRestoreText: (text) => insertTextIntoInput(draftRef.current, text, setDraft),
  })

  function cancelScreenshot() {
    if (shotLock.current) return
    setSelecting(false)
  }

  async function confirmScreenshot(crop: ScreenshotCrop | null) {
    if (shotLock.current) return
    shotLock.current = true
    setSelecting(false)
    setShooting(true)
    onError?.('')
    try {
      await nextFrame()
      await nextFrame()
      if (!alive.current) return
      const file = await captureViewport(crop)
      if (!alive.current) return
      addFiles([file])
    } catch (caught) {
      onError?.(caught instanceof Error && caught.message ? caught.message : '没有截到画面')
    } finally {
      shotLock.current = false
      setShooting(false)
    }
  }

  function addFiles(list: FileList | File[]) {
    const incoming = Array.from(list)
    if (incoming.length === 0) return
    const accepted: PendingAttachment[] = []
    let rejected = ''
    for (const file of incoming) {
      const reason = attachmentLimitMessage(file)
      if (reason) {
        rejected = reason
        continue
      }
      accepted.push({
        id: randomUuid(),
        file,
        preview: file.type.startsWith('image/') ? URL.createObjectURL(file) : '',
      })
    }
    if (accepted.length > 0) setFiles((current) => [...current, ...accepted])
    onError?.(rejected)
  }

  function removeFile(id: string) {
    setFiles((current) => {
      const found = current.find((item) => item.id === id)
      if (found?.preview) URL.revokeObjectURL(found.preview)
      return current.filter((item) => item.id !== id)
    })
  }

  const canSteer = Boolean(onSteer) && !(acpAgent && !acpDisabled)

  async function deliver(mode: 'send' | 'queue' | 'steer' | 'now', overrideMessage?: string) {
    const message = (overrideMessage ?? draft).trim()
    if (delivering.current || !ready || uploading || (!message && files.length === 0)) return
    delivering.current = true
    setUploading(true)
    onError?.('')
    try {
      const uploaded = []
      for (const item of files) uploaded.push(await uploadChatFile(item.file))
      const text = composeAttachmentMessage(message, uploaded)
      if (!text) return
      for (const item of files) {
        if (item.preview) URL.revokeObjectURL(item.preview)
      }
      setDraft('')
      setFiles([])
      setChoiceOpen(false)
      if (mode === 'steer') {
        if (onSteer) onSteer(text)
        else onEnqueue(text)
      } else if (mode === 'now') onSendNow(text)
      else if (mode === 'queue') onEnqueue(text)
      else onSend(text)
    } catch (caught) {
      onError?.(caught instanceof Error ? caught.message : '附件没有传上去')
    } finally {
      delivering.current = false
      setUploading(false)
    }
  }

  function send() {
    if (!ready || uploading || (!draft.trim() && files.length === 0)) return
    if (files.length === 0 && onSlashCommand) {
      const parsed = parseSlashInput(draft)
      if (parsed.kind === 'command') {
        setDraft('')
        onError?.('')
        onSlashCommand(parsed.spec.id, parsed.arg)
        return
      }
      if (parsed.kind === 'unknown') {
        const pluginSlash = parsePluginSlashInput(installedPlugins, draft)
        if (pluginSlash) {
          runPluginSlashCommand(pluginSlash.command, pluginSlash.arg)
          return
        }
        onError?.(
          `未识别的命令 ${parsed.rawCmd}，输入 /help 查看全部命令，或以 // 开头发送普通文本`,
        )
        return
      }
      if (parsed.kind === 'escaped') {
        if (busy) {
          setChoiceOpen(true)
          return
        }
        void deliver('send', parsed.text)
        return
      }
    }
    if (busy) {
      setChoiceOpen(true)
      return
    }
    void deliver('send')
  }

  const hasDraft = Boolean(draft.trim() || files.length)
  const canPressSend = ready && !uploading && hasDraft

  return (
    <form
      className="shrink-0 px-5 pt-1 pb-[max(0.75rem,env(safe-area-inset-bottom))] md:px-8"
      onSubmit={(event) => {
        event.preventDefault()
        send()
      }}
    >
      <div className="mx-auto w-full max-w-[840px]">
        {pendingSteers.length > 0 && (
          <ul className="mb-2 flex flex-col gap-1.5">
            {pendingSteers.map((steerText, index) => (
              <li
                key={`${index}-${steerText.slice(0, 24)}`}
                className="flex items-center gap-2 rounded-xl border border-brand/30 bg-brand/10 px-3 py-1.5 text-xs"
              >
                <CornerDownRight
                  size={13}
                  strokeWidth={1.75}
                  className="shrink-0 text-brand-bright"
                />
                <span className="shrink-0 font-medium text-brand-bright">
                  插队纠偏 · 待下轮注入
                </span>
                <p className="min-w-0 flex-1 truncate text-foreground" title={steerText}>
                  {queueLabel(steerText)}
                </p>
              </li>
            ))}
          </ul>
        )}
        {queue.length > 0 && (
          <ul className="mb-2 flex flex-col gap-1.5">
            {queue.map((item) => (
              <li
                key={item.id}
                className="flex items-center gap-2 rounded-xl border border-border bg-muted px-3 py-2"
              >
                <p className="min-w-0 flex-1 truncate text-sm" title={item.text}>
                  {queueLabel(item.text)}
                </p>
                <button
                  type="button"
                  className="shrink-0 text-xs text-muted-foreground hover:text-foreground"
                  onClick={() => onSendQueued(item.id)}
                >
                  立即发送
                </button>
                <button
                  type="button"
                  aria-label="移除这条排队消息"
                  className="inline-flex size-7 shrink-0 items-center justify-center rounded-lg text-muted-foreground hover:bg-accent hover:text-foreground"
                  onClick={() => onRemoveQueued(item.id)}
                >
                  <Trash2 size={14} strokeWidth={1.5} />
                </button>
              </li>
            ))}
          </ul>
        )}
        <div
          className="composer-shell relative rounded-2xl border border-border-accent/90 bg-card px-4 pt-3 pb-2.5 shadow-[var(--shadow-card)] transition-all duration-150 focus-within:border-brand/55 focus-within:ring-[3px] focus-within:ring-brand/14 dark:focus-within:border-brand-bright/45 dark:focus-within:ring-brand-bright/14"
          onPaste={clipboardPaste.handlePaste}
        >
        {slashPopupOpen && (
          <div
            role="listbox"
            aria-label="斜杠快捷命令"
            className="absolute inset-x-0 bottom-full z-30 mb-2 overflow-hidden rounded-2xl border border-border-accent/90 bg-popover/95 text-popover-foreground shadow-[var(--shadow-popover)] backdrop-blur-xl"
          >
            <div className="flex items-center justify-between border-b border-border/70 px-3 py-1.5 text-[11px] text-muted-foreground">
              <span className="inline-flex items-center gap-1.5 font-medium text-foreground">
                <Terminal size={11.5} strokeWidth={1.7} />
                <span>快捷命令</span>
              </span>
              <span className="hidden sm:inline">↑↓ 选择 · Tab 补全 · Enter 执行 · Esc 关闭</span>
            </div>
            <div ref={slashListRef} className="max-h-60 space-y-0.5 overflow-y-auto p-1">
              {slashPopupItems.map((item, idx) => {
                const active = idx === slashIndex
                return (
                  <button
                    key={item.key}
                    type="button"
                    role="option"
                    aria-selected={active}
                    data-slash-active={active ? 'true' : undefined}
                    onMouseEnter={() => setSlashIndex(idx)}
                    onMouseDown={(event) => {
                      event.preventDefault()
                      runSlashPopupItem(item)
                    }}
                    className={`flex w-full items-center gap-2.5 rounded-lg px-2.5 py-1.5 text-left transition-colors ${
                      active ? 'bg-muted text-foreground' : 'text-foreground/90 hover:bg-muted/60'
                    }`}
                  >
                    {item.kind === 'agent' ? (
                      <>
                        <Face name={item.title} seed={item.agent.id} className="size-6 shrink-0 text-[10px]" />
                        <span className="min-w-0 flex-1">
                          <span className="flex items-center gap-1.5">
                            <span className="truncate text-xs font-medium">{item.title}</span>
                            <span className="font-mono text-[10.5px] text-muted-foreground">
                              {item.agent.id}
                            </span>
                          </span>
                          <span className="block truncate text-[11px] text-muted-foreground">
                            {item.description}
                          </span>
                        </span>
                      </>
                    ) : item.kind === 'command' ? (
                      <>
                        <span className="min-w-28 shrink-0 font-mono text-xs font-medium text-foreground">
                          {item.cmd}
                          {item.argHint ? (
                            <span className="ms-1 font-normal text-[10.5px] text-muted-foreground">
                              {item.argHint}
                            </span>
                          ) : null}
                        </span>
                        <span className="min-w-0 flex-1 truncate text-xs text-muted-foreground">
                          <span className="me-1.5 text-foreground/90">{item.title}</span>
                          <span className="hidden sm:inline">· {item.description}</span>
                        </span>
                        {item.shortcut ? (
                          <kbd className="shrink-0 rounded border border-border-accent bg-background px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground">
                            {item.shortcut}
                          </kbd>
                        ) : null}
                      </>
                    ) : item.kind === 'plugin-command' ? (
                      <>
                        <span className="min-w-28 shrink-0 font-mono text-xs font-medium text-brand dark:text-brand-bright">
                          {item.cmd}
                          {item.argHint ? (
                            <span className="ms-1 font-normal text-[10.5px] text-muted-foreground">
                              {item.argHint}
                            </span>
                          ) : null}
                        </span>
                        <span className="min-w-0 flex-1 truncate text-xs text-muted-foreground">
                          <span className="me-1.5 text-foreground/90">{item.title}</span>
                          <span className="hidden sm:inline">· {item.description}</span>
                        </span>
                        <span className="shrink-0 rounded bg-brand/10 px-1.5 py-0.5 text-[10px] font-medium text-brand dark:text-brand-bright">
                          {item.pluginName}
                        </span>
                      </>
                    ) : (
                      <>
                        <span className="min-w-36 shrink-0 font-mono text-xs font-medium text-foreground">
                          {item.title}
                        </span>
                        <span className="min-w-0 flex-1 truncate text-xs text-muted-foreground">
                          {item.description}
                        </span>
                      </>
                    )}
                  </button>
                )
              })}
            </div>
          </div>
        )}
        {files.length > 0 && (
          <div className="mb-2 flex gap-2 overflow-x-auto">
            {files.map((item) => (
              <div
                key={item.id}
                className="relative flex h-16 w-16 shrink-0 items-center justify-center overflow-hidden rounded-xl bg-muted"
              >
                {item.preview ? (
                  <img src={item.preview} alt={item.file.name} className="h-full w-full object-cover" />
                ) : (
                  <span className="line-clamp-3 px-1 text-center text-[10px] leading-3 break-all text-muted-foreground">
                    {item.file.name}
                  </span>
                )}
                <button
                  type="button"
                  aria-label={`移除 ${item.file.name}`}
                  disabled={uploading}
                  className="absolute end-0.5 top-0.5 inline-flex size-4 items-center justify-center rounded-full bg-foreground/70 text-background"
                  onClick={() => removeFile(item.id)}
                >
                  <X size={10} />
                </button>
              </div>
            ))}
          </div>
        )}
        <div>
          <textarea
            ref={draftRef}
            rows={2}
            value={draft}
            disabled={!ready || uploading}
            placeholder={ready ? `给${name}发消息，或输入 / 使用快捷命令` : '先选一个人'}
            className="block max-h-40 min-h-11 w-full resize-none overflow-x-hidden overflow-y-auto bg-transparent text-[15px] leading-6 outline-none placeholder:text-muted-foreground"
            onChange={(event) => setDraft(event.target.value)}
            onKeyDown={(event) => {
              clipboardPaste.handleKeyDown(event)
              if (slashPopupOpen && !event.nativeEvent.isComposing) {
                if (event.key === 'ArrowDown' || (event.ctrlKey && event.key.toLowerCase() === 'n')) {
                  event.preventDefault()
                  setSlashIndex((idx) => (idx + 1) % slashPopupItems.length)
                  return
                }
                if (event.key === 'ArrowUp' || (event.ctrlKey && event.key.toLowerCase() === 'p')) {
                  event.preventDefault()
                  setSlashIndex((idx) => (idx - 1 + slashPopupItems.length) % slashPopupItems.length)
                  return
                }
                if (event.key === 'Escape') {
                  event.preventDefault()
                  setSlashDismissed(true)
                  return
                }
                if (event.key === 'Tab') {
                  event.preventDefault()
                  const picked = slashPopupItems[slashIndex]
                  if (picked) autocompleteSlashItem(picked)
                  return
                }
                if (event.key === 'Enter' && !event.shiftKey) {
                  event.preventDefault()
                  const picked = slashPopupItems[slashIndex]
                  if (picked) runSlashPopupItem(picked)
                  return
                }
              }
              if (
                !isTouchComposer &&
                event.key === 'Enter' &&
                !event.shiftKey &&
                !event.nativeEvent.isComposing
              ) {
                event.preventDefault()
                void send()
              }
            }}
          />
        </div>
        <div className="flex flex-wrap items-center gap-0.5 pt-1">
          <input
            ref={fileRef}
            type="file"
            multiple
            className="hidden"
            onChange={(event) => {
              if (event.target.files) addFiles(event.target.files)
              event.target.value = ''
            }}
          />
          <button
            type="button"
            aria-label="添加附件"
            disabled={!ready || uploading}
            className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground hover:bg-muted hover:text-foreground disabled:opacity-40"
            onClick={() => fileRef.current?.click()}
          >
            <Paperclip size={15} strokeWidth={1.5} />
          </button>
          <button
            type="button"
            aria-label="截图"
            disabled={!ready || uploading || shooting || selecting}
            className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground hover:bg-muted hover:text-foreground disabled:opacity-40"
            onClick={takeScreenshot}
          >
            {shooting ? <Loader2 size={15} strokeWidth={1.5} className="animate-spin" /> : <Scan size={15} strokeWidth={1.5} />}
          </button>
          {(() => {
            const engineBtn = formatModelEngineButtonSummary({
              model,
              apiModels,
              apiProviders,
              acpAgent,
              acpModel,
              acpDevice,
              acpAgents,
              acpProbing,
              acpDisabled,
              agentDevice,
              clients,
            })
            return (
              <button
                type="button"
                aria-label="选择模型与引擎"
                title={engineBtn.title}
                disabled={!ready || busy}
                onClick={openEnginePicker}
                className={`inline-flex h-7 max-w-64 items-center gap-1.5 rounded-lg border px-2 text-xs transition-colors disabled:opacity-40 ${
                  engineBtn.isAcp
                    ? 'border-border/75 bg-secondary/65 text-foreground/90 hover:bg-secondary'
                    : 'border-transparent text-muted-foreground hover:bg-muted hover:text-foreground'
                }`}
              >
                {engineBtn.isSharedOrRemote ? (
                  <Globe size={12.5} strokeWidth={1.6} className="shrink-0 text-brand dark:text-brand-bright" />
                ) : engineBtn.isAcp ? (
                  <span className="size-1.5 shrink-0 rounded-full bg-brand dark:bg-brand-bright" aria-hidden />
                ) : (
                  <Zap size={13} strokeWidth={1.5} className="shrink-0" />
                )}
                <span className="truncate font-normal">{engineBtn.label}</span>
                <ChevronDown size={12} strokeWidth={1.6} className="shrink-0 opacity-70" />
              </button>
            )
          })()}
          {!(acpAgent && !acpDisabled) ? (
            <>
              <MenuSelect
                label="思考程度"
                icon={<Brain size={14} strokeWidth={1.5} className="shrink-0" />}
                value={effort}
                display={effortLabel(effort)}
                disabled={!ready || busy}
                options={[
                  ['low', '低'],
                  ['high', '高'],
                  ['max', '最深'],
                ]}
                onChange={onEffort}
              />
              <MenuSelect
                label="权限模式"
                icon={
                  securityMode === 'danger_full_access' ? (
                    <ShieldAlert size={14} strokeWidth={1.65} className="shrink-0" />
                  ) : (
                    <ShieldCheck size={14} strokeWidth={1.5} className="shrink-0" />
                  )
                }
                tone={securityMode === 'danger_full_access' ? 'warning' : 'plain'}
                emphasized={securityMode === 'danger_full_access'}
                value={securityMode}
                display={securityModeLabel(securityMode)}
                disabled={!ready || busy}
                options={[
                  ['read_only', '只读'],
                  ['workspace_write', '工作区写入'],
                  ['danger_full_access', '完全权限'],
                ]}
                onChange={(value) => onSecurityMode(value as SecurityPermissionMode)}
              />
            </>
          ) : (() => {
            const acpModes = acpPermissionOptions(acpAgent, acpAgents)
            const effectiveAcpMode = acpMode || acpDefaultModeValue(acpAgent, acpAgents)
            const activeLabel =
              acpModes.find(([id]) => id === effectiveAcpMode)?.[1] ?? effectiveAcpMode
            const isHighRiskAcp =
              effectiveAcpMode === 'full-access' || effectiveAcpMode === 'bypassPermissions'
            return (
              <MenuSelect
                label="权限模式"
                icon={
                  isHighRiskAcp ? (
                    <ShieldAlert size={14} strokeWidth={1.65} className="shrink-0" />
                  ) : (
                    <ShieldCheck size={14} strokeWidth={1.5} className="shrink-0" />
                  )
                }
                tone={isHighRiskAcp ? 'warning' : 'brand'}
                emphasized={isHighRiskAcp}
                value={effectiveAcpMode}
                display={activeLabel}
                disabled={!ready || busy}
                options={acpModes}
                onChange={onAcpMode}
              />
            )
          })()}
          <div className="ms-auto flex items-center gap-1.5">
            {onOpenVoice && (
              <button
                type="button"
                aria-label="语音对话"
                title={`与${name || '智能中枢'}语音对话`}
                disabled={!ready}
                onClick={onOpenVoice}
                className="inline-flex size-7 items-center justify-center rounded-full text-muted-foreground transition-colors hover:bg-emerald-600/12 hover:text-emerald-700 disabled:opacity-40 dark:hover:text-emerald-400"
              >
                <AudioLines size={15} strokeWidth={1.7} />
              </button>
            )}
            {busy && !hasDraft ? (
              <button
                type="button"
                aria-label="暂停"
                className="inline-flex size-7 items-center justify-center rounded-full text-foreground hover:bg-muted"
                onClick={onStop}
              >
                <CircleStop size={17} strokeWidth={1.5} />
              </button>
            ) : (
              <button
                type="submit"
                aria-label={uploading ? '正在上传' : '发送'}
                disabled={!canPressSend}
                className={`inline-flex size-7 items-center justify-center rounded-full transition-opacity ${
                  canPressSend
                    ? 'bg-foreground text-background hover:opacity-90'
                    : 'bg-muted text-muted-foreground opacity-40'
                }`}
              >
                {uploading ? <Loader2 size={15} strokeWidth={1.75} className="animate-spin" /> : <ArrowUp size={15} strokeWidth={2} />}
              </button>
            )}
          </div>
        </div>
        </div>
      </div>
      {selecting && (
        <ScreenshotSelectLayer onCancel={cancelScreenshot} onCapture={(crop) => void confirmScreenshot(crop)} />
      )}
      <ComposerSendChoiceDialog
        open={choiceOpen}
        uploading={uploading}
        canSteer={canSteer}
        onOpenChange={setChoiceOpen}
        onDeliver={(mode) => void deliver(mode)}
      />
      <ModelEngineDialog
        open={engineModalOpen}
        onOpenChange={setEngineModalOpen}
        busy={busy}
        model={model}
        defaultModel={defaultModel}
        models={models}
        apiModels={apiModels}
        apiProviders={apiProviders}
        apiRefreshing={apiRefreshing}
        onRefreshApi={onRefreshApi}
        onOpenSettings={onOpenSettings}
        agentDevice={agentDevice}
        clients={clients}
        onRefreshPeers={onRefreshPeers}
        onOpenDevices={onOpenDevices}
        acpDevice={acpDevice}
        acpAgent={acpAgent}
        acpModel={acpModel}
        localAcpAgents={localAcpAgents}
        acpProbing={acpProbing}
        onRefreshAcp={onRefreshAcp}
        lastAcpProvider={lastAcpProvider}
        acpDisabled={acpDisabled}
        onAcpAgent={onAcpAgent}
        onAcpModel={onAcpModel}
        onModel={onModel}
      />
    </form>
  )
})

