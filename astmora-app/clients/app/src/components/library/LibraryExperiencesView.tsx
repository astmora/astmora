import { Select } from '@/components/ui/select'
import {
  CheckCircle2,
  FolderOpen,
  Lightbulb,
  Pencil,
  Plus,
  RefreshCw,
  Save,
  Search,
  Sparkles,
  Trash2,
  Wrench,
  X,
} from 'lucide-react'
import { Link } from '@tanstack/react-router'
import { useCallback, useEffect, useState } from 'react'
import ReactMarkdown from 'react-markdown'
import remarkGfm from 'remark-gfm'

import {
  deleteExperience,
  fetchExperiences,
  recallExperiences,
  upsertExperience,
  type ExperienceCard,
  type ExperienceHit,
} from './api'

type Props = {
  refreshKey: number
  onChanged: () => void
  onNotify: (tone: 'ok' | 'err', text: string) => void
}

const EXPERIENCE_TEMPLATE = `## 触发场景 / 症状
描述在什么项目/Skill/报错下会遇到该问题（本节将作为主语义向量索引）。

## 根因
简述核心原因。

## 解决做法 / 避坑要点
写清可直接复用的命令、参数或规避步骤。

## 验证记录
- 已验证通过的版本或环境。`

const KIND_LABELS: Record<string, string> = {
  pitfall: '避坑 pitfall',
  debug: '排障 debug',
  playbook: '套路 playbook',
  tuning: '调优 tuning',
}

const STATUS_STYLE: Record<string, string> = {
  verified: 'bg-emerald-500/15 text-emerald-600 dark:text-emerald-400',
  draft: 'bg-amber-500/15 text-amber-600 dark:text-amber-400',
  deprecated: 'bg-muted text-muted-foreground line-through',
}

function splitCsv(raw: string): string[] {
  return raw
    .split(/[,，\s]+/)
    .map((s) => s.trim().replace(/^#/, ''))
    .filter(Boolean)
}

export function LibraryExperiencesView({ refreshKey, onChanged, onNotify }: Props) {
  const [items, setItems] = useState<ExperienceCard[]>([])
  const [knownProjects, setKnownProjects] = useState<string[]>([])
  const [knownSkills, setKnownSkills] = useState<string[]>([])
  const [loading, setLoading] = useState(false)

  // Multi-dimensional filters
  const [projectFilter, setProjectFilter] = useState('')
  const [skillFilter, setSkillFilter] = useState('')
  const [kindFilter, setKindFilter] = useState('')
  const [statusFilter, setStatusFilter] = useState('')

  // Precision Recall tester
  const [recallQuery, setRecallQuery] = useState('')
  const [recallHits, setRecallHits] = useState<ExperienceHit[] | null>(null)
  const [recalling, setRecalling] = useState(false)

  // Selected card viewer / editor modal
  const [selected, setSelected] = useState<ExperienceCard | null>(null)
  const [editing, setEditing] = useState(false)
  const [saving, setSaving] = useState(false)

  const [formId, setFormId] = useState<string | undefined>(undefined)
  const [formTitle, setFormTitle] = useState('')
  const [formKind, setFormKind] = useState('pitfall')
  const [formStatus, setFormStatus] = useState('verified')
  const [formLoad, setFormLoad] = useState('auto')
  const [formProjects, setFormProjects] = useState('')
  const [formSkills, setFormSkills] = useState('')
  const [formAgents, setFormAgents] = useState('')
  const [formDevices, setFormDevices] = useState('')
  const [formTags, setFormTags] = useState('')
  const [formPriority, setFormPriority] = useState(70)
  const [formBody, setFormBody] = useState(EXPERIENCE_TEMPLATE)

  const loadList = useCallback(async () => {
    setLoading(true)
    try {
      const list = await fetchExperiences({
        project: projectFilter || undefined,
        skill: skillFilter || undefined,
        kind: kindFilter || undefined,
        status: statusFilter || undefined,
      })
      setItems(list)
      setKnownProjects((prev) => {
        const merged = new Set(
          !projectFilter && !skillFilter && !kindFilter && !statusFilter ? [] : prev,
        )
        for (const c of list) {
          for (const p of c.projects) merged.add(p)
        }
        return Array.from(merged).sort()
      })
      setKnownSkills((prev) => {
        const merged = new Set(
          !projectFilter && !skillFilter && !kindFilter && !statusFilter ? [] : prev,
        )
        for (const c of list) {
          for (const s of c.skills) merged.add(s)
        }
        return Array.from(merged).sort()
      })
    } catch (e) {
      onNotify('err', `加载实战经验失败：${(e as Error).message}`)
    } finally {
      setLoading(false)
    }
  }, [projectFilter, skillFilter, kindFilter, statusFilter, onNotify])

  useEffect(() => {
    void loadList()
  }, [loadList, refreshKey])

  const openCreate = () => {
    setFormId(undefined)
    setFormTitle('')
    setFormKind('pitfall')
    setFormStatus('verified')
    setFormLoad('auto')
    setFormProjects(projectFilter)
    setFormSkills(skillFilter)
    setFormAgents('')
    setFormDevices('')
    setFormTags('')
    setFormPriority(70)
    setFormBody(EXPERIENCE_TEMPLATE)
    setSelected(null)
    setEditing(true)
  }

  const openEdit = (card: ExperienceCard) => {
    setFormId(card.id)
    setFormTitle(card.title)
    setFormKind(card.kind)
    setFormStatus(card.status)
    setFormLoad(card.load)
    setFormProjects(card.projects.join(', '))
    setFormSkills(card.skills.join(', '))
    setFormAgents(card.agents.join(', '))
    setFormDevices(card.devices.join(', '))
    setFormTags(card.tags.join(', '))
    setFormPriority(card.priority)
    setFormBody(card.body_markdown)
    setEditing(true)
  }

  const handleSave = async () => {
    if (!formTitle.trim() || !formBody.trim()) {
      onNotify('err', '请填写经验标题和正文内容')
      return
    }
    setSaving(true)
    try {
      const saved = await upsertExperience({
        id: formId,
        title: formTitle.trim(),
        kind: formKind,
        status: formStatus,
        load: formLoad,
        projects: splitCsv(formProjects),
        skills: splitCsv(formSkills),
        agents: splitCsv(formAgents),
        devices: splitCsv(formDevices),
        tags: splitCsv(formTags),
        priority: formPriority,
        body_markdown: formBody,
      })
      setEditing(false)
      setSelected(saved)
      onChanged()
      void loadList()
      onNotify('ok', `已保存经验卡「${saved.title}」并更新问题侧向量索引`)
    } catch (e) {
      onNotify('err', `保存失败：${(e as Error).message}`)
    } finally {
      setSaving(false)
    }
  }

  const handleDelete = async (card: ExperienceCard) => {
    if (!window.confirm(`确定删除经验卡「${card.title}」及其磁盘 .md 文件？`)) return
    try {
      await deleteExperience(card.id)
      if (selected?.id === card.id) setSelected(null)
      onChanged()
      void loadList()
      onNotify('ok', `已删除经验卡「${card.title}」`)
    } catch (e) {
      onNotify('err', `删除失败：${(e as Error).message}`)
    }
  }

  const handleRecallTest = async () => {
    const q = recallQuery.trim()
    if (!q && !projectFilter && !skillFilter) {
      setRecallHits(null)
      return
    }
    setRecalling(true)
    try {
      const hits = await recallExperiences({
        query: q || undefined,
        project: projectFilter || undefined,
        skills: skillFilter ? [skillFilter] : [],
        load_mode: q ? undefined : 'always',
        limit: 5,
      })
      setRecallHits(hits)
    } catch (e) {
      onNotify('err', `经验召回测试失败：${(e as Error).message}`)
    } finally {
      setRecalling(false)
    }
  }

  return (
    <div className="flex h-full min-h-0 flex-1 flex-col bg-background">
      {/* Header Toolbar */}
      <div className="shrink-0 border-b border-border bg-panel/40 px-6 py-4">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div>
            <div className="flex items-center gap-2">
              <Lightbulb className="size-4 text-[var(--brand-bright)]" />
              <h1 className="text-lg font-semibold text-foreground">实战经验 & 避坑库</h1>
              <span className="rounded-full bg-muted px-2 py-0.5 text-[11px] text-muted-foreground">
                {items.length} 张经验卡
              </span>
            </div>
            <p className="mt-0.5 text-xs text-muted-foreground">
              正交多维绑定（项目 × Skill × 智能体 × 设备），按「触发场景/症状」建 2560 维语义向量，Skill 激活与工具报错时自动精准弹出。
            </p>
          </div>
          <div className="flex flex-wrap items-center gap-2">
            <Link
              to="/files"
              search={{
                path: projectFilter
                  ? `projects/${projectFilter}/.astmora/experiences`
                  : '_ai/experiences',
                client: '',
              }}
              className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-border bg-background px-3 text-xs text-foreground hover:bg-muted"
            >
              <FolderOpen className="size-3.5 text-muted-foreground" />
              <span>打开 .md 目录</span>
            </Link>
            <button
              type="button"
              onClick={() => void loadList()}
              className="inline-flex size-8 items-center justify-center rounded-lg border border-border bg-background text-muted-foreground hover:text-foreground"
            >
              <RefreshCw className={`size-3.5 ${loading ? 'animate-spin' : ''}`} />
            </button>
            <button
              type="button"
              onClick={openCreate}
              className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-[var(--brand)] px-3 text-xs font-medium text-white hover:opacity-90"
            >
              <Plus className="size-3.5" />
              <span>新建经验卡</span>
            </button>
          </div>
        </div>

        {/* Multi-Dimensional Filter + Live Recall Tester */}
        <div className="mt-3.5 flex flex-wrap items-center gap-2 text-xs">
          <div className="flex h-8 min-w-[220px] flex-1 items-center rounded-lg border border-border bg-background px-2.5">
            <Search className="mr-1.5 size-3.5 text-muted-foreground" />
            <input
              value={recallQuery}
              onChange={(e) => {
                setRecallQuery(e.target.value)
                if (!e.target.value.trim()) setRecallHits(null)
              }}
              onKeyDown={(e) => {
                if (e.key === 'Enter') void handleRecallTest()
              }}
              placeholder="输入报错或场景，回车测试精准召回（带硬过滤与拒答门禁）..."
              className="w-full bg-transparent text-foreground outline-none placeholder:text-muted-foreground"
            />
            <button
              type="button"
              disabled={recalling}
              onClick={() => void handleRecallTest()}
              className="ml-1.5 inline-flex shrink-0 items-center gap-1 rounded bg-[var(--brand)]/15 px-2 py-0.5 text-[11px] font-medium text-[var(--brand-bright)] hover:bg-[var(--brand)]/25"
            >
              <Sparkles className="size-3" />
              <span>{recalling ? '召回中' : '模拟召回'}</span>
            </button>
          </div>

          <Select
            value={projectFilter}
            onChange={(e) => setProjectFilter(e.target.value)}
            className="h-8 rounded-lg border border-border bg-background px-2.5 text-xs text-foreground outline-none"
          >
            <option value="">全部项目</option>
            {knownProjects.map((p) => (
              <option key={p} value={p}>
                项目: {p}
              </option>
            ))}
          </Select>

          <Select
            value={skillFilter}
            onChange={(e) => setSkillFilter(e.target.value)}
            className="h-8 rounded-lg border border-border bg-background px-2.5 text-xs text-foreground outline-none"
          >
            <option value="">全部 Skill</option>
            {knownSkills.map((s) => (
              <option key={s} value={s}>
                Skill: {s}
              </option>
            ))}
          </Select>

          <Select
            value={kindFilter}
            onChange={(e) => setKindFilter(e.target.value)}
            className="h-8 rounded-lg border border-border bg-background px-2.5 text-xs text-foreground outline-none"
          >
            <option value="">全部类型</option>
            <option value="pitfall">避坑 pitfall</option>
            <option value="debug">排障 debug</option>
            <option value="playbook">套路 playbook</option>
            <option value="tuning">调优 tuning</option>
          </Select>

          <Select
            value={statusFilter}
            onChange={(e) => setStatusFilter(e.target.value)}
            className="h-8 rounded-lg border border-border bg-background px-2.5 text-xs text-foreground outline-none"
          >
            <option value="">全部状态</option>
            <option value="verified">已验证 verified</option>
            <option value="draft">草稿 draft</option>
            <option value="deprecated">已过时 deprecated</option>
          </Select>
        </div>
      </div>

      {/* Main Content */}
      <div className="flex min-h-0 flex-1 overflow-hidden">
        {/* Left List + Recall Panel */}
        <div className="flex-1 overflow-y-auto p-6">
          {recallHits !== null && (
            <div className="mb-5 rounded-2xl border border-[var(--brand)]/35 bg-card p-4 text-xs">
              <div className="mb-2.5 flex items-center justify-between">
                <div className="flex items-center gap-2 font-semibold text-foreground">
                  <Sparkles className="size-3.5 text-[var(--brand-bright)]" />
                  <span>
                    模拟召回结果（{recallHits.length} 条命中
                    {projectFilter ? ` · 项目=${projectFilter}` : ''}
                    {skillFilter ? ` · Skill=${skillFilter}` : ''}）
                  </span>
                </div>
                <button
                  type="button"
                  onClick={() => setRecallHits(null)}
                  className="text-muted-foreground hover:text-foreground"
                >
                  关闭
                </button>
              </div>
              {recallHits.length === 0 ? (
                <div className="py-3 text-center text-muted-foreground">
                  未触发命中（拒答门禁生效或无匹配当前项目/Skill 维度的经验，0 噪声注入）
                </div>
              ) : (
                <div className="space-y-2">
                  {recallHits.map((h) => (
                    <button
                      key={h.card.id}
                      type="button"
                      onClick={() => {
                        setSelected(h.card)
                        setEditing(false)
                      }}
                      className="flex w-full flex-col rounded-xl border border-border bg-background px-3.5 py-2.5 text-left transition hover:border-[var(--brand)]/40"
                    >
                      <div className="flex flex-wrap items-center gap-1.5">
                        <span className="rounded-full bg-[var(--brand)]/15 px-2 py-0.5 text-[10.5px] font-medium text-[var(--brand-bright)]">
                          {h.specificity_label}
                        </span>
                        <span className="font-medium text-foreground">{h.card.title}</span>
                        <span className="ml-auto font-mono text-[10.5px] text-muted-foreground">
                          {h.match_reason} · {h.score.toFixed(3)}
                        </span>
                      </div>
                      {h.card.solution_brief && (
                        <div className="mt-1 line-clamp-2 text-[11.5px] text-muted-foreground">
                          {h.card.solution_brief}
                        </div>
                      )}
                    </button>
                  ))}
                </div>
              )}
            </div>
          )}

          {items.length === 0 ? (
            <div className="flex h-64 flex-col items-center justify-center rounded-2xl border border-dashed border-border text-center">
              <Lightbulb className="mb-2 size-8 text-muted-foreground/50" />
              <p className="text-sm font-medium text-foreground">暂无匹配的实战经验卡</p>
              <p className="mt-1 text-xs text-muted-foreground">
                点击右上角「新建经验卡」记录项目避坑、Skill 交叉经验或排障套路。
              </p>
            </div>
          ) : (
            <div className="grid grid-cols-1 gap-3.5 lg:grid-cols-2">
              {items.map((card) => {
                const isCross = card.projects.length > 0 && card.skills.length > 0
                return (
                  <div
                    key={card.id}
                    onClick={() => {
                      setSelected(card)
                      setEditing(false)
                    }}
                    className={`cursor-pointer rounded-2xl border bg-card p-4 text-xs transition ${
                      selected?.id === card.id
                        ? 'border-[var(--brand)] ring-1 ring-[var(--brand)]/30'
                        : 'border-border hover:border-foreground/25'
                    }`}
                  >
                    <div className="mb-2 flex flex-wrap items-center gap-1.5">
                      <span
                        className={`rounded-full px-2 py-0.5 text-[10.5px] font-medium ${
                          STATUS_STYLE[card.status] ?? 'bg-muted text-muted-foreground'
                        }`}
                      >
                        {card.status === 'verified' ? '✓ 已验证' : card.status}
                      </span>
                      <span className="rounded bg-panel px-1.5 py-0.5 font-mono text-[10.5px] text-muted-foreground">
                        {KIND_LABELS[card.kind] ?? card.kind}
                      </span>
                      {card.load === 'always' && (
                        <span className="rounded bg-amber-500/15 px-1.5 py-0.5 text-[10.5px] font-medium text-amber-600 dark:text-amber-400">
                          激活必带
                        </span>
                      )}
                      {isCross && (
                        <span className="rounded bg-[var(--brand)]/15 px-1.5 py-0.5 text-[10.5px] font-medium text-[var(--brand-bright)]">
                          项目×Skill
                        </span>
                      )}
                      <span className="ml-auto text-[10.5px] text-muted-foreground">
                        复用 {card.hits} 次
                      </span>
                    </div>

                    <div className="text-[14px] font-semibold text-foreground">{card.title}</div>
                    {card.trigger_text && (
                      <div className="mt-1 line-clamp-2 text-[11.5px] text-muted-foreground">
                        触发：{card.trigger_text}
                      </div>
                    )}
                    {card.solution_brief && (
                      <div className="mt-1.5 line-clamp-2 rounded-lg bg-panel/70 px-2.5 py-1.5 text-[11.5px] text-foreground/90">
                        {card.solution_brief}
                      </div>
                    )}

                    <div className="mt-2.5 flex flex-wrap items-center gap-1.5">
                      {card.projects.map((p) => (
                        <span
                          key={`p-${p}`}
                          className="rounded-md bg-sky-500/10 px-1.5 py-0.5 font-mono text-[10.5px] text-sky-600 dark:text-sky-400"
                        >
                          proj:{p}
                        </span>
                      ))}
                      {card.skills.map((s) => (
                        <span
                          key={`s-${s}`}
                          className="rounded-md bg-emerald-500/10 px-1.5 py-0.5 font-mono text-[10.5px] text-emerald-600 dark:text-emerald-400"
                        >
                          skill:{s}
                        </span>
                      ))}
                      {card.tags.map((t) => (
                        <span
                          key={`t-${t}`}
                          className="rounded-md bg-muted px-1.5 py-0.5 text-[10.5px] text-muted-foreground"
                        >
                          #{t}
                        </span>
                      ))}
                    </div>
                  </div>
                )
              })}
            </div>
          )}
        </div>

        {/* Right Detail / Editor Drawer */}
        {(selected || editing) && (
          <div className="flex w-full max-w-xl shrink-0 flex-col border-l border-border bg-panel/30">
            <div className="flex items-center justify-between border-b border-border px-4 py-3">
              <div className="flex items-center gap-2 text-xs font-semibold text-foreground">
                <Wrench className="size-3.5 text-[var(--brand-bright)]" />
                <span>{editing ? (formId ? '编辑经验卡' : '新建经验卡') : selected?.title}</span>
              </div>
              <div className="flex items-center gap-1.5">
                {!editing && selected && (
                  <>
                    <button
                      type="button"
                      onClick={() => openEdit(selected)}
                      className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-background px-2.5 text-xs text-foreground hover:bg-muted"
                    >
                      <Pencil className="size-3" />
                      <span>编辑</span>
                    </button>
                    <button
                      type="button"
                      onClick={() => void handleDelete(selected)}
                      className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground hover:bg-muted hover:text-destructive"
                    >
                      <Trash2 className="size-3.5" />
                    </button>
                  </>
                )}
                <button
                  type="button"
                  onClick={() => {
                    setEditing(false)
                    setSelected(null)
                  }}
                  className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground hover:bg-muted hover:text-foreground"
                >
                  <X className="size-4" />
                </button>
              </div>
            </div>

            {editing ? (
              <div className="flex-1 space-y-3 overflow-y-auto p-4 text-xs">
                <div>
                  <label className="mb-1 block text-muted-foreground">标题</label>
                  <input
                    value={formTitle}
                    onChange={(e) => setFormTitle(e.target.value)}
                    placeholder="例如：生产构建前必须执行全量回归测试"
                    className="w-full rounded-lg border border-border bg-background px-3 py-1.5 text-foreground outline-none"
                  />
                </div>
                <div className="grid grid-cols-3 gap-2">
                  <div>
                    <label className="mb-1 block text-muted-foreground">性质</label>
                    <Select
                      value={formKind}
                      onChange={(e) => setFormKind(e.target.value)}
                      className="h-8 w-full rounded-lg border border-border bg-background px-2 text-xs text-foreground outline-none"
                    >
                      <option value="pitfall">避坑 pitfall</option>
                      <option value="debug">排障 debug</option>
                      <option value="playbook">套路 playbook</option>
                      <option value="tuning">调优 tuning</option>
                    </Select>
                  </div>
                  <div>
                    <label className="mb-1 block text-muted-foreground">验证状态</label>
                    <Select
                      value={formStatus}
                      onChange={(e) => setFormStatus(e.target.value)}
                      className="h-8 w-full rounded-lg border border-border bg-background px-2 text-xs text-foreground outline-none"
                    >
                      <option value="verified">已验证 verified</option>
                      <option value="draft">待验证 draft</option>
                      <option value="deprecated">已过时 deprecated</option>
                    </Select>
                  </div>
                  <div>
                    <label className="mb-1 block text-muted-foreground">加载策略</label>
                    <Select
                      value={formLoad}
                      onChange={(e) => setFormLoad(e.target.value)}
                      className="h-8 w-full rounded-lg border border-border bg-background px-2 text-xs text-foreground outline-none"
                    >
                      <option value="auto">auto 语义按需</option>
                      <option value="always">always 激活必带</option>
                      <option value="on_demand">on_demand 仅搜索</option>
                    </Select>
                  </div>
                </div>

                <div className="grid grid-cols-2 gap-2">
                  <div>
                    <label className="mb-1 block text-muted-foreground">
                      绑定项目（逗号分隔，空=通用）
                    </label>
                    <input
                      value={formProjects}
                      onChange={(e) => setFormProjects(e.target.value)}
                      placeholder="astmora"
                      className="w-full rounded-lg border border-border bg-background px-2.5 py-1.5 font-mono text-foreground outline-none"
                    />
                  </div>
                  <div>
                    <label className="mb-1 block text-muted-foreground">
                      绑定 Skill / 工具（逗号分隔，空=不限）
                    </label>
                    <input
                      value={formSkills}
                      onChange={(e) => setFormSkills(e.target.value)}
                      placeholder="astmora-releases, cargo"
                      className="w-full rounded-lg border border-border bg-background px-2.5 py-1.5 font-mono text-foreground outline-none"
                    />
                  </div>
                </div>

                <div className="grid grid-cols-3 gap-2">
                  <div>
                    <label className="mb-1 block text-muted-foreground">标签（逗号分隔）</label>
                    <input
                      value={formTags}
                      onChange={(e) => setFormTags(e.target.value)}
                      placeholder="发布, windows"
                      className="w-full rounded-lg border border-border bg-background px-2.5 py-1.5 text-foreground outline-none"
                    />
                  </div>
                  <div>
                    <label className="mb-1 block text-muted-foreground">绑定智能体（可选）</label>
                    <input
                      value={formAgents}
                      onChange={(e) => setFormAgents(e.target.value)}
                      placeholder="software-lead"
                      className="w-full rounded-lg border border-border bg-background px-2.5 py-1.5 font-mono text-foreground outline-none"
                    />
                  </div>
                  <div>
                    <label className="mb-1 block text-muted-foreground">优先级 (0-100)</label>
                    <input
                      type="number"
                      min={0}
                      max={100}
                      value={formPriority}
                      onChange={(e) => setFormPriority(Number(e.target.value) || 50)}
                      className="w-full rounded-lg border border-border bg-background px-2.5 py-1.5 text-foreground outline-none"
                    />
                  </div>
                </div>

                <div>
                  <label className="mb-1 block text-muted-foreground">
                    四段式 Markdown 正文（触发场景将作为问题侧主向量）
                  </label>
                  <textarea
                    rows={12}
                    value={formBody}
                    onChange={(e) => setFormBody(e.target.value)}
                    className="w-full rounded-lg border border-border bg-background p-3 font-mono text-xs leading-relaxed text-foreground outline-none"
                  />
                </div>

                <div className="flex justify-end gap-2 pt-2">
                  <button
                    type="button"
                    onClick={() => setEditing(false)}
                    className="rounded-lg border border-border px-3 py-1.5 text-muted-foreground hover:text-foreground"
                  >
                    取消
                  </button>
                  <button
                    type="button"
                    disabled={saving}
                    onClick={() => void handleSave()}
                    className="inline-flex items-center gap-1.5 rounded-lg bg-[var(--brand)] px-4 py-1.5 font-medium text-white hover:opacity-90 disabled:opacity-50"
                  >
                    <Save className="size-3.5" />
                    <span>{saving ? '保存中...' : '保存并建向量索引'}</span>
                  </button>
                </div>
              </div>
            ) : (
              selected && (
                <div className="flex-1 overflow-y-auto p-5">
                  <div className="mb-4 flex flex-wrap items-center gap-1.5 text-[11px]">
                    <span className="inline-flex items-center gap-1 rounded-full bg-emerald-500/15 px-2 py-0.5 text-emerald-600 dark:text-emerald-400">
                      <CheckCircle2 className="size-3" />
                      {selected.status}
                    </span>
                    <span className="rounded bg-panel px-2 py-0.5 font-mono text-muted-foreground">
                      vault/{selected.rel_path}
                    </span>
                    <span className="rounded bg-panel px-2 py-0.5 text-muted-foreground">
                      load: {selected.load} · priority: {selected.priority}
                    </span>
                  </div>
                  <article className="library-prose text-[13.5px]">
                    <ReactMarkdown remarkPlugins={[remarkGfm]}>
                      {selected.body_markdown}
                    </ReactMarkdown>
                  </article>
                </div>
              )
            )}
          </div>
        )}
      </div>
    </div>
  )
}
