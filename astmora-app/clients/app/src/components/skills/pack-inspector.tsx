import { useQuery } from '@tanstack/react-query'
import {
  Blocks,
  BookOpen,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  FileCode2,
  GitFork,
  Layers,
  ShieldCheck,
  Wrench,
  Zap,
} from 'lucide-react'
import { useEffect, useMemo, useState, type ReactNode } from 'react'

import { readCapabilityPack, type CapabilityPackSkill } from '@/api'
import { MarkdownDoc, MarkdownDocSection } from '@/components/markdown-doc'
import { categoryLabel } from '@/lib/categories'

import { basenameOf, messageOf, type PackDetailTab } from './utils'

export function PackInspector({
  packId,
  onBack,
  headerActions,
}: {
  packId: string
  onBack: () => void
  headerActions?: ReactNode
}) {
  const [innerTab, setInnerTab] = useState<PackDetailTab>('skills')
  const [expandedSkill, setExpandedSkill] = useState<string>('')
  const detailQuery = useQuery({
    queryKey: ['capability-pack', packId],
    queryFn: () => readCapabilityPack(packId),
    refetchOnWindowFocus: false,
  })
  const pack = detailQuery.data

  useEffect(() => {
    setInnerTab('skills')
    setExpandedSkill('')
  }, [packId])

  const { mainSkillDocs, forkSkillDocs, otherSkillDocs } = useMemo(() => {
    if (!pack) return { mainSkillDocs: [], forkSkillDocs: [], otherSkillDocs: [] }
    const byId = new Map(pack.skills.map((s) => [s.id, s]))
    const seen = new Set<string>()
    const mainSkillDocs: CapabilityPackSkill[] = []
    for (const id of pack.mainSkills) {
      const found = byId.get(id)
      if (found) {
        mainSkillDocs.push(found)
        seen.add(id)
      }
    }
    const forkSkillDocs: CapabilityPackSkill[] = []
    for (const id of pack.forkSkills) {
      const found = byId.get(id)
      if (found) {
        forkSkillDocs.push(found)
        seen.add(id)
      }
    }
    const otherSkillDocs = pack.skills.filter((s) => !seen.has(s.id))
    return { mainSkillDocs, forkSkillDocs, otherSkillDocs }
  }, [pack])

  const renderSkillCards = (label: string, tone: 'main' | 'fork' | 'other', list: CapabilityPackSkill[]) => {
    if (list.length === 0) return null
    return (
      <section className="space-y-2">
        <div className="flex items-center gap-1.5 text-xs font-medium text-muted-foreground">
          {tone === 'main' ? (
            <Zap size={12} className="text-amber-500" />
          ) : tone === 'fork' ? (
            <GitFork size={12} className="text-sky-500" />
          ) : (
            <Layers size={12} />
          )}
          <span>{label}</span>
          <span className="tabular-nums opacity-75">· {list.length}</span>
        </div>
        <div className="divide-y divide-border overflow-hidden rounded-lg border border-border bg-card">
          {list.map((skill) => {
            const open = expandedSkill === skill.id
            return (
              <div key={skill.id}>
                <button
                  type="button"
                  onClick={() => setExpandedSkill(open ? '' : skill.id)}
                  className="flex w-full items-start gap-2.5 px-3 py-2.5 text-left transition-colors hover:bg-muted/40"
                >
                  {open ? (
                    <ChevronDown size={14} className="mt-0.5 shrink-0 text-muted-foreground" />
                  ) : (
                    <ChevronRight size={14} className="mt-0.5 shrink-0 text-muted-foreground" />
                  )}
                  <div className="min-w-0 flex-1">
                    <div className="flex flex-wrap items-center gap-1.5">
                      <span className="font-mono text-xs font-medium text-foreground">{skill.id}</span>
                      {skill.name && skill.name !== skill.id && (
                        <span className="text-xs text-muted-foreground">{skill.name}</span>
                      )}
                    </div>
                    {skill.description && (
                      <p className="mt-0.5 text-xs leading-5 text-muted-foreground">{skill.description}</p>
                    )}
                  </div>
                </button>
                {open && (
                  <div className="border-t border-border bg-muted/20 px-3.5 py-3">
                    {skill.tools.length > 0 && (
                      <div className="mb-2 flex flex-wrap gap-1">
                        {skill.tools.map((t) => (
                          <span
                            key={t}
                            className="rounded border border-border bg-background px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground"
                          >
                            {t}
                          </span>
                        ))}
                      </div>
                    )}
                    <div className="rounded-md border border-border/70 bg-background/60 p-3">
                      <MarkdownDoc
                        content={skill.body || ''}
                        emptyText="(空 SKILL.md)"
                        compact
                        maxHeightClass="max-h-96"
                      />
                    </div>
                  </div>
                )}
              </div>
            )
          })}
        </div>
      </section>
    )
  }

  return (
    <article className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden" aria-label="能力包详情">
      <div className="flex h-11 shrink-0 items-center gap-2 border-b border-border px-3 md:px-4">
        <button
          type="button"
          className="inline-flex shrink-0 items-center gap-1 whitespace-nowrap rounded-md px-1.5 py-1 text-xs text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
          onClick={onBack}
        >
          <ChevronLeft size={14} strokeWidth={1.5} />
          返回
        </button>
        <h2 className="min-w-0 truncate text-sm font-medium text-foreground">{pack?.name || packId}</h2>
        <span className="shrink-0 whitespace-nowrap rounded bg-muted px-1.5 py-0.5 font-mono text-[11px] text-muted-foreground">
          {packId}
        </span>
        <div className="ms-auto flex shrink-0 items-center gap-1.5">
          {pack && !headerActions && (
            <span className="rounded bg-muted px-1.5 py-0.5 text-[11px] text-muted-foreground">
              {categoryLabel(pack.category)} · {pack.source === 'core' ? '内核' : '业务'} · v{pack.version}
            </span>
          )}
          {headerActions}
        </div>
      </div>

      <div className="min-h-0 flex-1 overflow-y-auto px-4 py-4 md:px-5">
        {detailQuery.isLoading && <p className="text-sm text-muted-foreground">正在读取能力包详情…</p>}
        {detailQuery.isError && (
          <p className="text-sm text-destructive" role="alert">
            {messageOf(detailQuery.error, '这份能力包没有读到')}
          </p>
        )}
        {pack && (
          <div className="space-y-4">
            <div className="flex flex-wrap items-center gap-1.5 text-[11px] text-muted-foreground">
              <span className="rounded bg-muted px-1.5 py-0.5">{categoryLabel(pack.category)}</span>
              <span className="rounded bg-muted px-1.5 py-0.5">
                {pack.source === 'core' ? '内核' : '业务'}
              </span>
              <span className="rounded bg-muted px-1.5 py-0.5 font-mono">v{pack.version}</span>
              <span className="rounded bg-muted px-1.5 py-0.5 tabular-nums">
                {pack.skills.length} 插件组合
              </span>
            </div>
            {pack.description && (
              <p className="text-[13px] leading-6 text-foreground/90">{pack.description}</p>
            )}

            <div className="flex flex-wrap gap-3 rounded-lg border border-border bg-card p-3 text-xs">
              <div className="min-w-[10rem] flex-1 space-y-1.5">
                <div className="flex items-center gap-1 text-[11px] font-medium text-muted-foreground">
                  <Wrench size={11} />
                  <span>依赖原子工具</span>
                </div>
                <div className="flex flex-wrap gap-1">
                  {pack.requiredTools.length > 0 ? (
                    pack.requiredTools.map((tool) => (
                      <span
                        key={tool}
                        className="rounded border border-border bg-muted/50 px-1.5 py-0.5 font-mono text-[11px] text-foreground"
                      >
                        {tool}
                      </span>
                    ))
                  ) : (
                    <span className="text-muted-foreground">无特殊工具限制</span>
                  )}
                </div>
              </div>
              {pack.scripts.length > 0 && (
                <div className="min-w-[10rem] flex-1 space-y-1.5">
                  <div className="flex items-center gap-1 text-[11px] font-medium text-muted-foreground">
                    <FileCode2 size={11} />
                    <span>确定性脚本 ({pack.scripts.length})</span>
                  </div>
                  <div className="flex flex-wrap gap-1">
                    {pack.scripts.map((s) => (
                      <span
                        key={s}
                        title={s}
                        className="rounded border border-border bg-muted/50 px-1.5 py-0.5 font-mono text-[11px] text-foreground"
                      >
                        {basenameOf(s)}
                      </span>
                    ))}
                  </div>
                </div>
              )}
            </div>

            <div className="flex items-center gap-1 border-b border-border pb-2">
              <button
                type="button"
                onClick={() => setInnerTab('skills')}
                className={`inline-flex items-center gap-1.5 rounded-md px-2.5 py-1 text-xs transition-colors ${
                  innerTab === 'skills'
                    ? 'bg-foreground text-background'
                    : 'text-muted-foreground hover:bg-muted hover:text-foreground'
                }`}
              >
                <Blocks size={12} />
                <span>包含技能 ({pack.skills.length})</span>
              </button>
              <button
                type="button"
                onClick={() => setInnerTab('prompt')}
                className={`inline-flex items-center gap-1.5 rounded-md px-2.5 py-1 text-xs transition-colors ${
                  innerTab === 'prompt'
                    ? 'bg-foreground text-background'
                    : 'text-muted-foreground hover:bg-muted hover:text-foreground'
                }`}
              >
                <BookOpen size={12} />
                <span>总纲说明</span>
              </button>
              {pack.qualityBarMd && (
                <button
                  type="button"
                  onClick={() => setInnerTab('quality')}
                  className={`inline-flex items-center gap-1.5 rounded-md px-2.5 py-1 text-xs transition-colors ${
                    innerTab === 'quality'
                      ? 'bg-foreground text-background'
                      : 'text-muted-foreground hover:bg-muted hover:text-foreground'
                  }`}
                >
                  <ShieldCheck size={12} />
                  <span>质量标准</span>
                </button>
              )}
            </div>

            {innerTab === 'skills' && (
              <div className="space-y-4">
                {renderSkillCards('常驻轻技能（主对话直接可用）', 'main', mainSkillDocs)}
                {renderSkillCards('按需执行技能（复杂任务按需加载）', 'fork', forkSkillDocs)}
                {renderSkillCards('其他技能', 'other', otherSkillDocs)}
                {pack.skills.length === 0 && (
                  <p className="text-xs text-muted-foreground">该能力包暂无独立 SKILL.md 文件。</p>
                )}
              </div>
            )}

            {innerTab === 'prompt' && (
              <MarkdownDocSection
                title="SOP.md / PROMPT.md 总纲说明"
                icon={<BookOpen size={13} />}
                content={pack.promptMd || ''}
                emptyText="(暂无 PROMPT.md)"
                compact
              />
            )}

            {innerTab === 'quality' && (
              <MarkdownDocSection
                title="QUALITY_BAR.md 质量标准"
                icon={<ShieldCheck size={13} />}
                content={pack.qualityBarMd || ''}
                emptyText="(暂无 QUALITY_BAR.md)"
                compact
              />
            )}
          </div>
        )}
      </div>
    </article>
  )
}
