import React from "react";
import { AlertTriangle, RotateCcw } from "lucide-react";

interface ErrorBoundaryProps {
  resetKey?: string;
  children: React.ReactNode;
}

interface ErrorBoundaryState {
  error: Error | null;
}

export class ErrorBoundary extends React.Component<ErrorBoundaryProps, ErrorBoundaryState> {
  state: ErrorBoundaryState = { error: null };

  static getDerivedStateFromError(error: Error): ErrorBoundaryState {
    return { error };
  }

  componentDidUpdate(prevProps: ErrorBoundaryProps) {
    if (prevProps.resetKey !== this.props.resetKey && this.state.error) {
      this.setState({ error: null });
    }
  }

  render() {
    if (!this.state.error) return this.props.children;
    return (
      <div className="h-full w-full flex items-center justify-center p-8">
        <div className="max-w-lg w-full rounded-2xl border border-rose-500/30 bg-[var(--panel)] p-6 space-y-4 shadow-sm">
          <div className="flex items-center gap-2.5 text-rose-600 font-semibold text-[15px]">
            <AlertTriangle className="w-5 h-5 shrink-0" />
            <span>视图渲染发生异常</span>
          </div>
          <p className="text-[12.5px] text-[var(--muted)] leading-relaxed">
            当前页面模块遇到未捕获错误，但不会影响其他工作区视图与数据保存。你可以尝试重新渲染当前视图，或切换到其他模块。
          </p>
          <pre className="p-3 rounded-xl bg-[var(--surface-subtle)] border border-[var(--line)] font-mono text-[11.5px] text-rose-700 dark:text-rose-300 overflow-x-auto max-h-40">
            {this.state.error.message || String(this.state.error)}
          </pre>
          <div className="flex justify-end gap-2">
            <button
              type="button"
              onClick={() => this.setState({ error: null })}
              className="studio-btn-primary"
            >
              <RotateCcw className="w-3.5 h-3.5" />
              重新加载视图
            </button>
          </div>
        </div>
      </div>
    );
  }
}
