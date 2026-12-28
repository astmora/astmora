import { useQueryClient } from '@tanstack/react-query'
import {
  Check,
  Copy,
  Eye,
  EyeOff,
  KeyRound,
  Loader2,
  Pencil,
  Plus,
  Power,
  RefreshCw,
  RotateCw,
  Trash2,
  X,
} from 'lucide-react'
import { useCallback, useEffect, useState } from 'react'

import {
  createComputeShareRecord,
  deleteComputeShareRecord,
  getComputeShare,
  rotateComputeShareRecordKey,
  updateComputeShareRecord,
  type ComputeSharePeer,
  type ComputeShareRecord,
  type ComputeShareState,
} from '@/api'
import { redeemMeshPairInvite, revokeMeshGrant } from '@/server-base'

const emptyShare: ComputeShareState = {
  records: [],
  providerIds: [],
  acpIds: [],
  updatedAt: '',
  providers: [],
  acpAgents: [],
  peers: [],
}

function providerDisplayName(id: string, vendor: string): string {
  if (id === 'astmora-official') return '官方渠道'
  if (id === 'env-default') return '默认环境变量渠道'
  if (id === 'responses-direct') return 'Responses 直连渠道'
  return vendor || id
}

function maskKey(raw: string): string {
  const clean = raw.trim()
  if (!clean) return '尚未生成密钥'
  if (clean.length <= 24) return `${clean.slice(0, 6)}••••••••${clean.slice(-4)}`
  return `${clean.slice(0, 22)}••••••••${clean.slice(-8)}`
}

function formatExpiry(raw: string): string {
  if (!raw) return ''
  const dt = new Date(raw)
  if (Number.isNaN(dt.getTime())) return raw
  return dt.toLocaleTimeString('zh-CN', { hour: '2-digit', minute: '2-digit' })
}

export function ComputeShareCard() {
  const queryClient = useQueryClient()
  const [share, setShare] = useState<ComputeShareState>(emptyShare)
  const [loading, setLoading] = useState(true)
  const [refreshing, setRefreshing] = useState(false)
  const [error, setError] = useState('')
  const [notice, setNotice] = useState('')

  // Create / Edit form state
  const [formOpen, setFormOpen] = useState(false)
  const [editingId, setEditingId] = useState<string | null>(null)
  const [draftName, setDraftName] = useState('')
  const [draftProviderIds, setDraftProviderIds] = useState<string[]>([])
  const [draftAcpIds, setDraftAcpIds] = useState<string[]>([])
  const [savingForm, setSavingForm] = useState(false)

  // Per-record interaction state
  const [busyRecordId, setBusyRecordId] = useState('')
  const [confirmDeleteId, setConfirmDeleteId] = useState('')
  const [revealedKeys, setRevealedKeys] = useState<Record<string, boolean>>({})
  const [copiedId, setCopiedId] = useState('')

  // Consumer ("添加别人的算力") state
  const [incoming, setIncoming] = useState('')
  const [addingPeer, setAddingPeer] = useState(false)
  const [removingGrantId, setRemovingGrantId] = useState('')

  const load = useCallback(async (forceRefresh = false, silent = false) => {
    if (forceRefresh) {
      setRefreshing(true)
    } else if (!silent) {
      setLoading(true)
    }
    if (!silent) setError('')
    try {
      const next = await getComputeShare({ refresh: forceRefresh })
      setShare(next)
    } catch (err) {
      if (!silent) {
        setError(err instanceof Error ? err.message : '算力分享没有读到')
      }
    } finally {
      setLoading(false)
      setRefreshing(false)
    }
  }, [])

  useEffect(() => {
    void load(false)
  }, [load])

  const openCreateForm = () => {
    if (formOpen && editingId === null) {
      setFormOpen(false)
      return
    }
    setEditingId(null)
    setDraftName('')
    setDraftProviderIds([])
    setDraftAcpIds([])
    setFormOpen(true)
    setError('')
    setNotice('')
  }

  const openEditForm = (record: ComputeShareRecord) => {
    setEditingId(record.id)
    setDraftName(record.name)
    setDraftProviderIds([...record.providerIds])
    setDraftAcpIds([...record.acpIds])
    setFormOpen(true)
    setConfirmDeleteId('')
    setError('')
    setNotice('')
  }

  const closeForm = () => {
    setFormOpen(false)
    setEditingId(null)
    setDraftName('')
    setDraftProviderIds([])
    setDraftAcpIds([])
  }

  const toggleDraft = (list: string[], id: string, setter: (next: string[]) => void) => {
    setter(list.includes(id) ? list.filter((item) => item !== id) : [...list, id])
  }

  const submitForm = async () => {
    if (draftProviderIds.length === 0 && draftAcpIds.length === 0) {
      setError('请至少勾选一个要开放的 API 渠道或 ACP 引擎')
      return
    }
    setSavingForm(true)
    setError('')
    setNotice('')
    try {
      if (editingId) {
        const updated = await updateComputeShareRecord(editingId, {
          name: draftName.trim() || undefined,
          providerIds: draftProviderIds,
          acpIds: draftAcpIds,
        })
        setShare((prev) => ({
          ...prev,
          records: prev.records.map((item) => (item.id === updated.id ? updated : item)),
        }))
        setNotice(`已更新分享「${updated.name}」。`)
      } else {
        const created = await createComputeShareRecord({
          name: draftName.trim() || undefined,
          providerIds: draftProviderIds,
          acpIds: draftAcpIds,
          enabled: true,
        })
        setShare((prev) => ({
          ...prev,
          records: [created, ...prev.records.filter((item) => item.id !== created.id)],
        }))
        setRevealedKeys((prev) => ({ ...prev, [created.id]: true }))
        setNotice(`已新增分享「${created.name}」并生成专属密钥，复制发给对方即可接入。`)
      }
      closeForm()
      void load(false, true)
    } catch (err) {
      setError(err instanceof Error ? err.message : editingId ? '保存修改失败' : '新增分享失败')
    } finally {
      setSavingForm(false)
    }
  }

  const toggleRecordEnabled = async (record: ComputeShareRecord) => {
    setBusyRecordId(record.id)
    setError('')
    setNotice('')
    try {
      const next = !record.enabled
      const updated = await updateComputeShareRecord(record.id, { enabled: next })
      setShare((prev) => ({
        ...prev,
        records: prev.records.map((item) => (item.id === record.id ? updated : item)),
      }))
      setNotice(
        next
          ? `已启用分享「${record.name}」，绑定设备可立即调用。`
          : `已停用分享「${record.name}」，绑定设备暂时无法调用，随时可重新启用。`,
      )
      void load(false, true)
    } catch (err) {
      setError(err instanceof Error ? err.message : '切换分享状态失败')
    } finally {
      setBusyRecordId('')
    }
  }

  const rotateKey = async (record: ComputeShareRecord) => {
    setBusyRecordId(record.id)
    setError('')
    setNotice('')
    try {
      const updated = await rotateComputeShareRecordKey(record.id)
      setShare((prev) => ({
        ...prev,
        records: prev.records.map((item) => (item.id === record.id ? updated : item)),
      }))
      setRevealedKeys((prev) => ({ ...prev, [updated.id]: true }))
      setNotice(`已为「${updated.name}」生成新密钥（已接入设备不受影响）。`)
      void load(false, true)
    } catch (err) {
      setError(err instanceof Error ? err.message : '刷新密钥失败')
    } finally {
      setBusyRecordId('')
    }
  }

  const removeRecord = async (record: ComputeShareRecord) => {
    setBusyRecordId(record.id)
    setError('')
    setNotice('')
    try {
      await deleteComputeShareRecord(record.id)
      setConfirmDeleteId('')
      if (editingId === record.id) closeForm()
      setShare((prev) => ({
        ...prev,
        records: prev.records.filter((item) => item.id !== record.id),
      }))
      setNotice(`已删除分享「${record.name}」并撤销对应外部授权。`)
      void load(false, true)
    } catch (err) {
      setError(err instanceof Error ? err.message : '删除分享失败')
    } finally {
      setBusyRecordId('')
    }
  }

  const copyRecordKey = async (record: ComputeShareRecord) => {
    const value = record.key || record.keyCode
    if (!value) return
    try {
      await navigator.clipboard.writeText(value)
      setCopiedId(record.id)
      window.setTimeout(() => setCopiedId((prev) => (prev === record.id ? '' : prev)), 1600)
    } catch {
      setError('复制失败，请展开密钥后手动复制')
    }
  }

  const addPeer = async () => {
    const value = incoming.trim()
    if (!value) {
      setError('请粘贴对方发来的密钥或接入链接')
      return
    }
    setAddingPeer(true)
    setError('')
    setNotice('')
    try {
      await redeemMeshPairInvite(value)
      setIncoming('')
      setNotice('已添加共享设备。打开模型选择器即可选用对方开放的渠道和 ACP。')
      await load(true)
      await queryClient.invalidateQueries({ queryKey: ['model-catalog'] })
    } catch (err) {
      setError(err instanceof Error ? err.message : '添加共享设备失败')
    } finally {
      setAddingPeer(false)
    }
  }

  const removePeer = async (peer: ComputeSharePeer) => {
    if (!peer.grantId) return
    setRemovingGrantId(peer.grantId)
    setError('')
    setNotice('')
    try {
      await revokeMeshGrant(peer.grantId)
      setNotice(`已移除共享设备「${peer.name}」。`)
      await load(true)
      await queryClient.invalidateQueries({ queryKey: ['model-catalog'] })
    } catch (err) {
      setError(err instanceof Error ? err.message : '移除共享设备失败')
    } finally {
      setRemovingGrantId('')
    }
  }

  const providerLabelById = (id: string) => {
    const found = share.providers.find((p) => p.id === id)
    return providerDisplayName(id, found?.vendor ?? '')
  }

  const acpLabelById = (id: string) => {
    const found = share.acpAgents.find((a) => a.id === id)
    return found?.name || id
  }

  const selectedCount = draftProviderIds.length + draftAcpIds.length

  return (
    <section className="space-y-4 rounded-xl border border-border bg-card p-4" aria-label="算力分享">
      {/* Header */}
      <div className="flex flex-wrap items-start justify-between gap-2.5">
        <div className="min-w-0 flex-1 space-y-1">
          <div className="flex items-center gap-2">
            <KeyRound size={15} className="shrink-0 text-muted-foreground" />
            <h2 className="text-sm font-medium text-foreground">算力分享</h2>
            {share.records.length > 0 ? (
              <span className="rounded-full bg-muted px-2 py-0.5 text-[11px] tabular-nums text-muted-foreground">
                {share.records.filter((r) => r.enabled).length}/{share.records.length} 启用
              </span>
            ) : null}
          </div>
          <p className="text-xs leading-relaxed text-muted-foreground">
            为不同设备创建独立分享。每条记录单独勾选 API 渠道与 ACP 引擎、对应一个专属密钥，可随时停用或启用；对方拿不到 API Key，也不能动这台电脑的文件。
          </p>
        </div>

        <div className="flex shrink-0 items-center gap-2">
          <button
            type="button"
            disabled={loading || refreshing}
            onClick={() => void load(true)}
            title="刷新算力分享与接入状态"
            className="inline-flex h-8 items-center gap-1.5 rounded-md border border-border bg-background px-2.5 text-xs text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-50"
          >
            <RefreshCw size={12.5} className={refreshing ? 'animate-spin' : ''} />
            <span>刷新</span>
          </button>
          <button
            type="button"
            disabled={loading}
            onClick={openCreateForm}
            className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-brand px-3 text-xs font-medium text-on-brand shadow-xs transition-colors hover:bg-brand/90 disabled:opacity-50"
          >
            {formOpen && editingId === null ? <X size={13.5} /> : <Plus size={13.5} />}
            <span>{formOpen && editingId === null ? '取消新增' : '新增分享'}</span>
          </button>
        </div>
      </div>

      {/* Feedback banner (always visible near the top of the card) */}
      {error && !formOpen ? (
        <div
          role="alert"
          className="rounded-lg border border-amber-500/35 bg-amber-500/10 px-3 py-2 text-xs text-amber-700 dark:text-amber-300"
        >
          {error}
        </div>
      ) : null}
      {notice ? (
        <div className="rounded-lg border border-border bg-muted/40 px-3 py-2 text-xs text-muted-foreground">
          {notice}
        </div>
      ) : null}

      {/* Inline Create / Edit Drawer */}
      {formOpen ? (
        <div
          className="space-y-3.5 rounded-lg border border-border bg-muted/25 p-3.5"
          aria-label={editingId ? '编辑算力分享' : '新增算力分享'}
        >
          <div className="flex items-center justify-between gap-2">
            <p className="text-xs font-medium text-foreground">
              {editingId ? '编辑分享配置' : '新增算力分享'}
            </p>
            <button
              type="button"
              onClick={closeForm}
              className="inline-flex size-6 items-center justify-center rounded-md text-muted-foreground hover:bg-muted hover:text-foreground"
              aria-label="关闭表单"
            >
              <X size={13} />
            </button>
          </div>

          <div className="space-y-1">
            <label className="text-[11px] font-medium text-muted-foreground" htmlFor="compute-share-name">
              分享名称（可选）
            </label>
            <input
              id="compute-share-name"
              type="text"
              value={draftName}
              onChange={(e) => setDraftName(e.target.value)}
              placeholder="例如：给小明的 Claude / 办公室备用机（留空自动命名）"
              className="h-8 w-full rounded-md border border-border bg-background px-2.5 text-xs text-foreground outline-none focus:border-foreground/50"
            />
          </div>

          <div className="grid gap-4 md:grid-cols-2">
            <div className="space-y-2">
              <p className="text-xs font-medium text-foreground">API 渠道</p>
              {share.providers.length === 0 ? (
                <p className="text-xs text-muted-foreground">还没有配置渠道。</p>
              ) : (
                <div className="space-y-1.5">
                  {share.providers.map((provider) => (
                    <label
                      key={provider.id}
                      className="flex cursor-pointer items-start gap-2 rounded-md border border-transparent px-1.5 py-1 text-xs hover:bg-muted/50"
                    >
                      <input
                        type="checkbox"
                        className="mt-0.5"
                        checked={draftProviderIds.includes(provider.id)}
                        onChange={() =>
                          toggleDraft(draftProviderIds, provider.id, setDraftProviderIds)
                        }
                      />
                      <span className="min-w-0">
                        <span className="font-medium text-foreground">
                          {providerDisplayName(provider.id, provider.vendor)}
                        </span>
                        <span className="mt-0.5 block truncate text-[11px] text-muted-foreground">
                          {provider.id}
                          {provider.modelCount > 0 ? ` · ${provider.modelCount} 个模型` : ' · 还没有模型'}
                          {!provider.enabled ? ' · 已停用' : ''}
                        </span>
                      </span>
                    </label>
                  ))}
                </div>
              )}
            </div>

            <div className="space-y-2">
              <p className="text-xs font-medium text-foreground">ACP 引擎</p>
              {share.acpAgents.length === 0 ? (
                <p className="text-xs text-muted-foreground">本机没有检测到 ACP 引擎。</p>
              ) : (
                <div className="space-y-1.5">
                  {share.acpAgents.map((agent) => (
                    <label
                      key={agent.id}
                      className="flex cursor-pointer items-center gap-2 rounded-md border border-transparent px-1.5 py-1 text-xs hover:bg-muted/50"
                    >
                      <input
                        type="checkbox"
                        checked={draftAcpIds.includes(agent.id)}
                        onChange={() => toggleDraft(draftAcpIds, agent.id, setDraftAcpIds)}
                      />
                      <span className="text-foreground">{agent.name || agent.id}</span>
                      <span className="text-[11px] text-muted-foreground">
                        {agent.available ? '在线' : '未就绪'}
                      </span>
                    </label>
                  ))}
                </div>
              )}
            </div>
          </div>

          {error ? (
            <div
              role="alert"
              className="rounded-md border border-amber-500/35 bg-amber-500/10 px-2.5 py-2 text-xs text-amber-700 dark:text-amber-300"
            >
              {error}
            </div>
          ) : null}

          <div className="flex flex-wrap items-center justify-between gap-2 border-t border-border/70 pt-2.5">
            <span className="text-[11px] text-muted-foreground">
              {selectedCount > 0
                ? `已勾选 ${draftProviderIds.length} 个 API 渠道 · ${draftAcpIds.length} 个 ACP 引擎`
                : '请至少勾选一项要开放的渠道或引擎'}
            </span>
            <div className="flex items-center gap-2">
              <button
                type="button"
                disabled={savingForm}
                onClick={closeForm}
                className="inline-flex h-8 items-center rounded-md border border-border bg-background px-3 text-xs text-muted-foreground hover:bg-muted hover:text-foreground disabled:opacity-50"
              >
                取消
              </button>
              <button
                type="button"
                disabled={savingForm || selectedCount === 0}
                onClick={() => void submitForm()}
                className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-brand px-3 text-xs font-medium text-on-brand shadow-xs hover:bg-brand/90 disabled:opacity-50"
              >
                {savingForm ? <Loader2 size={12.5} className="animate-spin" /> : null}
                <span>{editingId ? '保存修改' : '创建并生成密钥'}</span>
              </button>
            </div>
          </div>
        </div>
      ) : null}

      {/* Share Records List */}
      {loading ? (
        <div className="flex items-center gap-2 py-2 text-xs text-muted-foreground">
          <Loader2 size={13} className="animate-spin" />
          正在读取算力分享列表…
        </div>
      ) : share.records.length === 0 ? (
        <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-dashed border-border px-3.5 py-4 text-xs text-muted-foreground">
          <span>还没有算力分享记录。点击「新增分享」，勾选要开放的渠道和 ACP 即可生成专属密钥。</span>
          {!formOpen ? (
            <button
              type="button"
              onClick={openCreateForm}
              className="shrink-0 font-medium text-foreground hover:underline"
            >
              立即新增
            </button>
          ) : null}
        </div>
      ) : (
        <ul className="space-y-2.5" aria-label="我的算力分享列表">
          {share.records.map((record) => {
            const busy = busyRecordId === record.id
            const revealed = Boolean(revealedKeys[record.id])
            const keyValue = record.key || record.keyCode
            const isDeleting = confirmDeleteId === record.id
            return (
              <li
                key={record.id}
                className={`space-y-2.5 rounded-lg border border-border bg-background/60 p-3 text-xs transition-opacity ${
                  record.enabled ? '' : 'opacity-75'
                }`}
              >
                {/* Row 1: Title, status pills, controls */}
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="flex min-w-0 flex-wrap items-center gap-1.5">
                    <span
                      className={`size-2 shrink-0 rounded-full ${
                        record.enabled ? 'bg-status-online' : 'bg-muted-foreground/40'
                      }`}
                    />
                    <span className="truncate font-medium text-foreground">{record.name}</span>
                    <span
                      className={`shrink-0 rounded-full px-1.5 py-0.5 text-[10.5px] ${
                        record.enabled
                          ? 'bg-emerald-500/12 text-emerald-600 dark:text-emerald-400'
                          : 'bg-muted text-muted-foreground'
                      }`}
                    >
                      {record.enabled ? '已启用' : '已停用'}
                    </span>
                    {record.boundPeers.length > 0 ? (
                      <span
                        title={record.boundPeers.map((p) => p.name).join('、')}
                        className="shrink-0 rounded bg-muted px-1.5 py-0.5 text-[10.5px] text-muted-foreground"
                      >
                        已接入 ·{' '}
                        {record.boundPeers.length === 1
                          ? record.boundPeers[0].name
                          : `${record.boundPeers.length} 台设备`}
                      </span>
                    ) : (
                      <span className="shrink-0 rounded bg-muted/70 px-1.5 py-0.5 text-[10.5px] text-muted-foreground">
                        待接入
                      </span>
                    )}
                  </div>

                  <div className="flex shrink-0 items-center gap-1">
                    <button
                      type="button"
                      disabled={busy}
                      onClick={() => void toggleRecordEnabled(record)}
                      className={`inline-flex h-7 items-center gap-1 rounded-md border px-2 text-[11px] transition-colors disabled:opacity-50 ${
                        record.enabled
                          ? 'border-border bg-background text-muted-foreground hover:bg-muted hover:text-foreground'
                          : 'border-emerald-500/35 bg-emerald-500/10 text-emerald-600 hover:bg-emerald-500/18 dark:text-emerald-400'
                      }`}
                    >
                      <Power size={11.5} />
                      <span>{record.enabled ? '停用' : '启用'}</span>
                    </button>
                    <button
                      type="button"
                      disabled={busy}
                      onClick={() => openEditForm(record)}
                      className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-background px-2 text-[11px] text-muted-foreground hover:bg-muted hover:text-foreground disabled:opacity-50"
                    >
                      <Pencil size={11} />
                      <span>编辑</span>
                    </button>
                    {isDeleting ? (
                      <div className="flex items-center gap-1">
                        <button
                          type="button"
                          disabled={busy}
                          onClick={() => void removeRecord(record)}
                          className="inline-flex h-7 items-center gap-1 rounded-md bg-destructive px-2 text-[11px] font-medium text-white hover:opacity-90 disabled:opacity-50"
                        >
                          {busy ? <Loader2 size={11} className="animate-spin" /> : null}
                          <span>{busy ? '删除中…' : '确认删除'}</span>
                        </button>
                        <button
                          type="button"
                          disabled={busy}
                          onClick={() => setConfirmDeleteId('')}
                          className="inline-flex h-7 items-center rounded-md border border-border px-1.5 text-[11px] text-muted-foreground hover:bg-muted"
                        >
                          取消
                        </button>
                      </div>
                    ) : (
                      <button
                        type="button"
                        disabled={busy}
                        onClick={() => setConfirmDeleteId(record.id)}
                        title="删除分享并撤销授权"
                        aria-label={`删除 ${record.name}`}
                        className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-background px-2 text-[11px] text-muted-foreground hover:border-destructive/40 hover:bg-destructive/10 hover:text-destructive disabled:opacity-50"
                      >
                        <Trash2 size={11} />
                      </button>
                    )}
                  </div>
                </div>

                {/* Row 2: Opened providers & ACP engines */}
                <div className="flex flex-wrap gap-1.5">
                  {record.providerIds.map((pid) => (
                    <span
                      key={`p-${pid}`}
                      className="inline-flex items-center rounded-md border border-border bg-card px-2 py-0.5 text-[11px] text-foreground"
                    >
                      API · {providerLabelById(pid)}
                    </span>
                  ))}
                  {record.acpIds.map((aid) => (
                    <span
                      key={`a-${aid}`}
                      className="inline-flex items-center rounded-md border border-border bg-card px-2 py-0.5 text-[11px] text-foreground"
                    >
                      ACP · {acpLabelById(aid)}
                    </span>
                  ))}
                </div>

                {/* Row 3: Per-record Key bar */}
                <div className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-border/80 bg-muted/35 px-2.5 py-1.5">
                  <div className="flex min-w-0 flex-1 items-center gap-2">
                    <span className="shrink-0 text-[11px] text-muted-foreground">密钥</span>
                    <code className="min-w-0 flex-1 truncate font-mono text-[11px] text-foreground">
                      {keyValue ? (revealed ? keyValue : maskKey(keyValue)) : '尚未生成（点击右侧生成）'}
                    </code>
                    {keyValue ? (
                      record.keyExpired ? (
                        <span className="shrink-0 rounded bg-amber-500/15 px-1.5 py-0.5 text-[10px] text-amber-600 dark:text-amber-400">
                          已过期
                        </span>
                      ) : record.keyExpiresAt ? (
                        <span className="hidden shrink-0 text-[10.5px] text-muted-foreground sm:inline">
                          有效至 {formatExpiry(record.keyExpiresAt)}
                        </span>
                      ) : null
                    ) : null}
                  </div>
                  <div className="flex shrink-0 items-center gap-1">
                    {keyValue ? (
                      <>
                        <button
                          type="button"
                          onClick={() =>
                            setRevealedKeys((prev) => ({
                              ...prev,
                              [record.id]: !prev[record.id],
                            }))
                          }
                          title={revealed ? '隐藏密钥' : '显示完整密钥'}
                          aria-label={revealed ? '隐藏密钥' : '显示完整密钥'}
                          className="inline-flex size-6 items-center justify-center rounded border border-border bg-background text-muted-foreground hover:bg-muted hover:text-foreground"
                        >
                          {revealed ? <EyeOff size={11.5} /> : <Eye size={11.5} />}
                        </button>
                        <button
                          type="button"
                          onClick={() => void copyRecordKey(record)}
                          className="inline-flex h-6 items-center gap-1 rounded border border-border bg-background px-2 text-[11px] text-foreground hover:bg-muted"
                        >
                          {copiedId === record.id ? <Check size={11.5} /> : <Copy size={11.5} />}
                          <span>{copiedId === record.id ? '已复制' : '复制'}</span>
                        </button>
                      </>
                    ) : null}
                    <button
                      type="button"
                      disabled={busy}
                      onClick={() => void rotateKey(record)}
                      title="重新生成一次性接入密钥（不影响已接入设备）"
                      className="inline-flex h-6 items-center gap-1 rounded border border-border bg-background px-2 text-[11px] text-muted-foreground hover:bg-muted hover:text-foreground disabled:opacity-50"
                    >
                      <RotateCw size={11} className={busy ? 'animate-spin' : ''} />
                      <span>{keyValue ? '刷新密钥' : '生成密钥'}</span>
                    </button>
                  </div>
                </div>
              </li>
            )
          })}
        </ul>
      )}

      {/* Consumer section: Add other people's compute */}
      <div className="space-y-2.5 border-t border-border pt-3.5">
        <p className="text-xs font-medium text-foreground">添加别人的算力</p>
        <div className="flex flex-col gap-2 sm:flex-row">
          <input
            value={incoming}
            onChange={(event) => setIncoming(event.target.value)}
            placeholder="粘贴对方发来的密钥或 astmora:// 链接"
            className="h-8 min-w-0 flex-1 rounded-md border border-border bg-background px-2.5 text-xs"
          />
          <button
            type="button"
            disabled={addingPeer}
            onClick={() => void addPeer()}
            className="inline-flex h-8 items-center justify-center rounded-lg bg-brand px-3 text-xs font-medium text-on-brand shadow-xs hover:bg-brand/90 disabled:opacity-50"
          >
            {addingPeer ? '添加中…' : '添加共享设备'}
          </button>
        </div>

        {share.peers.length > 0 ? (
          <div className="space-y-2 pt-1">
            <p className="text-[11px] font-medium text-muted-foreground">
              已接入的共享算力（{share.peers.length}）
            </p>
            <ul className="space-y-2">
              {share.peers.map((peer) => (
                <li
                  key={peer.nodeId}
                  className="space-y-1.5 rounded-lg border border-border bg-muted/30 px-3 py-2.5 text-xs"
                >
                  <div className="flex items-center justify-between gap-2">
                    <div className="flex min-w-0 items-center gap-2">
                      <span
                        className={`size-2 shrink-0 rounded-full ${
                          peer.online ? 'bg-status-online' : 'bg-muted-foreground/40'
                        }`}
                      />
                      <span className="truncate font-medium text-foreground">{peer.name}</span>
                      <span className="shrink-0 rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">
                        {peer.online ? '在线' : '离线'}
                      </span>
                      <span className="shrink-0 rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">
                        {peer.computeOnly ? '外部共享' : '同账号组网'}
                      </span>
                    </div>
                    {peer.grantId ? (
                      <button
                        type="button"
                        disabled={removingGrantId === peer.grantId}
                        onClick={() => void removePeer(peer)}
                        className="inline-flex h-6 shrink-0 items-center gap-1 rounded-md px-2 text-[11px] text-muted-foreground hover:bg-destructive/10 hover:text-destructive disabled:opacity-50"
                      >
                        <Trash2 size={11} />
                        <span>{removingGrantId === peer.grantId ? '移除中…' : '移除'}</span>
                      </button>
                    ) : null}
                  </div>
                  {!peer.online ? (
                    <p className="text-[11px] text-muted-foreground">
                      设备离线，上线后自动同步对方开放的 API 渠道和 ACP 引擎。
                    </p>
                  ) : peer.providers.length === 0 && peer.acpAgents.length === 0 ? (
                    <p className="text-[11px] text-muted-foreground">
                      对方当前未启用或未勾选开放任何 API 渠道或 ACP 引擎。
                    </p>
                  ) : (
                    <div className="flex flex-wrap gap-1.5 pt-0.5">
                      {peer.providers.map((prov) => (
                        <span
                          key={`prov-${prov.id}`}
                          className="inline-flex items-center rounded-md border border-border bg-background px-2 py-0.5 text-[11px] text-foreground"
                        >
                          API · {providerDisplayName(prov.id, prov.vendor)}
                          {prov.modelCount > 0 ? ` (${prov.modelCount} 模型)` : ''}
                        </span>
                      ))}
                      {peer.acpAgents.map((agent) => (
                        <span
                          key={`acp-${agent.id}`}
                          className="inline-flex items-center rounded-md border border-border bg-background px-2 py-0.5 text-[11px] text-foreground"
                        >
                          ACP · {agent.name}
                          {agent.available ? ' (在线)' : ' (未就绪)'}
                        </span>
                      ))}
                    </div>
                  )}
                </li>
              ))}
            </ul>
          </div>
        ) : null}
      </div>
    </section>
  )
}
