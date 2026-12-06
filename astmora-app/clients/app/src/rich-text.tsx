import { Bold, Code, Heading2, Italic, Link2, List, ListOrdered, Strikethrough } from 'lucide-react'
import { useEffect, useRef, type ReactNode } from 'react'

const ALLOWED = new Set([
  'P',
  'DIV',
  'BR',
  'STRONG',
  'B',
  'EM',
  'I',
  'DEL',
  'S',
  'STRIKE',
  'U',
  'CODE',
  'PRE',
  'H1',
  'H2',
  'H3',
  'UL',
  'OL',
  'LI',
  'A',
  'BLOCKQUOTE',
  'SPAN',
])

const RICH = /<\/?(p|div|br|strong|b|em|i|del|s|strike|u|code|pre|h[1-3]|ul|ol|li|a|blockquote|span)\b/i

export const DETAIL_LIMIT = 8000

export function looksRich(value: string) {
  return RICH.test(value)
}

export function sanitize(html: string) {
  const doc = new DOMParser().parseFromString(`<div>${html}</div>`, 'text/html')
  const root = doc.body.firstElementChild
  if (!root) return ''
  const out = document.createElement('div')
  const copy = (source: Node, target: Node) => {
    for (const child of [...source.childNodes]) {
      if (child.nodeType === Node.TEXT_NODE) {
        target.appendChild(document.createTextNode(child.textContent ?? ''))
        continue
      }
      if (child.nodeType !== Node.ELEMENT_NODE) continue
      const element = child as HTMLElement
      if (!ALLOWED.has(element.tagName)) {
        copy(element, target)
        continue
      }
      if (element.tagName === 'A') {
        const href = (element.getAttribute('href') ?? '').trim()
        if (!/^(https?:|mailto:)/i.test(href)) {
          copy(element, target)
          continue
        }
        const link = document.createElement('a')
        link.setAttribute('href', href)
        link.setAttribute('rel', 'noreferrer')
        copy(element, link)
        target.appendChild(link)
        continue
      }
      const next = document.createElement(element.tagName.toLowerCase())
      copy(element, next)
      target.appendChild(next)
    }
  }
  copy(root, out)
  return out.innerHTML.trim()
}

export function htmlToStored(html: string) {
  const clean = sanitize(html)
  const text = clean
    .replace(/<[^>]+>/g, '')
    .replace(/&nbsp;/g, ' ')
    .replace(/&amp;/g, '&')
    .trim()
  return text ? clean : ''
}

function escapeHtml(value: string) {
  return value
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
}

export function toEditorHtml(detail: string) {
  if (!detail.trim()) return ''
  if (looksRich(detail)) return sanitize(detail)
  return escapeHtml(detail)
    .split(/\n{2,}/)
    .map((part) => `<p>${part.replace(/\n/g, '<br>')}</p>`)
    .join('')
}

const BODY_CLASS =
  'text-sm leading-6 [&_a]:text-link [&_a]:underline [&_blockquote]:my-2 [&_blockquote]:border-s-2 [&_blockquote]:border-border [&_blockquote]:ps-3 [&_blockquote]:text-muted-foreground [&_code]:rounded [&_code]:bg-muted [&_code]:px-1 [&_h2]:mt-3 [&_h2]:text-base [&_h2]:font-semibold [&_ol]:my-2 [&_ol]:list-decimal [&_ol]:ps-5 [&_p]:my-2 [&_pre]:my-2 [&_pre]:overflow-x-auto [&_pre]:rounded-lg [&_pre]:bg-muted [&_pre]:p-2 [&_ul]:my-2 [&_ul]:list-disc [&_ul]:ps-5'

export function RichBody({ value }: { value: string }) {
  return <div className={BODY_CLASS} dangerouslySetInnerHTML={{ __html: sanitize(value) }} />
}

function run(command: string, value?: string) {
  document.execCommand(command, false, value)
}

export function RichText({
  value,
  onChange,
  label,
  placeholder = '写说明。可以加粗、列表和链接。',
}: {
  value: string
  onChange: (html: string) => void
  label: string
  placeholder?: string
}) {
  const ref = useRef<HTMLDivElement>(null)

  useEffect(() => {
    const node = ref.current
    if (!node || document.activeElement === node) return
    if (node.innerHTML !== value) node.innerHTML = value
  }, [value])

  function emit() {
    onChange(htmlToStored(ref.current?.innerHTML ?? ''))
  }

  function mark(command: string, argument?: string) {
    ref.current?.focus()
    run(command, argument)
    emit()
  }

  function code() {
    const node = ref.current
    const selection = window.getSelection()
    if (!node || !selection || selection.rangeCount === 0) return
    node.focus()
    const range = selection.getRangeAt(0)
    if (!node.contains(range.commonAncestorContainer)) return
    const element = document.createElement('code')
    try {
      range.surroundContents(element)
    } catch {
      element.appendChild(range.extractContents())
      range.insertNode(element)
    }
    emit()
  }

  function link() {
    const href = window.prompt('链接地址，以 http://、https:// 或 mailto: 开头')
    if (!href) return
    const clean = href.trim()
    if (!/^(https?:|mailto:)/i.test(clean)) return
    mark('createLink', clean)
  }

  const count = [...htmlToStored(value)].length

  return (
    <div className="overflow-hidden rounded-lg border border-border bg-background">
      <div className="flex flex-wrap items-center gap-0.5 border-b border-border px-1 py-1" aria-label={`${label}格式`}>
        <Tool label="加粗" onClick={() => mark('bold')}>
          <Bold size={14} />
        </Tool>
        <Tool label="斜体" onClick={() => mark('italic')}>
          <Italic size={14} />
        </Tool>
        <Tool label="删除线" onClick={() => mark('strikeThrough')}>
          <Strikethrough size={14} />
        </Tool>
        <Tool label="代码" onClick={code}>
          <Code size={14} />
        </Tool>
        <Tool label="小标题" onClick={() => mark('formatBlock', '<h2>')}>
          <Heading2 size={14} />
        </Tool>
        <Tool label="列表" onClick={() => mark('insertUnorderedList')}>
          <List size={14} />
        </Tool>
        <Tool label="编号" onClick={() => mark('insertOrderedList')}>
          <ListOrdered size={14} />
        </Tool>
        <Tool label="链接" onClick={link}>
          <Link2 size={14} />
        </Tool>
        <span className={`ms-auto pe-1 text-[11px] ${count > DETAIL_LIMIT ? 'text-destructive' : 'text-muted-foreground'}`}>
          {count}/{DETAIL_LIMIT}
        </span>
      </div>
      <div
        ref={ref}
        role="textbox"
        aria-multiline="true"
        aria-label={label}
        data-placeholder={placeholder}
        contentEditable
        suppressContentEditableWarning
        onInput={emit}
        onBlur={emit}
        className={`${BODY_CLASS} min-h-56 px-3 py-2 outline-none empty:before:text-muted-foreground empty:before:content-[attr(data-placeholder)]`}
      />
    </div>
  )
}

function Tool({ label, onClick, children }: { label: string; onClick: () => void; children: ReactNode }) {
  return (
    <button
      type="button"
      aria-label={label}
      title={label}
      className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground hover:bg-accent hover:text-foreground"
      onMouseDown={(event) => event.preventDefault()}
      onClick={onClick}
    >
      {children}
    </button>
  )
}
