import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { ChevronDown, ChevronRight, FolderOpen, Globe, Layers, Monitor, MonitorPlay, Smartphone } from 'lucide-react'
import { useEffect, useRef, useState, type MouseEvent } from 'react'

import { watchEvents } from '@/api'
import { forgetClient, listClients, type WorkClient } from '@/client'
import { ContextMenuSurface } from '@/components/ui/context-menu-surface'
import { openDesktop, readDesktopTarget, writeDesktopTarget, type DesktopKind, type DesktopTarget } from '@/desktop-link'
import { openVirtualScreenPip } from '@/lib/virtual-screen-store'
import { cleanDisplayPath } from '@/lib/utils'
import { renameMeshNode } from '@/server-base'
import {
  browserPlaceholder,
  deviceGroup,
  deviceId,
  deviceStatus,
  deviceTitle,
  forgetDevice,
  listDevices,
  localBrowserVersion,
  phoneModelLabel,
  renameDevice,
  webIdentity,
  type Device,
  type DeviceGroup,
} from '@/device'

const GROUPS = [
  { id: 'web', label: '网页' },
  { id: 'computer', label: '电脑' },
  { id: 'phone', label: '手机' },
] as const

const EMPTY: Record<DeviceGroup, string> = {
  web: '还没有网页。这个页面连上之后，会出现在这里。',
  computer: '还没有电脑。在一台机器上运行 astmora 之后，会出现在这里。',
  phone: '还没有手机。安卓应用连上之后，会出现在这里。',
}

export function DeviceManager() {
  const queryClient = useQueryClient()
  const devices = useQuery({ queryKey: ['devices'], queryFn: listDevices })
  const clients = useQuery({ queryKey: ['clients'], queryFn: listClients })
  const [group, setGroup] = useState<DeviceGroup>('web')
  const [editing, setEditing] = useState('')
  const [draft, setDraft] = useState('')
  const [notice, setNotice] = useState('')
  const [flash, setFlash] = useState('')
  const [menu, setMenu] = useState<DesktopMenu | null>(null)
  const [openGroups, setOpenGroups] = useState<Record<string, boolean>>({})
  const [legacyOpen, setLegacyOpen] = useState(false)
  const mine = deviceId()
  const all = devices.data ?? []
  const inGroup = (kind: DeviceGroup) => all.filter((device) => deviceGroup(device) === kind)
  const web = partition(inGroup('web'))
  const phone = partition(inGroup('phone'))
  const hands = (clients.data ?? []).slice().sort(byClient)
  const handIds = new Set(hands.map((c) => c.id))
  const legacy = inGroup('computer')
    .filter((d) => !handIds.has(d.id))
    .slice()
    .sort(bySeen)
  const counts = {
    web: inGroup('web').length,
    computer: hands.length + legacy.length,
    phone: inGroup('phone').length,
  }

  useEffect(
    () =>
      watchEvents(() => {
        void queryClient.invalidateQueries({ queryKey: ['devices'] })
        void queryClient.invalidateQueries({ queryKey: ['clients'] })
      }),
    [queryClient],
  )

  const rename = useMutation({
    mutationFn: async ({ id, name, meshNodeId }: { id: string; name: string; meshNodeId?: string }) => {
      const targetMeshNode =
        meshNodeId?.trim() || (id.startsWith('mesh:') ? id.slice('mesh:'.length).trim() : '')
      if (targetMeshNode) {
        await renameMeshNode(targetMeshNode, name)
        return
      }
      await renameDevice(id, name)
    },
    onSuccess: async () => {
      setEditing('')
      setNotice('')
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ['devices'] }),
        queryClient.invalidateQueries({ queryKey: ['clients'] }),
      ])
    },
    onError: (error: Error) => setNotice(error.message),
  })
  const forget = useMutation({
    mutationFn: forgetDevice,
    onSuccess: async () => {
      setNotice('')
      await queryClient.invalidateQueries({ queryKey: ['devices'] })
    },
    onError: (error: Error) => setNotice(error.message),
  })
  const forgetHands = useMutation({
    mutationFn: forgetClient,
    onSuccess: async () => {
      setNotice('')
      await queryClient.invalidateQueries({ queryKey: ['clients'] })
    },
    onError: (error: Error) => setNotice(error.message),
  })

  const icon = group === 'computer' ? 'computer' : group === 'phone' ? 'phone' : 'web'
  const showLegacy = legacyOpen || hands.length === 0
  const entries = group === 'computer' ? [] : listed(group === 'web' ? web : phone)
  const hasRows = group === 'computer' ? hands.length > 0 || legacy.length > 0 : entries.length > 0

  return (
    <div className="px-1 md:px-0">
      <div className="mb-4 flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
        <div className="grid w-full grid-cols-3 gap-0.5 rounded-lg border border-border bg-card p-0.5 sm:w-72" role="tablist" aria-label="设备种类">
          {GROUPS.map((item) => {
            const selected = group === item.id
            return (
              <button
                key={item.id}
                type="button"
                role="tab"
                aria-selected={selected}
                className={`inline-flex h-7 items-center justify-center gap-1.5 rounded-md px-2.5 text-xs transition-colors ${
                  selected
                    ? 'bg-muted font-medium text-foreground'
                    : 'font-normal text-muted-foreground hover:text-foreground'
                }`}
                onClick={() => {
                  setGroup(item.id)
                  setEditing('')
                  setNotice('')
                  setMenu(null)
                }}
              >
                {item.label}
                <span className={`text-[11px] tabular-nums ${selected ? 'text-foreground/75' : 'text-muted-foreground'}`}>
                  {counts[item.id]}
                </span>
              </button>
            )
          })}
        </div>
        <p className="text-xs text-muted-foreground">浏览器、电脑和手机。同一浏览器的标签算一台。</p>
      </div>
      {devices.isLoading && <p className="px-1 text-sm text-muted-foreground">正在读取…</p>}
      {devices.isError && <p className="px-1 text-sm text-destructive">设备没有读到</p>}
      {group === 'computer' && clients.isError && (
        <p className="px-1 pb-2 text-sm text-destructive">
          {clients.error instanceof Error ? clients.error.message : '客户端没有读到'}
        </p>
      )}
      {notice && <p className="px-1 pb-2 text-sm text-destructive">{notice}</p>}
      {flash && <p className="px-1 pb-2 text-sm text-muted-foreground">{flash}</p>}
      {!devices.isLoading && !devices.isError && group === 'web' && entries.length === 0 && (
        <p className="rounded-lg border border-border bg-card px-4 py-8 text-center text-sm text-muted-foreground">{EMPTY.web}</p>
      )}
      {!devices.isLoading && !devices.isError && group === 'phone' && entries.length === 0 && (
        <p className="rounded-lg border border-border bg-card px-4 py-8 text-center text-sm text-muted-foreground">{EMPTY.phone}</p>
      )}
      {!devices.isLoading && !devices.isError && group === 'computer' && hands.length === 0 && legacy.length === 0 && !clients.isLoading && (
        <p className="rounded-lg border border-border bg-card px-4 py-8 text-center text-sm text-muted-foreground">{EMPTY.computer}</p>
      )}
      {hasRows && (
        <ul className="divide-y divide-border overflow-hidden rounded-lg border border-border bg-card">
          {group === 'computer' &&
            hands.map((client) => (
              <ClientRow
                key={client.id}
                client={client}
                editing={editing === client.id}
                draft={draft}
                saving={rename.isPending}
                onDraft={setDraft}
                onEdit={() => {
                  setNotice('')
                  setEditing(client.id)
                  setDraft(client.name || '')
                }}
                onCancel={() => setEditing('')}
                onSave={() =>
                  rename.mutate({
                    id: client.id,
                    name: draft,
                    meshNodeId: client.meshNodeId,
                  })
                }
                onForget={() => forgetHands.mutate(client.id)}
                onMenu={(event) =>
                  openRowMenu(event, client.id, client.name || '电脑', client.address, client.os, setFlash, setMenu)
                }
              />
            ))}
          {group === 'computer' && legacy.length > 0 && hands.length > 0 && (
            <li>
              <button
                type="button"
                className="flex h-9 w-full items-center gap-2 px-4 text-xs text-muted-foreground transition-colors hover:bg-muted/50 hover:text-foreground"
                aria-expanded={showLegacy}
                onClick={() => setLegacyOpen((open) => !open)}
              >
                {showLegacy ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
                <span>以前记下的</span>
                <span className="tabular-nums">{legacy.length}</span>
                <span className="ms-auto">{showLegacy ? '收起' : '展开'}</span>
              </button>
            </li>
          )}
          {group === 'computer' &&
            showLegacy &&
            legacy.map((device) => (
              <DeviceRow
                key={device.id}
                device={device}
                icon={icon}
                mine={device.id === mine}
                editing={editing === device.id}
                draft={draft}
                onDraft={setDraft}
                onEdit={() => {
                  setNotice('')
                  setEditing(device.id)
                  setDraft(device.name)
                }}
                onCancel={() => setEditing('')}
                onSave={() => rename.mutate({ id: device.id, name: draft })}
                onForget={() => forget.mutate(device.id)}
                onModel={(id, name) => rename.mutate({ id, name })}
                saving={rename.isPending}
                onMenu={(event) => openRowMenu(event, device.id, deviceTitle(device), '', '', setFlash, setMenu)}
              />
            ))}
          {group !== 'computer' &&
            entries.flatMap((entry) =>
              entry.kind === 'device' ? (
                <DeviceRow
                  key={entry.device.id}
                  device={entry.device}
                  icon={icon}
                  mine={entry.device.id === mine}
                  editing={editing === entry.device.id}
                  draft={draft}
                  onDraft={setDraft}
                  onEdit={() => {
                    setNotice('')
                    setEditing(entry.device.id)
                    setDraft(entry.device.name)
                  }}
                  onCancel={() => setEditing('')}
                  onSave={() => rename.mutate({ id: entry.device.id, name: draft })}
                  onForget={() => forget.mutate(entry.device.id)}
                  onModel={(id, name) => rename.mutate({ id, name })}
                  saving={rename.isPending}
                />
              ) : [
                <li key={entry.title}>
                  <button
                    type="button"
                    className="flex w-full items-center gap-3 px-4 py-3 text-left transition-colors hover:bg-muted/50"
                    aria-expanded={openGroups[entry.title] === true}
                    onClick={() => setOpenGroups((current) => ({ ...current, [entry.title]: !current[entry.title] }))}
                  >
                    <span className="inline-flex size-8 shrink-0 items-center justify-center rounded-lg border border-border bg-muted/60 text-muted-foreground">
                      <Layers size={15} strokeWidth={1.5} />
                    </span>
                    <span className="min-w-0 flex-1">
                      <span className="block truncate text-sm font-normal text-foreground">{groupHeading(group, entry.title).title}</span>
                      <span className="mt-0.5 block truncate text-xs text-muted-foreground">
                        {[groupHeading(group, entry.title).detail, `${entry.devices.length} 台离线`].filter(Boolean).join(' · ')}
                      </span>
                    </span>
                    <span className="inline-flex shrink-0 items-center gap-1 rounded-md border border-border-accent px-2 py-0.5 text-xs text-muted-foreground">
                      <span>{openGroups[entry.title] ? '收起' : '展开'}</span>
                      {openGroups[entry.title] ? <ChevronDown size={13} strokeWidth={1.5} /> : <ChevronRight size={13} strokeWidth={1.5} />}
                    </span>
                  </button>
                </li>,
                ...(openGroups[entry.title]
                  ? entry.devices.map((device) => (
                      <DeviceRow
                        key={device.id}
                        device={device}
                        icon={icon}
                        mine={device.id === mine}
                        nested
                        editing={editing === device.id}
                        draft={draft}
                        onDraft={setDraft}
                        onEdit={() => {
                          setNotice('')
                          setEditing(device.id)
                          setDraft(device.name)
                        }}
                        onCancel={() => setEditing('')}
                        onSave={() => rename.mutate({ id: device.id, name: draft })}
                        onForget={() => forget.mutate(device.id)}
                        onModel={(id, name) => rename.mutate({ id, name })}
                        saving={rename.isPending}
                      />
                    ))
                  : []),
              ],
            )}
        </ul>
      )}
      {menu && (
        <DesktopMenu
          menu={menu}
          onClose={() => setMenu(null)}
          onDone={(message) => {
            setNotice('')
            setFlash(message)
            setMenu(null)
          }}
        />
      )}
    </div>
  )
}

function openRowMenu(
  event: MouseEvent<HTMLElement>,
  id: string,
  name: string,
  address: string,
  os: string,
  setFlash: (value: string) => void,
  setMenu: (value: DesktopMenu) => void,
) {
  const target = event.target as HTMLElement
  if (target.closest('input, textarea, button, a')) return
  event.preventDefault()
  event.stopPropagation()
  setFlash('')
  setMenu({ id, name, address, os, x: event.clientX, y: event.clientY })
}


function groupHeading(kind: DeviceGroup, title: string): { title: string; detail: string } {
  if (kind === 'web') {
    const web = webIdentity(title)
    return { title: web.title, detail: web.system }
  }
  return { title, detail: '' }
}

function listed(part: Parts): Array<{ kind: 'device'; device: Device } | { kind: 'group'; title: string; devices: Device[] }> {
  return [
    ...part.online.map((device) => ({ kind: 'device' as const, device })),
    ...part.singles.map((device) => ({ kind: 'device' as const, device })),
    ...part.groups.map((group) => ({ kind: 'group' as const, title: group.title, devices: group.devices })),
  ]
}

function DeviceRow({
  device,
  icon,
  mine,
  nested = false,
  editing,
  draft,
  onDraft,
  onEdit,
  onCancel,
  onSave,
  onForget,
  onModel,
  saving,
  onMenu,
}: {
  device: Device
  icon: DeviceGroup
  mine: boolean
  nested?: boolean
  editing: boolean
  draft: string
  onDraft: (value: string) => void
  onEdit: () => void
  onCancel: () => void
  onSave: () => void
  onForget: () => void
  onModel: (id: string, name: string) => void
  saving: boolean
  onMenu?: (event: MouseEvent<HTMLLIElement>) => void
}) {
  const phone = useQuery({
    queryKey: ['device-status', device.id],
    queryFn: () => deviceStatus(device.id),
    enabled: deviceGroup(device) === 'phone' && device.online,
    staleTime: 15_000,
    retry: false,
  })
  const status = phone.data ?? null
  const group = deviceGroup(device)
  let title = deviceTitle(device)
  let extra = ''
  if (group === 'phone' && status) {
    title = phoneModelLabel(status)
    extra = status.androidVersion ? `Android ${status.androidVersion}` : ''
  } else if (group === 'web') {
    const web = webIdentity(device.name)
    const version = mine ? localBrowserVersion() : ''
    title = version && !web.title.includes(version) ? `${web.title} ${version}` : web.title
    extra = web.system
  }
  const label = status ? phoneModelLabel(status) : ''
  const onModelRef = useRef(onModel)
  onModelRef.current = onModel
  const reported = useRef('')
  useEffect(() => {
    if (!label || !browserPlaceholder(device.name) || device.name === label) return
    const key = `${device.id}:${label}`
    if (reported.current === key) return
    reported.current = key
    onModelRef.current(device.id, label)
  }, [device.id, device.name, label])
  return (
    <li
      className={`flex items-center gap-3 py-3 transition-colors hover:bg-muted/50 ${nested ? 'bg-muted/20 ps-8 pe-4' : 'px-4'}`}
      onContextMenu={onMenu}
      title={onMenu ? desktopHint('') : undefined}
    >
      <Mark icon={icon} online={device.online} />
      <div className="min-w-0 flex-1">
        <div className="flex items-center gap-2">
          {editing ? (
            <input
              value={draft}
              onChange={(event) => onDraft(event.target.value)}
              aria-label="设备名字"
              className="h-7 w-full max-w-xs rounded-md border border-border bg-background px-2 text-sm outline-none focus:border-border-accent"
            />
          ) : (
            <p className="truncate text-sm font-normal text-foreground">{title}</p>
          )}
          {mine && (
            <span className="shrink-0 rounded-md bg-muted px-1.5 py-0.5 text-[11px] font-normal text-muted-foreground">本机</span>
          )}
        </div>
        <p className="mt-0.5 truncate text-xs text-muted-foreground">
          {[extra, presence(device.online, device.connections, device.lastSeen)].filter(Boolean).join(' · ')}
        </p>
      </div>
      <div className="flex shrink-0 items-center gap-1.5">
        {device.online && device.control && !editing && (
          <button
            type="button"
            className="inline-flex h-7 items-center gap-1 rounded-md bg-foreground px-2.5 text-xs font-medium text-background transition-opacity hover:opacity-90"
            onClick={() =>
              openVirtualScreenPip({
                assetId: device.id,
                name: device.name,
                platform: group === 'phone' ? 'android' : undefined,
                source: 'control',
                display: group === 'phone' ? undefined : 'auto',
                displayId: group === 'phone' ? 0 : undefined,
                isPhone: group === 'phone',
              })
            }
          >
            <MonitorPlay size={12} />
            <span>远程操控</span>
          </button>
        )}
        {editing ? (
          <>
            <button
              type="button"
              className="h-7 rounded-md bg-foreground px-2.5 text-xs font-normal text-background transition-opacity hover:opacity-90 disabled:opacity-40"
              disabled={saving || !draft.trim()}
              onClick={onSave}
            >
              保存
            </button>
            <button type="button" className="h-7 rounded-md border border-border-accent px-2.5 text-xs font-normal text-foreground transition-colors hover:bg-muted" onClick={onCancel}>
              取消
            </button>
          </>
        ) : (
          <button
            type="button"
            className="h-7 rounded-md border border-border-accent px-2.5 text-xs font-normal text-foreground transition-colors hover:bg-muted"
            onClick={onEdit}
          >
            改名
          </button>
        )}
        {!device.online && !editing && (
          <button
            type="button"
            className="h-7 rounded-md border border-border-accent px-2.5 text-xs font-normal text-muted-foreground transition-colors hover:border-destructive/40 hover:text-destructive"
            onClick={onForget}
          >
            忘掉
          </button>
        )}
      </div>
    </li>
  )
}

function ClientRow({
  client,
  editing,
  draft,
  saving,
  onDraft,
  onEdit,
  onCancel,
  onSave,
  onForget,
  onMenu,
}: {
  client: WorkClient
  editing: boolean
  draft: string
  saving: boolean
  onDraft: (value: string) => void
  onEdit: () => void
  onCancel: () => void
  onSave: () => void
  onForget: () => void
  onMenu: (event: MouseEvent<HTMLLIElement>) => void
}) {
  const workspace = cleanDisplayPath(client.workspace)
  const detail = [
    presence(client.online, client.connections, client.lastSeen),
    systemLabel(client.os),
    client.address,
    workspace,
  ]
    .filter(Boolean)
    .join(' · ')
  return (
    <li
      className="flex items-center gap-3 px-4 py-3 transition-colors hover:bg-muted/50"
      onContextMenu={onMenu}
      title={desktopHint(client.os)}
    >
      <Mark icon="computer" online={client.online} />
      <div className="min-w-0 flex-1">
        <div className="flex flex-wrap items-center gap-2">
          {editing ? (
            <input
              value={draft}
              maxLength={64}
              autoFocus
              onChange={(event) => onDraft(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === 'Enter' && draft.trim() && !saving) onSave()
                if (event.key === 'Escape') onCancel()
              }}
              aria-label="设备名字"
              className="h-7 w-full max-w-xs rounded-md border border-border bg-background px-2 text-sm outline-none focus:border-border-accent"
            />
          ) : (
            <p className="truncate text-sm font-normal text-foreground">{client.name || '电脑'}</p>
          )}
          {client.hands && (
            <span className="shrink-0 rounded-md bg-muted px-1.5 py-0.5 text-[11px] font-normal text-muted-foreground">
              文件/Shell
            </span>
          )}
          {client.work && (
            <span className="shrink-0 rounded-md bg-muted px-1.5 py-0.5 text-[11px] font-normal text-foreground">
              当前工作
            </span>
          )}
        </div>
        <p className="mt-0.5 truncate text-xs text-muted-foreground">{detail}</p>
      </div>
      <div className="flex shrink-0 items-center gap-1.5">
        {!editing && client.online && client.hands && (
          <Link
            to="/files"
            search={{ path: '', client: client.id }}
            className="inline-flex h-7 shrink-0 items-center gap-1 rounded-md border border-border-accent px-2.5 text-xs font-normal text-foreground transition-colors hover:bg-muted"
          >
            <FolderOpen size={12} />
            文件
          </Link>
        )}
        {editing ? (
          <>
            <button
              type="button"
              className="h-7 rounded-md bg-foreground px-2.5 text-xs font-normal text-background transition-opacity hover:opacity-90 disabled:opacity-40"
              disabled={saving || !draft.trim()}
              onClick={onSave}
            >
              保存
            </button>
            <button
              type="button"
              className="h-7 rounded-md border border-border-accent px-2.5 text-xs font-normal text-foreground transition-colors hover:bg-muted"
              onClick={onCancel}
            >
              取消
            </button>
          </>
        ) : (
          <button
            type="button"
            className="h-7 shrink-0 rounded-md border border-border-accent px-2.5 text-xs font-normal text-foreground transition-colors hover:bg-muted"
            onClick={onEdit}
          >
            改名
          </button>
        )}
        {!editing && !client.online && (
          <button
            type="button"
            className="h-7 shrink-0 rounded-md border border-border-accent px-2.5 text-xs font-normal text-muted-foreground transition-colors hover:border-destructive/40 hover:text-destructive"
            onClick={onForget}
          >
            忘掉
          </button>
        )}
      </div>
    </li>
  )
}

function Mark({ icon, online }: { icon: DeviceGroup; online: boolean }) {
  return (
    <span className="relative inline-flex size-8 shrink-0 items-center justify-center rounded-lg border border-border bg-muted/60 text-muted-foreground">
      {icon === 'computer' ? <Monitor size={15} strokeWidth={1.5} /> : icon === 'phone' ? <Smartphone size={15} strokeWidth={1.5} /> : <Globe size={15} strokeWidth={1.5} />}
      <span
        className={`absolute -end-0.5 -bottom-0.5 size-2 rounded-full border border-card ${
          online ? 'bg-status-online' : 'bg-muted-foreground/40'
        }`}
      />
    </span>
  )
}

type Parts = {
  online: Device[]
  singles: Device[]
  groups: { title: string; devices: Device[] }[]
}

function partition(devices: Device[]): Parts {
  const online = devices.filter((device) => device.online).sort(bySeen)
  const buckets = new Map<string, Device[]>()
  for (const device of devices.filter((item) => !item.online)) {
    const title = deviceTitle(device)
    const bucket = buckets.get(title) ?? []
    bucket.push(device)
    buckets.set(title, bucket)
  }
  const singles: Device[] = []
  const groups: { title: string; devices: Device[] }[] = []
  for (const [title, bucket] of buckets) {
    bucket.sort(bySeen)
    if (bucket.length > 1) groups.push({ title, devices: bucket })
    else singles.push(bucket[0])
  }
  singles.sort(bySeen)
  groups.sort((a, b) => b.devices.length - a.devices.length || a.title.localeCompare(b.title, 'zh'))
  return { online, singles, groups }
}

function bySeen(a: Device, b: Device) {
  return b.lastSeen.localeCompare(a.lastSeen)
}

function byClient(a: WorkClient, b: WorkClient) {
  if (a.work !== b.work) return a.work ? -1 : 1
  if (a.online !== b.online) return a.online ? -1 : 1
  return a.name.localeCompare(b.name, 'zh')
}

function presence(online: boolean, connections: number, lastSeen: string) {
  if (online) return connections > 1 ? `在线 · ${connections} 个连接` : '在线'
  return `离线 · ${seen(lastSeen)}`
}

function seen(value: string) {
  const date = new Date(value)
  if (Number.isNaN(date.getTime())) return '时间不明'
  const now = new Date()
  const sameDay = now.toDateString() === date.toDateString()
  return sameDay
    ? date.toLocaleTimeString('zh-CN', { hour: '2-digit', minute: '2-digit' })
    : date.toLocaleString('zh-CN', { month: 'numeric', day: 'numeric', hour: '2-digit', minute: '2-digit' })
}

type DesktopMenu = {
  id: string
  name: string
  address: string
  os: string
  x: number
  y: number
}

function desktopHint(os: string) {
  if (os === 'windows') return '右键可以打开 RDP'
  if (os === 'linux') return '右键可以打开终端'
  return '右键可以打开终端或 RDP'
}

function systemLabel(os: string) {
  if (os === 'windows') return 'Windows'
  if (os === 'linux') return 'Linux'
  if (os === 'macos') return 'macOS'
  return ''
}

const menuItemClass = 'flex w-full items-center rounded-md px-2.5 py-1.5 text-left text-sm text-popover-foreground hover:bg-menu-hover disabled:opacity-50'

function DesktopMenu({
  menu,
  onClose,
  onDone,
}: {
  menu: DesktopMenu
  onClose: () => void
  onDone: (message: string) => void
}) {
  const registered = menu.address.trim()
  const os = menu.os === 'windows' || menu.os === 'linux' ? menu.os : ''
  const showTerminal = os !== 'windows'
  const showRdp = os !== 'linux'
  const [target, setTarget] = useState<DesktopTarget>(() => {
    const stored = readDesktopTarget(menu.id)
    return { address: registered || stored.address, user: stored.user }
  })
  const [pending, setPending] = useState<DesktopKind | ''>('')
  const [error, setError] = useState('')

  const launch = async (kind: DesktopKind) => {
    if (pending) return
    const next = { address: (registered || target.address).trim(), user: target.user.trim() }
    setTarget(next)
    writeDesktopTarget(menu.id, registered ? { address: '', user: next.user } : next)
    setPending(kind)
    setError('')
    try {
      onDone(await openDesktop(kind, next))
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : '没有打开。')
      setPending('')
    }
  }

  return (
    <ContextMenuSurface
      point={{ x: menu.x, y: menu.y }}
      ariaLabel={menu.name}
      onClose={onClose}
      repositionKey={error}
      allowInternalInputContextMenu
      className="w-64 p-2.5"
    >
      <p className="truncate px-1 pb-2 text-xs text-muted-foreground">{menu.name}</p>
      {registered ? (
        <p className="px-1 pb-2 text-xs text-muted-foreground">连到 {registered}</p>
      ) : (
        <label className="block px-1 pb-2 text-xs text-muted-foreground">
          地址
          <input
            value={target.address}
            autoFocus
            spellCheck={false}
            aria-label="地址"
            placeholder="主机名或 IPv4"
            className="mt-1 h-8 w-full rounded-md border border-border-accent bg-background px-2 text-sm text-foreground outline-none"
            onChange={(event) => setTarget((current) => ({ ...current, address: event.target.value }))}
            onKeyDown={(event) => {
              if (event.key === 'Enter') {
                event.preventDefault()
                void launch(showTerminal ? 'terminal' : 'rdp')
              }
            }}
          />
        </label>
      )}
      {showTerminal && (
        <label className="block px-1 pb-2 text-xs text-muted-foreground">
          终端登录名
          <input
            value={target.user}
            autoFocus={Boolean(registered)}
            spellCheck={false}
            aria-label="终端登录名"
            className="mt-1 h-8 w-full rounded-md border border-border-accent bg-background px-2 text-sm text-foreground outline-none"
            onChange={(event) => setTarget((current) => ({ ...current, user: event.target.value }))}
            onKeyDown={(event) => {
              if (event.key === 'Enter') {
                event.preventDefault()
                void launch('terminal')
              }
            }}
          />
        </label>
      )}
      {error && <p className="px-1 pb-2 text-xs text-destructive">{error}</p>}
      {showTerminal && (
        <button type="button" role="menuitem" className={menuItemClass} disabled={pending !== ''} onClick={() => void launch('terminal')}>
          {pending === 'terminal' ? '正在打开终端…' : '终端'}
        </button>
      )}
      {showRdp && (
        <button type="button" role="menuitem" className={menuItemClass} disabled={pending !== ''} onClick={() => void launch('rdp')}>
          {pending === 'rdp' ? '正在打开 RDP…' : 'RDP'}
        </button>
      )}
    </ContextMenuSurface>
  )
}
