import { useQuery, useQueryClient } from '@tanstack/react-query'
import { useNavigate, useRouterState } from '@tanstack/react-router'
import { AtSign, Users, X } from 'lucide-react'
import { useEffect, useRef, useState } from 'react'

import {
  computeGroupUnreadSummary,
  listGroups,
  makeGroupAgentParam,
  parseGroupChatId,
  type GroupSignalEvent,
} from '@/api'
import {
  notifyGroupMessage,
  playGroupMessageChime,
  syncDocumentGroupUnreadBadge,
} from '@/lib/decision-notifications'

export const GROUP_MENTIONS_EVENT = 'astmora:group-mentions-changed'

const mentionedGroupIds = new Set<string>()

export function getMentionedGroupIds(): Set<string> {
  return new Set(mentionedGroupIds)
}

export function clearGroupMentionFlag(groupId: string) {
  if (!groupId || !mentionedGroupIds.has(groupId)) return
  mentionedGroupIds.delete(groupId)
  if (typeof window !== 'undefined') {
    window.dispatchEvent(new CustomEvent(GROUP_MENTIONS_EVENT))
  }
}

function markGroupMentionFlag(groupId: string) {
  if (!groupId || mentionedGroupIds.has(groupId)) return
  mentionedGroupIds.add(groupId)
  if (typeof window !== 'undefined') {
    window.dispatchEvent(new CustomEvent(GROUP_MENTIONS_EVENT))
  }
}

type GroupToastItem = {
  key: string
  groupId: string
  groupName: string
  senderName: string
  preview: string
  mentionedMe: boolean
  isJoinRequest: boolean
}

function extractActiveGroupId(loc: { pathname: string; search: unknown }): string | null {
  const s = (loc.search ?? {}) as { agent?: unknown; group?: unknown }
  if (loc.pathname === '/home' && typeof s.group === 'string' && s.group.trim()) {
    return s.group.trim()
  }
  if (loc.pathname === '/' && typeof s.agent === 'string') {
    return parseGroupChatId(s.agent) || null
  }
  return null
}

export function GlobalGroupNotifier() {
  const queryClient = useQueryClient()
  const navigate = useNavigate()
  const location = useRouterState({ select: (state) => state.location })
  const locationRef = useRef(location)
  locationRef.current = location

  const [toasts, setToasts] = useState<GroupToastItem[]>([])
  const timersRef = useRef<Map<string, number>>(new Map())

  const groupsQuery = useQuery({
    queryKey: ['groups'],
    queryFn: () => listGroups('mine'),
    staleTime: 10_000,
    refetchInterval: 20_000,
    retry: false,
  })
  const groupsDataRef = useRef(groupsQuery.data)
  groupsDataRef.current = groupsQuery.data

  const { loudUnread } = computeGroupUnreadSummary(groupsQuery.data)

  useEffect(() => {
    syncDocumentGroupUnreadBadge(loudUnread)
  }, [loudUnread])

  // Clear mention flag when user opens a group chat (supports both /home?group= and /?agent=group:).
  const activeGroupId = extractActiveGroupId(location)

  useEffect(() => {
    if (!activeGroupId) return
    clearGroupMentionFlag(activeGroupId)
    setToasts((prev) => prev.filter((t) => t.groupId !== activeGroupId))
  }, [activeGroupId])

  useEffect(() => {
    const dismissToast = (key: string) => {
      const timer = timersRef.current.get(key)
      if (timer !== undefined) {
        window.clearTimeout(timer)
        timersRef.current.delete(key)
      }
      setToasts((prev) => prev.filter((t) => t.key !== key))
    }

    const onGroupSignal = (rawEvent: Event) => {
      const ev = (rawEvent as CustomEvent<GroupSignalEvent>).detail
      if (!ev || !ev.groupId) return

      if (ev.event !== 'agent_typing') {
        void queryClient.invalidateQueries({ queryKey: ['groups'] })
      }

      if (ev.event !== 'message' && ev.event !== 'join_request') return
      if (ev.selfSent) return

      const loc = locationRef.current
      const curGroupId = extractActiveGroupId(loc)
      const isFocused =
        typeof document !== 'undefined' &&
        document.visibilityState === 'visible' &&
        document.hasFocus()
      const viewingThisGroup = curGroupId === ev.groupId && isFocused
      if (viewingThisGroup) return

      const groupsData = groupsDataRef.current
      const cachedGroup = groupsData?.groups.find((g) => g.id === ev.groupId)
      const isMuted =
        ev.muted ?? Boolean(groupsData?.mutedGroups?.includes(ev.groupId))
      const mentionedMe = Boolean(ev.mentionedMe)

      if (mentionedMe) {
        markGroupMentionFlag(ev.groupId)
      }

      // Respect muted groups unless directly @mentioned or join request.
      if (isMuted && !mentionedMe && ev.event !== 'join_request') return

      const groupName = ev.groupName || cachedGroup?.name || '协作群聊'
      const senderName = ev.senderName || ''
      const preview =
        ev.preview ||
        (ev.event === 'join_request' ? '有新成员申请加入群聊' : '收到一条新消息')
      const toastKey = `group:${ev.groupId}:${ev.seq ?? Date.now()}`

      const openTargetGroup = () => {
        dismissToast(toastKey)
        if (locationRef.current.pathname.startsWith('/home')) {
          void navigate({
            to: '/home',
            search: { group: ev.groupId },
          })
        } else {
          void navigate({
            to: '/',
            search: { agent: makeGroupAgentParam(ev.groupId), window: '' },
          })
        }
      }

      playGroupMessageChime(mentionedMe)

      // OS Desktop / Browser notification when window is backgrounded/unfocused
      // (or always on Tauri desktop when another chat is open if routing allows).
      if (!isFocused && ev.routing?.should_notify !== false) {
        const osTitle = mentionedMe ? `[@你] ${groupName}` : groupName
        const osBody = senderName ? `${senderName}: ${preview}` : preview
        notifyGroupMessage({
          key: toastKey,
          title: osTitle,
          body: osBody,
          urgent: mentionedMe || ev.event === 'join_request',
          onOpen: openTargetGroup,
        })
      }

      // In-app clickable banner toast when user is inside the app on another page or chat.
      if (isFocused) {
        setToasts((prev) => {
          if (prev.some((t) => t.key === toastKey)) return prev
          const next = [
            ...prev.slice(-2),
            {
              key: toastKey,
              groupId: ev.groupId,
              groupName,
              senderName,
              preview,
              mentionedMe,
              isJoinRequest: ev.event === 'join_request',
            },
          ]
          return next
        })
        const timer = window.setTimeout(() => dismissToast(toastKey), 5500)
        timersRef.current.set(toastKey, timer)
      }
    }

    window.addEventListener('astmora:group-signal', onGroupSignal)
    return () => {
      window.removeEventListener('astmora:group-signal', onGroupSignal)
      timersRef.current.forEach((t) => window.clearTimeout(t))
      timersRef.current.clear()
    }
  }, [navigate, queryClient])

  if (toasts.length === 0) return null

  return (
    <div
      aria-live="polite"
      className="pointer-events-none fixed end-4 top-12 z-50 flex w-[320px] max-w-[calc(100vw-2rem)] flex-col gap-2"
    >
      {toasts.map((item) => (
        <div
          key={item.key}
          role="status"
          className="pointer-events-auto flex items-start gap-2.5 rounded-xl border border-border/80 bg-popover/95 p-3 shadow-lg backdrop-blur-md transition-all hover:border-foreground/25"
        >
          <button
            type="button"
            onClick={() => {
              setToasts((prev) => prev.filter((t) => t.key !== item.key))
              if (locationRef.current.pathname.startsWith('/home')) {
                void navigate({
                  to: '/home',
                  search: { group: item.groupId },
                })
              } else {
                void navigate({
                  to: '/',
                  search: { agent: makeGroupAgentParam(item.groupId), window: '' },
                })
              }
            }}
            className="flex min-w-0 flex-1 items-start gap-2.5 text-left"
          >
            <span
              className={`mt-0.5 inline-flex size-8 shrink-0 items-center justify-center rounded-lg border ${
                item.mentionedMe
                  ? 'border-destructive/30 bg-destructive/10 text-destructive'
                  : 'border-border bg-muted text-foreground'
              }`}
            >
              {item.mentionedMe ? <AtSign size={15} /> : <Users size={15} />}
            </span>
            <span className="min-w-0 flex-1">
              <span className="flex items-center gap-1.5">
                <span className="truncate text-[13px] font-medium text-foreground">
                  {item.groupName}
                </span>
                {item.mentionedMe && (
                  <span className="shrink-0 rounded bg-destructive/12 px-1 py-0.5 text-[10px] font-medium text-destructive">
                    @你
                  </span>
                )}
              </span>
              <span className="mt-0.5 line-clamp-2 block text-[12px] leading-snug text-muted-foreground">
                {item.senderName ? (
                  <>
                    <span className="font-medium text-foreground/85">{item.senderName}</span>
                    {': '}
                  </>
                ) : null}
                {item.preview}
              </span>
            </span>
          </button>
          <button
            type="button"
            aria-label="关闭提醒"
            onClick={() => setToasts((prev) => prev.filter((t) => t.key !== item.key))}
            className="inline-flex size-5 shrink-0 items-center justify-center rounded text-muted-foreground hover:bg-muted hover:text-foreground"
          >
            <X size={13} />
          </button>
        </div>
      ))}
    </div>
  )
}
