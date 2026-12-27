import { useCallback, useEffect, useState } from 'react'
import { Phone, PhoneOff } from 'lucide-react'

import type { IncomingVoiceCallPayload } from '@/api'
import { AstmoraRobotAvatar } from '@/components/astmora-robot-avatar'
import { VoiceCallDialog } from '@/components/voice-call-dialog'
import { getRobotProfileSnapshot, useRobotProfile } from '@/lib/robot-profile'
import { playRobotSfx } from '@/lib/robot-sfx'
import { apiUrl } from '@/server-base'

/**
 * Global Web / Desktop Workbench incoming call card for Astmora Hub proactive voice calls
 * (`kind === 'hub'`). Previously `GroupVoiceCallOverlay` dropped all non-group calls, leaving
 * Web & Desktop Workbench users without an incoming call surface when the pet was hidden.
 */
export function GlobalHubIncomingCallController() {
  const [incomingCall, setIncomingCall] = useState<IncomingVoiceCallPayload | null>(null)
  const [answeredCall, setAnsweredCall] = useState<IncomingVoiceCallPayload | null>(null)
  const robotProfile = useRobotProfile()
  const isGirl = robotProfile.persona === 'girl'
  const personaShort = isGirl ? '小柠' : '小墨'

  useEffect(() => {
    const onVoiceCall = (raw: Event) => {
      const call = (raw as CustomEvent<IncomingVoiceCallPayload>).detail
      if (!call || call.kind === 'group') return
      if (call.status === 'ringing') {
        setIncomingCall((prev) => {
          if (prev?.call_id === call.call_id) return prev
          const prof = getRobotProfileSnapshot()
          if (prof.sfx_enabled) {
            playRobotSfx('greet', prof.persona, true)
          }
          return call
        })
      } else {
        setIncomingCall((prev) => (prev && prev.call_id === call.call_id ? null : prev))
      }
    }
    window.addEventListener('astmora:voice-call', onVoiceCall)
    return () => window.removeEventListener('astmora:voice-call', onVoiceCall)
  }, [])

  const respondCall = useCallback(async (callId: string, action: 'accept' | 'decline') => {
    await fetch(apiUrl(`/api/voice/calls/${encodeURIComponent(callId)}/respond`), {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ action, resolved_by: 'web_workbench' }),
    }).catch(() => {})
  }, [])

  const handleAnswer = useCallback(() => {
    if (!incomingCall) return
    const target = incomingCall
    setIncomingCall(null)
    setAnsweredCall(target)
    void respondCall(target.call_id, 'accept')
  }, [incomingCall, respondCall])

  const handleDecline = useCallback(() => {
    if (!incomingCall) return
    const cid = incomingCall.call_id
    setIncomingCall(null)
    void respondCall(cid, 'decline')
  }, [incomingCall, respondCall])

  return (
    <>
      {incomingCall && !answeredCall && (
        <div
          role="dialog"
          aria-label="Astmora 伴侣语音来电"
          className={`fixed bottom-16 right-4 z-[60] w-[320px] overflow-hidden rounded-2xl border bg-[#0B1222]/96 p-4 text-slate-100 shadow-[0_18px_48px_rgba(2,6,23,0.68)] backdrop-blur-xl md:bottom-6 ${
            incomingCall.urgency === 'urgent'
              ? 'border-amber-400/55'
              : isGirl
                ? 'border-rose-400/45'
                : 'border-sky-400/45'
          }`}
        >
          <div className="flex items-center gap-3">
            <div className="shrink-0">
              <AstmoraRobotAvatar
                mood={incomingCall.urgency === 'urgent' ? 'confirm' : 'speaking'}
                variant="living"
                level={0.62}
                size={76}
              />
            </div>
            <div className="min-w-0 flex-1">
              <div className="flex items-center gap-1.5">
                <span
                  className={`size-2 animate-pulse rounded-full ${
                    incomingCall.urgency === 'urgent'
                      ? 'bg-amber-400'
                      : isGirl
                        ? 'bg-rose-400'
                        : 'bg-sky-400'
                  }`}
                />
                <span className="truncate text-[13px] font-semibold text-white">
                  {personaShort} · {incomingCall.urgency === 'urgent' ? '紧急语音来电' : '主动语音来电'}
                </span>
              </div>
              <p className="mt-1 line-clamp-2 text-[12px] leading-snug text-slate-300">
                {incomingCall.opening_line || incomingCall.reason || '有新进展想直接跟你聊一句'}
              </p>
              {incomingCall.reason && incomingCall.opening_line && (
                <div className="mt-1 truncate text-[10.5px] text-slate-400">
                  {incomingCall.reason}
                </div>
              )}
            </div>
          </div>

          <div className="mt-3.5 flex items-center gap-2">
            <button
              type="button"
              onClick={handleDecline}
              className="flex flex-1 items-center justify-center gap-1.5 rounded-xl border border-white/10 bg-white/5 py-2 text-xs font-medium text-slate-300 transition-colors hover:bg-rose-500/20 hover:text-rose-200"
            >
              <PhoneOff className="size-3.5" />
              稍后
            </button>
            <button
              type="button"
              onClick={handleAnswer}
              className={`flex flex-[1.4] items-center justify-center gap-1.5 rounded-xl py-2 text-xs font-semibold text-slate-950 shadow-lg transition-transform active:scale-95 ${
                isGirl
                  ? 'bg-gradient-to-r from-rose-300 to-pink-400 shadow-rose-500/25'
                  : 'bg-gradient-to-r from-sky-300 to-cyan-400 shadow-sky-500/25'
              }`}
            >
              <Phone className="size-3.5" />
              接听通话
            </button>
          </div>
        </div>
      )}

      {answeredCall && (
        <VoiceCallDialog
          open={true}
          onOpenChange={(open) => {
            if (!open) setAnsweredCall(null)
          }}
          agentId={answeredCall.agent_id || 'intelligence-hub'}
          agentName={personaShort}
          sessionId={answeredCall.session_id || 'main'}
          callId={answeredCall.call_id}
          openingLine={answeredCall.opening_line}
        />
      )}
    </>
  )
}
