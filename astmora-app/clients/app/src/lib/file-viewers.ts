export type FileViewerId =
  | 'whiteboard'
  | 'flowchart'
  | 'mindmap'
  | 'office'
  | 'spreadsheet'
  | 'archive'
  | 'html-preview'
  | 'markdown'
  | 'image'
  | 'pdf'
  | 'media'
  | 'code'
  | 'hex'

export type FileViewerDefinition = {
  id: FileViewerId
  label: string
  description: string
  extensions: string[]
  priority: number
  canEdit?: boolean
  supportsRemote?: boolean
}

const DEFAULT_PREFS_KEY = 'astmora:file-viewer-defaults'

export const FILE_VIEWERS: FileViewerDefinition[] = [
  {
    id: 'whiteboard',
    label: '白板画布',
    description: 'Excalidraw JSON 矢量白板预览与编辑',
    extensions: ['excalidraw', 'excalidrawlib'],
    priority: 120,
    canEdit: true,
    supportsRemote: true,
  },
  {
    id: 'flowchart',
    label: '流程图编辑器',
    description: 'Draw.io XML 流程图渲染与拖拽编辑',
    extensions: ['drawio'],
    priority: 120,
    canEdit: true,
    supportsRemote: true,
  },
  {
    id: 'mindmap',
    label: '思维导图',
    description: '思绪 (.smm/.mind) 编辑与 XMind 树状预览',
    extensions: ['smm', 'mind', 'xmind'],
    priority: 120,
    canEdit: true,
    supportsRemote: true,
  },
  {
    id: 'office',
    label: 'Office 文档阅读器',
    description: '纯本地解析 DOCX / XLSX / PPTX 文档结构',
    extensions: ['docx', 'xlsx', 'pptx'],
    priority: 110,
    canEdit: false,
    supportsRemote: false,
  },
  {
    id: 'spreadsheet',
    label: '表格视图',
    description: 'CSV / TSV 可排序、可筛选数据网格',
    extensions: ['csv', 'tsv'],
    priority: 105,
    canEdit: false,
    supportsRemote: true,
  },
  {
    id: 'archive',
    label: '压缩包浏览器',
    description: '在线浏览 ZIP / TAR / TGZ / APK / EPUB 并按需解压',
    extensions: ['zip', 'tar', 'gz', 'tgz', 'apk', 'jar', 'epub'],
    priority: 100,
    canEdit: false,
    supportsRemote: false,
  },
  {
    id: 'html-preview',
    label: 'HTML 实时预览',
    description: '沙箱 iframe 网页原型预览',
    extensions: ['html', 'htm'],
    priority: 95,
    canEdit: false,
    supportsRemote: true,
  },
  {
    id: 'markdown',
    label: 'Markdown 阅读与分栏',
    description: '富文本渲染、源码与实时分栏编辑',
    extensions: ['md', 'mdx'],
    priority: 90,
    canEdit: true,
    supportsRemote: true,
  },
  {
    id: 'image',
    label: '图片看图器',
    description: '缩放、旋转与透明网格背景预览',
    extensions: ['png', 'jpg', 'jpeg', 'gif', 'webp', 'svg', 'bmp', 'ico', 'avif'],
    priority: 85,
    canEdit: false,
    supportsRemote: true,
  },
  {
    id: 'pdf',
    label: 'PDF 阅读器',
    description: '内嵌 PDF 文档预览',
    extensions: ['pdf'],
    priority: 85,
    canEdit: false,
    supportsRemote: true,
  },
  {
    id: 'media',
    label: '音视频播放器',
    description: '支持 Range 拖拽进度的音视频播放器',
    extensions: ['mp3', 'wav', 'ogg', 'flac', 'm4a', 'aac', 'opus', 'mp4', 'webm', 'mov', 'mkv', 'm4v'],
    priority: 85,
    canEdit: false,
    supportsRemote: true,
  },
  {
    id: 'code',
    label: '代码 / 文本编辑器',
    description: '语法高亮源码阅读与行编辑',
    extensions: ['*'],
    priority: 10,
    canEdit: true,
    supportsRemote: true,
  },
  {
    id: 'hex',
    label: '十六进制查看器',
    description: '按偏移量分页检查二进制字节与 ASCII',
    extensions: ['*'],
    priority: 1,
    canEdit: false,
    supportsRemote: false,
  },
]

export function extFromPath(path: string): string {
  const base = path.split('/').pop() ?? path
  const lower = base.toLowerCase()
  if (lower.endsWith('.tar.gz')) return 'tgz'
  const dot = lower.lastIndexOf('.')
  if (dot <= 0) return ''
  return lower.slice(dot + 1)
}

export function readViewerDefaults(): Record<string, FileViewerId> {
  try {
    const raw = localStorage.getItem(DEFAULT_PREFS_KEY)
    if (!raw) return {}
    const parsed = JSON.parse(raw) as Record<string, unknown>
    const out: Record<string, FileViewerId> = {}
    for (const [k, v] of Object.entries(parsed)) {
      if (typeof v === 'string' && FILE_VIEWERS.some((fv) => fv.id === v)) {
        out[k] = v as FileViewerId
      }
    }
    return out
  } catch {
    return {}
  }
}

export function setViewerDefaultForExt(ext: string, viewerId: FileViewerId) {
  if (!ext) return
  try {
    const next = { ...readViewerDefaults(), [ext.toLowerCase()]: viewerId }
    localStorage.setItem(DEFAULT_PREFS_KEY, JSON.stringify(next))
  } catch {
    // ignore storage quota errors
  }
}

export function matchingViewersForPath(path: string, isRemote: boolean): FileViewerDefinition[] {
  const ext = extFromPath(path)
  const list = FILE_VIEWERS.filter((v) => {
    if (isRemote && v.supportsRemote === false) return false
    return v.extensions.includes('*') || (ext !== '' && v.extensions.includes(ext))
  })
  return list.sort((a, b) => b.priority - a.priority)
}

export function resolveDefaultViewer(path: string, isRemote: boolean): FileViewerId {
  const ext = extFromPath(path)
  const candidates = matchingViewersForPath(path, isRemote)
  const prefs = readViewerDefaults()
  const saved = ext ? prefs[ext] : undefined
  if (saved && candidates.some((c) => c.id === saved)) {
    return saved
  }
  return candidates[0]?.id ?? 'code'
}

export type FileTemplate = {
  id: string
  label: string
  defaultExt: string
  defaultName: string
  content: string
}

export const NEW_FILE_TEMPLATES: FileTemplate[] = [
  {
    id: 'blank',
    label: '空白文本文件',
    defaultExt: 'txt',
    defaultName: '新建文档.txt',
    content: '',
  },
  {
    id: 'markdown',
    label: 'Markdown 笔记 (.md)',
    defaultExt: 'md',
    defaultName: '新建笔记.md',
    content: '# 标题\n\n在这里记录想法、方案与待办事项。\n',
  },
  {
    id: 'whiteboard',
    label: '白板画布 (.excalidraw)',
    defaultExt: 'excalidraw',
    defaultName: '新建白板.excalidraw',
    content: JSON.stringify(
      {
        type: 'excalidraw',
        version: 2,
        source: 'astmora-workbench',
        elements: [
          {
            id: 'node-1',
            type: 'rectangle',
            x: 120,
            y: 100,
            width: 220,
            height: 80,
            strokeColor: '#2d8b62',
            backgroundColor: '#2d8b6218',
            text: '开始绘制白板',
          },
        ],
        appState: { viewBackgroundColor: 'transparent' },
      },
      null,
      2,
    ),
  },
  {
    id: 'flowchart',
    label: '流程图 (.drawio)',
    defaultExt: 'drawio',
    defaultName: '新建流程图.drawio',
    content: `<mxfile host="astmora">
  <diagram name="Flowchart" id="flow-1">
    <mxGraphModel>
      <root>
        <mxCell id="0" />
        <mxCell id="1" parent="0" />
        <mxCell id="2" value="开始" style="rounded=1;whiteSpace=wrap;html=1;" vertex="1" parent="1">
          <mxGeometry x="120" y="80" width="140" height="56" as="geometry" />
        </mxCell>
        <mxCell id="3" value="处理步骤" style="whiteSpace=wrap;html=1;" vertex="1" parent="1">
          <mxGeometry x="120" y="200" width="140" height="56" as="geometry" />
        </mxCell>
        <mxCell id="4" value="" style="endArrow=classic;html=1;" edge="1" parent="1" source="2" target="3">
          <mxGeometry relative="1" as="geometry" />
        </mxCell>
      </root>
    </mxGraphModel>
  </diagram>
</mxfile>
`,
  },
  {
    id: 'mindmap',
    label: '思维导图 (.smm)',
    defaultExt: 'smm',
    defaultName: '新建思维导图.smm',
    content: JSON.stringify(
      {
        root: {
          data: { text: '核心主题' },
          children: [
            {
              data: { text: '目标拆解' },
              children: [{ data: { text: '里程碑 1' }, children: [] }],
            },
            {
              data: { text: '关键资源' },
              children: [],
            },
          ],
        },
      },
      null,
      2,
    ),
  },
  {
    id: 'csv',
    label: '数据表格 (.csv)',
    defaultExt: 'csv',
    defaultName: '新建表格.csv',
    content: '名称,状态,负责人,备注\n任务示例,进行中,Astmora,点击表头可排序\n',
  },
  {
    id: 'html',
    label: 'HTML 原型 (.html)',
    defaultExt: 'html',
    defaultName: '原型页.html',
    content: `<!doctype html>
<html lang="zh-CN">
<head>
  <meta charset="utf-8" />
  <title>原型预览</title>
  <style>
    body { font-family: system-ui, sans-serif; padding: 32px; background: #11161d; color: #eef2f7; }
    .card { max-width: 560px; padding: 24px; border-radius: 12px; border: 1px solid #2b3441; background: #18202a; }
  </style>
</head>
<body>
  <div class="card">
    <h2>Astmora HTML 实时预览</h2>
    <p>切换到源码模式修改后即可在沙箱中实时预览效果。</p>
  </div>
</body>
</html>
`,
  },
]
