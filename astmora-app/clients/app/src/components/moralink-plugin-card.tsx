import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { Check, ExternalLink, KeyRound, Link2, RefreshCw, Settings2 } from 'lucide-react'
import { useState } from 'react'

import { PluginCardShell, type PluginBadge, type PluginStatusTone } from '@/components/plugins/plugin-card-shell'
import { apiUrl } from '@/server-base'

export type MoraLinkPluginStatus = {
  enabled: boolean
  installed: boolean
  supported?: boolean
  cli_path?: string
  local_node_running: boolean
  local_profile_detected: boolean
  local_device_id?: string
  local_device_name?: string
  configured: boolean
  credential_saved: boolean
  source?: string
  server_url?: string
  releases_url?: string
  connected: boolean
  total_assets: number
  online_assets: number
  hands_assets: number
  error?: string
}

export async function fetchMoraLinkStatus(): Promise<MoraLinkPluginStatus> {
  const response = await fetch(apiUrl('/api/moralink/status'), {
    headers: { accept: 'application/json' },
    cache: 'no-store',
  })
  if (!response.ok) {
    throw new Error('无法读取 MoraLink 设备状态')
  }
  return (await response.json()) as MoraLinkPluginStatus
}

async function updateMoraLinkConfig(body: {
  enabled?: boolean
  server_url?: string
  access_key?: string
  releases_url?: string
}): Promise<{ ok: boolean; status: MoraLinkPluginStatus }> {
  const response = await fetch(apiUrl('/api/moralink/config'), {
    method: 'PUT',
    headers: {
      'content-type': 'application/json',
      accept: 'application/json',
    },
    body: JSON.stringify(body),
  })
  const payload = (await response.json().catch(() => null)) as
    | { ok?: boolean; status?: MoraLinkPluginStatus; error?: string }
    | null
  if (!response.ok) {
    throw new Error(payload?.error || '保存 MoraLink 配置失败')
  }
  return { ok: true, status: payload!.status! }
}

export function MoraLinkPluginCard({ className = 'mb-5' }: { className?: string }) {
  const queryClient = useQueryClient()
  const statusQuery = useQuery({
    queryKey: ['moralink-status'],
    queryFn: fetchMoraLinkStatus,
    staleTime: 10_000,
    retry: false,
  })
  const [configuring, setConfiguring] = useState(false)
  const [serverUrl, setServerUrl] = useState('')
  const [accessKey, setAccessKey] = useState('')
  const [releasesUrl, setReleasesUrl] = useState('')
  const [notice, setNotice] = useState('')
  const [savedBanner, setSavedBanner] = useState('')

  const invalidateAll = async () => {
    await Promise.all([
      queryClient.invalidateQueries({ queryKey: ['moralink-status'] }),
      queryClient.invalidateQueries({ queryKey: ['plugins'] }),
      queryClient.invalidateQueries({ queryKey: ['devices'] }),
      queryClient.invalidateQueries({ queryKey: ['clients'] }),
    ])
  }

  const mutateConfig = useMutation({
    mutationFn: updateMoraLinkConfig,
    onSuccess: async (res) => {
      setNotice('')
      setAccessKey('')
      setConfiguring(false)
      setSavedBanner(
        res.status.enabled
          ? res.status.connected
            ? `MoraLink 已连接（${res.status.online_assets}/${res.status.total_assets} 台设备在线）`
            : 'MoraLink 已开启'
          : 'MoraLink 设备管理已关闭',
      )
      await invalidateAll()
    },
    onError: (err: Error) => {
      setSavedBanner('')
      setNotice(err.message)
    },
  })

  if (statusQuery.isError || !statusQuery.data) {
    return null
  }
  const st = statusQuery.data

  const openConfigForm = () => {
    setServerUrl(st.server_url ?? '')
    setReleasesUrl(st.releases_url ?? '')
    setAccessKey('')
    setNotice('')
    setSavedBanner('')
    setConfiguring((prev) => !prev)
  }

  const handleSave = () => {
    if (!serverUrl.trim()) {
      setNotice('请填写 MoraLink 服务端地址，例如 http://<server>:16880')
      return
    }
    if (!st.credential_saved && !accessKey.trim()) {
      setNotice('首次配置请填写 MoraLink 个人访问码（将加密保存到凭证管理）')
      return
    }
    mutateConfig.mutate({
      enabled: true,
      server_url: serverUrl.trim(),
      access_key: accessKey.trim() || undefined,
      releases_url: releasesUrl.trim() || undefined,
    })
  }

  const cliMissing = st.supported === false || !st.installed

  const tone: PluginStatusTone = cliMissing
    ? 'warning'
    : st.enabled
      ? st.connected
        ? 'online'
        : 'warning'
      : 'detected'

  const badges: PluginBadge[] = []
  if (cliMissing) {
    badges.push({ label: '未安装 CLI', tone: 'warning' })
  } else {
    badges.push({ label: 'CLI 就绪', tone: 'info' })
    if (st.local_node_running) {
      badges.push({ label: '本机节点运行中' })
    }
    if (st.credential_saved) {
      badges.push({ label: '已关联凭证库' })
    }
  }

  const description = cliMissing
    ? '未检测到 moralink CLI，跨端设备管理、远程手脚与远程 ACP 功能暂不支持。请先安装 MoraLink CLI 后点击刷新。'
    : st.enabled
      ? st.connected
        ? `已开启 · ${st.online_assets}/${st.total_assets} 台在线${st.hands_assets > 0 ? ` · ${st.hands_assets} 台支持文件/Shell手脚` : ''}`
        : st.error || '已开启，等待连接'
      : st.local_profile_detected
        ? '检测到本机已安装并登录 MoraLink，点击开启即可接管设备与远程手脚'
        : '检测到本机已安装 moralink CLI，配置凭证后即可接管跨端设备、文件与 Shell'

  const subtitle =
    !cliMissing && st.server_url && st.enabled
      ? `服务端：${st.server_url}${
          st.source === 'credential_vault'
            ? '（来自加密凭证管理）'
            : st.source === 'local_profile'
              ? '（复用本机 MoraLink 配置）'
              : ''
        }`
      : undefined

  return (
    <PluginCardShell
      className={className}
      icon={<Link2 size={15} strokeWidth={1.6} />}
      tone={tone}
      title="MoraLink 跨端设备互联"
      badges={badges}
      description={description}
      subtitle={subtitle}
      notice={notice}
      savedBanner={savedBanner}
      configuring={configuring}
      saving={mutateConfig.isPending}
      onCancelConfig={() => setConfiguring(false)}
      onSaveConfig={handleSave}
      actions={
        cliMissing ? (
          <>
            <button
              type="button"
              className="inline-flex h-7 items-center gap-1 rounded-md border border-border-accent px-2.5 text-xs text-foreground transition-colors hover:bg-muted disabled:opacity-50"
              disabled={statusQuery.isFetching}
              onClick={() => void invalidateAll()}
            >
              <RefreshCw size={12} className={statusQuery.isFetching ? 'animate-spin' : ''} />
              刷新
            </button>
            {st.releases_url && (
              <a
                href={`${st.releases_url}/apps/moralink`}
                target="_blank"
                rel="noreferrer"
                className="inline-flex h-7 items-center gap-1 rounded-md border border-border-accent px-2.5 text-xs text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
              >
                下载安装
                <ExternalLink size={11} />
              </a>
            )}
          </>
        ) : st.enabled ? (
          <>
            <button
              type="button"
              className="inline-flex h-7 items-center gap-1 rounded-md border border-border-accent px-2.5 text-xs text-foreground transition-colors hover:bg-muted disabled:opacity-50"
              disabled={statusQuery.isFetching}
              onClick={() => void invalidateAll()}
            >
              <RefreshCw size={12} className={statusQuery.isFetching ? 'animate-spin' : ''} />
              刷新
            </button>
            <button
              type="button"
              className="inline-flex h-7 items-center gap-1 rounded-md border border-border-accent px-2.5 text-xs text-foreground transition-colors hover:bg-muted"
              onClick={openConfigForm}
            >
              <Settings2 size={12} />
              配置
            </button>
            <button
              type="button"
              className="h-7 rounded-md border border-border-accent px-2.5 text-xs text-muted-foreground transition-colors hover:border-destructive/40 hover:text-destructive disabled:opacity-50"
              disabled={mutateConfig.isPending}
              onClick={() => mutateConfig.mutate({ enabled: false })}
            >
              关闭
            </button>
          </>
        ) : (
          <>
            {(st.configured || st.local_profile_detected) && (
              <button
                type="button"
                className="inline-flex h-7 items-center gap-1 rounded-md bg-foreground px-3 text-xs text-background transition-opacity hover:opacity-90 disabled:opacity-50"
                disabled={mutateConfig.isPending}
                onClick={() => mutateConfig.mutate({ enabled: true })}
              >
                <Check size={12} />
                开启设备管理
              </button>
            )}
            <button
              type="button"
              className="inline-flex h-7 items-center gap-1 rounded-md border border-border-accent px-2.5 text-xs text-foreground transition-colors hover:bg-muted"
              onClick={openConfigForm}
            >
              <KeyRound size={12} />
              {st.credential_saved ? '修改凭证' : '连接 MoraLink'}
            </button>
            {st.releases_url && (
              <a
                href={`${st.releases_url}/apps/moralink`}
                target="_blank"
                rel="noreferrer"
                className="inline-flex h-7 items-center gap-1 rounded-md border border-border-accent px-2.5 text-xs text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
              >
                下载安装
                <ExternalLink size={11} />
              </a>
            )}
          </>
        )
      }
      configForm={
        <>
          <div className="grid gap-2.5 sm:grid-cols-2">
            <label className="block text-xs text-muted-foreground">
              MoraLink 服务端地址
              <input
                value={serverUrl}
                onChange={(e) => setServerUrl(e.target.value)}
                placeholder="http://<server>:16880"
                spellCheck={false}
                className="mt-1 h-8 w-full rounded-md border border-border-accent bg-background px-2.5 text-xs text-foreground outline-none focus:border-foreground/50"
              />
            </label>
            <label className="block text-xs text-muted-foreground">
              个人访问码（加密写入凭证管理）
              <input
                type="password"
                value={accessKey}
                onChange={(e) => setAccessKey(e.target.value)}
                placeholder={st.credential_saved ? '留空保持已保存访问码不变' : '粘贴个人访问码'}
                spellCheck={false}
                className="mt-1 h-8 w-full rounded-md border border-border-accent bg-background px-2.5 text-xs text-foreground outline-none focus:border-foreground/50"
              />
            </label>
          </div>
          <label className="block text-xs text-muted-foreground">
            发布中心地址（可选，用于向未安装设备提供下载引导）
            <input
              value={releasesUrl}
              onChange={(e) => setReleasesUrl(e.target.value)}
              placeholder="例如 http://<release-hub>:16895"
              spellCheck={false}
              className="mt-1 h-8 w-full rounded-md border border-border-accent bg-background px-2.5 text-xs text-foreground outline-none focus:border-foreground/50"
            />
          </label>
        </>
      }
    />
  )
}
