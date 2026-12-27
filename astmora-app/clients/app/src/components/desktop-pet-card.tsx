import { Monitor, RefreshCw, Sparkles, Volume2 } from 'lucide-react'
import { useCallback, useEffect, useRef, useState } from 'react'

import { AstmoraRobotAvatar } from '@/components/astmora-robot-avatar'
import { SettingsGroup, SettingsRow } from '@/components/ui/settings-rows'
import { invokePetAction } from '@/lib/live-pet'
import { updateRobotProfile, useRobotProfile } from '@/lib/robot-profile'
import { playRobotSfx } from '@/lib/robot-sfx'
import {
  describeDesktopError,
  desktopBridgeState,
  fetchDesktopPetState,
  isDesktopCommandDenied,
  isDesktopCommandUnsupported,
  setDesktopPetEnabled,
  type DesktopPetState,
} from '@/server-base'

type TauriEventBridge = {
  __TAURI__?: {
    event?: {
      listen?: <T>(
        name: string,
        handler: (event: { payload: T }) => void,
      ) => Promise<() => void>
    }
  }
}

export function DesktopPetCard() {
  const [bridge, setBridge] = useState(() => desktopBridgeState())
  const desktop = bridge === 'authorized'
  const [state, setState] = useState<DesktopPetState | null>(null)
  const [loading, setLoading] = useState(desktop)
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState('')
  const loadSeqRef = useRef(0)
  const robotProfile = useRobotProfile()
  const [profileSaving, setProfileSaving] = useState(false)

  const load = useCallback(async () => {
    const currentBridge = desktopBridgeState()
    if (currentBridge !== 'authorized') {
      setBridge(currentBridge)
      setState(null)
      setLoading(false)
      return
    }
    const seq = ++loadSeqRef.current
    setLoading(true)
    setError('')
    try {
      const next = await fetchDesktopPetState()
      if (seq !== loadSeqRef.current) return
      if (!next) {
        const afterBridge = desktopBridgeState()
        if (afterBridge !== 'authorized') {
          setBridge(afterBridge)
          setState(null)
        } else {
          setState(null)
          setError('暂时未能读取悬浮机器人状态，请点击重试。')
        }
        return
      }
      setState(next)
    } catch (caught) {
      if (seq !== loadSeqRef.current) return
      if (isDesktopCommandDenied(caught)) {
        setBridge('restricted')
        setState(null)
        return
      }
      if (isDesktopCommandUnsupported(caught)) {
        setState(null)
        setError('当前桌面客户端版本暂不支持悬浮机器人开关，请更新桌面端后重试。')
        return
      }
      setError(describeDesktopError(caught, '读取悬浮机器人状态失败'))
    } finally {
      if (seq === loadSeqRef.current) {
        setLoading(false)
      }
    }
  }, [])

  useEffect(() => {
    if (!desktop) return
    void load()
  }, [desktop, load])

  useEffect(() => {
    if (!desktop || typeof window === 'undefined') return
    const onFocus = () => {
      void load()
    }
    const onVisibility = () => {
      if (document.visibilityState === 'visible') void load()
    }
    window.addEventListener('focus', onFocus)
    document.addEventListener('visibilitychange', onVisibility)
    return () => {
      window.removeEventListener('focus', onFocus)
      document.removeEventListener('visibilitychange', onVisibility)
    }
  }, [desktop, load])

  useEffect(() => {
    if (!desktop || typeof window === 'undefined') return
    const listen = (window as unknown as TauriEventBridge).__TAURI__?.event?.listen
    if (typeof listen !== 'function') return
    let cancelled = false
    let unlisten: (() => void) | null = null
    void listen<DesktopPetState>('desktop://pet-state-changed', (event) => {
      if (!cancelled && event.payload) {
        loadSeqRef.current += 1
        setState(event.payload)
        setLoading(false)
        setError('')
      }
    })
      .then((fn) => {
        if (cancelled) fn()
        else unlisten = fn
      })
      .catch(() => {})
    return () => {
      cancelled = true
      if (unlisten) unlisten()
    }
  }, [desktop])

  const handleToggle = async () => {
    if (!state || saving) return
    const target = !state.enabled
    loadSeqRef.current += 1
    setSaving(true)
    setError('')
    try {
      const updated = await setDesktopPetEnabled(target)
      setState(updated)
    } catch (caught) {
      if (isDesktopCommandDenied(caught)) {
        setBridge('restricted')
        setState(null)
        return
      }
      if (isDesktopCommandUnsupported(caught)) {
        setError('当前桌面客户端版本暂不支持悬浮机器人开关，请更新桌面端后重试。')
        return
      }
      setError(describeDesktopError(caught, target ? '开启悬浮机器人失败' : '关闭悬浮机器人失败'))
    } finally {
      setSaving(false)
    }
  }

  const handleTogglePip = async () => {
    const ok = await invokePetAction('toggle_pip')
    if (!ok) {
      setError('未能呼出隔离屏小窗，请确认桌面客户端已更新到最新版本。')
    }
  }

  const known = state !== null
  const enabled = state?.enabled ?? false

  return (
    <SettingsGroup
      title="悬浮智能中枢"
      description="与移动端统一的陶瓷白黑曜石桌面机器人，支持贴边自适应左右展开文字对话、实时语音与双屏控屏，开关状态会在重启后自动保持。"
      label="悬浮智能中枢"
    >
      {!desktop ? (
        <SettingsRow
          title={
            <span className="inline-flex items-center gap-2.5">
              <AstmoraRobotAvatar mood="background" variant="square" size={50} />
              <span>Astmora 悬浮机器人</span>
            </span>
          }
          description={
            bridge === 'restricted'
              ? '当前上下文未获悬浮机器人控制授权，请在宿主机器的原生桌面端主窗口中操作。'
              : '悬浮机器人仅在原生桌面客户端中可用。'
          }
        />
      ) : (
        <SettingsRow
          title={
            <div className="flex flex-wrap items-center gap-2.5">
              <AstmoraRobotAvatar mood={enabled ? 'background' : 'sleeping'} variant="square" size={52} />
              <div className="flex flex-wrap items-center gap-2">
                <span
                  className={`size-2 shrink-0 rounded-full ${
                    enabled ? 'bg-status-online' : 'bg-muted-foreground/45'
                  }`}
                />
                <span>Astmora 悬浮机器人</span>
                {state?.native ? (
                  <span className="rounded-md border border-border/80 bg-muted/60 px-1.5 py-0.5 text-[10.5px] font-normal text-muted-foreground">
                    原生 Wayland 悬浮
                  </span>
                ) : null}
              </div>
            </div>
          }
          description={
            error ? (
              <span className="text-destructive">{error}</span>
            ) : loading && !known ? (
              '正在读取悬浮机器人状态…'
            ) : !known ? (
              '暂时无法读取悬浮机器人状态，可点击右侧重试。'
            ) : enabled ? (
              '已开启 · 左键：语音对话 · 双击：工作台 · 右键：能力面板 · Ctrl+Shift+Space：唤醒侧翼文字输入'
            ) : (
              '已关闭：启动 Astmora 时不会自动显示，可随时在此或通过系统托盘召唤。'
            )
          }
          control={
            <div className="flex items-center gap-2.5">
              {!known && !loading ? (
                <button
                  type="button"
                  onClick={() => void load()}
                  className="inline-flex h-7 items-center gap-1.5 rounded-lg border border-border bg-background px-2.5 text-xs font-normal text-muted-foreground transition-colors hover:border-border-accent hover:text-foreground"
                >
                  <RefreshCw size={12} strokeWidth={1.6} />
                  <span>重试</span>
                </button>
              ) : null}
              {known && enabled ? (
                <button
                  type="button"
                  onClick={() => void handleTogglePip()}
                  className="inline-flex h-7 items-center gap-1.5 rounded-lg border border-border bg-background px-2.5 text-xs font-normal text-muted-foreground transition-colors hover:border-border-accent hover:text-foreground"
                >
                  <Monitor size={12.5} strokeWidth={1.6} />
                  <span>隔离屏小窗</span>
                </button>
              ) : null}
              {known ? (
                <button
                  type="button"
                  role="switch"
                  aria-label="悬浮机器人开关"
                  aria-checked={enabled}
                  disabled={saving}
                  onClick={() => void handleToggle()}
                  className={`relative inline-flex h-6 w-11 shrink-0 cursor-pointer items-center rounded-full border transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brand/50 disabled:cursor-not-allowed disabled:opacity-50 ${
                    enabled
                      ? 'border-brand/60 bg-brand'
                      : 'border-border bg-muted/80'
                  }`}
                >
                  <span
                    className={`pointer-events-none inline-block size-4.5 rounded-full bg-white shadow-xs transition-transform ${
                      enabled ? 'translate-x-5.5' : 'translate-x-0.5'
                    }`}
                  />
                </button>
              ) : null}
            </div>
          }
        />
      )}

      {/* Unified Multi-Device Companion Persona (Boy / Girl) + Cute Robot Vocalization */}
      <SettingsRow
        title="伴侣形象与声音联动"
        description={`当前：${robotProfile.label} · 联动音色 ${robotProfile.tts_voice}，切换后桌面桌宠、实操分身、Web 与手机全端同步生效。`}
        control={
          <div className="flex flex-wrap items-center gap-2">
            <div className="inline-flex items-center rounded-lg border border-border bg-muted/40 p-0.5">
              <button
                type="button"
                disabled={profileSaving}
                onClick={async () => {
                  setProfileSaving(true)
                  await updateRobotProfile({ persona: 'boy', sync_voice: true })
                  setProfileSaving(false)
                }}
                className={`inline-flex h-7 items-center gap-1.5 rounded-md px-2.5 text-xs font-medium transition-colors ${
                  robotProfile.persona === 'boy'
                    ? 'bg-sky-500/20 text-sky-400 ring-1 ring-sky-400/40'
                    : 'text-muted-foreground hover:text-foreground'
                }`}
              >
                <AstmoraRobotAvatar mood="background" variant="head" persona="boy" size={20} />
                <span>小墨 · 男款</span>
              </button>
              <button
                type="button"
                disabled={profileSaving}
                onClick={async () => {
                  setProfileSaving(true)
                  await updateRobotProfile({ persona: 'girl', sync_voice: true })
                  setProfileSaving(false)
                }}
                className={`inline-flex h-7 items-center gap-1.5 rounded-md px-2.5 text-xs font-medium transition-colors ${
                  robotProfile.persona === 'girl'
                    ? 'bg-rose-500/20 text-rose-400 ring-1 ring-rose-400/40'
                    : 'text-muted-foreground hover:text-foreground'
                }`}
              >
                <AstmoraRobotAvatar mood="background" variant="head" persona="girl" size={20} />
                <span>小柠 · 女款</span>
              </button>
            </div>
          </div>
        }
      />

      <SettingsRow
        title="可爱机器人拟声与语音风格"
        description="开启拟声后，戳机器人、聆听、思考及 AI 实操点击/打字会发出轻量电子萌音；语音风格控制 TTS 说话时的灵动可爱语气。"
        control={
          <div className="flex flex-wrap items-center gap-2">
            <button
              type="button"
              onClick={() => playRobotSfx('greet', robotProfile.persona, true)}
              className="inline-flex h-7 items-center gap-1 rounded-lg border border-border bg-background px-2.5 text-xs text-muted-foreground transition-colors hover:border-border-accent hover:text-foreground"
            >
              <Volume2 size={12.5} strokeWidth={1.6} />
              <span>试听萌音</span>
            </button>
            <button
              type="button"
              disabled={profileSaving}
              onClick={async () => {
                setProfileSaving(true)
                await updateRobotProfile({
                  voice_style: robotProfile.voice_style === 'cute_robot' ? 'natural' : 'cute_robot',
                })
                setProfileSaving(false)
              }}
              className={`inline-flex h-7 items-center gap-1 rounded-lg border px-2.5 text-xs transition-colors ${
                robotProfile.voice_style === 'cute_robot'
                  ? 'border-brand/50 bg-brand/15 text-foreground'
                  : 'border-border bg-background text-muted-foreground hover:text-foreground'
              }`}
            >
              <Sparkles size={12} strokeWidth={1.6} />
              <span>{robotProfile.voice_style === 'cute_robot' ? '萌感口吻：开' : '纯自然人声'}</span>
            </button>
            <button
              type="button"
              role="switch"
              aria-label="可爱机器人拟声开关"
              aria-checked={robotProfile.sfx_enabled}
              disabled={profileSaving}
              onClick={async () => {
                setProfileSaving(true)
                await updateRobotProfile({ sfx_enabled: !robotProfile.sfx_enabled })
                setProfileSaving(false)
              }}
              className={`relative inline-flex h-6 w-11 shrink-0 cursor-pointer items-center rounded-full border transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brand/50 disabled:cursor-not-allowed disabled:opacity-50 ${
                robotProfile.sfx_enabled
                  ? 'border-brand/60 bg-brand'
                  : 'border-border bg-muted/80'
              }`}
            >
              <span
                className={`pointer-events-none inline-block size-4.5 rounded-full bg-white shadow-xs transition-transform ${
                  robotProfile.sfx_enabled ? 'translate-x-5.5' : 'translate-x-0.5'
                }`}
              />
            </button>
          </div>
        }
      />
    </SettingsGroup>
  )
}
