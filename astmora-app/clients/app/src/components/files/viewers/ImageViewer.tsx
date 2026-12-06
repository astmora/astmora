import { Grid, RotateCw, ZoomIn, ZoomOut } from 'lucide-react'
import { useState } from 'react'

export function ImageViewer({ url, name }: { url: string; name: string }) {
  const [scale, setScale] = useState(1)
  const [rotate, setRotate] = useState(0)
  const [checkerboard, setCheckerboard] = useState(true)
  const [dims, setDims] = useState<{ w: number; h: number } | null>(null)
  const [broken, setBroken] = useState(false)

  if (broken) {
    return <p className="p-6 text-sm text-muted-foreground">图片未能解码显示，请使用右上角下载查看。</p>
  }

  return (
    <div className="flex h-full min-h-0 flex-1 flex-col">
      <div className="flex items-center gap-1.5 border-b border-border bg-card/40 px-3 py-1.5 text-xs">
        {dims && (
          <span className="font-mono text-[11px] text-muted-foreground">
            {dims.w} × {dims.h}
          </span>
        )}
        <div className="ms-auto flex items-center gap-1">
          <button
            type="button"
            title="缩小"
            onClick={() => setScale((s) => Math.max(0.2, Number((s - 0.2).toFixed(2))))}
            className="inline-flex size-7 items-center justify-center rounded text-muted-foreground hover:bg-accent"
          >
            <ZoomOut size={13.5} />
          </button>
          <button
            type="button"
            onClick={() => { setScale(1); setRotate(0) }}
            className="rounded px-1.5 py-0.5 font-mono text-[11px] text-muted-foreground hover:bg-accent"
          >
            {Math.round(scale * 100)}%
          </button>
          <button
            type="button"
            title="放大"
            onClick={() => setScale((s) => Math.min(4, Number((s + 0.2).toFixed(2))))}
            className="inline-flex size-7 items-center justify-center rounded text-muted-foreground hover:bg-accent"
          >
            <ZoomIn size={13.5} />
          </button>
          <button
            type="button"
            title="顺时针旋转 90°"
            onClick={() => setRotate((r) => (r + 90) % 360)}
            className="inline-flex size-7 items-center justify-center rounded text-muted-foreground hover:bg-accent"
          >
            <RotateCw size={13.5} />
          </button>
          <button
            type="button"
            title="切换透明棋盘格背景"
            onClick={() => setCheckerboard((v) => !v)}
            className={`inline-flex size-7 items-center justify-center rounded ${
              checkerboard ? 'bg-accent text-foreground' : 'text-muted-foreground hover:bg-accent'
            }`}
          >
            <Grid size={13.5} />
          </button>
        </div>
      </div>
      <div
        className="flex min-h-0 flex-1 items-center justify-center overflow-auto p-6"
        style={
          checkerboard
            ? {
                backgroundImage:
                  'linear-gradient(45deg, rgba(128,128,128,0.12) 25%, transparent 25%), linear-gradient(-45deg, rgba(128,128,128,0.12) 25%, transparent 25%), linear-gradient(45deg, transparent 75%, rgba(128,128,128,0.12) 75%), linear-gradient(-45deg, transparent 75%, rgba(128,128,128,0.12) 75%)',
                backgroundSize: '20px 20px',
                backgroundPosition: '0 0, 0 10px, 10px -10px, -10px 0px',
              }
            : undefined
        }
      >
        <img
          src={url}
          alt={name}
          onLoad={(e) => setDims({ w: e.currentTarget.naturalWidth, h: e.currentTarget.naturalHeight })}
          onError={() => setBroken(true)}
          style={{
            transform: `scale(${scale}) rotate(${rotate}deg)`,
            transition: 'transform 120ms ease',
          }}
          className="max-h-full max-w-full object-contain"
        />
      </div>
    </div>
  )
}
