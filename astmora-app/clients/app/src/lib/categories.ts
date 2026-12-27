export type DomainCategorySlug =
  | 'product'
  | 'office'
  | 'media'
  | 'creative'
  | 'data'
  | 'engineering'
  | 'operations'
  | 'life'
  | 'meta'

export type DomainCategoryMeta = {
  slug: DomainCategorySlug
  label: string
  subtitle: string
}

export const CANONICAL_CATEGORIES: DomainCategoryMeta[] = [
  { slug: 'product', label: '产研与项目', subtitle: '项目管理、PRD、活原型画布与产研协作看板' },
  { slug: 'office', label: '办公与文档', subtitle: 'PDF / Word / Excel / PPT 解析、表格抽取与文档自动化' },
  { slug: 'media', label: '视频与音画', subtitle: '导演分镜、旁白配音、配乐混音、字幕打轴与 FFmpeg 成片' },
  { slug: 'creative', label: '视觉与写作', subtitle: 'UI 原型、AI 绘画、深度写作、脚本编剧与视觉质检' },
  { slug: 'data', label: '数据与科研', subtitle: '多源深度调研、结构化数据分析与反方证伪' },
  { slug: 'engineering', label: '研发与工程', subtitle: '全栈研发、代码安全审查、排错修复与自动化测试' },
  { slug: 'operations', label: '运维与自动化', subtitle: '告警诊断、根因研判、SRE 巡检与安全止损' },
  { slug: 'life', label: '生活与跨端', subtitle: '日常日程提醒、生活比价与 Android 跨端协同' },
  { slug: 'meta', label: '内核与自进化', subtitle: '智能中枢元能力：全域采风、自进化训练与上下文压缩' },
]

const CATEGORY_MAP = new Map<string, DomainCategoryMeta>(
  CANONICAL_CATEGORIES.map((item) => [item.slug, item]),
)

export function normalizeCategorySlug(raw: string | undefined | null): string {
  const slug = (raw ?? '').trim().toLowerCase()
  if (!slug || slug === 'specialist' || slug === 'general') return 'engineering'
  if (slug === 'ops' || slug === 'devops' || slug === 'sre') return 'operations'
  if (slug === 'pm' || slug === 'project') return 'product'
  if (slug === 'hub') return 'meta'
  return slug
}

export function categoryMeta(raw: string | undefined | null): DomainCategoryMeta {
  const slug = normalizeCategorySlug(raw)
  return (
    CATEGORY_MAP.get(slug) ?? {
      slug: 'engineering',
      label: raw?.trim() || '其他领域',
      subtitle: '领域插件与专职专家',
    }
  )
}

export function categoryLabel(raw: string | undefined | null): string {
  return categoryMeta(raw).label
}
