import { Sparkles } from 'lucide-react'
import { useNavigate } from '@tanstack/react-router'

/**
 * 首启「模型未配置」引导横幅。
 * 仅在 LLM 就绪探测判定为 missing 时渲染；点击直达 设置 → 模型与引擎 页签。
 */
export function LlmSetupBanner({ compact = false }: { compact?: boolean }) {
  const navigate = useNavigate()
  return (
    <div
      role="status"
      data-testid="llm-setup-banner"
      className={`mx-auto w-full max-w-[1440px] rounded-xl border border-amber-500/35 bg-amber-500/10 text-amber-700 dark:text-amber-300 ${
        compact ? 'px-3 py-2' : 'px-4 py-2.5'
      }`}
    >
      <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
        <Sparkles size={14} strokeWidth={1.75} className="shrink-0" aria-hidden />
        <p className="min-w-0 flex-1 text-xs">
          还没有配置模型渠道，对话将无法回复。2 分钟接入 →
        </p>
        <button
          type="button"
          onClick={() => {
            void navigate({ to: '/settings', search: { tab: 'models' } })
          }}
          className="inline-flex h-7 shrink-0 items-center gap-1.5 rounded-md border border-border-accent bg-background px-2.5 text-xs font-medium text-foreground transition-colors hover:bg-muted"
        >
          去配置
        </button>
      </div>
    </div>
  )
}
