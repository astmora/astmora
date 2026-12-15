import { Select } from '@/components/ui/select'
import { Check, Cloud, Copy, Database, FolderOpen, HardDrive, RefreshCw, RotateCcw } from 'lucide-react'
import { useEffect, useState } from 'react'

import {
  fetchVaultConfig,
  rebuildAllFromDisk,
  updateVaultConfig,
  type VaultStorageConfig,
} from './api'

type PollMode = 'auto' | '0' | '30' | '60' | '300'

function toPollMode(v: number | null | undefined): PollMode {
  if (v === null || v === undefined) return 'auto'
  if (v === 0) return '0'
  if (v <= 30) return '30'
  if (v <= 60) return '60'
  return '300'
}

export function VaultStorageCard() {
  const [cfg, setCfg] = useState<VaultStorageConfig | null>(null)
  const [vaultDirInput, setVaultDirInput] = useState('')
  const [pollMode, setPollMode] = useState<PollMode>('auto')
  const [saving, setSaving] = useState(false)
  const [syncing, setSyncing] = useState(false)
  const [copied, setCopied] = useState(false)
  const [notice, setNotice] = useState<{ tone: 'ok' | 'err'; text: string } | null>(null)

  const load = async () => {
    try {
      const res = await fetchVaultConfig()
      setCfg(res)
      setVaultDirInput(res.configured_vault_dir ?? res.vault_dir)
      setPollMode(toPollMode(res.poll_interval_secs))
    } catch {
      // ignore initial load error if server offline
    }
  }

  useEffect(() => {
    void load()
  }, [])

  const saveConfig = async (overrideVaultDir?: string) => {
    setSaving(true)
    setNotice(null)
    try {
      const targetDir =
        overrideVaultDir !== undefined ? overrideVaultDir : vaultDirInput.trim()
      const nextVaultDir =
        cfg && targetDir === cfg.default_vault_dir ? '' : targetDir
      const pollVal = pollMode === 'auto' ? null : Number(pollMode)
      const updated = await updateVaultConfig({
        vault_dir: nextVaultDir,
        poll_interval_secs: pollVal,
      })
      setCfg(updated)
      setVaultDirInput(updated.configured_vault_dir ?? updated.vault_dir)
      setPollMode(toPollMode(updated.poll_interval_secs))
      setNotice({
        tone: 'ok',
        text: updated.vault_changed
          ? '统一工作区与资料库目录已切换并完成初步同步；重启服务后，文件工作区与实时监听将一并生效于新目录。'
          : '工作区与网盘巡检配置已保存。',
      })
    } catch (e) {
      setNotice({ tone: 'err', text: `保存失败：${(e as Error).message}` })
    } finally {
      setSaving(false)
    }
  }

  const runSyncNow = async () => {
    setSyncing(true)
    setNotice(null)
    try {
      const rep = await rebuildAllFromDisk()
      setNotice({
        tone: 'ok',
        text: `同步完成：文档 ${rep.docs.added_or_updated} 变更 · 经验 ${rep.experiences.indexed} · 媒体 ${(rep.media?.files_discovered ?? 0) + (rep.media?.metadata_restored ?? 0)} · 记忆 ${rep.memory.added + rep.memory.updated}`,
      })
    } catch (e) {
      setNotice({ tone: 'err', text: `同步失败：${(e as Error).message}` })
    } finally {
      setSyncing(false)
    }
  }

  const activePath = cfg?.vault_dir ?? ''
  const isEnvLocked = Boolean(cfg?.env_override)

  return (
    <section className="space-y-3" aria-label="工作区与资料金库存储">
      <div className="flex flex-col gap-1">
        <h2 className="text-sm font-medium text-foreground">工作区与资料金库存储（Workspace & Vault）</h2>
        <p className="text-xs text-muted-foreground">
          工作区文件、项目文档、知识资料、媒体与 <span className="font-mono">_ai/{'{memory,experiences,sessions}'}</span> 统一存放在此处，可直接指向同步盘、NAS 或 <span className="font-mono">rclone mount</span> 网盘；配置与 SQLite 索引始终留在本机 SSD 的 <span className="font-mono">data_dir</span>，互不锁库。
        </p>
      </div>

      <div className="space-y-3 rounded-xl border border-border bg-card p-4 text-xs">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex min-w-0 items-center gap-2">
            <span className="inline-flex size-7 shrink-0 items-center justify-center rounded-md border border-border bg-background text-foreground">
              {cfg?.is_network_fs ? <Cloud size={14} /> : <HardDrive size={14} />}
            </span>
            <div className="min-w-0">
              <div className="flex flex-wrap items-center gap-1.5 font-medium text-foreground">
                <span>当前统一工作区 / 资料目录</span>
                {cfg?.fs_type && (
                  <span
                    className={`rounded px-1.5 py-0.5 font-mono text-[10.5px] ${
                      cfg.is_network_fs
                        ? 'bg-sky-500/15 text-sky-600 dark:text-sky-400'
                        : 'bg-muted text-muted-foreground'
                    }`}
                  >
                    {cfg.is_network_fs ? `网盘/网络盘 · ${cfg.fs_type}` : `本地盘 · ${cfg.fs_type}`}
                  </span>
                )}
                {isEnvLocked && (
                  <span className="rounded bg-amber-500/15 px-1.5 py-0.5 text-[10.5px] text-amber-600 dark:text-amber-400">
                    环境变量 ASTMORA_VAULT_DIR 接管中
                  </span>
                )}
              </div>
              <div className="truncate font-mono text-[11px] text-muted-foreground">
                {activePath || '加载中…'}
              </div>
            </div>
          </div>

          <div className="flex items-center gap-1.5">
            <button
              type="button"
              disabled={!activePath}
              onClick={() => {
                void navigator.clipboard?.writeText(activePath)
                setCopied(true)
                window.setTimeout(() => setCopied(false), 1500)
              }}
              className="inline-flex h-7 items-center gap-1 rounded border border-border px-2.5 text-muted-foreground hover:bg-accent hover:text-foreground"
            >
              {copied ? <Check size={12} /> : <Copy size={12} />}
              <span>{copied ? '已复制路径' : '复制路径'}</span>
            </button>
            <button
              type="button"
              disabled={syncing}
              onClick={() => void runSyncNow()}
              className="inline-flex h-7 items-center gap-1 rounded border border-border px-2.5 text-foreground hover:bg-accent disabled:opacity-50"
            >
              <RefreshCw size={12} className={syncing ? 'animate-spin' : ''} />
              <span>{syncing ? '同步中…' : '立即同步 Vault'}</span>
            </button>
          </div>
        </div>

        <div className="grid grid-cols-1 gap-3 pt-1 sm:grid-cols-[minmax(0,1fr)_13rem]">
          <label className="space-y-1">
            <span className="flex items-center gap-1 text-muted-foreground">
              <FolderOpen size={12} />
              <span>自定义工作区 / 资料目录（绝对路径，留空使用默认目录）</span>
            </span>
            <input
              value={vaultDirInput}
              disabled={isEnvLocked}
              onChange={(e) => setVaultDirInput(e.target.value)}
              placeholder="/mnt/onedrive/astmora 或 Syncthing 目录"
              className="h-8 w-full rounded border border-border bg-background px-2.5 font-mono text-foreground outline-none focus:border-foreground/40 disabled:opacity-60"
            />
          </label>

          <label className="space-y-1">
            <span className="text-muted-foreground">网盘 / FUSE 轻量增量巡检</span>
            <Select
              value={pollMode}
              onChange={(e) => setPollMode(e.target.value as PollMode)}
              className="h-8 w-full rounded-md border border-border bg-background px-2 text-xs text-foreground outline-none"
            >
              <option value="auto">自动（网盘 60 秒 / 本地关闭）</option>
              <option value="30">每 30 秒巡检 mtime</option>
              <option value="60">每 60 秒巡检 mtime</option>
              <option value="300">每 5 分钟巡检 mtime</option>
              <option value="0">关闭定时巡检（仅用 inotify）</option>
            </Select>
          </label>
        </div>

        <div className="flex flex-wrap items-center justify-between gap-2 border-t border-border/60 pt-2.5">
          <div className="flex min-w-0 items-center gap-1.5 text-[11px] text-muted-foreground">
            <Database size={12} className="shrink-0" />
            <span className="truncate font-mono">
              本机索引 (.data): {cfg?.data_dir ?? '—'}
            </span>
            <span className="shrink-0 text-muted-foreground/60">·</span>
            <span className="shrink-0">
              当前巡检：
              {cfg && cfg.effective_poll_interval_secs > 0
                ? `每 ${cfg.effective_poll_interval_secs} 秒（仅比对文件时间戳，无变更零读取）`
                : '关闭（本地实时 inotify）'}
            </span>
          </div>

          <div className="flex items-center gap-1.5">
            {cfg?.configured_vault_dir && !isEnvLocked && (
              <button
                type="button"
                disabled={saving}
                onClick={() => void saveConfig('')}
                className="inline-flex h-7 items-center gap-1 rounded border border-border px-2.5 text-muted-foreground hover:bg-accent hover:text-foreground disabled:opacity-50"
              >
                <RotateCcw size={12} />
                <span>恢复默认路径</span>
              </button>
            )}
            <button
              type="button"
              disabled={saving}
              onClick={() => void saveConfig()}
              className="inline-flex h-7 items-center rounded bg-primary px-3 font-medium text-primary-foreground transition hover:opacity-90 disabled:opacity-50"
            >
              {saving ? '保存中…' : '保存存储设置'}
            </button>
          </div>
        </div>

        {notice && (
          <div
            className={`rounded-lg border px-3 py-2 text-[11.5px] ${
              notice.tone === 'ok'
                ? 'border-emerald-500/30 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300'
                : 'border-destructive/30 bg-destructive/10 text-destructive'
            }`}
          >
            {notice.text}
          </div>
        )}
      </div>
    </section>
  )
}
