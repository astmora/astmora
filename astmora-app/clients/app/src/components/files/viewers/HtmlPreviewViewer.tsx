import { Laptop, Smartphone, Tablet } from 'lucide-react'
import { useState } from 'react'

export function HtmlPreviewViewer({ content, title }: { content: string; title: string }) {
  const [viewport, setViewport] = useState<'desktop' | 'tablet' | 'mobile'>('desktop')
  const widthClass =
    viewport === 'mobile' ? 'w-[390px]' : viewport === 'tablet' ? 'w-[768px]' : 'w-full'

  return (
    <div className="flex h-full min-h-0 flex-1 flex-col bg-muted/30">
      <div className="flex items-center gap-1.5 border-b border-border bg-card/50 px-3 py-1.5 text-xs">
        <span className="text-muted-foreground">沙箱预览（脚本隔离执行）</span>
        <div className="ms-auto flex items-center gap-1 rounded border border-border bg-background p-0.5">
          <button
            type="button"
            title="桌面宽度"
            onClick={() => setViewport('desktop')}
            className={`inline-flex size-6 items-center justify-center rounded ${
              viewport === 'desktop' ? 'bg-accent text-foreground' : 'text-muted-foreground'
            }`}
          >
            <Laptop size={13} />
          </button>
          <button
            type="button"
            title="平板宽度"
            onClick={() => setViewport('tablet')}
            className={`inline-flex size-6 items-center justify-center rounded ${
              viewport === 'tablet' ? 'bg-accent text-foreground' : 'text-muted-foreground'
            }`}
          >
            <Tablet size={13} />
          </button>
          <button
            type="button"
            title="手机宽度"
            onClick={() => setViewport('mobile')}
            className={`inline-flex size-6 items-center justify-center rounded ${
              viewport === 'mobile' ? 'bg-accent text-foreground' : 'text-muted-foreground'
            }`}
          >
            <Smartphone size={13} />
          </button>
        </div>
      </div>
      <div className="flex min-h-0 flex-1 justify-center overflow-auto p-3">
        <iframe
          title={`HTML 预览：${title}`}
          sandbox="allow-scripts"
          srcDoc={content}
          className={`${widthClass} h-full min-h-[420px] rounded-lg border border-border bg-white shadow-sm transition-all`}
        />
      </div>
    </div>
  )
}
