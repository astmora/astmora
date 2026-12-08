// Small syntax highlighter for the execution panel (light and dark palettes).
// Unsupported languages stay unstyled so a diff can keep word-level marks.

export type HighlightStyle =
  | 'keyword'
  | 'comment'
  | 'string'
  | 'number'
  | 'literal'
  | 'function'
  | 'definition'
  | 'class'
  | 'type'
  | 'property'
  | 'variable'
  | 'operator'
  | 'punctuation'
  | 'regexp'
  | 'escape'

export type HighlightToken = {
  text: string
  style: HighlightStyle | null
}

const ALIASES: Record<string, string> = {
  typescript: 'ts',
  javascript: 'js',
  python: 'py',
  rust: 'rs',
  shell: 'sh',
  bash: 'sh',
  zsh: 'sh',
  sh: 'sh',
  jsonc: 'json',
  markdown: 'md',
  mdx: 'md',
  yml: 'yaml',
  htm: 'html',
  xhtml: 'html',
  xml: 'html',
  svg: 'html',
  vue: 'html',
  svelte: 'html',
  scss: 'css',
  less: 'css',
  golang: 'go',
  ini: 'toml',
  cfg: 'toml',
  conf: 'toml',
  properties: 'toml',
  h: 'c',
  cc: 'cpp',
  cxx: 'cpp',
  hpp: 'cpp',
  hh: 'cpp',
  hxx: 'cpp',
  kts: 'kt',
  kotlin: 'kt',
  ruby: 'rb',
  csharp: 'cs',
}

const SUPPORTED = new Set([
  'ts',
  'tsx',
  'js',
  'jsx',
  'mjs',
  'cjs',
  'py',
  'rs',
  'json',
  'sh',
  'md',
  'css',
  'html',
  'toml',
  'yaml',
  'go',
  'sql',
  'java',
  'c',
  'cpp',
  'cs',
  'kt',
  'scala',
  'dart',
  'swift',
  'php',
  'rb',
  'lua',
  'zig',
])

type Family = 'js' | 'py' | 'rs' | 'sh' | 'go' | 'sql' | 'c' | 'rb' | 'lua'

const JS_KEYWORDS = new Set(
  'as async await break case catch class const continue debugger default delete do else enum export extends false finally for from function if implements import in instanceof interface let new of package private protected public return static super switch this throw try type typeof var void while with yield declare namespace module readonly abstract satisfies keyof infer is override'.split(
    ' ',
  ),
)
const PY_KEYWORDS = new Set(
  'and as assert async await break class continue def del elif else except finally for from global if import in is lambda nonlocal not or pass raise return try while with yield match case'.split(
    ' ',
  ),
)
const RS_KEYWORDS = new Set(
  'as async await break const continue crate dyn else enum extern fn for if impl in let loop match mod move mut pub ref return self Self static struct super trait type unsafe use where while async'.split(
    ' ',
  ),
)
const SH_KEYWORDS = new Set(
  'if then else elif fi for while do done case esac in function select until time coproc export local return exit set unset source'.split(
    ' ',
  ),
)
const LITERALS = new Set(['true', 'false', 'null', 'undefined', 'None', 'True', 'False'])
const DEF_KEYWORDS = new Set([
  'function',
  'class',
  'def',
  'fn',
  'func',
  'fun',
  'interface',
  'type',
  'struct',
  'enum',
  'trait',
  'const',
  'let',
  'var',
  'impl',
  'record',
])
const CLASS_KEYWORDS = new Set(['class', 'struct', 'enum', 'trait', 'interface', 'type', 'record', 'protocol', 'object'])

export function normalizeLanguage(language: string | null | undefined): string | null {
  if (!language) return null
  const first = language.trim().toLowerCase().split(/\s+/)[0]?.replace(/^\./, '')
  if (!first) return null
  const mapped = ALIASES[first] ?? first
  return SUPPORTED.has(mapped) ? mapped : null
}

export function languageFromPath(path: string | null | undefined): string | null {
  if (!path) return null
  const base = path.split(/[\\/]/).pop() ?? ''
  const dot = base.lastIndexOf('.')
  if (dot <= 0) return null
  return normalizeLanguage(base.slice(dot + 1))
}

export function isLanguageSupported(language: string | null | undefined): boolean {
  return normalizeLanguage(language) !== null
}

const GO_KEYWORDS = new Set(
  'break case chan const continue default defer else fallthrough for func go goto if import interface map package range return select struct switch type var'.split(
    ' ',
  ),
)
const SQL_KEYWORDS = new Set(
  'select from where and or not null is in insert into values update set delete join left right inner outer full on group by order limit offset as create table drop alter primary key foreign references distinct union all exists between like case when then else end begin commit rollback having constraint index view trigger function return default true false asc desc'.split(
    ' ',
  ),
)
const JAVA_KEYWORDS = new Set(
  'abstract assert boolean break byte case catch char class const continue default do double else enum extends final finally float for goto if implements import instanceof int interface long native new package private protected public return short static strictfp super switch synchronized this throw throws transient try void volatile while yield var record sealed permits'.split(
    ' ',
  ),
)
const C_KEYWORDS = new Set(
  'auto break case char const continue default do double else enum extern float for goto if inline int long register return short signed sizeof static struct switch typedef union unsigned void volatile while restrict alignas alignof bool constexpr consteval constinit decltype namespace template typename using virtual class public private protected try catch throw new delete operator friend explicit mutable noexcept nullptr concept requires static_cast dynamic_cast reinterpret_cast const_cast typeid export module'.split(
    ' ',
  ),
)
const CS_KEYWORDS = new Set(
  'abstract as base bool break byte case catch char checked class const continue decimal default delegate do double else enum event explicit extern finally fixed float for foreach goto if implicit in int interface internal is lock long namespace new object operator out override params private protected public readonly ref return sbyte sealed short sizeof stackalloc static string struct switch this throw try typeof uint ulong unchecked unsafe ushort using virtual void volatile while async await var record when yield get set init nint nuint required file scoped'.split(
    ' ',
  ),
)
const KT_KEYWORDS = new Set(
  'as break class continue do else for fun if in interface is object package return super this throw try typealias typeof val var when while by catch constructor delegate dynamic field file finally get import init param property receiver set setparam where actual abstract annotation companion const crossinline data enum expect external final infix inline inner internal lateinit noinline open operator out override private protected public reified sealed suspend tailrec vararg yield'.split(
    ' ',
  ),
)
const SCALA_KEYWORDS = new Set(
  'abstract case catch class def do else extends final finally for forSome if implicit import lazy match new object override package private protected return sealed super this throw trait try type val var while with yield given using enum export'.split(
    ' ',
  ),
)
const DART_KEYWORDS = new Set(
  'abstract as assert async await break case catch class const continue covariant default deferred do dynamic else enum export extends extension external factory final finally for get hide if implements import in interface is late library mixin new on operator part required rethrow return set show static super switch sync this throw try typedef var void while with yield'.split(
    ' ',
  ),
)
const SWIFT_KEYWORDS = new Set(
  'associatedtype break case catch class continue default defer deinit do else enum extension fallthrough fileprivate for func guard if import in init inout internal is let open operator private protocol public repeat rethrows return self Self static struct subscript super switch throw throws try typealias var where while actor async await convenience dynamic final indirect lazy mutating none nonmutating optional override postfix precedence prefix required unowned weak'.split(
    ' ',
  ),
)
const PHP_KEYWORDS = new Set(
  'abstract and array as break callable case catch class clone const continue declare default die do echo else elseif empty enddeclare endfor endforeach endif endswitch endwhile eval exit extends final finally fn for foreach function global goto if implements include include_once instanceof insteadof interface isset list match namespace new or print private protected public require require_once return static switch throw trait try unset use var while xor yield from'.split(
    ' ',
  ),
)
const ZIG_KEYWORDS = new Set(
  'addrspace align allowzero and anyframe anytype asm async await break callconv catch comptime const continue defer else enum errdefer error export extern fn for if inline noalias noinline nosuspend or orelse packed pub resume return linksection struct suspend switch test threadlocal try union unreachable usingnamespace var volatile while'.split(
    ' ',
  ),
)
const RB_KEYWORDS = new Set(
  'alias and begin break case class def do else elsif end ensure for if in module next not or redo rescue retry return self super then undef unless until when while yield'.split(
    ' ',
  ),
)
const LUA_KEYWORDS = new Set(
  'and break do else elseif end for function goto if in local not or repeat return then until while'.split(' '),
)
const C_LIKE = new Set(['java', 'c', 'cpp', 'cs', 'kt', 'scala', 'dart', 'swift', 'php', 'zig'])
const C_KEYWORD_SET: Record<string, Set<string>> = {
  java: JAVA_KEYWORDS,
  c: C_KEYWORDS,
  cpp: C_KEYWORDS,
  cs: CS_KEYWORDS,
  kt: KT_KEYWORDS,
  scala: SCALA_KEYWORDS,
  dart: DART_KEYWORDS,
  swift: SWIFT_KEYWORDS,
  php: PHP_KEYWORDS,
  zig: ZIG_KEYWORDS,
}

function familyOf(language: string): Family {
  if (language === 'py') return 'py'
  if (language === 'rs') return 'rs'
  if (language === 'sh') return 'sh'
  if (language === 'go') return 'go'
  if (language === 'sql') return 'sql'
  if (language === 'rb') return 'rb'
  if (language === 'lua') return 'lua'
  if (C_LIKE.has(language)) return 'c'
  return 'js'
}

function keywordsOf(family: Family, language = ''): Set<string> {
  if (family === 'py') return PY_KEYWORDS
  if (family === 'rs') return RS_KEYWORDS
  if (family === 'sh') return SH_KEYWORDS
  if (family === 'go') return GO_KEYWORDS
  if (family === 'sql') return SQL_KEYWORDS
  if (family === 'c') return C_KEYWORD_SET[language] ?? JAVA_KEYWORDS
  if (family === 'rb') return RB_KEYWORDS
  if (family === 'lua') return LUA_KEYWORDS
  return JS_KEYWORDS
}

function plainLine(line: string): HighlightToken[] {
  return [{ text: line, style: null }]
}

export function highlightCode(code: string, language: string | null | undefined): HighlightToken[][] {
  const lines = code.split('\n')
  const lang = normalizeLanguage(language)
  if (!lang || code.length > 100_000) return lines.map(plainLine)
  const tokens =
    lang === 'json'
      ? scanJson(code)
      : lang === 'md'
        ? scanMarkdown(code)
        : lang === 'css'
          ? scanCss(code)
          : lang === 'html'
            ? scanHtml(code)
            : lang === 'toml'
              ? scanToml(code)
              : lang === 'yaml'
                ? scanYaml(code)
                : scan(code, familyOf(lang), false, lang).tokens
  return splitTokens(tokens, lines.length)
}

function splitTokens(tokens: HighlightToken[], lineCount: number): HighlightToken[][] {
  const lines: HighlightToken[][] = Array.from({ length: lineCount }, () => [])
  let line = 0
  for (const token of tokens) {
    const parts = token.text.split('\n')
    parts.forEach((part, index) => {
      if (index > 0) {
        line += 1
      }
      if (part && line < lines.length) lines[line].push({ text: part, style: token.style })
    })
  }
  if (lines.length === 0) return [[]]
  return lines
}

type Scan = { tokens: HighlightToken[]; end: number }

const MAX_TEMPLATE_DEPTH = 16

function scan(
  code: string,
  family: Family,
  stopAtBrace: boolean,
  language = '',
  templateDepth = 0,
): Scan {
  const tokens: HighlightToken[] = []
  const keywords = keywordsOf(family, language)
  const slashComment = family !== 'sh' && family !== 'py' && family !== 'rb' && family !== 'lua'
  const hashComment = family === 'py' || family === 'sh' || family === 'rb' || language === 'php'
  const n = code.length
  let i = 0
  let depth = 0
  let expectRegex = true
  let prevText = ''

  const push = (text: string, style: HighlightStyle | null) => {
    if (!text) return
    const last = tokens[tokens.length - 1]
    if (last && last.style === style) last.text += text
    else tokens.push({ text, style })
    if (style !== null || text.trim()) {
      prevText = text
    }
  }

  const markSignificant = (text: string) => {
    prevText = text
  }

  while (i < n) {
    const before = i
    const c = code[i]
    if (stopAtBrace && c === '}' && depth === 0) return { tokens, end: i }

    do {
      if (c === ' ' || c === '\t' || c === '\n' || c === '\r') {
        let j = i + 1
        while (j < n && (code[j] === ' ' || code[j] === '\t' || code[j] === '\n' || code[j] === '\r')) j += 1
        push(code.slice(i, j), null)
        i = j
        continue
      }

      if (slashComment && c === '/' && code[i + 1] === '/') {
        const start = i
        i += 2
        while (i < n && code[i] !== '\n') i += 1
        push(code.slice(start, i), 'comment')
        expectRegex = false
        continue
      }
      if (family === 'sql' && c === '-' && code[i + 1] === '-') {
        const start = i
        i += 2
        while (i < n && code[i] !== '\n') i += 1
        push(code.slice(start, i), 'comment')
        expectRegex = false
        continue
      }
      if (family === 'lua' && c === '-' && code[i + 1] === '-') {
        const start = i
        if (code.startsWith('--[[', i)) {
          const end = code.indexOf(']]', i + 4)
          i = end < 0 ? n : end + 2
        } else {
          i += 2
          while (i < n && code[i] !== '\n') i += 1
        }
        push(code.slice(start, i), 'comment')
        expectRegex = false
        continue
      }
      if (hashComment && c === '#') {
        const start = i
        i += 1
        while (i < n && code[i] !== '\n') i += 1
        push(code.slice(start, i), 'comment')
        expectRegex = false
        continue
      }
      if ((language === 'c' || language === 'cpp') && c === '#' && onlySpaceBefore(code, i)) {
        const end = readIdent(code, i + 1)
        push(code.slice(i, end), 'keyword')
        i = end
        expectRegex = false
        continue
      }

      if (slashComment && c === '/' && code[i + 1] === '*') {
        const start = i
        i += 2
        while (i < n && !(code[i] === '*' && code[i + 1] === '/')) i += 1
        i = Math.min(n, i + 2)
        push(code.slice(start, i), 'comment')
        expectRegex = false
        continue
      }

      if (family === 'js' && c === '/' && expectRegex) {
        const end = scanRegex(code, i)
        if (end > i) {
          push(code.slice(i, end), 'regexp')
          i = end
          expectRegex = false
          continue
        }
      }

      if (family === 'go' && c === '`') {
        const end = code.indexOf('`', i + 1)
        const stop = end < 0 ? n : end + 1
        push(code.slice(i, stop), 'string')
        i = stop
        expectRegex = false
        continue
      }

      if (family === 'rs' && c === 'r' && (code[i + 1] === '#' || code[i + 1] === '"')) {
        const end = scanRustRaw(code, i)
        if (end > i) {
          push(code.slice(i, end), 'string')
          i = end
          expectRegex = false
          continue
        }
      }

      if (family === 'py' && isIdentStart(c)) {
        const end = readIdent(code, i)
        const word = code.slice(i, end)
        if (isPyPrefix(word) && (code[end] === '"' || code[end] === "'")) {
          i = scanQuoted(code, end, tokens, word, templateDepth)
          expectRegex = false
          markSignificant(word)
          continue
        }
      }

      if (c === '"' || c === "'" || (family === 'js' && c === '`')) {
        if (family === 'rs' && c === "'" && !isRustChar(code, i)) {
          const end = readIdent(code, i + 1)
          push(code.slice(i, end), 'type')
          i = end
          expectRegex = false
          continue
        }
        i = scanQuoted(code, i, tokens, '', templateDepth)
        expectRegex = false
        continue
      }

      if (isDigit(c) || (c === '.' && isDigit(code[i + 1] ?? ''))) {
        const end = scanNumber(code, i)
        if (end > i) {
          push(code.slice(i, end), 'number')
          i = end
          expectRegex = false
          continue
        }
      }

      if (family === 'sh' && c === '$') {
        const end = scanShellDollar(code, i)
        push(code.slice(i, end), 'variable')
        i = end
        expectRegex = false
        continue
      }

      if (language === 'php' && c === '$') {
        const end = isIdentStart(code[i + 1] ?? '') ? readIdent(code, i + 1) : i + 1
        push(code.slice(i, end), 'variable')
        i = end
        expectRegex = false
        continue
      }

      if (
        (language === 'java' || language === 'kt' || language === 'scala' || language === 'cs') &&
        c === '@' &&
        isIdentStart(code[i + 1] ?? '')
      ) {
        const end = readIdent(code, i + 1)
        push(code.slice(i, end), 'function')
        i = end
        expectRegex = false
        continue
      }

      if (family === 'rb' && c === '@') {
        let j = i + 1
        if (code[j] === '@') j += 1
        const end = isIdentStart(code[j] ?? '') ? readIdent(code, j) : j
        push(code.slice(i, end), 'variable')
        i = end
        expectRegex = false
        continue
      }

      if (family === 'rb' && c === ':' && code[i + 1] !== ':' && isIdentStart(code[i + 1] ?? '')) {
        const end = readIdent(code, i + 1)
        push(code.slice(i, end), 'string')
        i = end
        expectRegex = false
        continue
      }

      if (isIdentStart(c)) {
        const end = readIdent(code, i)
        if (end > i) {
          const word = code.slice(i, end)
          let style: HighlightStyle = 'variable'
          const nextCall = nextNonSpace(code, end) === '('
          if (LITERALS.has(word) || (family === 'go' && (word === 'nil' || word === 'iota')) || ((family === 'c' || family === 'rb' || family === 'lua') && (word === 'nil' || word === 'nullptr'))) style = 'literal'
          else if (keywords.has(word)) style = 'keyword'
          else if (CLASS_KEYWORDS.has(prevText)) style = 'class'
          else if (DEF_KEYWORDS.has(prevText)) style = 'definition'
          else if (nextCall) style = 'function'
          else if (prevText === '.' || prevText === '?.') style = 'property'
          else if ((family === 'js' || family === 'rs' || family === 'c') && /[A-Z]/.test(word[0] ?? '')) style = 'type'
          push(word, style)
          i = end
          expectRegex = style === 'keyword'
          markSignificant(word)
          continue
        }
      }

      if (c === '{') depth += 1
      if (c === '}' && depth > 0) depth -= 1

      const opEnd = scanOperator(code, i)
      const text = code.slice(i, opEnd)
      const punct = '()[]{},.;:'.includes(text)
      push(text, punct ? 'punctuation' : 'operator')
      i = opEnd
      expectRegex = !(')]}'.includes(text))
      markSignificant(text)
    } while (false)

    if (i <= before) {
      push(code[before] ?? '', null)
      i = before + 1
    }
  }

  return { tokens, end: n }
}


function pushToken(tokens: HighlightToken[], text: string, style: HighlightStyle | null) {
  if (!text) return
  const last = tokens[tokens.length - 1]
  if (last && last.style === style) last.text += text
  else tokens.push({ text, style })
}

function scanMarkdown(code: string): HighlightToken[] {
  const tokens: HighlightToken[] = []
  const n = code.length
  let i = 0
  let fence = ''
  while (i < n) {
    const before = i
    do {
      const lineStart = i === 0 || code[i - 1] === '\n'
      if (fence) {
        if (code[i] === '\n') {
          pushToken(tokens, '\n', null)
          i += 1
          continue
        }
        if (lineStart && code.startsWith(fence, i)) {
          let j = i + fence.length
          while (j < n && code[j] !== '\n') j += 1
          pushToken(tokens, code.slice(i, j), 'keyword')
          fence = ''
          i = j
          continue
        }
        let j = i
        while (j < n && code[j] !== '\n') j += 1
        pushToken(tokens, code.slice(i, j), 'string')
        i = j
        continue
      }
      if (lineStart && (code.startsWith('```', i) || code.startsWith('~~~', i))) {
        const mark = code[i]
        let j = i
        while (j < n && code[j] === mark) j += 1
        fence = code.slice(i, j)
        while (j < n && code[j] !== '\n') j += 1
        pushToken(tokens, code.slice(i, j), 'keyword')
        i = j
        continue
      }
      if (lineStart) {
        let j = i
        let spaces = 0
        while (code[j] === ' ' && spaces < 3) {
          j += 1
          spaces += 1
        }
        if (code[j] === '#') {
          while (j < n && code[j] !== '\n') j += 1
          pushToken(tokens, code.slice(i, j), 'keyword')
          i = j
          continue
        }
        if (code[j] === '>') {
          while (j < n && code[j] !== '\n') j += 1
          pushToken(tokens, code.slice(i, j), 'comment')
          i = j
          continue
        }
      }
      if (code[i] === '`') {
        const end = code.indexOf('`', i + 1)
        const nl = code.indexOf('\n', i + 1)
        if (end > i && (nl < 0 || end < nl)) {
          pushToken(tokens, code.slice(i, end + 1), 'string')
          i = end + 1
          continue
        }
      }
      if (code[i] === '[') {
        const close = code.indexOf(']', i + 1)
        const nl = code.indexOf('\n', i + 1)
        if (close > i && (nl < 0 || close < nl) && code[close + 1] === '(') {
          const urlEnd = code.indexOf(')', close + 2)
          const nl2 = code.indexOf('\n', close + 2)
          if (urlEnd > close && (nl2 < 0 || urlEnd < nl2)) {
            pushToken(tokens, '[', 'punctuation')
            pushToken(tokens, code.slice(i + 1, close), 'property')
            pushToken(tokens, '](', 'punctuation')
            pushToken(tokens, code.slice(close + 2, urlEnd), 'string')
            pushToken(tokens, ')', 'punctuation')
            i = urlEnd + 1
            continue
          }
        }
      }
      if (code[i] === '\n') {
        pushToken(tokens, '\n', null)
        i += 1
        continue
      }
      let j = i + 1
      while (j < n && code[j] !== '\n' && code[j] !== '`' && code[j] !== '[') j += 1
      pushToken(tokens, code.slice(i, j), null)
      i = j
    } while (false)

    if (i <= before) {
      pushToken(tokens, code[before] ?? '', null)
      i = before + 1
    }
  }
  return tokens
}

function scanCss(code: string): HighlightToken[] {
  const tokens: HighlightToken[] = []
  const n = code.length
  let i = 0
  let depth = 0
  while (i < n) {
    const before = i
    const c = code[i]
    do {
      if (c === ' ' || c === '\t' || c === '\n' || c === '\r') {
        let j = i + 1
        while (j < n && /\s/.test(code[j])) j += 1
        pushToken(tokens, code.slice(i, j), null)
        i = j
        continue
      }
      if (c === '/' && code[i + 1] === '*') {
        const start = i
        i += 2
        while (i < n && !(code[i] === '*' && code[i + 1] === '/')) i += 1
        i = Math.min(n, i + 2)
        pushToken(tokens, code.slice(start, i), 'comment')
        continue
      }
      if (c === '"' || c === "'") {
        i = scanQuoted(code, i, tokens, '')
        continue
      }
      if (c === '@') {
        const end = readIdent(code, i + 1)
        pushToken(tokens, code.slice(i, end), 'keyword')
        i = end
        continue
      }
      if (c === '#') {
        let j = i + 1
        while (j < n && /[0-9a-f]/i.test(code[j])) j += 1
        const len = j - (i + 1)
        const color = depth > 0 && [3, 4, 6, 8].includes(len) && !/[A-Za-z0-9_-]/.test(code[j] ?? '')
        if (color) {
          pushToken(tokens, code.slice(i, j), 'number')
          i = j
          continue
        }
        if (depth === 0) {
          while (j < n && /[A-Za-z0-9_-]/.test(code[j])) j += 1
          if (j > i + 1) {
            pushToken(tokens, code.slice(i, j), 'type')
            i = j
            continue
          }
        }
      }
      if (c === '!' && /^\s*important/.test(code.slice(i + 1))) {
        const rest = /^!\s*important/.exec(code.slice(i))
        const end = i + (rest ? rest[0].length : 1)
        pushToken(tokens, code.slice(i, end), 'keyword')
        i = end
        continue
      }
      if (isDigit(c) || (c === '.' && isDigit(code[i + 1] ?? ''))) {
        let end = scanNumber(code, i)
        while (end < n && /[a-z%]/i.test(code[end])) end += 1
        if (end > i) {
          pushToken(tokens, code.slice(i, end), 'number')
          i = end
          continue
        }
      }
      if (isIdentStart(c)) {
        const end = readIdent(code, i)
        if (end > i) {
          const word = code.slice(i, end)
          const next = nextNonSpace(code, end)
          let style: HighlightStyle | null = depth === 0 ? 'type' : null
          if (next === '(') style = 'function'
          else if (depth > 0 && next === ':') style = 'property'
          else if (word === 'from' || word === 'to') style = 'keyword'
          pushToken(tokens, word, style)
          i = end
          continue
        }
      }
      if (c === '{') depth += 1
      if (c === '}' && depth > 0) depth -= 1
      pushToken(tokens, c, '()[]{},.;:'.includes(c) ? 'punctuation' : 'operator')
      i += 1
    } while (false)

    if (i <= before) {
      pushToken(tokens, code[before] ?? '', null)
      i = before + 1
    }
  }
  return tokens
}

function scanHtml(code: string): HighlightToken[] {
  const tokens: HighlightToken[] = []
  const n = code.length
  let i = 0
  while (i < n) {
    const before = i
    do {
      if (code.startsWith('<!--', i)) {
        const end = code.indexOf('-->', i + 4)
        const stop = end < 0 ? n : end + 3
        pushToken(tokens, code.slice(i, stop), 'comment')
        i = stop
        continue
      }
      if (code[i] !== '<') {
        let j = i + 1
        while (j < n && code[j] !== '<') j += 1
        pushToken(tokens, code.slice(i, j), null)
        i = j
        continue
      }
      pushToken(tokens, '<', 'punctuation')
      i += 1
      if (code[i] === '/') {
        pushToken(tokens, '/', 'punctuation')
        i += 1
      } else if (code[i] === '!') {
        const end = readIdent(code, i + 1)
        pushToken(tokens, code.slice(i, end), 'keyword')
        i = end
      }
      if (isIdentStart(code[i] ?? '')) {
        const end = readIdent(code, i)
        pushToken(tokens, code.slice(i, end), 'keyword')
        i = end
      }
      while (i < n && code[i] !== '>') {
        const innerBefore = i
        const c = code[i]
        do {
          if (c === '"' || c === "'") {
            i = scanQuoted(code, i, tokens, '')
            continue
          }
          if (c === ' ' || c === '\t' || c === '\n' || c === '\r') {
            let j = i + 1
            while (j < n && /\s/.test(code[j]) && code[j] !== '>') j += 1
            pushToken(tokens, code.slice(i, j), null)
            i = j
            continue
          }
          if (c === '=') {
            pushToken(tokens, '=', 'operator')
            i += 1
            continue
          }
          if (isIdentStart(c)) {
            const end = readIdent(code, i)
            if (end > i) {
              const next = nextNonSpace(code, end)
              pushToken(tokens, code.slice(i, end), next === '=' ? 'property' : 'variable')
              i = end
              continue
            }
          }
          pushToken(tokens, c, 'punctuation')
          i += 1
        } while (false)

        if (i <= innerBefore) {
          pushToken(tokens, code[innerBefore] ?? '', null)
          i = innerBefore + 1
        }
      }
      if (code[i] === '>') {
        pushToken(tokens, '>', 'punctuation')
        i += 1
      }
    } while (false)

    if (i <= before) {
      pushToken(tokens, code[before] ?? '', null)
      i = before + 1
    }
  }
  return tokens
}

function scanToml(code: string): HighlightToken[] {
  const tokens: HighlightToken[] = []
  const n = code.length
  let i = 0
  while (i < n) {
    const before = i
    const c = code[i]
    const lineStart = i === 0 || code[i - 1] === '\n'
    do {
      if (c === ' ' || c === '\t' || c === '\n' || c === '\r') {
        let j = i + 1
        while (j < n && /\s/.test(code[j])) j += 1
        pushToken(tokens, code.slice(i, j), null)
        i = j
        continue
      }
      if (c === '#' || c === ';') {
        let j = i + 1
        while (j < n && code[j] !== '\n') j += 1
        pushToken(tokens, code.slice(i, j), 'comment')
        i = j
        continue
      }
      if (c === '"' || c === "'") {
        i = scanQuoted(code, i, tokens, '')
        continue
      }
      if (lineStart && c === '[') {
        let j = i
        while (j < n && code[j] !== '\n' && code[j] !== '#') j += 1
        const chunk = code.slice(i, j).trim()
        const inner = chunk.replace(/^\[+/, '').replace(/\]+$/, '')
        if (chunk.startsWith('[') && chunk.endsWith(']') && inner && !inner.includes(',') && !/^\d/.test(inner)) {
          pushToken(tokens, code.slice(i, j), 'keyword')
          i = j
          continue
        }
      }
      if (/[A-Za-z0-9_-]/.test(c)) {
        let j = i
        while (j < n && /[A-Za-z0-9_-]/.test(code[j])) j += 1
        let k = j
        while (k < n && (code[k] === '.' || code[k] === ' ')) {
          const next = k + 1
          if (!/[A-Za-z0-9_-]/.test(code[next] ?? '')) break
          k = next
          while (k < n && /[A-Za-z0-9_-]/.test(code[k])) k += 1
        }
        if (k === i) {
          pushToken(tokens, c, 'punctuation')
          i += 1
          continue
        }
        const word = code.slice(i, k)
        const bare = word.trim()
        const next = nextNonSpace(code, k)
        let style: HighlightStyle | null = 'variable'
        if (next === '=') style = 'property'
        else if (bare === 'true' || bare === 'false') style = 'literal'
        else if (/^\d/.test(bare)) style = 'number'
        pushToken(tokens, code.slice(i, k), style)
        i = k
        continue
      }
      pushToken(tokens, c, c === '=' || c === '.' ? 'operator' : 'punctuation')
      i += 1
    } while (false)

    if (i <= before) {
      pushToken(tokens, code[before] ?? '', null)
      i = before + 1
    }
  }
  return tokens
}

function scanYaml(code: string): HighlightToken[] {
  const tokens: HighlightToken[] = []
  const n = code.length
  let i = 0
  while (i < n) {
    const before = i
    const c = code[i]
    const lineStart = i === 0 || code[i - 1] === '\n'
    do {
      if (c === ' ' || c === '\t' || c === '\n' || c === '\r') {
        let j = i + 1
        while (j < n && (code[j] === ' ' || code[j] === '\t' || code[j] === '\n' || code[j] === '\r')) j += 1
        pushToken(tokens, code.slice(i, j), null)
        i = j
        continue
      }
      if (c === '#') {
        let j = i + 1
        while (j < n && code[j] !== '\n') j += 1
        pushToken(tokens, code.slice(i, j), 'comment')
        i = j
        continue
      }
      if (c === '"' || c === "'") {
        i = scanQuoted(code, i, tokens, '')
        continue
      }
      if (lineStart && (code.startsWith('---', i) || code.startsWith('...', i))) {
        pushToken(tokens, code.slice(i, i + 3), 'keyword')
        i += 3
        continue
      }
      if (c === '-' && (lineStart || code[i - 1] === ' ') && (code[i + 1] === ' ' || code[i + 1] === '\n' || i + 1 === n)) {
        pushToken(tokens, '-', 'punctuation')
        i += 1
        continue
      }
      if (isIdentStart(c) || isDigit(c)) {
        const end = isDigit(c) ? scanNumber(code, i) : readIdent(code, i)
        if (end > i) {
          const word = code.slice(i, end)
          let j = end
          while (code[j] === ' ' || code[j] === '\t') j += 1
          const literal = ['true', 'false', 'null', 'yes', 'no', 'on', 'off'].includes(word)
          if (!isDigit(c) && code[j] === ':' && (j + 1 === n || /[\s]/.test(code[j + 1] ?? ' '))) {
            pushToken(tokens, word, 'property')
            if (j > end) pushToken(tokens, code.slice(end, j), null)
            pushToken(tokens, ':', 'punctuation')
            i = j + 1
            continue
          }
          pushToken(tokens, word, literal ? 'literal' : isDigit(c) ? 'number' : null)
          i = end
          continue
        }
      }
      pushToken(tokens, c, c === '|' || c === '>' || c === '&' || c === '*' ? 'operator' : 'punctuation')
      i += 1
    } while (false)

    if (i <= before) {
      pushToken(tokens, code[before] ?? '', null)
      i = before + 1
    }
  }
  return tokens
}
function scanQuoted(
  code: string,
  start: number,
  tokens: HighlightToken[],
  prefix: string,
  templateDepth = 0,
): number {
  const push = (text: string, style: HighlightStyle | null) => {
    if (!text) return
    const last = tokens[tokens.length - 1]
    if (last && last.style === style) last.text += text
    else tokens.push({ text, style })
  }
  if (prefix) push(prefix, 'string')
  const familyQuote = code[start]
  const triple =
    (familyQuote === '"' || familyQuote === "'") &&
    code[start + 1] === familyQuote &&
    code[start + 2] === familyQuote
  const quote = triple ? familyQuote.repeat(3) : familyQuote
  push(quote, 'string')
  let i = start + quote.length
  let plain = ''
  const flush = () => {
    if (!plain) return
    push(plain, 'string')
    plain = ''
  }
  while (i < code.length) {
    if (quote === '`' && templateDepth < MAX_TEMPLATE_DEPTH && code.startsWith('${', i)) {
      flush()
      push('${', 'punctuation')
      i += 2
      const inner = scan(code.slice(i), 'js', true, '', templateDepth + 1)
      for (const token of inner.tokens) push(token.text, token.style)
      i += inner.end
      if (code[i] === '}') {
        push('}', 'punctuation')
        i += 1
      }
      continue
    }
    if (code.startsWith(quote, i)) {
      flush()
      push(quote, 'string')
      return i + quote.length
    }
    if (code[i] === '\\') {
      flush()
      const end = Math.min(code.length, i + 2)
      push(code.slice(i, end), 'escape')
      i = end
      continue
    }
    if (!triple && (code[i] === '\n' || code[i] === '\r')) break
    plain += code[i]
    i += 1
  }
  flush()
  return i
}

function scanRegex(code: string, opening: number): number {
  let klass = false
  for (let i = opening + 1; i < code.length; i += 1) {
    const c = code[i]
    if (c === '\n') return -1
    if (c === '\\') {
      i += 1
      continue
    }
    if (klass && c === ']') klass = false
    else if (!klass && c === '[') klass = true
    else if (!klass && c === '/') {
      let end = i + 1
      while (end < code.length && /[a-z]/i.test(code[end])) end += 1
      return end
    }
  }
  return -1
}

function scanRustRaw(code: string, start: number): number {
  let i = start + 1
  let hashes = 0
  while (code[i] === '#') {
    hashes += 1
    i += 1
  }
  if (code[i] !== '"') return -1
  i += 1
  const close = '"' + '#'.repeat(hashes)
  const at = code.indexOf(close, i)
  return at < 0 ? code.length : at + close.length
}

function isRustChar(code: string, start: number): boolean {
  if (code[start] !== "'") return false
  if (code[start + 1] === '\\') return true
  return code[start + 2] === "'"
}

function scanNumber(code: string, start: number): number {
  let i = start
  if (code[i] === '0' && /[xob]/i.test(code[i + 1] ?? '')) {
    i += 2
    while (i < code.length && /[0-9a-fA-F_]/.test(code[i])) i += 1
    return i
  }
  while (i < code.length && /[0-9_]/.test(code[i])) i += 1
  if (code[i] === '.' && isDigit(code[i + 1] ?? '')) {
    i += 1
    while (i < code.length && /[0-9_]/.test(code[i])) i += 1
  }
  if (code[i] === 'e' || code[i] === 'E') {
    i += 1
    if (code[i] === '+' || code[i] === '-') i += 1
    while (i < code.length && /[0-9_]/.test(code[i])) i += 1
  }
  return i
}

function scanShellDollar(code: string, start: number): number {
  if (code[start + 1] === '{') {
    const end = code.indexOf('}', start + 2)
    return end < 0 ? code.length : end + 1
  }
  if (code[start + 1] === '(') {
    let depth = 0
    for (let i = start + 1; i < code.length; i += 1) {
      if (code[i] === '(') depth += 1
      else if (code[i] === ')') {
        depth -= 1
        if (depth === 0) return i + 1
      }
    }
    return code.length
  }
  let i = start + 1
  while (i < code.length && /[A-Za-z0-9_]/.test(code[i])) i += 1
  return i === start + 1 ? start + 1 : i
}

function scanOperator(code: string, start: number): number {
  const two = code.slice(start, start + 3)
  const triples = ['===', '!==', '**=', '>>>', '>>=', '<<=', '...']
  if (triples.includes(two)) return start + 3
  const pair = code.slice(start, start + 2)
  const pairs = ['==', '!=', '<=', '>=', '&&', '||', '??', '?.', '=>', '++', '--', '+=', '-=', '*=', '/=', '%=', '**', '<<', '>>', '&=', '|=', '^=']
  if (pairs.includes(pair)) return start + 2
  return start + 1
}

function scanJson(code: string): HighlightToken[] {
  const tokens: HighlightToken[] = []
  const push = (text: string, style: HighlightStyle | null) => {
    if (!text) return
    const last = tokens[tokens.length - 1]
    if (last && last.style === style) last.text += text
    else tokens.push({ text, style })
  }
  let i = 0
  while (i < code.length) {
    const before = i
    const c = code[i]
    do {
      if (c === ' ' || c === '\t' || c === '\n' || c === '\r') {
        let j = i + 1
        while (j < code.length && /\s/.test(code[j])) j += 1
        push(code.slice(i, j), null)
        i = j
        continue
      }
      if (c === '"') {
        const end = endOfJsonString(code, i)
        const after = nextNonSpace(code, end)
        push(code.slice(i, end), after === ':' ? 'property' : 'string')
        i = end
        continue
      }
      if (isDigit(c) || (c === '-' && isDigit(code[i + 1] ?? ''))) {
        const end = scanNumber(code, c === '-' ? i + 1 : i)
        if (end > i) {
          push(code.slice(i, end), 'number')
          i = end
          continue
        }
      }
      if (code.startsWith('true', i) || code.startsWith('false', i) || code.startsWith('null', i)) {
        const word = code.startsWith('true', i) ? 'true' : code.startsWith('false', i) ? 'false' : 'null'
        push(word, 'literal')
        i += word.length
        continue
      }
      push(c, 'punctuation')
      i += 1
    } while (false)

    if (i <= before) {
      push(code[before] ?? '', null)
      i = before + 1
    }
  }
  return tokens
}

function endOfJsonString(code: string, start: number): number {
  for (let i = start + 1; i < code.length; i += 1) {
    if (code[i] === '\\') {
      i += 1
      continue
    }
    if (code[i] === '"') return i + 1
  }
  return code.length
}

function onlySpaceBefore(code: string, index: number): boolean {
  let j = index - 1
  while (j >= 0 && (code[j] === ' ' || code[j] === '\t')) j -= 1
  return j < 0 || code[j] === '\n'
}

function isPyPrefix(word: string): boolean {
  return /^(?:fr|rf|rb|br|f|r|b|u)$/.test(word)
}

function isIdentStart(ch: string): boolean {
  return /[A-Za-z_$\u0080-\uFFFF]/.test(ch)
}

function isDigit(ch: string): boolean {
  return ch >= '0' && ch <= '9'
}

function readIdent(code: string, start: number): number {
  let i = start
  while (i < code.length && /[A-Za-z0-9_$\u0080-\uFFFF]/.test(code[i])) i += 1
  return i
}

function nextNonSpace(code: string, start: number): string {
  for (let i = start; i < code.length; i += 1) {
    const c = code[i]
    if (c !== ' ' && c !== '\t' && c !== '\n' && c !== '\r') return c
  }
  return ''
}
