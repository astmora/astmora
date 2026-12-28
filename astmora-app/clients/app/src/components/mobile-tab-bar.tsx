import { useQuery } from '@tanstack/react-query'
import { useNavigate, useRouterState } from '@tanstack/react-router'
import { Folder, LayoutGrid, MessageSquare, Settings, Users } from 'lucide-react'

import { computeGroupUnreadSummary, listGroups, listServiceNotices } from '@/api'
import { hapticLight } from '@/interaction'

const TABS = [
  { path: '/', label: '消息', icon: MessageSquare },
  { path: '/contacts', label: '通讯录', icon: Users },
  { path: '/files', label: '文件', icon: Folder },
  { path: '/apps', label: '应用', icon: LayoutGrid },
  { path: '/settings', label: '设置', icon: Settings },
] as const

export function MobileTabBar() {
  const navigate = useNavigate()
  const { pathname, search } = useRouterState({ select: (state) => state.location })
  const agent = typeof search.agent === 'string' ? search.agent : ''
  const group = typeof (search as { group?: unknown }).group === 'string' ? (search as { group: string }).group : ''
  const fileClient = pathname.startsWith('/files') && typeof (search as { client?: unknown }).client === 'string'
    ? (search as { client: string }).client
    : ''
  const serviceNotices = useQuery({
    queryKey: ['service-notices'],
    queryFn: () => listServiceNotices(150),
    staleTime: 10_000,
    refetchInterval: 15_000,
  })
  const groupsQuery = useQuery({
    queryKey: ['groups'],
    queryFn: () => listGroups('mine'),
    staleTime: 10_000,
    refetchInterval: 20_000,
    retry: false,
  })
  const noticeUnread = serviceNotices.data?.unreadCount ?? 0
  const groupUnread = computeGroupUnreadSummary(groupsQuery.data)
  const totalMessagesUnread = noticeUnread + groupUnread.loudUnread

  if ((pathname === '/' || pathname.startsWith('/contacts') || pathname.startsWith('/home')) && (agent || group)) return null

  return (
    <nav
      aria-label="主导航"
      className='fixed inset-x-0 bottom-0 z-30 border-t border-border/60 bg-card/95 pb-[env(safe-area-inset-bottom)] backdrop-blur-md md:hidden'
    >
      <div className='mx-auto grid h-[62px] max-w-lg grid-cols-5 px-1.5'>
        {TABS.map((tab) => {
          const Icon = tab.icon
          const active = tab.path === '/' ? pathname === '/' : pathname.startsWith(tab.path)
          const showBadge = tab.path === '/' && totalMessagesUnread > 0
          const showMutedDot = tab.path === '/' && totalMessagesUnread === 0 && groupUnread.hasMutedUnread
          return (
            <button
              key={tab.path}
              type='button'
              aria-current={active ? 'page' : undefined}
              className={`flex min-w-0 flex-col items-center justify-center gap-1 transition-transform active:scale-95 ${
                active ? 'text-brand-bright' : 'text-muted-foreground/85'
              }`}
              onClick={() => {
                hapticLight()
                if (tab.path === '/') {
                  void navigate({ to: '/', search: { agent: '', window: '' } })
                } else if (tab.path === '/apps') {
                  void navigate({ to: '/apps', search: {} })
                } else if (tab.path === '/files') {
                  void navigate({ to: '/files', search: { path: '', client: fileClient } })
                } else if (tab.path === '/contacts') {
                  void navigate({ to: '/contacts', search: { agent: '' } })
                } else {
                  void navigate({ to: tab.path })
                }
              }}
            >
              <span
                className={`relative inline-flex h-[30px] w-12 items-center justify-center rounded-full transition-colors ${
                  active ? 'bg-brand/15' : 'bg-transparent'
                }`}
              >
                <Icon size={20} strokeWidth={active ? 1.9 : 1.55} />
                {showBadge && (
                  <span className='absolute end-1 -top-0.5 inline-flex h-4 min-w-4 items-center justify-center rounded-full bg-destructive px-1 text-[9.5px] leading-none font-bold text-white ring-2 ring-card tabular-nums'>
                    {totalMessagesUnread > 99 ? '99+' : totalMessagesUnread}
                  </span>
                )}
                {showMutedDot && (
                  <span className='absolute end-2 top-1 size-2 rounded-full bg-muted-foreground/75 ring-2 ring-card' />
                )}
              </span>
              <span className={`text-[11px] leading-none ${active ? 'font-semibold' : 'font-medium'}`}>
                {tab.label}
              </span>
            </button>
          )
        })}
      </div>
    </nav>
  )
}
