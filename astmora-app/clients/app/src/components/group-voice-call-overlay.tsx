import { useQueryClient } from '@tanstack/react-query'
import {
  Check,
  Expand,
  Lock,
  Maximize2,
  Mic,
  MicOff,
  Minimize2,
  MonitorOff,
  MonitorUp,
  Phone,
  PhoneCall,
  PhoneOff,
  Radio,
  RotateCcw,
  Shrink,
  UserPlus,
  Volume2,
  VolumeX,
  X,
  ZoomIn,
  ZoomOut,
} from 'lucide-react'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'

import {
  declineGroupVoiceCall,
  inviteGroupVoiceMembers,
  listGroupMembers,
  startGroupVoiceCall,
  type GroupMemberView,
  type GroupVoiceLevelView,
  type GroupVoiceParticipantView,
  type GroupVoiceRoomSnapshot,
  type GroupVoiceTransport,
  type IncomingVoiceCallPayload,
} from '@/api'
import {
  type DesktopDisplayOption,
  GroupVoiceSession,
  listDesktopScreenDisplays,
  SCREEN_CODEC_H264,
  SCREEN_CODEC_JPEG,
  type ScreenVideoFrame,
} from '@/lib/group-voice-session'
import { isTauriDesktop } from '@/server-base'
import { WebH264Player } from '@/lib/web-h264-player'

const OPEN_PICKER_EVENT = 'astmora:group-voice-open-picker'
const JOIN_CALL_EVENT = 'astmora:group-voice-join'

type PickerOpenDetail = {
  groupId: string
  groupName: string
  selfNodeId?: string
  selfAccountId?: string
  isLocalOnly?: boolean
  mode: 'start' | 'invite'
  existingAccountIds?: string[]
  existingNodeIds?: string[]
}

type VoiceAccountCandidate = {
  accountId: string
  displayName: string
  online: boolean
  deviceCount: number
  onlineDeviceCount: number
  deviceNames: string[]
  nodeIds: string[]
}

function buildVoiceAccountCandidates(
  members: GroupMemberView[],
  opts: {
    selfNodeId?: string
    selfAccountId?: string
    existingAccountIds?: string[]
    existingNodeIds?: string[]
  },
): VoiceAccountCandidate[] {
  const selfNode = (opts.selfNodeId || '').trim()
  const inferredSelfAccount =
    (opts.selfAccountId || '').trim() ||
    (selfNode ? members.find((m) => m.node_id === selfNode)?.account_id?.trim() || '' : '')
  const excludedAccounts = new Set(
    (opts.existingAccountIds || []).map((s) => s.trim()).filter(Boolean),
  )
  if (inferredSelfAccount) excludedAccounts.add(inferredSelfAccount)
  const excludedNodes = new Set((opts.existingNodeIds || []).map((s) => s.trim()).filter(Boolean))
  if (selfNode) excludedNodes.add(selfNode)

  const byAccount = new Map<string, GroupMemberView[]>()
  for (const m of members) {
    if (excludedNodes.has(m.node_id)) continue
    const aid = (m.account_id || '').trim()
    const handle = (m.account_handle || '').trim()
    // Skip anonymous/headless device-only accounts (relays, VPN-only nodes, unbound machines)
    // so the WeChat-style voice picker only lists real registered human accounts.
    if (aid.startsWith('own_') || handle.startsWith('anon_')) continue
    if (aid && excludedAccounts.has(aid)) continue
    const key = aid || `node:${m.node_id}`
    const list = byAccount.get(key)
    if (list) list.push(m)
    else byAccount.set(key, [m])
  }

  const out: VoiceAccountCandidate[] = []
  for (const [key, list] of byAccount.entries()) {
    const isRealAccount = !key.startsWith('node:')
    const handle = list
      .map((m) => (m.account_handle || '').trim())
      .find((s) => s.length > 0)
    const onlineDevices = list.filter((m) => m.online)
    const bestDevice =
      onlineDevices.find((m) => m.device_name?.trim())?.device_name?.trim() ||
      list.find((m) => m.device_name?.trim())?.device_name?.trim() ||
      ''
    const displayName = handle || bestDevice || (isRealAccount ? key.slice(0, 10) : list[0].node_id.slice(0, 10))
    const deviceNames = Array.from(
      new Set(list.map((m) => (m.device_name || '').trim()).filter(Boolean)),
    )
    out.push({
      accountId: isRealAccount ? key : '',
      displayName,
      online: onlineDevices.length > 0,
      deviceCount: list.length,
      onlineDeviceCount: onlineDevices.length,
      deviceNames,
      nodeIds: list.map((m) => m.node_id),
    })
  }

  out.sort((a, b) => {
    if (a.online !== b.online) return a.online ? -1 : 1
    return a.displayName.localeCompare(b.displayName)
  })
  return out
}

function candidateKey(c: VoiceAccountCandidate): string {
  return c.accountId || c.nodeIds[0] || c.displayName
}

type JoinCallDetail = {
  groupId: string
  groupName: string
}

export function openGroupVoicePicker(detail: Omit<PickerOpenDetail, 'mode'>) {
  if (typeof window === 'undefined') return
  window.dispatchEvent(
    new CustomEvent<PickerOpenDetail>(OPEN_PICKER_EVENT, {
      detail: { ...detail, mode: 'start' },
    }),
  )
}

export function joinGroupVoiceCall(detail: JoinCallDetail) {
  if (typeof window === 'undefined') return
  window.dispatchEvent(new CustomEvent<JoinCallDetail>(JOIN_CALL_EVENT, { detail }))
}

function formatDuration(secs: number): string {
  const s = Math.max(0, Math.floor(secs))
  const h = Math.floor(s / 3600)
  const m = Math.floor((s % 3600) / 60)
  const r = s % 60
  if (h > 0) {
    return `${String(h).padStart(2, '0')}:${String(m).padStart(2, '0')}:${String(r).padStart(2, '0')}`
  }
  return `${String(m).padStart(2, '0')}:${String(r).padStart(2, '0')}`
}

function transportLabel(transport: GroupVoiceTransport, rttMs?: number | null): string {
  if (transport === 'p2p_direct') {
    return rttMs != null ? `P2P 直连 ${rttMs}ms` : 'P2P 直连'
  }
  if (transport === 'p2p_relay') {
    return rttMs != null ? `中继 ${rttMs}ms` : '中继'
  }
  if (transport === 'connecting') {
    return '连接中…'
  }
  return '本机'
}

function avatarInitial(name: string): string {
  const clean = (name || '').trim()
  if (!clean) return '友'
  return Array.from(clean)[0]?.toUpperCase() || '友'
}

function avatarColorClass(seed: string): string {
  const palette = [
    'bg-emerald-600',
    'bg-sky-600',
    'bg-violet-600',
    'bg-amber-600',
    'bg-rose-600',
    'bg-teal-600',
    'bg-indigo-600',
  ]
  let hash = 0
  for (let i = 0; i < seed.length; i++) {
    hash = (hash * 31 + seed.charCodeAt(i)) >>> 0
  }
  return palette[hash % palette.length]
}

export function GlobalGroupVoiceController() {
  const queryClient = useQueryClient()

  // Active call session state
  const sessionRef = useRef<GroupVoiceSession | null>(null)
  const [activeGroupId, setActiveGroupId] = useState<string | null>(null)
  const [activeGroupName, setActiveGroupName] = useState<string>('')
  const [connState, setConnState] = useState<'idle' | 'connecting' | 'connected' | 'error'>('idle')
  const [errorMsg, setErrorMsg] = useState<string | null>(null)
  const [micNotice, setMicNotice] = useState<string | null>(null)
  const [room, setRoom] = useState<GroupVoiceRoomSnapshot | null>(null)
  const [levels, setLevels] = useState<Record<string, GroupVoiceLevelView>>({})
  const [muted, setMuted] = useState(false)
  const [speakerMuted, setSpeakerMuted] = useState(false)
  const [minimized, setMinimized] = useState(false)
  const [elapsedSecs, setElapsedSecs] = useState(0)

  // Screen sharing state (local sender + remote viewer)
  const [localScreenSharing, setLocalScreenSharing] = useState(false)
  const [localScreenStream, setLocalScreenStream] = useState<MediaStream | null>(null)
  const [screenNotice, setScreenNotice] = useState<string | null>(null)
  const [displayPickerOpen, setDisplayPickerOpen] = useState(false)
  const [displayOptions, setDisplayOptions] = useState<DesktopDisplayOption[]>([])
  const [activeDisplayLabel, setActiveDisplayLabel] = useState<string>('')
  const [remoteVideoDims, setRemoteVideoDims] = useState<{ w: number; h: number } | null>(null)
  const [remoteVideoCodec, setRemoteVideoCodec] = useState<number>(SCREEN_CODEC_H264)
  const [useMseVideo, setUseMseVideo] = useState(false)
  const [stageZoom, setStageZoom] = useState(1)
  const [stagePan, setStagePan] = useState<{ x: number; y: number }>({ x: 0, y: 0 })
  const [isFullscreenStage, setIsFullscreenStage] = useState(false)
  const [stageChromeVisible, setStageChromeVisible] = useState(true)
  const stageDragRef = useRef<{ startX: number; startY: number; origX: number; origY: number } | null>(null)
  const stageChromeTimerRef = useRef<number | null>(null)
  const remoteStageRef = useRef<HTMLDivElement | null>(null)
  const remoteCanvasRef = useRef<HTMLCanvasElement | null>(null)
  const remoteVideoRef = useRef<HTMLVideoElement | null>(null)
  const localPreviewRef = useRef<HTMLVideoElement | null>(null)
  const h264PlayerRef = useRef<WebH264Player | null>(null)
  const jpegBusyRef = useRef(false)
  const pendingScreenFrameRef = useRef<ScreenVideoFrame | null>(null)
  const remoteCodecRef = useRef<number>(SCREEN_CODEC_H264)
  const remoteDimsRef = useRef<{ w: number; h: number } | null>(null)

  // Incoming ringing group call
  const [incomingCall, setIncomingCall] = useState<IncomingVoiceCallPayload | null>(null)

  // Member picker dialog (for starting a call or inviting mid-call — grouped by account)
  const [picker, setPicker] = useState<PickerOpenDetail | null>(null)
  const [pickerMembers, setPickerMembers] = useState<VoiceAccountCandidate[]>([])
  const [pickerLoading, setPickerLoading] = useState(false)
  const [selectedKeys, setSelectedKeys] = useState<string[]>([])
  const [submitting, setSubmitting] = useState(false)

  const teardownRemotePlayer = useCallback(() => {
    try {
      h264PlayerRef.current?.destroy()
    } catch {
      // ignore
    }
    h264PlayerRef.current = null
    jpegBusyRef.current = false
    pendingScreenFrameRef.current = null
    remoteDimsRef.current = null
    setRemoteVideoDims(null)
    setUseMseVideo(false)
  }, [])

  const renderRemoteScreenFrame = useCallback((frame: ScreenVideoFrame) => {
    if (remoteCodecRef.current !== frame.codec) {
      remoteCodecRef.current = frame.codec
      setRemoteVideoCodec(frame.codec)
    }
    const canvas = remoteCanvasRef.current
    const video = remoteVideoRef.current
    if (!canvas || !video) {
      if (frame.isKeyframe) {
        pendingScreenFrameRef.current = frame
      }
      return
    }
    if (frame.codec === SCREEN_CODEC_H264) {
      if (!h264PlayerRef.current) {
        const player = new WebH264Player(canvas, video, {
          onBackendChange: (backend) => {
            setUseMseVideo(backend === 'mse')
          },
          onResolutionChange: (w, h) => {
            remoteDimsRef.current = { w, h }
            setRemoteVideoDims({ w, h })
          },
          onRequestIdr: () => sessionRef.current?.requestScreenKeyframe(),
          onError: (msg) => setScreenNotice(msg),
        })
        h264PlayerRef.current = player
        setUseMseVideo(player.getActiveBackend() === 'mse')
      }
      h264PlayerRef.current.pushAu(
        frame.payload,
        frame.width,
        frame.height,
        Math.round(performance.now() * 1000),
        frame.isKeyframe,
        30,
      )
      if (!remoteDimsRef.current || remoteDimsRef.current.w !== frame.width || remoteDimsRef.current.h !== frame.height) {
        remoteDimsRef.current = { w: frame.width, h: frame.height }
        setRemoteVideoDims({ w: frame.width, h: frame.height })
      }
    } else if (frame.codec === SCREEN_CODEC_JPEG) {
      if (h264PlayerRef.current) {
        try {
          h264PlayerRef.current.destroy()
        } catch {
          // ignore
        }
        h264PlayerRef.current = null
      }
      if (jpegBusyRef.current) return
      jpegBusyRef.current = true
      const copy = new Uint8Array(frame.payload.byteLength)
      copy.set(frame.payload)
      const blob = new Blob([copy.buffer], { type: 'image/jpeg' })
      void createImageBitmap(blob)
        .then((bmp) => {
          const c = remoteCanvasRef.current
          if (c) {
            if (c.width !== bmp.width || c.height !== bmp.height) {
              c.width = bmp.width
              c.height = bmp.height
            }
            const ctx = c.getContext('2d')
            ctx?.drawImage(bmp, 0, 0)
            setRemoteVideoDims({ w: bmp.width, h: bmp.height })
          }
          bmp.close()
        })
        .catch(() => {})
        .finally(() => {
          jpegBusyRef.current = false
        })
    }
  }, [])

  const hangupCall = useCallback(() => {
    const sess = sessionRef.current
    sessionRef.current = null
    if (sess) {
      sess.disconnect()
    }
    teardownRemotePlayer()
    const gid = activeGroupId
    setActiveGroupId(null)
    setActiveGroupName('')
    setConnState('idle')
    setRoom(null)
    setLevels({})
    setMuted(false)
    setSpeakerMuted(false)
    setMinimized(false)
    setElapsedSecs(0)
    setErrorMsg(null)
    setMicNotice(null)
    setLocalScreenSharing(false)
    setLocalScreenStream(null)
    setScreenNotice(null)
    setDisplayPickerOpen(false)
    setActiveDisplayLabel('')
    setStageZoom(1)
    setStagePan({ x: 0, y: 0 })
    setIsFullscreenStage(false)
    setStageChromeVisible(true)
    if (gid) {
      void queryClient.invalidateQueries({ queryKey: ['group-voice-room', gid] })
      void queryClient.invalidateQueries({ queryKey: ['group-voice-active'] })
      void queryClient.invalidateQueries({ queryKey: ['group-events', gid] })
    }
  }, [activeGroupId, queryClient, teardownRemotePlayer])

  const connectToGroupVoice = useCallback(
    async (groupId: string, groupName: string) => {
      // If already connected in the exact same group, simply restore the overlay instead of reconnecting.
      if (sessionRef.current && activeGroupId === groupId && connState !== 'error') {
        setMinimized(false)
        setIncomingCall(null)
        return
      }
      // Tear down any prior session first.
      if (sessionRef.current) {
        sessionRef.current.disconnect()
        sessionRef.current = null
      }
      teardownRemotePlayer()
      setIncomingCall(null)
      setActiveGroupId(groupId)
      setActiveGroupName(groupName)
      setConnState('connecting')
      setErrorMsg(null)
      setMicNotice(null)
      setScreenNotice(null)
      setLocalScreenSharing(false)
      setLocalScreenStream(null)
      setMuted(false)
      setSpeakerMuted(false)
      setMinimized(false)
      setElapsedSecs(0)

      const sess = new GroupVoiceSession(groupId, {
        onStateChange: (st, err) => {
          if (st === 'connecting') {
            setConnState('connecting')
          } else if (st === 'connected') {
            setConnState('connected')
            setErrorMsg(null)
          } else if (st === 'error') {
            setConnState('error')
            setErrorMsg(err || '语音连接失败')
          } else if (st === 'ended') {
            if (sessionRef.current === sess) {
              sessionRef.current = null
              teardownRemotePlayer()
              setActiveGroupId(null)
              setRoom(null)
              setConnState('idle')
              setMicNotice(null)
              setScreenNotice(null)
              setLocalScreenSharing(false)
              setLocalScreenStream(null)
              void queryClient.invalidateQueries({ queryKey: ['group-voice-room', groupId] })
              void queryClient.invalidateQueries({ queryKey: ['group-voice-active'] })
              void queryClient.invalidateQueries({ queryKey: ['group-events', groupId] })
            }
          }
        },
        onMicStatus: (ready, notice) => {
          if (ready) {
            setMicNotice(null)
          } else {
            setMuted(true)
            setMicNotice(notice || '麦克风不可用（已切为静音旁听）')
          }
        },
        onRoomUpdate: (snap) => {
          setRoom(snap)
          if (snap.group_name) {
            setActiveGroupName(snap.group_name)
          }
          if (!snap.screen_share) {
            teardownRemotePlayer()
          }
          void queryClient.invalidateQueries({ queryKey: ['group-voice-room', groupId] })
          void queryClient.invalidateQueries({ queryKey: ['group-voice-active'] })
        },
        onLevels: (list) => {
          const map: Record<string, GroupVoiceLevelView> = {}
          for (const item of list) {
            map[item.participant_id] = item
          }
          setLevels(map)
        },
        onScreenFrame: (frame) => {
          renderRemoteScreenFrame(frame)
        },
        onScreenShareChange: (sharing, stream, notice) => {
          setLocalScreenSharing(sharing)
          setLocalScreenStream(stream)
          if (notice) {
            setScreenNotice(notice)
          } else if (sharing) {
            setScreenNotice(null)
          }
        },
        onRoomEnded: () => {
          if (sessionRef.current === sess) {
            sessionRef.current = null
            teardownRemotePlayer()
            setActiveGroupId(null)
            setRoom(null)
            setConnState('idle')
            setMicNotice(null)
            setScreenNotice(null)
            setLocalScreenSharing(false)
            setLocalScreenStream(null)
          }
        },
      })
      sessionRef.current = sess
      await sess.connect(false)
    },
    [activeGroupId, connState, queryClient, renderRemoteScreenFrame, teardownRemotePlayer],
  )

  // Call duration timer
  useEffect(() => {
    if (!activeGroupId || connState === 'idle') return
    const startTs = room?.started_at ? Date.parse(room.started_at) : Date.now()
    const update = () => {
      const diff = Math.max(0, Math.floor((Date.now() - (Number.isFinite(startTs) ? startTs : Date.now())) / 1000))
      setElapsedSecs(diff)
    }
    update()
    const timer = window.setInterval(update, 1000)
    return () => window.clearInterval(timer)
  }, [activeGroupId, connState, room?.started_at])

  // Listen for custom open-picker, join-call, and global incoming voice-call events
  useEffect(() => {
    const onOpenPicker = (raw: Event) => {
      const detail = (raw as CustomEvent<PickerOpenDetail>).detail
      if (!detail?.groupId) return

      // Local-only groups have no remote Mesh members; start & join immediately.
      if (detail.isLocalOnly && detail.mode === 'start') {
        void (async () => {
          try {
            await startGroupVoiceCall(detail.groupId, [])
            await connectToGroupVoice(detail.groupId, detail.groupName)
          } catch (err) {
            setErrorMsg(err instanceof Error ? err.message : '发起群语音失败')
          }
        })()
        return
      }

      setPicker(detail)
      setSelectedKeys([])
      setPickerLoading(true)
      void listGroupMembers(detail.groupId)
        .then((members) => {
          const candidates = buildVoiceAccountCandidates(members, {
            selfNodeId: detail.selfNodeId,
            selfAccountId: detail.selfAccountId,
            existingAccountIds: detail.existingAccountIds,
            existingNodeIds: detail.existingNodeIds,
          })
          setPickerMembers(candidates)
          // Pre-select up to 8 online/other accounts by default for quick WeChat-like start
          if (detail.mode === 'start' && candidates.length <= 8) {
            setSelectedKeys(candidates.map(candidateKey))
          }
        })
        .catch(() => {
          setPickerMembers([])
        })
        .finally(() => {
          setPickerLoading(false)
        })
    }

    const onJoinCall = (raw: Event) => {
      const detail = (raw as CustomEvent<JoinCallDetail>).detail
      if (!detail?.groupId) return
      void connectToGroupVoice(detail.groupId, detail.groupName)
    }

    const onIncomingCall = (raw: Event) => {
      const call = (raw as CustomEvent<IncomingVoiceCallPayload>).detail
      if (!call || call.kind !== 'group') return
      if (call.status === 'ringing') {
        if (call.group_id && call.group_id === activeGroupId) {
          return
        }
        setIncomingCall(call)
      } else {
        setIncomingCall((prev) => (prev && prev.call_id === call.call_id ? null : prev))
      }
    }

    window.addEventListener(OPEN_PICKER_EVENT, onOpenPicker)
    window.addEventListener(JOIN_CALL_EVENT, onJoinCall)
    window.addEventListener('astmora:voice-call', onIncomingCall)
    return () => {
      window.removeEventListener(OPEN_PICKER_EVENT, onOpenPicker)
      window.removeEventListener(JOIN_CALL_EVENT, onJoinCall)
      window.removeEventListener('astmora:voice-call', onIncomingCall)
    }
  }, [activeGroupId, connectToGroupVoice])

  // Bind local screen share preview video element
  useEffect(() => {
    const el = localPreviewRef.current
    if (!el) return
    if (localScreenSharing && localScreenStream) {
      el.srcObject = localScreenStream
      void el.play().catch(() => {})
    } else {
      el.srcObject = null
    }
  }, [localScreenSharing, localScreenStream, minimized])

  // Flush any buffered initial keyframe & request IDR when remote stage mounts
  const hasRemoteScreenShare = Boolean(room?.screen_share) && !localScreenSharing
  useEffect(() => {
    if (!hasRemoteScreenShare || minimized) return
    if (pendingScreenFrameRef.current) {
      const f = pendingScreenFrameRef.current
      pendingScreenFrameRef.current = null
      renderRemoteScreenFrame(f)
    } else {
      sessionRef.current?.requestScreenKeyframe()
    }
  }, [hasRemoteScreenShare, minimized, renderRemoteScreenFrame])

  // Cleanup on unmount
  useEffect(() => {
    return () => {
      teardownRemotePlayer()
      sessionRef.current?.disconnect()
      sessionRef.current = null
    }
  }, [teardownRemotePlayer])

  const toggleSelectMember = (key: string) => {
    setSelectedKeys((prev) =>
      prev.includes(key) ? prev.filter((id) => id !== key) : [...prev, key],
    )
  }

  const handleConfirmPicker = async () => {
    if (!picker) return
    setSubmitting(true)
    const chosen = pickerMembers.filter((c) => selectedKeys.includes(candidateKey(c)))
    const invitedAccountIds = chosen.map((c) => c.accountId).filter(Boolean)
    const invitedNodeIds = Array.from(new Set(chosen.flatMap((c) => c.nodeIds)))
    try {
      if (picker.mode === 'start') {
        await startGroupVoiceCall(picker.groupId, invitedAccountIds, invitedNodeIds)
        const gid = picker.groupId
        const gname = picker.groupName
        setPicker(null)
        await connectToGroupVoice(gid, gname)
      } else {
        if (invitedAccountIds.length > 0 || invitedNodeIds.length > 0) {
          await inviteGroupVoiceMembers(picker.groupId, invitedAccountIds, invitedNodeIds)
        }
        setPicker(null)
      }
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : '操作失败')
    } finally {
      setSubmitting(false)
    }
  }

  const handleToggleMute = () => {
    const next = !muted
    void (async () => {
      await sessionRef.current?.setMuted(next)
      setMuted(sessionRef.current?.isMuted() ?? next)
    })()
  }

  const handleToggleSpeaker = () => {
    const next = !speakerMuted
    setSpeakerMuted(next)
    sessionRef.current?.setSpeakerMuted(next)
  }

  const handleOpenDisplayPickerOrShare = () => {
    setScreenNotice(null)
    if (isTauriDesktop()) {
      void (async () => {
        const displays = await listDesktopScreenDisplays()
        setDisplayOptions(displays)
        if (displays.length > 1) {
          setDisplayPickerOpen(true)
        } else {
          const only = displays[0]
          setActiveDisplayLabel(only ? only.label : '')
          await sessionRef.current?.startScreenShare(
            only ? { display: only.name, displayId: only.id } : undefined,
          )
        }
      })()
      return
    }
    void sessionRef.current?.startScreenShare()
  }

  const handleSelectDesktopDisplay = (d: DesktopDisplayOption) => {
    setDisplayPickerOpen(false)
    setActiveDisplayLabel(d.label)
    setScreenNotice(null)
    void sessionRef.current?.startScreenShare({ display: d.name, displayId: d.id })
  }

  const handleToggleScreenShare = () => {
    if (localScreenSharing) {
      setActiveDisplayLabel('')
      setDisplayPickerOpen(false)
      sessionRef.current?.stopScreenShare(true)
    } else {
      handleOpenDisplayPickerOrShare()
    }
  }

  const handleToggleFullscreenStage = () => {
    const el = remoteStageRef.current
    if (!el) return
    if (document.fullscreenElement) {
      void document.exitFullscreen().catch(() => {})
    } else {
      void el.requestFullscreen?.().catch(() => {})
    }
  }

  const resetStageZoom = useCallback(() => {
    setStageZoom(1)
    setStagePan({ x: 0, y: 0 })
  }, [])

  const bumpStageZoom = useCallback((delta: number) => {
    setStageZoom((prev) => {
      const next = Math.max(1, Math.min(4, Number((prev + delta).toFixed(2))))
      if (next <= 1.02) {
        setStagePan({ x: 0, y: 0 })
        return 1
      }
      return next
    })
  }, [])

  const revealStageChrome = useCallback(() => {
    setStageChromeVisible(true)
    if (stageChromeTimerRef.current !== null) {
      window.clearTimeout(stageChromeTimerRef.current)
      stageChromeTimerRef.current = null
    }
    if (document.fullscreenElement) {
      stageChromeTimerRef.current = window.setTimeout(() => {
        setStageChromeVisible(false)
      }, 3000)
    }
  }, [])

  // Sync fullscreen state & auto-hide fullscreen chrome after 3s idle
  useEffect(() => {
    const onFsChange = () => {
      const fs = document.fullscreenElement === remoteStageRef.current
      setIsFullscreenStage(fs)
      setStageChromeVisible(true)
      if (stageChromeTimerRef.current !== null) {
        window.clearTimeout(stageChromeTimerRef.current)
        stageChromeTimerRef.current = null
      }
      if (fs) {
        stageChromeTimerRef.current = window.setTimeout(() => {
          setStageChromeVisible(false)
        }, 3000)
      }
    }
    document.addEventListener('fullscreenchange', onFsChange)
    return () => {
      document.removeEventListener('fullscreenchange', onFsChange)
      if (stageChromeTimerRef.current !== null) {
        window.clearTimeout(stageChromeTimerRef.current)
      }
    }
  }, [])

  // Reset zoom when sharer changes
  useEffect(() => {
    resetStageZoom()
  }, [room?.screen_share?.sharer_node_id, localScreenSharing, resetStageZoom])

  // Keyboard shortcuts during active call (M = mute toggle, Esc = close display picker)
  useEffect(() => {
    if (!activeGroupId) return
    const onKeyDown = (ev: KeyboardEvent) => {
      const target = ev.target as HTMLElement | null
      if (target && (target.tagName === 'INPUT' || target.tagName === 'TEXTAREA' || target.isContentEditable)) {
        return
      }
      if (ev.key === 'Escape' && displayPickerOpen) {
        setDisplayPickerOpen(false)
        return
      }
      if ((ev.key === 'm' || ev.key === 'M') && !ev.ctrlKey && !ev.metaKey && !ev.altKey) {
        ev.preventDefault()
        const next = !muted
        void (async () => {
          await sessionRef.current?.setMuted(next)
          setMuted(sessionRef.current?.isMuted() ?? next)
        })()
      }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [activeGroupId, displayPickerOpen, muted])

  const handleOpenMidCallInvite = () => {
    if (!activeGroupId) return
    const activeParts = (room?.participants || []).filter((p) => p.status !== 'declined')
    const selfPart = activeParts.find((p) => p.is_self)
    const existingNodes = activeParts.map((p) => p.node_id).filter(Boolean)
    const existingAccounts = activeParts
      .map((p) => (p.account_id || '').trim())
      .filter(Boolean)
    setPicker({
      groupId: activeGroupId,
      groupName: activeGroupName,
      selfNodeId: selfPart?.node_id,
      selfAccountId: selfPart?.account_id || undefined,
      mode: 'invite',
      existingAccountIds: existingAccounts,
      existingNodeIds: existingNodes,
    })
    setSelectedKeys([])
    setPickerLoading(true)
    void listGroupMembers(activeGroupId)
      .then((members) => {
        setPickerMembers(
          buildVoiceAccountCandidates(members, {
            selfNodeId: selfPart?.node_id,
            selfAccountId: selfPart?.account_id || undefined,
            existingAccountIds: existingAccounts,
            existingNodeIds: existingNodes,
          }),
        )
      })
      .catch(() => setPickerMembers([]))
      .finally(() => setPickerLoading(false))
  }

  const mergedParticipants: GroupVoiceParticipantView[] = useMemo(() => {
    const list = room?.participants || []
    return list.map((p) => {
      const live = levels[p.participant_id]
      if (!live) return p
      return {
        ...p,
        speaking: live.speaking,
        level: live.level,
        transport: live.transport,
        rtt_ms: live.rtt_ms ?? p.rtt_ms,
      }
    })
  }, [room?.participants, levels])

  const joinedCount = mergedParticipants.filter((p) => p.status === 'joined').length
  const anySpeaking = mergedParticipants.some((p) => p.speaking)

  return (
    <>
      {/* 1. Global Incoming Group Voice Call Banner (WeChat-style) */}
      {incomingCall && incomingCall.group_id && (
        <div className="fixed left-1/2 top-4 z-[90] w-[min(420px,calc(100vw-24px))] -translate-x-1/2 rounded-2xl border border-emerald-500/40 bg-zinc-950/95 p-4 text-zinc-50 shadow-2xl backdrop-blur-xl">
          <div className="flex items-center gap-3">
            <div className="relative flex h-12 w-12 shrink-0 items-center justify-center rounded-2xl bg-emerald-500/20 text-emerald-400">
              <span className="absolute inset-0 animate-ping rounded-2xl bg-emerald-500/25" />
              <PhoneCall size={22} className="relative" />
            </div>
            <div className="min-w-0 flex-1">
              <div className="flex items-center gap-1.5 text-[11px] font-medium text-emerald-400">
                <span>P2P 群语音来电</span>
                {incomingCall.participant_count ? (
                  <span className="rounded bg-emerald-500/15 px-1.5 py-0.5 text-[10px]">
                    {incomingCall.participant_count} 人在线
                  </span>
                ) : null}
              </div>
              <div className="truncate text-[15px] font-semibold">
                {incomingCall.group_name || incomingCall.agent_name}
              </div>
              <div className="truncate text-[12px] text-zinc-400">{incomingCall.reason}</div>
            </div>
          </div>
          <div className="mt-3.5 flex items-center justify-end gap-2.5">
            <button
              type="button"
              onClick={() => {
                const gid = incomingCall.group_id!
                setIncomingCall(null)
                void declineGroupVoiceCall(gid)
              }}
              className="inline-flex items-center gap-1.5 rounded-full bg-rose-500/20 px-4 py-1.5 text-[12.5px] font-medium text-rose-300 transition hover:bg-rose-500/30"
            >
              <PhoneOff size={14} />
              <span>拒接</span>
            </button>
            <button
              type="button"
              onClick={() => {
                const gid = incomingCall.group_id!
                const gname = incomingCall.group_name || incomingCall.agent_name || '群语音通话'
                void connectToGroupVoice(gid, gname)
              }}
              className="inline-flex items-center gap-1.5 rounded-full bg-emerald-500 px-5 py-1.5 text-[12.5px] font-semibold text-zinc-950 shadow-lg shadow-emerald-500/25 transition hover:bg-emerald-400"
            >
              <Phone size={14} />
              <span>接听加入</span>
            </button>
          </div>
        </div>
      )}

      {/* 2. Member Picker Dialog (WeChat-style start / invite selector) */}
      {picker && (
        <div
          role="dialog"
          aria-modal="true"
          aria-label={picker.mode === 'start' ? '发起群语音通话' : '邀请成员加入通话'}
          tabIndex={-1}
          onKeyDown={(e) => {
            if (e.key === 'Escape') setPicker(null)
          }}
          onClick={(e) => {
            if (e.target === e.currentTarget) setPicker(null)
          }}
          className="fixed inset-0 z-[85] flex items-center justify-center bg-black/50 p-4 backdrop-blur-[4px]"
        >
          <div className="w-full max-w-md overflow-hidden rounded-2xl border border-border-accent/90 bg-popover text-popover-foreground shadow-[var(--shadow-popover)]">
            <div className="flex items-center justify-between border-b border-border px-4 py-3">
              <div>
                <div className="text-[14.5px] font-semibold text-foreground">
                  {picker.mode === 'start' ? '发起群语音通话' : '邀请成员加入通话'}
                </div>
                <div className="text-[11.5px] text-muted-foreground">
                  {picker.groupName} · 基于 iroh P2P 直连加密传输
                </div>
              </div>
              <button
                type="button"
                onClick={() => setPicker(null)}
                className="rounded-lg p-1 text-muted-foreground hover:bg-muted hover:text-foreground"
              >
                <X size={16} />
              </button>
            </div>

            <div className="max-h-72 overflow-y-auto p-3">
              {pickerLoading ? (
                <div className="py-8 text-center text-[12.5px] text-muted-foreground">
                  正在加载群成员…
                </div>
              ) : pickerMembers.length === 0 ? (
                <div className="py-8 text-center text-[12.5px] text-muted-foreground">
                  {picker.mode === 'start'
                    ? '当前群里暂无其他账号成员（同账号下的设备已自动归为本人），你可以先开启语音频道等待其他人加入。'
                    : '群内所有其他账号成员均已在通话中。'}
                </div>
              ) : (
                <div className="space-y-1.5">
                  {pickerMembers.map((m) => {
                    const key = candidateKey(m)
                    const checked = selectedKeys.includes(key)
                    const subLabel = m.online
                      ? m.onlineDeviceCount > 1
                        ? `在线 · ${m.onlineDeviceCount} 台设备同时响铃`
                        : `在线 · ${m.deviceNames[0] || '1 台设备'}`
                      : `离线 · ${m.deviceCount} 台设备`
                    return (
                      <button
                        key={key}
                        type="button"
                        onClick={() => toggleSelectMember(key)}
                        className={`flex w-full items-center gap-3 rounded-xl border px-3 py-2 text-left transition ${
                          checked
                            ? 'border-brand/45 bg-brand/12 dark:border-brand-bright/40 dark:bg-brand/16'
                            : 'border-transparent hover:bg-muted/70'
                        }`}
                      >
                        <div
                          className={`flex h-5 w-5 shrink-0 items-center justify-center rounded-full border transition ${
                            checked
                              ? 'border-brand bg-brand text-on-brand'
                              : 'border-muted-foreground/40'
                          }`}
                        >
                          {checked && <Check size={12} strokeWidth={2.5} />}
                        </div>
                        <div
                          className={`relative flex h-8 w-8 shrink-0 items-center justify-center rounded-lg text-[13px] font-semibold text-white ${avatarColorClass(key)}`}
                        >
                          {avatarInitial(m.displayName)}
                          {m.online && (
                            <span className="absolute -bottom-0.5 -right-0.5 h-2.5 w-2.5 rounded-full border-2 border-card bg-emerald-500" />
                          )}
                        </div>
                        <div className="min-w-0 flex-1">
                          <div className="truncate text-[13px] font-medium text-foreground">
                            {m.displayName}
                          </div>
                          <div className="truncate text-[11px] text-muted-foreground">
                            {subLabel}
                          </div>
                        </div>
                      </button>
                    )
                  })}
                </div>
              )}
            </div>

            <div className="flex items-center justify-between border-t border-border bg-muted/30 px-4 py-3">
              <span className="text-[12px] text-muted-foreground">
                已选 {selectedKeys.length} 人（最多 9 人同时通话）
              </span>
              <div className="flex items-center gap-2">
                <button
                  type="button"
                  onClick={() => setPicker(null)}
                  className="rounded-lg px-3 py-1.5 text-[12.5px] text-muted-foreground hover:bg-muted hover:text-foreground"
                >
                  取消
                </button>
                <button
                  type="button"
                  disabled={submitting || (picker.mode === 'invite' && selectedKeys.length === 0)}
                  onClick={() => void handleConfirmPicker()}
                  className="inline-flex items-center gap-1.5 rounded-lg bg-brand px-4 py-1.5 text-[12.5px] font-semibold text-on-brand shadow-xs transition hover:bg-brand/90 disabled:opacity-50"
                >
                  <Phone size={13} />
                  <span>{picker.mode === 'start' ? '开始通话' : '发出邀请'}</span>
                </button>
              </div>
            </div>
          </div>
        </div>
      )}

      {/* 3. Active Group Voice Call: Minimized Floating Pill */}
      {activeGroupId && minimized && (
        <div className="fixed bottom-5 right-5 z-[80] flex items-center gap-2 rounded-full border border-emerald-400/35 bg-zinc-950/92 px-3 py-2 text-zinc-100 shadow-[0_18px_50px_-12px_rgba(0,0,0,0.85)] ring-1 ring-white/10 backdrop-blur-2xl">
          <button
            type="button"
            onClick={() => setMinimized(false)}
            className="flex items-center gap-2.5 pr-1 text-left"
          >
            <div
              className={`relative flex h-9 w-9 items-center justify-center rounded-full ${
                localScreenSharing
                  ? 'bg-emerald-500/25 text-emerald-300 ring-1 ring-emerald-400/40'
                  : 'bg-emerald-500/20 text-emerald-400'
              }`}
            >
              {(anySpeaking || localScreenSharing) && (
                <span className="absolute inset-0 animate-ping rounded-full bg-emerald-400/25" />
              )}
              {localScreenSharing ? (
                <MonitorUp size={15} className="relative" />
              ) : (
                <Radio size={15} className="relative" />
              )}
            </div>
            <div>
              <div className="max-w-[150px] truncate text-[12.5px] font-semibold leading-tight text-white">
                {activeGroupName || '群语音通话'}
              </div>
              <div className="mt-0.5 flex items-center gap-1.5 text-[11px] tabular-nums text-emerald-400">
                <span>{formatDuration(elapsedSecs)}</span>
                <span className="text-zinc-600">·</span>
                <span className="text-zinc-300">{Math.max(1, joinedCount)}人</span>
                {(localScreenSharing || room?.screen_share) && (
                  <span className="rounded bg-emerald-500/20 px-1.5 py-0.2 text-[10px] font-medium text-emerald-300">
                    共享中
                  </span>
                )}
              </div>
            </div>
          </button>
          <div className="h-5 w-px bg-white/10" />
          <button
            type="button"
            onClick={handleToggleMute}
            title={muted ? '取消静音 (M)' : '静音 (M)'}
            className={`rounded-full p-2 transition ${
              muted
                ? 'bg-white text-zinc-950'
                : 'bg-white/10 text-zinc-200 hover:bg-white/20'
            }`}
          >
            {muted ? <MicOff size={14} /> : <Mic size={14} />}
          </button>
          {localScreenSharing && (
            <button
              type="button"
              onClick={handleToggleScreenShare}
              title="停止屏幕共享"
              className="rounded-full bg-emerald-500/20 p-2 text-emerald-300 transition hover:bg-rose-600 hover:text-white"
            >
              <MonitorOff size={14} />
            </button>
          )}
          <button
            type="button"
            onClick={() => setMinimized(false)}
            title="展开通话界面"
            className="rounded-full bg-white/10 p-2 text-zinc-200 transition hover:bg-white/20"
          >
            <Maximize2 size={14} />
          </button>
          <button
            type="button"
            onClick={hangupCall}
            title="挂断"
            className="rounded-full bg-rose-600 p-2 text-white shadow-sm transition hover:bg-rose-500"
          >
            <PhoneOff size={14} />
          </button>
        </div>
      )}

      {/* 4. Active Group Voice Call: Commercial-Grade Meeting / Screen-Share Overlay */}
      {activeGroupId && !minimized && (
        <div className="fixed inset-0 z-[80] flex items-center justify-center bg-black/78 p-3 backdrop-blur-lg sm:p-5">
          <div
            className={`relative flex max-h-[94vh] w-full flex-col overflow-hidden rounded-[26px] border border-white/[0.12] bg-[radial-gradient(ellipse_at_top,_rgba(16,185,129,0.14),_rgba(9,12,16,0.97)_55%)] text-zinc-100 shadow-[0_32px_100px_-20px_rgba(0,0,0,0.95)] ring-1 ring-white/[0.06] transition-all duration-200 ${
              localScreenSharing || room?.screen_share ? 'max-w-[1140px]' : 'max-w-[620px]'
            }`}
          >
            {/* Top Header Bar */}
            <div className="flex items-center justify-between border-b border-white/[0.08] bg-white/[0.02] px-5 py-3.5">
              <button
                type="button"
                onClick={() => setMinimized(true)}
                title="收起为悬浮胶囊"
                className="inline-flex items-center gap-1.5 rounded-full border border-white/10 bg-white/[0.05] px-3 py-1.5 text-[12px] font-medium text-zinc-200 transition hover:bg-white/[0.12]"
              >
                <Minimize2 size={13} />
                <span>最小化</span>
              </button>
              <div className="flex flex-col items-center text-center">
                <div className="max-w-[280px] truncate text-[15px] font-semibold tracking-tight text-white">
                  {activeGroupName || '群语音通话'}
                </div>
                <div className="mt-0.5 flex items-center justify-center gap-2 text-[11.5px] text-zinc-400">
                  <span className="inline-flex items-center gap-1.5 tabular-nums font-medium text-emerald-400">
                    <span className="h-1.5 w-1.5 rounded-full bg-emerald-400 shadow-[0_0_8px_rgba(52,211,153,0.9)]" />
                    {connState === 'connecting' ? '正在连接 P2P…' : formatDuration(elapsedSecs)}
                  </span>
                  <span className="text-zinc-600">·</span>
                  <span>{Math.max(1, joinedCount)} 人在房间</span>
                  {room?.e2ee_enabled && (
                    <span className="inline-flex items-center gap-0.5 rounded-full border border-emerald-400/25 bg-emerald-500/15 px-2 py-0.5 text-[10px] font-semibold text-emerald-300">
                      <Lock size={9.5} />
                      E2EE
                    </span>
                  )}
                </div>
              </div>
              <button
                type="button"
                onClick={handleOpenMidCallInvite}
                title="邀请成员加入通话"
                className="inline-flex items-center gap-1.5 rounded-full border border-white/10 bg-white/[0.05] px-3 py-1.5 text-[12px] font-medium text-zinc-200 transition hover:bg-white/[0.12]"
              >
                <UserPlus size={13} />
                <span>拉人</span>
              </button>
            </div>

            {errorMsg && (
              <div className="flex items-center justify-between gap-2 border-b border-rose-500/30 bg-rose-500/15 px-5 py-2 text-[12px] text-rose-200">
                <span className="truncate">{errorMsg}</span>
                {activeGroupId && (
                  <button
                    type="button"
                    onClick={() => void connectToGroupVoice(activeGroupId, activeGroupName)}
                    className="shrink-0 rounded-full bg-rose-500/30 px-2.5 py-0.5 text-[11px] font-medium text-white hover:bg-rose-500/50"
                  >
                    重试
                  </button>
                )}
              </div>
            )}

            {micNotice && !errorMsg && (
              <div className="flex items-center justify-between gap-2 border-b border-amber-500/30 bg-amber-500/15 px-5 py-2 text-[12px] text-amber-200">
                <span className="truncate">{micNotice}</span>
                <button
                  type="button"
                  onClick={() => {
                    void (async () => {
                      const ok = await sessionRef.current?.initMicrophone()
                      if (ok) {
                        await sessionRef.current?.setMuted(false)
                        setMuted(false)
                      }
                    })()
                  }}
                  className="shrink-0 rounded-full bg-amber-500/30 px-2.5 py-0.5 text-[11px] font-medium text-white hover:bg-amber-500/50"
                >
                  重试麦克风
                </button>
              </div>
            )}

            {screenNotice && !errorMsg && (
              <div className="flex items-center justify-between gap-2 border-b border-sky-500/30 bg-sky-500/15 px-5 py-2 text-[12px] text-sky-200">
                <span className="truncate">{screenNotice}</span>
                <button
                  type="button"
                  onClick={() => setScreenNotice(null)}
                  className="shrink-0 rounded-full bg-sky-500/25 px-2.5 py-0.5 text-[11px] font-medium text-white hover:bg-sky-500/40"
                >
                  知道了
                </button>
              </div>
            )}

            {/* Screen Share Stage (when local or remote participant is sharing screen) */}
            {(localScreenSharing || room?.screen_share) && (
              <div
                ref={remoteStageRef}
                onMouseMove={revealStageChrome}
                onWheel={(ev) => {
                  if (localScreenSharing) return
                  if (ev.ctrlKey || Math.abs(ev.deltaY) > 0) {
                    ev.preventDefault()
                    bumpStageZoom(ev.deltaY < 0 ? 0.25 : -0.25)
                  }
                }}
                onDoubleClick={() => {
                  if (localScreenSharing) return
                  if (stageZoom > 1.1) {
                    resetStageZoom()
                  } else {
                    setStageZoom(2)
                    setStagePan({ x: 0, y: 0 })
                  }
                }}
                onMouseDown={(ev) => {
                  if (localScreenSharing || stageZoom <= 1.02 || ev.button !== 0) return
                  stageDragRef.current = {
                    startX: ev.clientX,
                    startY: ev.clientY,
                    origX: stagePan.x,
                    origY: stagePan.y,
                  }
                }}
                onMouseMoveCapture={(ev) => {
                  const drag = stageDragRef.current
                  if (!drag || stageZoom <= 1.02) return
                  const rect = remoteStageRef.current?.getBoundingClientRect()
                  const maxX = rect ? (rect.width * (stageZoom - 1)) / 2 : 600
                  const maxY = rect ? (rect.height * (stageZoom - 1)) / 2 : 400
                  const nx = Math.max(-maxX, Math.min(maxX, drag.origX + (ev.clientX - drag.startX)))
                  const ny = Math.max(-maxY, Math.min(maxY, drag.origY + (ev.clientY - drag.startY)))
                  setStagePan({ x: nx, y: ny })
                }}
                onMouseUp={() => {
                  stageDragRef.current = null
                }}
                onMouseLeave={() => {
                  stageDragRef.current = null
                }}
                className={`relative flex select-none items-center justify-center overflow-hidden bg-[#040609] ${
                  isFullscreenStage
                    ? 'h-screen w-screen'
                    : 'min-h-[340px] max-h-[62vh] flex-1'
                } ${!localScreenSharing && stageZoom > 1.02 ? 'cursor-grab active:cursor-grabbing' : ''}`}
              >
                {localScreenSharing ? (
                  localScreenStream ? (
                    <video
                      ref={localPreviewRef}
                      muted
                      playsInline
                      autoPlay
                      className={`w-full object-contain ${
                        isFullscreenStage ? 'h-full' : 'h-full max-h-[62vh]'
                      }`}
                    />
                  ) : (
                    <div className="flex flex-col items-center justify-center gap-3.5 px-6 py-12 text-center">
                      <div className="relative flex h-16 w-16 items-center justify-center">
                        <span className="absolute inset-0 animate-ping rounded-full bg-emerald-500/20" />
                        <span className="absolute -inset-2 rounded-full border border-emerald-400/20" />
                        <div className="relative flex h-16 w-16 items-center justify-center rounded-full bg-gradient-to-br from-emerald-500/30 to-teal-500/15 text-emerald-300 ring-1 ring-emerald-400/45 shadow-[0_0_32px_-4px_rgba(16,185,129,0.5)]">
                          <MonitorUp size={28} />
                        </div>
                      </div>
                      <div className="space-y-1">
                        <div className="text-[16.5px] font-semibold tracking-tight text-white">
                          正在共享本机桌面屏幕
                        </div>
                        <div className="flex flex-wrap items-center justify-center gap-1.5 text-[12px] text-zinc-300">
                          {activeDisplayLabel && (
                            <span className="rounded-full border border-white/10 bg-white/[0.06] px-2.5 py-0.5 text-zinc-100">
                              {activeDisplayLabel}
                            </span>
                          )}
                          <span className="rounded-full border border-emerald-400/25 bg-emerald-500/15 px-2.5 py-0.5 text-emerald-300">
                            硬件 H.264 · 30fps
                          </span>
                          <span className="rounded-full border border-white/10 bg-white/[0.06] px-2.5 py-0.5 text-zinc-300">
                            {Math.max(1, joinedCount - 1)} 位成员观看中
                          </span>
                        </div>
                      </div>
                      <p className="max-w-md text-[12px] leading-relaxed text-zinc-400">
                        可随时最小化为悬浮胶囊并切到其他窗口演示，语音与桌面画面持续高速推送
                      </p>
                      <div className="mt-1 flex flex-wrap items-center justify-center gap-2.5">
                        {isTauriDesktop() && (
                          <button
                            type="button"
                            onClick={() => {
                              void (async () => {
                                const displays = await listDesktopScreenDisplays()
                                setDisplayOptions(displays)
                                if (displays.length > 0) {
                                  setDisplayPickerOpen(true)
                                }
                              })()
                            }}
                            className="inline-flex items-center gap-1.5 rounded-full border border-white/15 bg-white/[0.08] px-4 py-2 text-[12.5px] font-medium text-zinc-100 transition hover:bg-white/[0.16]"
                          >
                            <MonitorUp size={14} />
                            <span>切换屏幕</span>
                          </button>
                        )}
                        <button
                          type="button"
                          onClick={() => setMinimized(true)}
                          className="inline-flex items-center gap-1.5 rounded-full border border-white/15 bg-white/[0.08] px-4 py-2 text-[12.5px] font-medium text-zinc-100 transition hover:bg-white/[0.16]"
                        >
                          <Minimize2 size={14} />
                          <span>收起悬浮窗</span>
                        </button>
                        <button
                          type="button"
                          onClick={handleToggleScreenShare}
                          className="inline-flex items-center gap-1.5 rounded-full bg-rose-600 px-5 py-2 text-[12.5px] font-semibold text-white shadow-lg shadow-rose-600/30 transition hover:bg-rose-500"
                        >
                          <MonitorOff size={14} />
                          <span>停止共享</span>
                        </button>
                      </div>
                    </div>
                  )
                ) : (
                  <>
                    <div
                      className="flex h-full w-full items-center justify-center transition-transform duration-75 ease-out"
                      style={{
                        transform: `translate3d(${stagePan.x}px, ${stagePan.y}px, 0) scale(${stageZoom})`,
                      }}
                    >
                      <canvas
                        ref={remoteCanvasRef}
                        className={`w-full object-contain ${
                          isFullscreenStage ? 'h-full' : 'h-full max-h-[62vh]'
                        } ${
                          useMseVideo && remoteVideoCodec === SCREEN_CODEC_H264
                            ? 'hidden'
                            : ''
                        }`}
                      />
                      <video
                        ref={remoteVideoRef}
                        muted
                        playsInline
                        autoPlay
                        onClick={() => {
                          void remoteVideoRef.current?.play().catch(() => {})
                        }}
                        className={`w-full object-contain ${
                          isFullscreenStage ? 'h-full' : 'h-full max-h-[62vh]'
                        } ${
                          useMseVideo && remoteVideoCodec === SCREEN_CODEC_H264
                            ? ''
                            : 'hidden'
                        }`}
                      />
                    </div>
                    {!remoteVideoDims && (
                      <div className="pointer-events-none absolute inset-0 flex flex-col items-center justify-center gap-2.5 text-zinc-400">
                        <div className="flex h-12 w-12 items-center justify-center rounded-2xl bg-emerald-500/15 text-emerald-400 ring-1 ring-emerald-400/30">
                          <MonitorUp size={24} className="animate-pulse" />
                        </div>
                        <span className="text-[13px] font-medium text-zinc-200">
                          正在接收 {room?.screen_share?.sharer_name || '对方'} 的屏幕画面…
                        </span>
                        <span className="text-[11px] text-zinc-500">正在同步首个硬件关键帧</span>
                      </div>
                    )}
                  </>
                )}

                {/* Floating top bar over stage (auto-fades in fullscreen after 3s idle) */}
                {(!localScreenSharing || localScreenStream) && (
                  <div
                    className={`pointer-events-none absolute inset-x-0 top-0 flex items-center justify-between gap-2 bg-gradient-to-b from-black/75 via-black/30 to-transparent px-3.5 py-3 transition-opacity duration-200 ${
                      stageChromeVisible || !isFullscreenStage ? 'opacity-100' : 'opacity-0'
                    }`}
                  >
                    <div className="pointer-events-auto flex min-w-0 items-center gap-2 rounded-full border border-white/15 bg-black/65 px-3 py-1.5 text-[11.5px] text-zinc-100 backdrop-blur-md">
                      <span className="h-2 w-2 shrink-0 animate-pulse rounded-full bg-emerald-400" />
                      <span className="truncate font-medium">
                        {localScreenSharing
                          ? '正在共享你的屏幕'
                          : `${room?.screen_share?.sharer_name || '对方'} 正在共享屏幕`}
                      </span>
                      {remoteVideoDims && !localScreenSharing && (
                        <span className="shrink-0 tabular-nums text-[10.5px] text-zinc-400">
                          {remoteVideoDims.w}×{remoteVideoDims.h}
                        </span>
                      )}
                    </div>

                    <div className="pointer-events-auto flex shrink-0 items-center gap-1.5">
                      {!localScreenSharing && (
                        <div className="flex items-center gap-0.5 rounded-full border border-white/15 bg-black/65 px-1.5 py-1 text-zinc-200 backdrop-blur-md">
                          <button
                            type="button"
                            onClick={() => bumpStageZoom(-0.25)}
                            disabled={stageZoom <= 1}
                            title="缩小"
                            className="rounded-full p-1 transition hover:bg-white/15 disabled:opacity-35"
                          >
                            <ZoomOut size={13} />
                          </button>
                          <span className="min-w-[38px] text-center text-[11px] tabular-nums text-zinc-200">
                            {Math.round(stageZoom * 100)}%
                          </span>
                          <button
                            type="button"
                            onClick={() => bumpStageZoom(0.25)}
                            disabled={stageZoom >= 4}
                            title="放大"
                            className="rounded-full p-1 transition hover:bg-white/15 disabled:opacity-35"
                          >
                            <ZoomIn size={13} />
                          </button>
                          {stageZoom > 1.02 && (
                            <button
                              type="button"
                              onClick={resetStageZoom}
                              title="还原 100%"
                              className="rounded-full p-1 text-emerald-300 transition hover:bg-white/15"
                            >
                              <RotateCcw size={12} />
                            </button>
                          )}
                        </div>
                      )}
                      {localScreenSharing && localScreenStream && (
                        <button
                          type="button"
                          onClick={handleToggleScreenShare}
                          className="inline-flex items-center gap-1 rounded-full bg-rose-600/90 px-3 py-1.5 text-[11.5px] font-medium text-white shadow transition hover:bg-rose-500"
                        >
                          <MonitorOff size={12} />
                          <span>停止共享</span>
                        </button>
                      )}
                      <button
                        type="button"
                        onClick={handleToggleFullscreenStage}
                        title={isFullscreenStage ? '退出全屏 (Esc)' : '全屏查看'}
                        className="inline-flex items-center gap-1 rounded-full border border-white/15 bg-black/65 px-2.5 py-1.5 text-[11.5px] text-zinc-100 backdrop-blur-md transition hover:bg-black/90"
                      >
                        {isFullscreenStage ? <Shrink size={13} /> : <Expand size={13} />}
                        <span>{isFullscreenStage ? '退出全屏' : '全屏'}</span>
                      </button>
                    </div>
                  </div>
                )}

                {/* Immersive Fullscreen Floating Bottom Dock */}
                {isFullscreenStage && (
                  <div
                    className={`absolute bottom-5 left-1/2 flex -translate-x-1/2 items-center gap-3 rounded-full border border-white/15 bg-black/75 px-4 py-2.5 shadow-2xl backdrop-blur-xl transition-opacity duration-200 ${
                      stageChromeVisible ? 'opacity-100' : 'pointer-events-none opacity-0'
                    }`}
                  >
                    <button
                      type="button"
                      onClick={handleToggleMute}
                      title={muted ? '取消静音 (M)' : '静音 (M)'}
                      className={`flex h-10 w-10 items-center justify-center rounded-full transition ${
                        muted ? 'bg-white text-zinc-950' : 'bg-white/12 text-white hover:bg-white/22'
                      }`}
                    >
                      {muted ? <MicOff size={17} /> : <Mic size={17} />}
                    </button>
                    <button
                      type="button"
                      onClick={handleToggleSpeaker}
                      title={speakerMuted ? '开启声音' : '关闭声音'}
                      className={`flex h-10 w-10 items-center justify-center rounded-full transition ${
                        speakerMuted
                          ? 'bg-white text-zinc-950'
                          : 'bg-white/12 text-white hover:bg-white/22'
                      }`}
                    >
                      {speakerMuted ? <VolumeX size={17} /> : <Volume2 size={17} />}
                    </button>
                    <button
                      type="button"
                      onClick={handleToggleFullscreenStage}
                      title="退出全屏"
                      className="flex h-10 w-10 items-center justify-center rounded-full bg-white/12 text-white transition hover:bg-white/22"
                    >
                      <Shrink size={17} />
                    </button>
                    <button
                      type="button"
                      onClick={hangupCall}
                      title="挂断"
                      className="flex h-10 w-10 items-center justify-center rounded-full bg-rose-600 text-white shadow-md shadow-rose-600/40 transition hover:bg-rose-500"
                    >
                      <PhoneOff size={17} />
                    </button>
                  </div>
                )}
              </div>
            )}

            {/* Participants Grid (compact horizontal bar when screen sharing, balanced grid otherwise) */}
            <div
              className={
                localScreenSharing || room?.screen_share
                  ? 'border-t border-white/[0.08] bg-black/35 px-4 py-2.5'
                  : 'flex min-h-[290px] flex-1 items-center justify-center p-6'
              }
            >
              <div
                className={
                  localScreenSharing || room?.screen_share
                    ? 'flex items-center gap-2.5 overflow-x-auto pb-0.5'
                    : `grid w-full gap-3.5 ${
                        mergedParticipants.length === 1
                          ? 'mx-auto max-w-[260px] grid-cols-1'
                          : mergedParticipants.length <= 4
                            ? 'grid-cols-2'
                            : 'grid-cols-3'
                      }`
                }
              >
                {mergedParticipants.map((p) => {
                  const isRinging = p.status === 'ringing'
                  const isDeclined = p.status === 'declined'
                  const compact = Boolean(localScreenSharing || room?.screen_share)
                  const isSharer =
                    Boolean(room?.screen_share) &&
                    (room?.screen_share?.sharer_node_id === p.node_id ||
                      (Boolean(room?.screen_share?.sharer_account_id) &&
                        room?.screen_share?.sharer_account_id === p.account_id))
                  const lvl = Math.max(0, Math.min(1, p.level || 0))
                  const bar1 = p.speaking ? Math.max(4, Math.round(4 + lvl * 10)) : 3
                  const bar2 = p.speaking ? Math.max(6, Math.round(5 + lvl * 13)) : 3
                  const bar3 = p.speaking ? Math.max(4, Math.round(4 + lvl * 9)) : 3
                  return (
                    <div
                      key={p.participant_id}
                      className={`relative flex ${
                        compact
                          ? 'shrink-0 items-center gap-2.5 rounded-2xl border px-3 py-2'
                          : 'flex-col items-center justify-center rounded-2xl border px-4 py-5'
                      } transition-all duration-150 ${
                        p.speaking
                          ? 'border-emerald-400/65 bg-emerald-500/[0.11] shadow-[0_0_28px_-8px_rgba(16,185,129,0.6)]'
                          : isSharer
                            ? 'border-sky-400/45 bg-sky-500/[0.08]'
                            : 'border-white/[0.08] bg-white/[0.035]'
                      } ${isDeclined ? 'opacity-45' : ''}`}
                    >
                      <div className="relative">
                        {p.speaking && (
                          <span
                            className={`absolute -inset-1 animate-pulse border-2 border-emerald-400/70 ${
                              compact ? 'rounded-xl' : 'rounded-[18px]'
                            }`}
                          />
                        )}
                        <div
                          className={`flex items-center justify-center font-bold text-white shadow-inner ${
                            compact
                              ? 'h-9 w-9 rounded-xl text-[14px]'
                              : 'h-16 w-16 rounded-[18px] text-[22px]'
                          } ${avatarColorClass(p.account_id || p.node_id || p.participant_id)}`}
                        >
                          {avatarInitial(p.display_name)}
                        </div>
                        {p.muted && !isRinging && (
                          <span className="absolute -bottom-1 -right-1 flex h-4.5 w-4.5 items-center justify-center rounded-full bg-zinc-950 text-rose-400 ring-1 ring-white/20">
                            <MicOff size={10} />
                          </span>
                        )}
                      </div>
                      <div className={compact ? 'min-w-0 text-left' : 'mt-3 max-w-full text-center'}>
                        <div className="flex items-center justify-center gap-1.5">
                          <span className="max-w-[140px] truncate text-[13px] font-medium text-zinc-100">
                            {p.display_name}
                            {p.is_self && <span className="ml-1 text-[11px] text-zinc-400">(我)</span>}
                          </span>
                          {/* Live 3-bar voice level equalizer */}
                          {!isRinging && !isDeclined && !p.muted && (
                            <span className="inline-flex h-3.5 items-end gap-[2px]">
                              <span
                                className={`w-[2.5px] rounded-full transition-all duration-75 ${
                                  p.speaking ? 'bg-emerald-400' : 'bg-zinc-600'
                                }`}
                                style={{ height: `${bar1}px` }}
                              />
                              <span
                                className={`w-[2.5px] rounded-full transition-all duration-75 ${
                                  p.speaking ? 'bg-emerald-300' : 'bg-zinc-600'
                                }`}
                                style={{ height: `${bar2}px` }}
                              />
                              <span
                                className={`w-[2.5px] rounded-full transition-all duration-75 ${
                                  p.speaking ? 'bg-emerald-400' : 'bg-zinc-600'
                                }`}
                                style={{ height: `${bar3}px` }}
                              />
                            </span>
                          )}
                        </div>
                        <div className="mt-1 flex items-center justify-center gap-1.5 text-[10.5px] text-zinc-400">
                          {isSharer ? (
                            <span className="inline-flex items-center gap-1 font-medium text-sky-300">
                              <MonitorUp size={10} />
                              共享屏幕中
                            </span>
                          ) : isRinging ? (
                            <span className="text-amber-300">正在呼叫…</span>
                          ) : isDeclined ? (
                            <span className="text-rose-300">已拒接</span>
                          ) : (
                            <span className="inline-flex items-center gap-1">
                              <span
                                className={`h-1.5 w-1.5 rounded-full ${
                                  p.transport === 'p2p_direct'
                                    ? 'bg-emerald-400'
                                    : p.transport === 'p2p_relay'
                                      ? 'bg-sky-400'
                                      : 'bg-zinc-500'
                                }`}
                              />
                              <span
                                className={
                                  p.transport === 'p2p_direct'
                                    ? 'text-emerald-300/90'
                                    : p.transport === 'p2p_relay'
                                      ? 'text-sky-300/90'
                                      : 'text-zinc-400'
                                }
                              >
                                {transportLabel(p.transport, p.rtt_ms)}
                              </span>
                            </span>
                          )}
                        </div>
                      </div>
                    </div>
                  )
                })}
              </div>
            </div>

            {/* Bottom Controls (Modern Floating Meeting Control Island) */}
            <div className="flex items-center justify-center border-t border-white/[0.08] bg-black/35 px-6 py-4">
              <div className="inline-flex items-center gap-4 rounded-full border border-white/[0.09] bg-white/[0.04] px-5 py-2.5 shadow-inner sm:gap-6">
                <button
                  type="button"
                  onClick={handleToggleMute}
                  title={muted ? '取消静音 (M)' : '静音 (M)'}
                  className="group flex flex-col items-center gap-1"
                >
                  <span
                    className={`flex h-11 w-11 items-center justify-center rounded-full transition ${
                      muted
                        ? 'bg-white text-zinc-950 shadow-sm'
                        : 'bg-white/10 text-zinc-100 group-hover:bg-white/20'
                    }`}
                  >
                    {muted ? <MicOff size={19} /> : <Mic size={19} />}
                  </span>
                  <span className="text-[11px] font-medium text-zinc-400">
                    {muted ? '已静音' : '麦克风'}
                  </span>
                </button>

                <button
                  type="button"
                  onClick={handleToggleScreenShare}
                  title={localScreenSharing ? '停止共享屏幕' : '共享屏幕'}
                  className="group flex flex-col items-center gap-1"
                >
                  <span
                    className={`flex h-11 w-11 items-center justify-center rounded-full transition ${
                      localScreenSharing
                        ? 'bg-emerald-500 text-zinc-950 shadow-lg shadow-emerald-500/35'
                        : 'bg-white/10 text-zinc-100 group-hover:bg-white/20'
                    }`}
                  >
                    {localScreenSharing ? <MonitorOff size={19} /> : <MonitorUp size={19} />}
                  </span>
                  <span
                    className={`text-[11px] font-medium ${
                      localScreenSharing ? 'text-emerald-300' : 'text-zinc-400'
                    }`}
                  >
                    {localScreenSharing ? '停止共享' : '共享屏幕'}
                  </span>
                </button>

                <button
                  type="button"
                  onClick={handleToggleSpeaker}
                  title={speakerMuted ? '开启扬声器' : '关闭扬声器'}
                  className="group flex flex-col items-center gap-1"
                >
                  <span
                    className={`flex h-11 w-11 items-center justify-center rounded-full transition ${
                      speakerMuted
                        ? 'bg-white text-zinc-950 shadow-sm'
                        : 'bg-white/10 text-zinc-100 group-hover:bg-white/20'
                    }`}
                  >
                    {speakerMuted ? <VolumeX size={19} /> : <Volume2 size={19} />}
                  </span>
                  <span className="text-[11px] font-medium text-zinc-400">
                    {speakerMuted ? '已关声音' : '扬声器'}
                  </span>
                </button>

                <div className="h-7 w-px bg-white/10" />

                <button
                  type="button"
                  onClick={hangupCall}
                  title="离开通话"
                  className="group flex flex-col items-center gap-1"
                >
                  <span className="flex h-11 w-14 items-center justify-center rounded-full bg-rose-600 text-white shadow-lg shadow-rose-600/35 transition group-hover:bg-rose-500">
                    <PhoneOff size={19} />
                  </span>
                  <span className="text-[11px] font-medium text-rose-300">挂断</span>
                </button>
              </div>
            </div>
          </div>
        </div>
      )}

      {/* 5. Desktop Multi-Monitor Picker Dialog */}
      {displayPickerOpen && (
        <div
          role="dialog"
          aria-modal="true"
          aria-label="选择要共享的屏幕"
          tabIndex={-1}
          onKeyDown={(e) => {
            if (e.key === 'Escape') setDisplayPickerOpen(false)
          }}
          onClick={(e) => {
            if (e.target === e.currentTarget) setDisplayPickerOpen(false)
          }}
          className="fixed inset-0 z-[95] flex items-center justify-center bg-black/70 p-4 backdrop-blur-sm"
        >
          <div className="w-full max-w-md overflow-hidden rounded-2xl border border-white/10 bg-zinc-900 text-zinc-100 shadow-2xl">
            <div className="flex items-center justify-between border-b border-white/10 px-5 py-3.5">
              <div className="flex items-center gap-2 text-[15px] font-semibold">
                <MonitorUp size={17} className="text-emerald-400" />
                <span>选择要共享的屏幕</span>
              </div>
              <button
                type="button"
                onClick={() => setDisplayPickerOpen(false)}
                className="rounded-lg p-1 text-zinc-400 hover:bg-white/10 hover:text-white"
              >
                <X size={16} />
              </button>
            </div>
            <div className="max-h-[60vh] space-y-2 overflow-y-auto p-4">
              {displayOptions.map((d) => (
                <button
                  key={`${d.id}-${d.name}`}
                  type="button"
                  onClick={() => handleSelectDesktopDisplay(d)}
                  className="flex w-full items-center justify-between rounded-xl border border-white/10 bg-white/[0.04] px-4 py-3 text-left transition hover:border-emerald-400/50 hover:bg-emerald-500/10"
                >
                  <div className="min-w-0 pr-3">
                    <div className="flex items-center gap-2">
                      <span className="truncate text-[14px] font-medium text-white">
                        {d.label}
                      </span>
                      {d.primary && (
                        <span className="shrink-0 rounded bg-emerald-500/20 px-1.5 py-0.5 text-[10px] font-medium text-emerald-300">
                          主屏
                        </span>
                      )}
                      {d.is_virtual && (
                        <span className="shrink-0 rounded bg-sky-500/20 px-1.5 py-0.5 text-[10px] font-medium text-sky-300">
                          隔离屏
                        </span>
                      )}
                    </div>
                    {d.width > 0 && d.height > 0 && (
                      <div className="mt-0.5 text-[11.5px] text-zinc-400">
                        {d.width} × {d.height}
                      </div>
                    )}
                  </div>
                  <span className="shrink-0 rounded-full bg-emerald-600/90 px-3 py-1 text-[12px] font-medium text-white">
                    共享
                  </span>
                </button>
              ))}
            </div>
          </div>
        </div>
      )}
    </>
  )
}
