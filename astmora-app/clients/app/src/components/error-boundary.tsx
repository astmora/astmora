import { AlertTriangle, Home, RotateCw, Settings2 } from 'lucide-react'
import { Component, type ErrorInfo, type ReactNode } from 'react'

import { isChunkLoadError, reloadPageForChunkUpdate } from '@/lib/lazy-recovery'

export type ErrorBoundaryScope = 'plugin' | 'panel' | 'screen' | 'chrome' | 'root'

export type AppErrorBoundaryProps = {
  children: ReactNode
  scope?: ErrorBoundaryScope
  label?: string
  resetKeys?: readonly unknown[]
  silent?: boolean
  onReset?: () => void
  onOpenSettings?: () => void
  onGoHome?: () => void
  fallback?: (opts: { error: Error; reset: () => void }) => ReactNode
}

type AppErrorBoundaryState = {
  error: Error | null
  componentStack: string
}

function keysChanged(
  prev?: readonly unknown[],
  next?: readonly unknown[],
): boolean {
  if (prev === next) return false
  if (!prev || !next) return Boolean(prev || next)
  if (prev.length !== next.length) return true
  for (let i = 0; i < prev.length; i += 1) {
    if (!Object.is(prev[i], next[i])) return true
  }
  return false
}

function scopeTitle(scope: ErrorBoundaryScope, label?: string): string {
  const cleanLabel = label?.trim()
  switch (scope) {
    case 'plugin':
      return cleanLabel ? `插件「${cleanLabel}」运行异常` : '插件运行异常'
    case 'panel':
      return cleanLabel ? `面板「${cleanLabel}」运行异常` : '工作台面板异常'
    case 'screen':
      return cleanLabel ? `页面「${cleanLabel}」渲染异常` : '当前页面渲染异常'
    case 'chrome':
      return cleanLabel ? `组件「${cleanLabel}」异常` : '界面组件异常'
    case 'root':
    default:
      return '应用发生意外错误'
  }
}

function scopeHint(scope: ErrorBoundaryScope): string {
  switch (scope) {
    case 'plugin':
      return '该错误已被隔离在当前插件沙箱内，不影响侧栏导航与其他工作区正常使用。'
    case 'panel':
      return '右侧面板出现异常，已自动隔离，当前对话与主工作区不受影响。'
    case 'screen':
      return '当前标签页出现渲染异常，你可以重试恢复或通过左侧栏切换到其他页面。'
    case 'root':
    default:
      return '发生未捕获的界面异常，点击下方按钮可安全恢复，无需退出程序。'
  }
}

export class AppErrorBoundary extends Component<
  AppErrorBoundaryProps,
  AppErrorBoundaryState
> {
  state: AppErrorBoundaryState = {
    error: null,
    componentStack: '',
  }

  static getDerivedStateFromError(error: unknown): Partial<AppErrorBoundaryState> {
    return {
      error: error instanceof Error ? error : new Error(String(error ?? '未知错误')),
    }
  }

  componentDidCatch(error: Error, info: ErrorInfo): void {
    const scope = this.props.scope ?? 'screen'
    const tag = this.props.label ? `${scope}:${this.props.label}` : scope
    // eslint-disable-next-line no-console
    console.error(`[Astmora ErrorBoundary:${tag}]`, error, info.componentStack)
    this.setState({ componentStack: info.componentStack ?? '' })
  }

  componentDidUpdate(prevProps: AppErrorBoundaryProps): void {
    if (this.state.error && keysChanged(prevProps.resetKeys, this.props.resetKeys)) {
      this.setState({ error: null, componentStack: '' })
    }
  }

  private handleReset = () => {
    this.setState({ error: null, componentStack: '' })
    try {
      this.props.onReset?.()
    } catch {
      // ignore reset callback errors
    }
  }

  render(): ReactNode {
    const { error, componentStack } = this.state
    if (!error) return this.props.children

    if (this.props.fallback) {
      return this.props.fallback({ error, reset: this.handleReset })
    }

    const scope = this.props.scope ?? 'screen'
    if (this.props.silent || scope === 'chrome') {
      return null
    }

    const compact = scope === 'panel'
    const chunkError = isChunkLoadError(error)
    const technicalDetail = [error.stack || error.message, componentStack.trim()]
      .filter(Boolean)
      .join('\n\n')

    return (
      <div
        role="alert"
        className={`flex min-h-0 flex-1 items-center justify-center bg-background ${
          compact ? 'p-3' : 'p-6'
        }`}
      >
        <div
          className={`w-full rounded-xl border border-destructive/30 bg-card text-card-foreground shadow-sm ${
            compact ? 'max-w-sm p-4' : 'max-w-lg p-6'
          }`}
        >
          <div className="flex items-start gap-3">
            <span className="mt-0.5 inline-flex size-8 shrink-0 items-center justify-center rounded-lg bg-destructive/12 text-destructive">
              <AlertTriangle size={16} />
            </span>
            <div className="min-w-0 flex-1">
              <h2 className="text-sm font-semibold text-foreground">
                {chunkError ? '前端资源已更新，需刷新页面' : scopeTitle(scope, this.props.label)}
              </h2>
              <p className="mt-1 text-xs leading-5 text-muted-foreground">
                {chunkError
                  ? '服务端或前端刚刚完成更新，当前打开的页面仍持有旧版脚本缓存。点击下方「刷新页面」即可加载最新版本。'
                  : scopeHint(scope)}
              </p>
              <div className="mt-2.5 rounded-lg border border-border bg-muted/50 px-2.5 py-2 font-mono text-[11px] break-words text-foreground/90">
                {error.message || '未知运行时错误'}
              </div>

              {technicalDetail && (
                <details className="mt-2">
                  <summary className="cursor-pointer select-none text-[11px] text-muted-foreground hover:text-foreground">
                    查看技术详情
                  </summary>
                  <pre className="mt-1.5 max-h-48 overflow-auto rounded-lg border border-border bg-muted/40 p-2.5 font-mono text-[10.5px] leading-4 whitespace-pre-wrap break-all text-muted-foreground">
                    {technicalDetail}
                  </pre>
                </details>
              )}

              <div className="mt-4 flex flex-wrap items-center gap-2">
                {chunkError ? (
                  <button
                    type="button"
                    onClick={() => reloadPageForChunkUpdate()}
                    className="inline-flex h-8 items-center gap-1.5 rounded-md bg-primary px-3 text-xs font-medium text-primary-foreground transition-opacity hover:opacity-90"
                  >
                    <RotateCw size={12} />
                    <span>刷新页面</span>
                  </button>
                ) : (
                  <button
                    type="button"
                    onClick={this.handleReset}
                    className="inline-flex h-8 items-center gap-1.5 rounded-md bg-primary px-3 text-xs font-medium text-primary-foreground transition-opacity hover:opacity-90"
                  >
                    <RotateCw size={12} />
                    <span>重试恢复</span>
                  </button>
                )}
                {this.props.onOpenSettings && (
                  <button
                    type="button"
                    onClick={this.props.onOpenSettings}
                    className="inline-flex h-8 items-center gap-1.5 rounded-md border border-border bg-background px-3 text-xs text-foreground transition-colors hover:bg-accent"
                  >
                    <Settings2 size={12} />
                    <span>插件设置</span>
                  </button>
                )}
                {this.props.onGoHome && (
                  <button
                    type="button"
                    onClick={this.props.onGoHome}
                    className="inline-flex h-8 items-center gap-1.5 rounded-md border border-border bg-background px-3 text-xs text-foreground transition-colors hover:bg-accent"
                  >
                    <Home size={12} />
                    <span>返回首页</span>
                  </button>
                )}
                {!chunkError && scope === 'root' && (
                  <button
                    type="button"
                    onClick={() => reloadPageForChunkUpdate()}
                    className="inline-flex h-8 items-center gap-1.5 rounded-md border border-border bg-background px-3 text-xs text-foreground transition-colors hover:bg-accent"
                  >
                    <span>刷新应用</span>
                  </button>
                )}
              </div>
            </div>
          </div>
        </div>
      </div>
    )
  }
}

export function RootRouterErrorFallback({
  error,
  reset,
}: {
  error: unknown
  reset?: () => void
}) {
  const err = error instanceof Error ? error : new Error(String(error ?? '路由渲染异常'))
  const chunkError = isChunkLoadError(err)
  return (
    <div
      role="alert"
      className="flex h-screen w-screen items-center justify-center bg-background p-6 text-foreground"
    >
      <div className="w-full max-w-lg rounded-xl border border-destructive/30 bg-card p-6 shadow-md">
        <div className="flex items-start gap-3">
          <span className="mt-0.5 inline-flex size-9 shrink-0 items-center justify-center rounded-lg bg-destructive/12 text-destructive">
            <AlertTriangle size={18} />
          </span>
          <div className="min-w-0 flex-1">
            <h2 className="text-sm font-semibold text-foreground">
              {chunkError ? '前端资源已更新，需刷新页面' : '页面加载遇到意外错误'}
            </h2>
            <p className="mt-1 text-xs leading-5 text-muted-foreground">
              {chunkError
                ? '服务端或前端刚刚完成更新，当前打开的页面仍持有旧版脚本缓存。点击下方「刷新页面」即可加载最新版本。'
                : '系统已捕获该异常。你可以点击「重试」恢复当前视图，或直接返回首页继续工作。'}
            </p>
            <div className="mt-2.5 rounded-lg border border-border bg-muted/50 px-2.5 py-2 font-mono text-[11px] break-words text-foreground/90">
              {err.message}
            </div>
            {err.stack && (
              <details className="mt-2">
                <summary className="cursor-pointer select-none text-[11px] text-muted-foreground hover:text-foreground">
                  查看错误堆栈
                </summary>
                <pre className="mt-1.5 max-h-48 overflow-auto rounded-lg border border-border bg-muted/40 p-2.5 font-mono text-[10.5px] leading-4 whitespace-pre-wrap break-all text-muted-foreground">
                  {err.stack}
                </pre>
              </details>
            )}
            <div className="mt-4 flex flex-wrap items-center gap-2">
              {chunkError ? (
                <button
                  type="button"
                  onClick={() => reloadPageForChunkUpdate()}
                  className="inline-flex h-8 items-center gap-1.5 rounded-md bg-primary px-3 text-xs font-medium text-primary-foreground transition-opacity hover:opacity-90"
                >
                  <RotateCw size={12} />
                  <span>刷新页面</span>
                </button>
              ) : (
                reset && (
                  <button
                    type="button"
                    onClick={() => reset()}
                    className="inline-flex h-8 items-center gap-1.5 rounded-md bg-primary px-3 text-xs font-medium text-primary-foreground transition-opacity hover:opacity-90"
                  >
                    <RotateCw size={12} />
                    <span>重试恢复</span>
                  </button>
                )
              )}
              <button
                type="button"
                onClick={() => {
                  window.location.href = '/'
                }}
                className="inline-flex h-8 items-center gap-1.5 rounded-md border border-border bg-background px-3 text-xs text-foreground transition-colors hover:bg-accent"
              >
                <Home size={12} />
                <span>返回首页</span>
              </button>
              {!chunkError && (
                <button
                  type="button"
                  onClick={() => reloadPageForChunkUpdate()}
                  className="inline-flex h-8 items-center gap-1.5 rounded-md border border-border bg-background px-3 text-xs text-foreground transition-colors hover:bg-accent"
                >
                  <span>重新加载</span>
                </button>
              )}
            </div>
          </div>
        </div>
      </div>
    </div>
  )
}
