import { Check, Send, X } from 'lucide-react'
import { useState } from 'react'

import { Notice } from '@/components/ui/ai-primitives'
import { answerChoice, cancelChoice, type ChoiceCard } from '../api'

export function ChoiceCardStack({
  cards,
  onChanged,
}: {
  cards: ChoiceCard[]
  onChanged: () => void
}) {
  if (cards.length === 0) return null
  return (
    <div className="mx-auto w-full max-w-[1440px] space-y-2 px-3 pb-2 md:px-4">
      {cards.map((card) => (
        <SingleChoiceCard key={card.id} card={card} onChanged={onChanged} />
      ))}
    </div>
  )
}

export function SingleChoiceCard({
  card,
  onChanged,
}: {
  card: ChoiceCard
  onChanged: () => void
}) {
  const [selected, setSelected] = useState<string[]>([])
  const [customText, setCustomText] = useState('')
  const [submitting, setSubmitting] = useState(false)
  const [error, setError] = useState('')

  const isMulti = card.mode === 'multi'

  async function submit(ids: string[], custom: string) {
    if (submitting) return
    setSubmitting(true)
    setError('')
    try {
      await answerChoice(card.id, { selected_ids: ids, custom_text: custom.trim() })
      onChanged()
    } catch (err) {
      setError(err instanceof Error ? err.message : '提交失败')
    } finally {
      setSubmitting(false)
    }
  }

  async function dismiss() {
    if (submitting) return
    setSubmitting(true)
    try {
      await cancelChoice(card.id)
      onChanged()
    } catch {
      // ignore dismiss error
    } finally {
      setSubmitting(false)
    }
  }

  function handleOptionClick(optionId: string) {
    if (submitting) return
    if (!isMulti) {
      void submit([optionId], '')
      return
    }
    setSelected((prev) =>
      prev.includes(optionId) ? prev.filter((item) => item !== optionId) : [...prev, optionId],
    )
  }

  return (
    <div className="rounded-2xl border border-border-accent bg-card/95 p-4 shadow-sm backdrop-blur-sm">
      <div className="flex items-start justify-between gap-3">
        <div className="min-w-0">
          <div className="flex items-center gap-2">
            <h4 className="truncate text-sm font-medium text-foreground">{card.title}</h4>
            <span className="shrink-0 rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">
              {isMulti ? '可多选' : '点选即提交'}
            </span>
          </div>
          {card.prompt && (
            <p className="mt-1 text-xs leading-5 text-muted-foreground">{card.prompt}</p>
          )}
          {card.gatekeeper_state === 'escalated_to_user' &&
            (card.hub_summary || card.hub_recommendation) && (
              <div className="mt-2 rounded-lg border border-sky-500/25 bg-sky-500/8 px-2.5 py-1.5 text-[11.5px] text-foreground">
                <span className="font-medium text-sky-600 dark:text-sky-400">中枢预审：</span>
                <span>{card.hub_summary}</span>
                {card.hub_recommendation && (
                  <span className="ml-1.5 font-medium text-foreground">
                    （建议：{card.hub_recommendation}）
                  </span>
                )}
              </div>
            )}
        </div>
        <button
          type="button"
          aria-label="关闭选择卡片"
          disabled={submitting}
          onClick={() => void dismiss()}
          className="inline-flex size-7 shrink-0 items-center justify-center rounded-md text-muted-foreground hover:bg-muted hover:text-foreground disabled:opacity-40"
        >
          <X size={13.5} />
        </button>
      </div>

      <div className="mt-3 grid gap-1.5 sm:grid-cols-2">
        {card.options.map((opt) => {
          const active = selected.includes(opt.id)
          return (
            <button
              key={opt.id}
              type="button"
              disabled={submitting}
              onClick={() => handleOptionClick(opt.id)}
              className={`group flex items-start gap-2 rounded-lg border px-3 py-2 text-left transition-colors disabled:opacity-50 ${
                active
                  ? 'border-foreground bg-muted/75 text-foreground'
                  : opt.recommended
                    ? 'border-border-accent bg-muted/40 text-foreground hover:bg-muted/70'
                    : 'border-border bg-background/60 text-foreground hover:border-border-accent hover:bg-muted/50'
              }`}
            >
              {isMulti && (
                <span
                  className={`mt-0.5 inline-flex size-4 shrink-0 items-center justify-center rounded border ${
                    active
                      ? 'border-foreground bg-foreground text-background'
                      : 'border-muted-foreground/40 bg-transparent'
                  }`}
                >
                  {active && <Check size={11} strokeWidth={2.5} />}
                </span>
              )}
              <span className="min-w-0 flex-1">
                <span className="flex items-center gap-1.5 text-xs font-medium">
                  <span className="truncate">{opt.label}</span>
                  {opt.recommended && (
                    <span className="shrink-0 rounded bg-secondary px-1.5 py-0.5 text-[10px] font-medium text-foreground">
                      推荐
                    </span>
                  )}
                </span>
                {opt.desc && (
                  <span className="mt-0.5 block text-[11px] leading-4 text-muted-foreground">
                    {opt.desc}
                  </span>
                )}
              </span>
            </button>
          )
        })}
      </div>

      {(card.allow_custom || isMulti) && (
        <div className="mt-3 flex items-center gap-2">
          {card.allow_custom && (
            <input
              value={customText}
              disabled={submitting}
              onChange={(event) => setCustomText(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === 'Enter' && !event.nativeEvent.isComposing) {
                  event.preventDefault()
                  if (selected.length > 0 || customText.trim()) {
                    void submit(selected, customText)
                  }
                }
              }}
              placeholder="其他想法，直接输入一句…"
              className="h-8 min-w-0 flex-1 rounded-lg border border-border bg-background px-2.5 text-xs text-foreground placeholder:text-muted-foreground outline-none focus:border-border-accent"
            />
          )}
          <button
            type="button"
            disabled={submitting || (selected.length === 0 && !customText.trim())}
            onClick={() => void submit(selected, customText)}
            className="inline-flex h-8 shrink-0 items-center gap-1.5 rounded-lg bg-primary px-3 text-xs font-medium text-primary-foreground transition-colors hover:bg-primary/90 disabled:opacity-40"
          >
            <Send size={12} />
            {submitting ? '提交中…' : '确认'}
          </button>
        </div>
      )}

      {error ? <Notice tone="error" className="mt-2.5">{error}</Notice> : null}
    </div>
  )
}
