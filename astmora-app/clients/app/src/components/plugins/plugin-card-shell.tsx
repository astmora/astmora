import { Link } from '@tanstack/react-router'
import { KeyRound } from 'lucide-react'
import type { ReactNode } from 'react'

export type PluginStatusTone = 'online' | 'warning' | 'detected' | 'idle'

export type PluginBadge = {
  label: string
  tone?: 'muted' | 'info' | 'warning' | 'success'
}

const DOT_CLASS: Record<PluginStatusTone, string> = {
  online: 'bg-status-online',
  warning: 'bg-amber-500',
  detected: 'bg-sky-500',
  idle: 'bg-muted-foreground/40',
}

const BADGE_CLASS: Record<NonNullable<PluginBadge['tone']>, string> = {
  muted: 'bg-muted text-muted-foreground',
  info: 'bg-sky-500/15 text-sky-600 dark:text-sky-400',
  warning: 'bg-amber-500/15 text-amber-600 dark:text-amber-400',
  success: 'bg-status-online/15 text-emerald-600 dark:text-emerald-400',
}

export function PluginCardShell({
  icon,
  tone,
  title,
  badges = [],
  description,
  subtitle,
  details,
  actions,
  notice,
  savedBanner,
  configuring,
  configForm,
  saving,
  onCancelConfig,
  onSaveConfig,
  saveLabel = '加密保存并启用',
  savingLabel = '保存中…',
  className = 'mb-5',
}: {
  icon: ReactNode
  tone: PluginStatusTone
  title: string
  badges?: PluginBadge[]
  description: string
  subtitle?: string
  details?: ReactNode
  actions: ReactNode
  notice?: string
  savedBanner?: string
  configuring: boolean
  configForm: ReactNode
  saving: boolean
  onCancelConfig: () => void
  onSaveConfig: () => void
  saveLabel?: string
  savingLabel?: string
  className?: string
}) {
  return (
    <section className={`${className} rounded-lg border border-border bg-card px-4 py-3.5`}>
      <div className="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
        <div className="flex min-w-0 items-start gap-3">
          <span className="relative mt-0.5 inline-flex size-8 shrink-0 items-center justify-center rounded-lg border border-border bg-muted/60 text-foreground">
            {icon}
            <span className={`absolute -end-0.5 -bottom-0.5 size-2 rounded-full border border-card ${DOT_CLASS[tone]}`} />
          </span>
          <div className="min-w-0 flex-1">
            <div className="flex flex-wrap items-center gap-1.5">
              <h2 className="text-sm font-medium text-foreground">{title}</h2>
              {badges.map((badge) => (
                <span
                  key={badge.label}
                  className={`rounded-md px-1.5 py-0.5 text-[11px] ${BADGE_CLASS[badge.tone ?? 'muted']}`}
                >
                  {badge.label}
                </span>
              ))}
            </div>
            <p className="mt-0.5 text-xs text-muted-foreground">{description}</p>
            {subtitle && (
              <p className="mt-0.5 truncate text-[11px] text-muted-foreground/80">{subtitle}</p>
            )}
          </div>
        </div>

        <div className="flex shrink-0 flex-wrap items-center gap-1.5">{actions}</div>
      </div>

      {details && <div className="mt-2.5">{details}</div>}

      {notice && (
        <p className="mt-2.5 text-xs text-destructive" role="alert">
          {notice}
        </p>
      )}
      {savedBanner && <p className="mt-2.5 text-xs text-muted-foreground">{savedBanner}</p>}

      {configuring && (
        <div className="mt-3 space-y-2.5 border-t border-border pt-3">
          {configForm}
          <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
            <Link
              to="/credentials"
              className="inline-flex items-center gap-1 text-xs text-muted-foreground underline-offset-4 hover:text-foreground hover:underline"
            >
              <KeyRound size={12} />
              前往凭证管理查看审计记录
            </Link>
            <div className="flex items-center gap-1.5">
              <button
                type="button"
                className="h-7 rounded-md border border-border-accent px-2.5 text-xs text-foreground hover:bg-muted"
                onClick={onCancelConfig}
              >
                取消
              </button>
              <button
                type="button"
                className="h-7 rounded-md bg-foreground px-3 text-xs text-background transition-opacity hover:opacity-90 disabled:opacity-50"
                disabled={saving}
                onClick={onSaveConfig}
              >
                {saving ? savingLabel : saveLabel}
              </button>
            </div>
          </div>
        </div>
      )}
    </section>
  )
}
