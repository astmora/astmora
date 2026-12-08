export type TagTone = {
  dot: string
  pill: string
}

const TAG_PALETTE: TagTone[] = [
  {
    dot: 'bg-emerald-500 dark:bg-emerald-400',
    pill: 'border-emerald-500/20 bg-emerald-500/[0.07] text-emerald-700 dark:border-emerald-400/20 dark:bg-emerald-400/[0.09] dark:text-emerald-300',
  },
  {
    dot: 'bg-sky-500 dark:bg-sky-400',
    pill: 'border-sky-500/20 bg-sky-500/[0.07] text-sky-700 dark:border-sky-400/20 dark:bg-sky-400/[0.09] dark:text-sky-300',
  },
  {
    dot: 'bg-amber-500 dark:bg-amber-400',
    pill: 'border-amber-500/25 bg-amber-500/[0.08] text-amber-700 dark:border-amber-400/20 dark:bg-amber-400/[0.09] dark:text-amber-300',
  },
  {
    dot: 'bg-violet-500 dark:bg-violet-400',
    pill: 'border-violet-500/20 bg-violet-500/[0.07] text-violet-700 dark:border-violet-400/20 dark:bg-violet-400/[0.09] dark:text-violet-300',
  },
  {
    dot: 'bg-rose-500 dark:bg-rose-400',
    pill: 'border-rose-500/20 bg-rose-500/[0.07] text-rose-700 dark:border-rose-400/20 dark:bg-rose-400/[0.09] dark:text-rose-300',
  },
  {
    dot: 'bg-teal-500 dark:bg-teal-400',
    pill: 'border-teal-500/20 bg-teal-500/[0.07] text-teal-700 dark:border-teal-400/20 dark:bg-teal-400/[0.09] dark:text-teal-300',
  },
  {
    dot: 'bg-indigo-500 dark:bg-indigo-400',
    pill: 'border-indigo-500/20 bg-indigo-500/[0.07] text-indigo-700 dark:border-indigo-400/20 dark:bg-indigo-400/[0.09] dark:text-indigo-300',
  },
]

export function getTagTone(tag: string): TagTone {
  const normalized = tag.trim().toLowerCase()
  let hash = 0
  for (let i = 0; i < normalized.length; i += 1) {
    hash = (hash * 31 + normalized.charCodeAt(i)) >>> 0
  }
  return TAG_PALETTE[hash % TAG_PALETTE.length]
}
