import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { Terminal } from 'lucide-react'
import { useEffect, useState } from 'react'

import { watchEvents } from '@/api'
import { clearWorkClient, clientRoleLabel, forgetClient, listClients, useWorkClient, type WorkClient } from '@/client'
import { cleanDisplayPath } from '@/lib/utils'

export function ClientManager() {
  const queryClient = useQueryClient()
  const clients = useQuery({ queryKey: ['clients'], queryFn: listClients })
  const [notice, setNotice] = useState('')

  useEffect(
    () => watchEvents(() => void queryClient.invalidateQueries({ queryKey: ['clients'] })),
    [queryClient],
  )

  const forget = useMutation({
    mutationFn: forgetClient,
    onSuccess: async () => {
      setNotice('')
      await queryClient.invalidateQueries({ queryKey: ['clients'] })
    },
    onError: (error: Error) => setNotice(error.message),
  })
  const choose = useMutation({
    mutationFn: useWorkClient,
    onSuccess: async () => {
      setNotice('')
      await queryClient.invalidateQueries({ queryKey: ['clients'] })
    },
    onError: (error: Error) => setNotice(error.message),
  })
  const clear = useMutation({
    mutationFn: clearWorkClient,
    onSuccess: async () => {
      setNotice('')
      await queryClient.invalidateQueries({ queryKey: ['clients'] })
    },
    onError: (error: Error) => setNotice(error.message),
  })

  const message = clients.error instanceof Error ? clients.error.message : ''
  const oldServer = message === '服务还没有客户端名单'
  const list = clients.data ?? []
  const activeWork = list.find((client) => client.work) ?? null

  return (
    <div className="space-y-4">
      <div className="flex flex-col gap-1">
        <h2 className="text-sm font-medium text-foreground">工作客户端</h2>
        <p className="text-xs text-muted-foreground">管理提供文件读写和命令执行能力的客户端。</p>
      </div>
      {clients.isLoading && <p className="text-sm text-muted-foreground">正在读取…</p>}
      {clients.isError && (
        <p className={`text-sm ${oldServer ? 'text-muted-foreground' : 'text-destructive'}`}>{message}</p>
      )}
      {notice && <p className="text-sm text-destructive">{notice}</p>}
      {clients.data && list.length > 0 && (
        <div className="flex items-center gap-2.5 rounded-lg border border-border bg-card px-3.5 py-2.5 text-xs">
          <span
            className={`size-2 shrink-0 rounded-full ${activeWork ? 'bg-status-online' : 'bg-muted-foreground/40'}`}
          />
          {activeWork ? (
            <p className="min-w-0 flex-1 text-foreground">
              当前工作客户端：<span className="font-normal">{activeWork.name || '未命名客户端'}</span>
              {activeWork.workspace ? (
                <span className="ms-2 text-xs text-muted-foreground">
                  {cleanDisplayPath(activeWork.workspace)}
                </span>
              ) : null}
            </p>
          ) : (
            <p className="min-w-0 flex-1 text-muted-foreground">
              还没有指定工作客户端。选定后，智能体的文件读写默认走该机器。
            </p>
          )}
        </div>
      )}
      {clients.data?.length === 0 && (
        <p className="rounded-lg border border-border bg-card px-4 py-8 text-center text-sm text-muted-foreground">
          还没有客户端。在一台机器上运行 astmora 之后，它会出现在这里。
        </p>
      )}
      {list.length > 0 && (
        <ul className="divide-y divide-border overflow-hidden rounded-lg border border-border bg-card">
          {list.map((client) => (
            <ClientRow
              key={client.id}
              client={client}
              onForget={() => forget.mutate(client.id)}
              onUse={() => choose.mutate(client.id)}
              onClear={() => clear.mutate()}
            />
          ))}
        </ul>
      )}
    </div>
  )
}

function ClientRow({
  client,
  onForget,
  onUse,
  onClear,
}: {
  client: WorkClient
  onForget: () => void
  onUse: () => void
  onClear: () => void
}) {
  const role = clientRoleLabel(client.role) || '客户端'
  const workspace = cleanDisplayPath(client.workspace)
  return (
    <li className="flex items-center gap-3 px-4 py-3 transition-colors hover:bg-muted/50">
      <span className="relative inline-flex size-8 shrink-0 items-center justify-center rounded-lg border border-border bg-muted/60 text-muted-foreground">
        <Terminal size={15} strokeWidth={1.5} />
        <span
          className={`absolute -end-0.5 -bottom-0.5 size-2 rounded-full border border-card ${
            client.online ? 'bg-status-online' : 'bg-muted-foreground/40'
          }`}
        />
      </span>
      <div className="min-w-0 flex-1">
        <div className="flex items-center gap-2">
          <p className="truncate text-sm font-normal text-foreground">{client.name || role}</p>
          {client.work && (
            <span className="shrink-0 rounded-md bg-muted px-1.5 py-0.5 text-[11px] font-normal text-foreground">
              当前工作
            </span>
          )}
        </div>
        <p className="mt-0.5 truncate text-xs text-muted-foreground">
          {role}
          {' · '}
          {client.online ? '在线' : '离线'}
          {client.os === 'windows' ? ' · Windows' : client.os === 'linux' ? ' · Linux' : ''}
          {client.address ? ` · ${client.address}` : ''}
          {workspace ? ` · ${workspace}` : ''}
        </p>
      </div>
      <div className="flex shrink-0 items-center gap-1.5">
        {client.work ? (
          <button
            type="button"
            className="h-7 shrink-0 rounded-md border border-border-accent px-2.5 text-xs font-normal text-foreground transition-colors hover:bg-muted"
            onClick={onClear}
          >
            取消工作
          </button>
        ) : (
          <button
            type="button"
            className="h-7 shrink-0 rounded-md border border-border-accent px-2.5 text-xs font-normal text-foreground transition-colors hover:bg-muted"
            onClick={onUse}
          >
            用作工作
          </button>
        )}
        {!client.online && (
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
