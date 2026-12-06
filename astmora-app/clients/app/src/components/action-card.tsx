import { AlertTriangle, CheckCircle2, Info, ShieldAlert } from 'lucide-react'
import { useState } from 'react'

import { PixelWaveLoader, ShimmerText, SuccessPop } from '@/components/ui/ai-primitives'

export type ActionCardTone = 'info' | 'warning' | 'danger' | 'success'

export type ActionCardField = {
  label: string
  value: string
  highlight?: boolean
}

export type ActionCardButton = {
  label: string
  reply: string
  style?: 'primary' | 'secondary' | 'danger'
}

export type ActionCardPayload = {
  title: string
  subtitle?: string
  tone: ActionCardTone
  items: ActionCardField[]
  actions: ActionCardButton[]
}

export function parseActionCardPayload(raw: string): ActionCardPayload | null {
  const trimmed = raw.trim()
  if (!trimmed.startsWith('{') || !trimmed.endsWith('}')) return null
  try {
    const parsed = JSON.parse(trimmed) as Record<string, unknown>
    if (!parsed || typeof parsed !== 'object') return null
    const title = typeof parsed.title === 'string' ? parsed.title.trim() : ''
    const rawActions = Array.isArray(parsed.actions) ? parsed.actions : []
    const actions: ActionCardButton[] = rawActions
      .map((entry): ActionCardButton | null => {
        if (!entry || typeof entry !== 'object') return null
        const row = entry as Record<string, unknown>
        const label = typeof row.label === 'string' ? row.label.trim() : ''
        const reply =
          typeof row.reply === 'string' && row.reply.trim() ? row.reply.trim() : label
        if (!label || !reply) return null
        const style =
          row.style === 'primary' || row.style === 'danger' || row.style === 'secondary'
            ? row.style
            : 'secondary'
        return { label, reply, style }
      })
      .filter((item): item is ActionCardButton => item !== null)
      .slice(0, 5)
    if (!title && actions.length === 0) return null

    const rawItems = Array.isArray(parsed.items) ? parsed.items : []
    const items: ActionCardField[] = rawItems
      .map((entry): ActionCardField | null => {
        if (!entry || typeof entry !== 'object') return null
        const row = entry as Record<string, unknown>
        const label = typeof row.label === 'string' ? row.label.trim() : ''
        const value = typeof row.value === 'string' ? row.value.trim() : ''
        if (!label && !value) return null
        return { label, value, highlight: row.highlight === true }
      })
      .filter((item): item is ActionCardField => item !== null)
      .slice(0, 8)

    const tone: ActionCardTone =
      parsed.tone === 'warning' ||
      parsed.tone === 'danger' ||
      parsed.tone === 'success' ||
      parsed.tone === 'info'
        ? parsed.tone
        : 'info'

    return {
      title: title || '待你确认',
      subtitle: typeof parsed.subtitle === 'string' ? parsed.subtitle.trim() : undefined,
      tone,
      items,
      actions,
    }
  } catch {
    return null
  }
}

export function ActionCard({
  code,
  onSelectReply,
}: {
  code: string
  onSelectReply?: (reply: string) => void
}) {
  const [chosen, setChosen] = useState<string>('')
  const payload = parseActionCardPayload(code)

  if (!payload) {
    const looksIncomplete = code.trim().startsWith('{') && !code.trim().endsWith('}')
    if (looksIncomplete) {
      return (
        <div className="my-2.5 flex items-center gap-2.5 rounded-2xl border border-border bg-card/85 px-3.5 py-2.5 text-xs text-muted-foreground">
          <PixelWaveLoader />
          <ShimmerText className="text-xs font-medium">正在生成确认卡片…</ShimmerText>
        </div>
      )
    }
    return null
  }

  const borderTone =
    payload.tone === 'danger'
      ? 'border-destructive/40'
      : payload.tone === 'warning'
        ? 'border-status-warning/40'
        : payload.tone === 'success'
          ? 'border-status-success/35'
          : 'border-border-accent'

  const ToneIcon =
    payload.tone === 'danger'
      ? ShieldAlert
      : payload.tone === 'warning'
        ? AlertTriangle
        : payload.tone === 'success'
          ? CheckCircle2
          : Info

  const iconTone =
    payload.tone === 'danger'
      ? 'text-destructive'
      : payload.tone === 'warning'
        ? 'text-status-warning'
        : payload.tone === 'success'
          ? 'text-status-success'
          : 'text-link'

  return (
    <div
      data-astmora-action-card="true"
      className={`my-2.5 overflow-hidden rounded-2xl border ${borderTone} bg-card text-foreground shadow-xs`}
    >
      <div className="flex items-start gap-2 border-b border-border/70 bg-muted/35 px-3.5 py-2.5">
        <ToneIcon size={15} strokeWidth={1.75} className={`mt-0.5 shrink-0 ${iconTone}`} />
        <div className="min-w-0 flex-1">
          <div className="text-[13px] font-medium leading-snug text-foreground">
            {payload.title}
          </div>
          {payload.subtitle ? (
            <p className="mt-0.5 text-[11.5px] leading-relaxed text-muted-foreground">
              {payload.subtitle}
            </p>
          ) : null}
        </div>
      </div>

      {payload.items.length > 0 ? (
        <dl className="divide-y divide-border/50 px-3.5 py-1 text-[12.5px]">
          {payload.items.map((item, idx) => (
            <div key={`${item.label}-${idx}`} className="flex items-baseline justify-between gap-3 py-1.5">
              <dt className="shrink-0 text-muted-foreground">{item.label}</dt>
              <dd
                className={`min-w-0 text-right [overflow-wrap:anywhere] ${
                  item.highlight
                    ? 'font-medium text-status-warning'
                    : 'text-foreground'
                }`}
              >
                {item.value}
              </dd>
            </div>
          ))}
        </dl>
      ) : null}

      {payload.actions.length > 0 ? (
        <div className="flex flex-wrap items-center gap-2 border-t border-border/70 bg-muted/20 px-3.5 py-2.5">
          {chosen ? (
            <SuccessPop label={`已确认：${chosen}`} />
          ) : (
            payload.actions.map((action, idx) => {
              const cls =
                action.style === 'primary'
                  ? 'bg-primary text-primary-foreground hover:bg-primary/90 font-medium'
                  : action.style === 'danger'
                    ? 'bg-secondary text-muted-foreground hover:bg-destructive/12 hover:text-destructive active:bg-destructive/18 font-medium'
                    : 'border border-border-accent bg-background text-foreground hover:bg-accent'
              return (
                <button
                  key={`${action.label}-${idx}`}
                  type="button"
                  disabled={!onSelectReply}
                  onClick={() => {
                    if (!onSelectReply) return
                    setChosen(action.label)
                    onSelectReply(action.reply)
                  }}
                  className={`inline-flex h-8 items-center justify-center rounded-lg px-3 text-xs transition-colors disabled:opacity-50 ${cls}`}
                >
                  {action.label}
                </button>
              )
            })
          )}
        </div>
      ) : null}
    </div>
  )
}
