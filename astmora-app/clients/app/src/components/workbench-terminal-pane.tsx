import '@xterm/xterm/css/xterm.css'

import { FitAddon } from '@xterm/addon-fit'
import { Terminal, type ITheme } from '@xterm/xterm'
import { Check, ClipboardPaste, Copy, Eraser, Plus, RotateCw, TextSelect, X } from 'lucide-react'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'

import { ContextMenuSurface } from '@/components/ui/context-menu-surface'
import {
  MAX_TERM_TABS,
  mergeRemoteTerminalSessions,
  nextActiveTabAfterClose,
  nextTermTab,
  resolveTerminalShortcut,
  type RemoteTerminalSession,
  type TermTab,
} from '@/lib/workbench-terminal'
import {
  apiUrl,
  isTauriDesktop,
  readDesktopClipboardText,
  websocketUrl,
  writeDesktopClipboardText,
} from '@/server-base'

type ConnectionState = 'connecting' | 'connected' | 'exited' | 'unavailable' | 'closed'

const IS_MAC =
  typeof navigator !== 'undefined' &&
  /Mac|iPhone|iPad|iPod/i.test(navigator.platform || navigator.userAgent)

const LIGHT_TERMINAL_ANSI = {
  black: '#1a1a1e',
  red: '#dc2626',
  green: '#16a34a',
  yellow: '#ca8a04',
  blue: '#2563eb',
  magenta: '#9333ea',
  cyan: '#0891b2',
  white: '#ffffff',
  brightBlack: '#71717a',
  brightRed: '#ef4444',
  brightGreen: '#22c55e',
  brightYellow: '#f59e0b',
  brightBlue: '#3b82f6',
  brightMagenta: '#a855f7',
  brightCyan: '#06b6d4',
  brightWhite: '#fafafa',
}

const DARK_TERMINAL_ANSI = {
  black: '#181b1a',
  red: '#e07070',
  green: '#5dba80',
  yellow: '#d4a44a',
  blue: '#6a9de0',
  magenta: '#b07ad0',
  cyan: '#4aabb8',
  white: '#d4d4d8',
  brightBlack: '#717574',
  brightRed: '#e89090',
  brightGreen: '#7ecf9a',
  brightYellow: '#e0be6e',
  brightBlue: '#8ab4e8',
  brightMagenta: '#c49ae0',
  brightCyan: '#6ec2cc',
  brightWhite: '#f0f0f2',
}

function readXtermTheme(): ITheme {
  if (typeof document === 'undefined') {
    return { background: '#181b1a', foreground: '#fafafa', ...DARK_TERMINAL_ANSI }
  }
  const root = document.documentElement
  const dark = root.classList.contains('dark')
  const styles = getComputedStyle(root)
  const background = styles.getPropertyValue('--background').trim() || (dark ? '#181b1a' : '#ffffff')
  const foreground = styles.getPropertyValue('--foreground').trim() || (dark ? '#fafafa' : '#1a1a1e')
  const ansi = dark ? DARK_TERMINAL_ANSI : LIGHT_TERMINAL_ANSI
  return {
    background,
    foreground,
    cursor: foreground,
    cursorAccent: background,
    selectionBackground: dark ? 'rgba(255, 255, 255, 0.2)' : 'rgba(0, 0, 0, 0.15)',
    selectionInactiveBackground: dark ? 'rgba(255, 255, 255, 0.14)' : 'rgba(0, 0, 0, 0.1)',
    selectionForeground: foreground,
    ...ansi,
  }
}

function shortWorkspaceLabel(raw: string) {
  const cleaned = raw.trim().replace(/\/+$/, '')
  if (!cleaned) return ''
  const parts = cleaned.split('/').filter(Boolean)
  if (parts.length <= 2) return parts.join('/') || cleaned
  return parts.slice(-2).join('/')
}

function TerminalSessionSurface({
  agentId,
  termId,
  title,
  visible,
  active,
  onMeta,
}: {
  agentId: string
  termId: string
  title: string
  visible: boolean
  active: boolean
  onMeta: (
    termId: string,
    info: { cwd?: string; shell?: string; status: ConnectionState; exitCode?: number | null },
  ) => void
}) {
  const hostRef = useRef<HTMLDivElement>(null)
  const termRef = useRef<Terminal | null>(null)
  const fitRef = useRef<FitAddon | null>(null)
  const socketRef = useRef<WebSocket | null>(null)
  const statusRef = useRef<ConnectionState>('connecting')
  const termIdRef = useRef(termId)
  termIdRef.current = termId
  const onMetaRef = useRef(onMeta)
  onMetaRef.current = onMeta
  const noticeTimerRef = useRef<number | null>(null)
  const [status, setStatus] = useState<ConnectionState>('connecting')
  const [exitCode, setExitCode] = useState<number | null>(null)
  const [reconnectTick, setReconnectTick] = useState(0)
  const [hasSelection, setHasSelection] = useState(false)
  const [notice, setNotice] = useState<{ text: string; tone: 'ok' | 'muted' } | null>(null)
  const [contextMenu, setContextMenu] = useState<{
    x: number
    y: number
    hasSelection: boolean
  } | null>(null)
  const forceRestartNextRef = useRef(false)

  const flashNotice = useCallback((text: string, tone: 'ok' | 'muted' = 'ok') => {
    setNotice({ text, tone })
    if (noticeTimerRef.current !== null && typeof window !== 'undefined') {
      window.clearTimeout(noticeTimerRef.current)
    }
    if (typeof window !== 'undefined') {
      noticeTimerRef.current = window.setTimeout(() => {
        noticeTimerRef.current = null
        setNotice(null)
      }, 1800)
    }
  }, [])

  useEffect(() => {
    return () => {
      if (noticeTimerRef.current !== null && typeof window !== 'undefined') {
        window.clearTimeout(noticeTimerRef.current)
        noticeTimerRef.current = null
      }
    }
  }, [])

  useEffect(() => {
    if (!visible || !active) {
      setContextMenu(null)
    }
  }, [active, visible])

  const copySelection = useCallback(
    async (clearAfter = false) => {
      const term = termRef.current
      const text = term?.getSelection() ?? ''
      if (!text) return false
      const copied = await writeDesktopClipboardText(text)
      if (clearAfter) {
        term?.clearSelection()
      }
      if (copied) {
        flashNotice('已复制', 'ok')
      } else {
        flashNotice('复制失败', 'muted')
      }
      return copied
    },
    [flashNotice],
  )

  const pasteFromClipboard = useCallback(async () => {
    const term = termRef.current
    if (!term || statusRef.current !== 'connected') return
    const text = await readDesktopClipboardText()
    if (text !== null && text.length > 0) {
      term.paste(text)
      term.focus()
      return
    }
    if (text === null) {
      flashNotice(IS_MAC ? '请按 ⌘V 粘贴' : '请按 Ctrl+V 粘贴', 'muted')
      return
    }
    term.focus()
  }, [flashNotice])

  const copySelectionRef = useRef(copySelection)
  copySelectionRef.current = copySelection
  const pasteFromClipboardRef = useRef(pasteFromClipboard)
  pasteFromClipboardRef.current = pasteFromClipboard

  const updateStatus = useCallback(
    (next: ConnectionState, code?: number | null, extra?: { cwd?: string; shell?: string }) => {
      statusRef.current = next
      setStatus(next)
      if (code !== undefined) setExitCode(code)
      onMetaRef.current(termIdRef.current, { status: next, exitCode: code, ...extra })
    },
    [],
  )

  const sendResize = useCallback(() => {
    const term = termRef.current
    const ws = socketRef.current
    if (!term || !ws || ws.readyState !== WebSocket.OPEN) return
    if (term.cols <= 0 || term.rows <= 0) return
    ws.send(JSON.stringify({ type: 'resize', cols: term.cols, rows: term.rows }))
  }, [])

  const triggerRestart = useCallback(() => {
    const ws = socketRef.current
    const term = termRef.current
    if (ws && ws.readyState === WebSocket.OPEN) {
      updateStatus('connecting', null)
      ws.send(
        JSON.stringify({
          type: 'restart',
          cols: term?.cols || 80,
          rows: term?.rows || 24,
        }),
      )
      return
    }
    forceRestartNextRef.current = statusRef.current === 'exited'
    setReconnectTick((tick) => tick + 1)
  }, [updateStatus])

  useEffect(() => {
    const container = hostRef.current
    if (!container) return

    const term = new Terminal({
      cursorBlink: true,
      cursorStyle: 'bar',
      fontFamily:
        "SFMono-Regular, Menlo, Monaco, Consolas, 'Liberation Mono', 'Courier New', monospace",
      fontSize: 12.5,
      lineHeight: 1.35,
      scrollback: 5000,
      allowProposedApi: false,
      theme: readXtermTheme(),
    })
    const fitAddon = new FitAddon()
    term.loadAddon(fitAddon)
    term.open(container)
    termRef.current = term
    fitRef.current = fitAddon

    const selectionDispose = term.onSelectionChange(() => {
      setHasSelection(Boolean(term.hasSelection() && term.getSelection().length > 0))
    })

    term.attachCustomKeyEventHandler((event) => {
      const action = resolveTerminalShortcut(event, {
        hasSelection: Boolean(term.hasSelection() && term.getSelection().length > 0),
        isMac: IS_MAC,
        isTauri: isTauriDesktop(),
      })
      if (action.kind === 'pass') return true
      if (action.preventDefault) event.preventDefault()
      if (event.type === 'keydown' && !event.repeat) {
        if (action.kind === 'copy') {
          void copySelectionRef.current(action.clearSelection)
        } else if (action.kind === 'paste' && action.mode === 'clipboard') {
          void pasteFromClipboardRef.current()
        }
      }
      return false
    })

    const fitSafely = () => {
      try {
        if (container.clientWidth > 20 && container.clientHeight > 20) {
          fitAddon.fit()
          sendResize()
        }
      } catch {
        // Ignore fit attempts during zero-size layout transitions.
      }
    }
    requestAnimationFrame(fitSafely)

    const themeObserver = new MutationObserver(() => {
      term.options.theme = readXtermTheme()
    })
    themeObserver.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ['class', 'data-theme'],
    })

    const resizeObserver = new ResizeObserver(() => {
      fitSafely()
    })
    resizeObserver.observe(container)

    const dataDispose = term.onData((data) => {
      const ws = socketRef.current
      if (!ws || ws.readyState !== WebSocket.OPEN) return
      if (statusRef.current === 'exited' && data === '\r') {
        updateStatus('connecting', null)
        ws.send(
          JSON.stringify({
            type: 'restart',
            cols: term.cols || 80,
            rows: term.rows || 24,
          }),
        )
        return
      }
      ws.send(JSON.stringify({ type: 'input', data }))
    })

    return () => {
      selectionDispose.dispose()
      dataDispose.dispose()
      resizeObserver.disconnect()
      themeObserver.disconnect()
      term.dispose()
      termRef.current = null
      fitRef.current = null
    }
  }, [sendResize, updateStatus])

  useEffect(() => {
    const term = termRef.current
    if (!term) return

    let disposed = false
    let receivedReady = false
    updateStatus('connecting', null)

    const fitAddon = fitRef.current
    if (fitAddon && hostRef.current && hostRef.current.clientWidth > 20) {
      try {
        fitAddon.fit()
      } catch {
        // Use defaults until container measures.
      }
    }

    const params = new URLSearchParams({
      agent: agentId,
      term: termId,
      title,
      cols: String(term.cols || 80),
      rows: String(term.rows || 24),
    })
    if (forceRestartNextRef.current) {
      params.set('restart', '1')
      forceRestartNextRef.current = false
    }

    const ws = new WebSocket(websocketUrl(`/api/terminal/ws?${params}`))
    ws.binaryType = 'arraybuffer'
    socketRef.current = ws

    ws.onmessage = (event) => {
      if (disposed) return
      if (event.data instanceof ArrayBuffer) {
        term.write(new Uint8Array(event.data))
        return
      }
      if (typeof event.data !== 'string') return
      try {
        const msg = JSON.parse(event.data) as {
          type?: string
          cwd?: string
          shell?: string
          alive?: boolean
          code?: number | null
          exitCode?: number | null
          message?: string
        }
        if (msg.type === 'ready') {
          receivedReady = true
          term.reset()
          const nextState: ConnectionState = msg.alive === false ? 'exited' : 'connected'
          updateStatus(nextState, msg.exitCode ?? null, { cwd: msg.cwd, shell: msg.shell })
          sendResize()
        } else if (msg.type === 'exit') {
          updateStatus('exited', msg.code ?? null)
        } else if (msg.type === 'error' && msg.message) {
          term.writeln(`\r\n\x1b[31m${msg.message}\x1b[0m`)
        }
      } catch {
        // Ignore malformed control messages.
      }
    }

    ws.onclose = () => {
      if (disposed) return
      if (socketRef.current === ws) socketRef.current = null
      if (!receivedReady) {
        updateStatus('unavailable', null)
      } else if (statusRef.current !== 'exited') {
        updateStatus('closed', null)
      }
    }

    ws.onerror = () => {
      if (disposed) return
      if (!receivedReady) updateStatus('unavailable', null)
    }

    return () => {
      disposed = true
      if (socketRef.current === ws) socketRef.current = null
      if (ws.readyState === WebSocket.OPEN || ws.readyState === WebSocket.CONNECTING) {
        ws.close()
      }
    }
  }, [agentId, reconnectTick, sendResize, termId, title, updateStatus])

  useEffect(() => {
    if (!visible || !active) return
    const frame = requestAnimationFrame(() => {
      const container = hostRef.current
      const fitAddon = fitRef.current
      const term = termRef.current
      if (container && fitAddon && container.clientWidth > 20 && container.clientHeight > 20) {
        try {
          fitAddon.fit()
          sendResize()
        } catch {
          // Ignore transient sizing failure.
        }
      }
      term?.focus()
    })
    return () => cancelAnimationFrame(frame)
  }, [active, sendResize, visible])

  const clearScreen = () => {
    termRef.current?.clear()
    termRef.current?.focus()
  }

  return (
    <div className={active ? 'flex min-h-0 flex-1 flex-col' : 'hidden'}>
      {status === 'unavailable' && (
        <div className="flex items-center justify-between gap-2 border-b border-border/70 bg-panel/60 px-3 py-1.5 text-xs text-muted-foreground">
          <span className="min-w-0 truncate">
            终端连接已断开或服务端暂不可用，点击「重连」重试
          </span>
          <button
            type="button"
            onClick={triggerRestart}
            className="inline-flex shrink-0 items-center gap-1 rounded-md border border-border-accent bg-background px-2 py-0.5 text-[11px] text-foreground transition-colors hover:bg-muted"
          >
            <RotateCw size={11} strokeWidth={1.5} />
            <span>重连</span>
          </button>
        </div>
      )}
      {status === 'exited' && (
        <div className="flex items-center justify-between gap-2 border-b border-border/70 bg-panel/60 px-3 py-1 text-xs text-muted-foreground">
          <span className="truncate">
            终端进程已退出{exitCode !== null ? ` (code ${exitCode})` : ''}
          </span>
          <button
            type="button"
            onClick={triggerRestart}
            className="inline-flex shrink-0 items-center gap-1 rounded-md border border-border-accent bg-background px-2 py-0.5 text-[11px] text-foreground transition-colors hover:bg-muted"
          >
            <RotateCw size={11} strokeWidth={1.5} />
            <span>重启终端</span>
          </button>
        </div>
      )}
      <div
        className="relative min-h-0 flex-1 px-2 py-1.5"
        onContextMenu={(event) => {
          if (import.meta.env.DEV && event.shiftKey) return
          event.preventDefault()
          event.stopPropagation()
          const term = termRef.current
          setContextMenu({
            x: event.clientX,
            y: event.clientY,
            hasSelection: Boolean(term?.hasSelection() && term.getSelection().length > 0),
          })
        }}
      >
        <div ref={hostRef} className="workbench-xterm h-full w-full" />
      </div>
      {contextMenu ? (
        <ContextMenuSurface
          point={{ x: contextMenu.x, y: contextMenu.y }}
          ariaLabel="终端菜单"
          onClose={() => setContextMenu(null)}
          className="min-w-44"
        >
          <button
            type="button"
            role="menuitem"
            disabled={!contextMenu.hasSelection}
            onClick={() => {
              setContextMenu(null)
              void copySelection(false)
              termRef.current?.focus()
            }}
            className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-[12.5px] text-popover-foreground transition-colors hover:bg-menu-hover disabled:pointer-events-none disabled:opacity-40"
          >
            <Copy size={13.5} strokeWidth={1.6} className="shrink-0 opacity-80" />
            <span className="min-w-0 flex-1 truncate">复制</span>
            <span className="ms-2 shrink-0 font-mono text-[10.5px] text-muted-foreground">
              {IS_MAC ? '⌘C' : 'Ctrl+Shift+C'}
            </span>
          </button>
          <button
            type="button"
            role="menuitem"
            disabled={status !== 'connected'}
            onClick={() => {
              setContextMenu(null)
              void pasteFromClipboard()
              termRef.current?.focus()
            }}
            className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-[12.5px] text-popover-foreground transition-colors hover:bg-menu-hover disabled:pointer-events-none disabled:opacity-40"
          >
            <ClipboardPaste size={13.5} strokeWidth={1.6} className="shrink-0 opacity-80" />
            <span className="min-w-0 flex-1 truncate">粘贴</span>
            <span className="ms-2 shrink-0 font-mono text-[10.5px] text-muted-foreground">
              {IS_MAC ? '⌘V' : 'Ctrl+Shift+V'}
            </span>
          </button>
          <div role="separator" className="my-1 h-px bg-border/80" />
          <button
            type="button"
            role="menuitem"
            onClick={() => {
              setContextMenu(null)
              termRef.current?.selectAll()
              termRef.current?.focus()
            }}
            className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-[12.5px] text-popover-foreground transition-colors hover:bg-menu-hover"
          >
            <TextSelect size={13.5} strokeWidth={1.6} className="shrink-0 opacity-80" />
            <span className="min-w-0 flex-1 truncate">全选</span>
          </button>
          <button
            type="button"
            role="menuitem"
            onClick={() => {
              setContextMenu(null)
              clearScreen()
            }}
            className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-[12.5px] text-popover-foreground transition-colors hover:bg-menu-hover"
          >
            <Eraser size={13.5} strokeWidth={1.6} className="shrink-0 opacity-80" />
            <span className="min-w-0 flex-1 truncate">清屏</span>
          </button>
          <button
            type="button"
            role="menuitem"
            onClick={() => {
              setContextMenu(null)
              triggerRestart()
              termRef.current?.focus()
            }}
            className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-[12.5px] text-popover-foreground transition-colors hover:bg-menu-hover"
          >
            <RotateCw size={13.5} strokeWidth={1.6} className="shrink-0 opacity-80" />
            <span className="min-w-0 flex-1 truncate">
              {status === 'exited' ? '重启终端' : '重连'}
            </span>
          </button>
        </ContextMenuSurface>
      ) : null}
      <div className="flex h-7 shrink-0 items-center justify-between gap-2 border-t border-border/50 px-2 text-[11px] text-muted-foreground">
        <div className="flex min-w-0 items-center gap-1.5 truncate">
          {notice ? (
            <span
              className={`inline-flex items-center gap-1 ${
                notice.tone === 'ok' ? 'text-foreground' : 'text-muted-foreground'
              }`}
            >
              {notice.tone === 'ok' ? <Check size={11} strokeWidth={1.8} /> : null}
              <span className="truncate">{notice.text}</span>
            </span>
          ) : hasSelection ? (
            <span className="truncate">
              已选中 · {IS_MAC ? '⌘C' : 'Ctrl+C'} 复制
            </span>
          ) : null}
        </div>
        <div className="flex shrink-0 items-center gap-1">
          <button
            type="button"
            disabled={!hasSelection}
            onMouseDown={(event) => event.preventDefault()}
            onClick={() => {
              void copySelection(false)
              termRef.current?.focus()
            }}
            className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 transition-colors hover:bg-muted hover:text-foreground disabled:pointer-events-none disabled:opacity-35"
          >
            <Copy size={11} strokeWidth={1.5} />
            <span>复制</span>
          </button>
          <button
            type="button"
            disabled={status !== 'connected'}
            onMouseDown={(event) => event.preventDefault()}
            onClick={() => {
              void pasteFromClipboard()
            }}
            className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 transition-colors hover:bg-muted hover:text-foreground disabled:pointer-events-none disabled:opacity-35"
          >
            <ClipboardPaste size={11} strokeWidth={1.5} />
            <span>粘贴</span>
          </button>
          <button
            type="button"
            onClick={clearScreen}
            className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 transition-colors hover:bg-muted hover:text-foreground"
          >
            <Eraser size={11} strokeWidth={1.5} />
            <span>清屏</span>
          </button>
          <button
            type="button"
            onClick={triggerRestart}
            className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 transition-colors hover:bg-muted hover:text-foreground"
          >
            <RotateCw size={11} strokeWidth={1.5} />
            <span>重连</span>
          </button>
        </div>
      </div>
    </div>
  )
}

export function WorkbenchTerminalPane({
  agentId,
  workspace = '',
  visible,
}: {
  agentId: string
  workspace?: string
  visible: boolean
}) {
  const [tabs, setTabs] = useState<TermTab[]>([{ id: 'term-1', label: '终端 1' }])
  const [activeId, setActiveId] = useState('term-1')
  const [metaById, setMetaById] = useState<
    Record<string, { cwd?: string; shell?: string; status: ConnectionState; exitCode?: number | null }>
  >({})
  const closedIdsRef = useRef<Set<string>>(new Set())
  const tabListRef = useRef<HTMLDivElement>(null)
  const tabButtonRefs = useRef<Record<string, HTMLButtonElement | null>>({})

  useEffect(() => {
    setTabs([{ id: 'term-1', label: '终端 1' }])
    setActiveId('term-1')
    setMetaById({})
    closedIdsRef.current.clear()

    let cancelled = false
    void fetch(apiUrl(`/api/terminal/sessions?agent=${encodeURIComponent(agentId)}`))
      .then((res) => (res.ok ? res.json() : null))
      .then((data: { sessions?: RemoteTerminalSession[] } | null) => {
        if (cancelled || !data || !Array.isArray(data.sessions)) return
        const sessions = data.sessions
        setTabs((prev) => mergeRemoteTerminalSessions(prev, sessions, closedIdsRef.current))
      })
      .catch(() => {})

    return () => {
      cancelled = true
    }
  }, [agentId])

  useEffect(() => {
    tabButtonRefs.current[activeId]?.scrollIntoView({ block: 'nearest', inline: 'nearest' })
  }, [activeId, tabs.length])

  const activeMeta = metaById[activeId]
  const cwdLabel = useMemo(
    () => shortWorkspaceLabel(activeMeta?.cwd || workspace || ''),
    [activeMeta?.cwd, workspace],
  )

  const handleTabMeta = useCallback(
    (
      termId: string,
      info: { cwd?: string; shell?: string; status: ConnectionState; exitCode?: number | null },
    ) => {
      setMetaById((prev) => {
        const cur = prev[termId]
        const nextCwd = info.cwd ?? cur?.cwd
        const nextShell = info.shell ?? cur?.shell
        const nextExit = info.exitCode !== undefined ? info.exitCode : cur?.exitCode
        if (
          cur &&
          cur.status === info.status &&
          cur.cwd === nextCwd &&
          cur.shell === nextShell &&
          cur.exitCode === nextExit
        ) {
          return prev
        }
        return {
          ...prev,
          [termId]: {
            cwd: nextCwd,
            shell: nextShell,
            status: info.status,
            exitCode: nextExit,
          },
        }
      })
    },
    [],
  )

  const handleAddTab = () => {
    if (tabs.length >= MAX_TERM_TABS) return
    const next = nextTermTab(tabs)
    closedIdsRef.current.delete(next.id)
    setTabs((prev) => [...prev, next])
    setActiveId(next.id)
  }

  const handleCloseTab = (termId: string) => {
    if (tabs.length <= 1) return
    closedIdsRef.current.add(termId)
    const nextActive = nextActiveTabAfterClose(tabs, termId, activeId)
    setTabs((prev) => prev.filter((tab) => tab.id !== termId))
    if (nextActive !== activeId) {
      setActiveId(nextActive)
    }
    void fetch(
      apiUrl(`/api/terminal/sessions/${encodeURIComponent(termId)}?agent=${encodeURIComponent(agentId)}`),
      { method: 'DELETE' },
    ).catch(() => {})
  }

  const statusColor =
    activeMeta?.status === 'connected'
      ? 'bg-status-online'
      : activeMeta?.status === 'connecting'
        ? 'bg-status-running animate-pulse'
        : 'bg-muted-foreground/50'

  return (
    <div className="flex min-h-0 flex-1 flex-col bg-background">
      <div className="flex h-8 shrink-0 items-center gap-1 border-b border-border/70 bg-panel/35 px-2">
        <div
          ref={tabListRef}
          onWheel={(event) => {
            const el = tabListRef.current
            if (!el || el.scrollWidth <= el.clientWidth) return
            if (Math.abs(event.deltaY) > Math.abs(event.deltaX)) {
              el.scrollLeft += event.deltaY
            }
          }}
          className="flex min-w-0 flex-1 items-center gap-1 overflow-x-auto [scrollbar-width:none] [&::-webkit-scrollbar]:hidden"
        >
          {tabs.map((tab) => {
            const active = tab.id === activeId
            return (
              <div key={tab.id} className="group relative flex shrink-0 items-center">
                <button
                  ref={(node) => {
                    if (node) {
                      tabButtonRefs.current[tab.id] = node
                    } else {
                      delete tabButtonRefs.current[tab.id]
                    }
                  }}
                  type="button"
                  onClick={() => setActiveId(tab.id)}
                  onAuxClick={(event) => {
                    if (event.button === 1 && tabs.length > 1) {
                      event.preventDefault()
                      handleCloseTab(tab.id)
                    }
                  }}
                  className={`inline-flex h-6 items-center gap-1 rounded px-2 text-[11.5px] transition-colors ${
                    tabs.length > 1 ? 'pe-5' : ''
                  } ${
                    active
                      ? 'bg-muted text-foreground'
                      : 'text-muted-foreground hover:bg-muted/60 hover:text-foreground'
                  }`}
                >
                  <span>{tab.label}</span>
                </button>
                {tabs.length > 1 && (
                  <button
                    type="button"
                    aria-label={`关闭 ${tab.label}`}
                    onClick={() => handleCloseTab(tab.id)}
                    className={`absolute end-1 inline-flex size-3.5 items-center justify-center rounded-sm text-muted-foreground hover:text-foreground ${
                      active ? 'flex' : 'hidden group-hover:flex'
                    }`}
                  >
                    <X size={10} strokeWidth={1.5} />
                  </button>
                )}
              </div>
            )
          })}
        </div>
        <button
          type="button"
          aria-label="新建终端"
          title={
            tabs.length >= MAX_TERM_TABS
              ? `最多同时打开 ${MAX_TERM_TABS} 个终端`
              : `新建终端 (${tabs.length}/${MAX_TERM_TABS})`
          }
          disabled={tabs.length >= MAX_TERM_TABS}
          onClick={handleAddTab}
          className="inline-flex size-5 shrink-0 items-center justify-center rounded text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:pointer-events-none disabled:opacity-35"
        >
          <Plus size={12} strokeWidth={1.5} />
        </button>
        <div className="flex shrink-0 items-center gap-1.5 text-[11px] text-muted-foreground">
          {cwdLabel ? (
            <span
              className="max-w-32 truncate rounded bg-muted/60 px-1.5 py-0.5 font-mono text-[10.5px]"
              title={activeMeta?.cwd || workspace}
            >
              {cwdLabel}
            </span>
          ) : null}
          <span className={`size-2 shrink-0 rounded-full ${statusColor}`} title={activeMeta?.status || 'connecting'} />
        </div>
      </div>

      {tabs.map((tab) => (
        <TerminalSessionSurface
          key={`${agentId}:${tab.id}`}
          agentId={agentId}
          termId={tab.id}
          title={tab.label}
          visible={visible}
          active={tab.id === activeId}
          onMeta={handleTabMeta}
        />
      ))}
    </div>
  )
}
