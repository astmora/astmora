import * as React from 'react'
import { createPortal } from 'react-dom'
import { Check, ChevronDown } from 'lucide-react'

import { cn } from '@/lib/utils'

export type SelectSize = 'xs' | 'sm' | 'md'
export type SelectVariant = 'default' | 'compact' | 'bare'
export type SelectSurface = 'theme' | 'dark'

export interface SelectProps extends Omit<React.ComponentProps<'select'>, 'size'> {
  size?: SelectSize
  variant?: SelectVariant
  surface?: SelectSurface
  'data-select-variant'?: SelectVariant
  'data-select-surface'?: SelectSurface
  'data-testid'?: string
}

type SelectEntry =
  | { type: 'group'; key: string; label: string }
  | {
      type: 'option'
      key: string
      value: string
      label: React.ReactNode
      text: string
      disabled: boolean
    }

interface MenuCoords {
  left: number
  top?: number
  bottom?: number
  minWidth: number
  maxWidth: number
  maxHeight: number
  placement: 'bottom' | 'top'
}

const SIZE_CLASSES: Record<SelectSize, string> = {
  xs: 'h-7 rounded-md px-2 text-xs',
  sm: 'h-8 rounded-lg px-2.5 text-xs',
  md: 'h-9 rounded-lg px-3 text-sm',
}

function extractPlainText(node: React.ReactNode): string {
  if (node == null || typeof node === 'boolean') return ''
  if (typeof node === 'string' || typeof node === 'number') return String(node)
  if (Array.isArray(node)) return node.map(extractPlainText).join('')
  if (React.isValidElement(node)) {
    const props = node.props as { children?: React.ReactNode }
    return extractPlainText(props.children)
  }
  return ''
}

function parseSelectChildren(children: React.ReactNode): SelectEntry[] {
  const entries: SelectEntry[] = []
  let seq = 0

  const visit = (nodes: React.ReactNode, groupDisabled = false) => {
    React.Children.forEach(nodes, (child) => {
      if (child == null || typeof child === 'boolean') return
      if (Array.isArray(child)) {
        visit(child, groupDisabled)
        return
      }
      if (!React.isValidElement(child)) return

      if (child.type === React.Fragment) {
        const props = child.props as { children?: React.ReactNode }
        visit(props.children, groupDisabled)
        return
      }

      if (child.type === 'optgroup') {
        const props = child.props as React.OptgroupHTMLAttributes<HTMLOptGroupElement> & {
          children?: React.ReactNode
        }
        entries.push({
          type: 'group',
          key: `g-${seq++}-${props.label ?? ''}`,
          label: props.label ?? '',
        })
        visit(props.children, Boolean(groupDisabled || props.disabled))
        return
      }

      if (child.type === 'option') {
        const props = child.props as React.OptionHTMLAttributes<HTMLOptionElement> & {
          children?: React.ReactNode
        }
        const text = extractPlainText(props.children).trim()
        const value = props.value !== undefined ? String(props.value) : text
        entries.push({
          type: 'option',
          key: `o-${seq++}-${value}`,
          value,
          label: props.children ?? value,
          text: text || value,
          disabled: Boolean(groupDisabled || props.disabled),
        })
      }
    })
  }

  visit(children)
  return entries
}

function Select({
  className,
  children,
  size = 'sm',
  variant,
  surface,
  'data-select-variant': dataSelectVariant,
  'data-select-surface': dataSelectSurface,
  'data-testid': dataTestId,
  value,
  defaultValue,
  onChange,
  onBlur,
  onFocus,
  disabled,
  id,
  name,
  title,
  multiple,
  required,
  tabIndex,
  autoFocus,
  style,
  'aria-label': ariaLabel,
  'aria-labelledby': ariaLabelledBy,
  'aria-describedby': ariaDescribedBy,
  'aria-invalid': ariaInvalid,
  ...rest
}: SelectProps) {
  const resolvedVariant: SelectVariant = variant ?? dataSelectVariant ?? 'default'
  const resolvedSurface: SelectSurface = surface ?? dataSelectSurface ?? 'theme'

  if (multiple) {
    return (
      <select
        data-slot="select"
        data-testid={dataTestId}
        multiple
        value={value}
        defaultValue={defaultValue}
        onChange={onChange}
        onBlur={onBlur}
        onFocus={onFocus}
        disabled={disabled}
        id={id}
        name={name}
        title={title}
        required={required}
        tabIndex={tabIndex}
        autoFocus={autoFocus}
        style={style}
        aria-label={ariaLabel}
        aria-labelledby={ariaLabelledBy}
        aria-describedby={ariaDescribedBy}
        aria-invalid={ariaInvalid}
        className={cn(
          'min-w-0 rounded-lg border border-border-accent/90 bg-card/85 px-2.5 py-1.5 text-xs text-foreground outline-none focus-visible:border-brand/70 focus-visible:ring-[3px] focus-visible:ring-brand/15 disabled:pointer-events-none disabled:opacity-50 dark:bg-input/70',
          className,
        )}
        {...rest}
      >
        {children}
      </select>
    )
  }

  return (
    <CustomSelect
      className={className}
      size={size}
      variant={resolvedVariant}
      surface={resolvedSurface}
      dataTestId={dataTestId}
      value={value}
      defaultValue={defaultValue}
      onChange={onChange}
      onBlur={onBlur}
      onFocus={onFocus}
      disabled={disabled}
      id={id}
      name={name}
      title={title}
      tabIndex={tabIndex}
      autoFocus={autoFocus}
      style={style}
      ariaLabel={ariaLabel}
      ariaLabelledBy={ariaLabelledBy}
      ariaDescribedBy={ariaDescribedBy}
      ariaInvalid={ariaInvalid}
    >
      {children}
    </CustomSelect>
  )
}

interface CustomSelectInternalProps {
  className?: string
  children?: React.ReactNode
  size: SelectSize
  variant: SelectVariant
  surface: SelectSurface
  dataTestId?: string
  value?: React.SelectHTMLAttributes<HTMLSelectElement>['value']
  defaultValue?: React.SelectHTMLAttributes<HTMLSelectElement>['defaultValue']
  onChange?: React.ChangeEventHandler<HTMLSelectElement>
  onBlur?: React.FocusEventHandler<HTMLSelectElement>
  onFocus?: React.FocusEventHandler<HTMLSelectElement>
  disabled?: boolean
  id?: string
  name?: string
  title?: string
  tabIndex?: number
  autoFocus?: boolean
  style?: React.CSSProperties
  ariaLabel?: string
  ariaLabelledBy?: string
  ariaDescribedBy?: string
  ariaInvalid?: React.AriaAttributes['aria-invalid']
}

function CustomSelect({
  className,
  children,
  size,
  variant,
  surface,
  dataTestId,
  value,
  defaultValue,
  onChange,
  onBlur,
  onFocus,
  disabled,
  id,
  name,
  title,
  tabIndex,
  autoFocus,
  style,
  ariaLabel,
  ariaLabelledBy,
  ariaDescribedBy,
  ariaInvalid,
}: CustomSelectInternalProps) {
  const entries = React.useMemo(() => parseSelectChildren(children), [children])
  const options = React.useMemo(
    () => entries.filter((e): e is Extract<SelectEntry, { type: 'option' }> => e.type === 'option'),
    [entries],
  )

  const isControlled = value !== undefined
  const [uncontrolledValue, setUncontrolledValue] = React.useState<string>(() => {
    if (defaultValue !== undefined) return String(defaultValue)
    return options.find((o) => !o.disabled)?.value ?? options[0]?.value ?? ''
  })

  const currentValue = isControlled ? String(value ?? '') : uncontrolledValue
  const selectedOption = React.useMemo(
    () => options.find((o) => o.value === currentValue),
    [options, currentValue],
  )
  const displayLabel = selectedOption
    ? selectedOption.label
    : currentValue
      ? currentValue
      : options[0]?.label ?? ''
  const displayText = selectedOption ? selectedOption.text : currentValue || options[0]?.text || ''

  const [open, setOpen] = React.useState(false)
  const [coords, setCoords] = React.useState<MenuCoords | null>(null)
  const [highlightedIdx, setHighlightedIdx] = React.useState<number>(-1)

  const triggerRef = React.useRef<HTMLButtonElement | null>(null)
  const menuRef = React.useRef<HTMLDivElement | null>(null)
  const optionRefs = React.useRef<Map<number, HTMLButtonElement | null>>(new Map())
  const typeaheadRef = React.useRef<{ buf: string; ts: number }>({ buf: '', ts: 0 })

  const computeCoords = React.useCallback((): MenuCoords | null => {
    const el = triggerRef.current
    if (!el) return null
    const rect = el.getBoundingClientRect()
    const vw = window.innerWidth
    const vh = window.innerHeight
    const margin = 8
    const gap = 4

    const minWidth = Math.max(Math.round(rect.width), 132)
    const maxWidth = Math.min(Math.max(Math.round(rect.width * 1.65), 280), vw - margin * 2)
    const estimatedHeight = Math.min(300, Math.max(44, entries.length * 32 + 12))

    const spaceBelow = vh - rect.bottom - margin - gap
    const spaceAbove = rect.top - margin - gap
    const openAbove = spaceBelow < Math.min(200, estimatedHeight) && spaceAbove > spaceBelow

    const left = Math.max(margin, Math.min(rect.left, vw - minWidth - margin))

    if (openAbove) {
      return {
        left,
        bottom: vh - rect.top + gap,
        minWidth,
        maxWidth,
        maxHeight: Math.max(120, Math.min(300, spaceAbove)),
        placement: 'top',
      }
    }
    return {
      left,
      top: rect.bottom + gap,
      minWidth,
      maxWidth,
      maxHeight: Math.max(120, Math.min(300, spaceBelow)),
      placement: 'bottom',
    }
  }, [entries.length])

  const openMenu = React.useCallback(
    (preferredIdx?: number) => {
      if (disabled || options.length === 0) return
      const nextCoords = computeCoords()
      if (!nextCoords) return
      setCoords(nextCoords)
      const selIdx =
        preferredIdx !== undefined
          ? preferredIdx
          : options.findIndex((o) => o.value === currentValue && !o.disabled)
      const fallbackIdx = options.findIndex((o) => !o.disabled)
      setHighlightedIdx(selIdx >= 0 ? selIdx : fallbackIdx)
      setOpen(true)
    },
    [computeCoords, currentValue, disabled, options],
  )

  const closeMenu = React.useCallback((refocusTrigger = false) => {
    setOpen(false)
    if (refocusTrigger) {
      window.requestAnimationFrame(() => triggerRef.current?.focus())
    }
  }, [])

  const selectOption = React.useCallback(
    (opt: Extract<SelectEntry, { type: 'option' }>) => {
      if (opt.disabled) return
      const nextValue = opt.value
      if (!isControlled) {
        setUncontrolledValue(nextValue)
      }
      closeMenu(true)
      if (onChange && nextValue !== currentValue) {
        const syntheticEvent = {
          target: { value: nextValue, name: name ?? '', id: id ?? '' },
          currentTarget: { value: nextValue, name: name ?? '', id: id ?? '' },
          preventDefault() {},
          stopPropagation() {},
        } as unknown as React.ChangeEvent<HTMLSelectElement>
        onChange(syntheticEvent)
      }
    },
    [closeMenu, currentValue, id, isControlled, name, onChange],
  )

  const moveHighlight = React.useCallback(
    (delta: 1 | -1) => {
      if (options.length === 0) return
      let idx = highlightedIdx
      for (let step = 0; step < options.length; step++) {
        idx = (idx + delta + options.length) % options.length
        if (!options[idx].disabled) {
          setHighlightedIdx(idx)
          return
        }
      }
    },
    [highlightedIdx, options],
  )

  // Clamp menu horizontally if rendered width exceeds initial minWidth estimate near right edge
  React.useLayoutEffect(() => {
    if (!open || !coords) return
    const node = menuRef.current
    if (!node) return
    const rect = node.getBoundingClientRect()
    const margin = 8
    const maxLeft = Math.max(margin, window.innerWidth - rect.width - margin)
    if (coords.left > maxLeft) {
      setCoords((prev) => (prev ? { ...prev, left: maxLeft } : prev))
    }
  }, [open, coords])

  // Keep highlighted option scrolled into view
  React.useEffect(() => {
    if (!open || highlightedIdx < 0) return
    const btn = optionRefs.current.get(highlightedIdx)
    if (btn && typeof btn.scrollIntoView === 'function') {
      btn.scrollIntoView({ block: 'nearest' })
    }
  }, [open, highlightedIdx])

  // Global listeners while open (outside click, keyboard, resize, external scroll)
  React.useEffect(() => {
    if (!open) return

    const onPointerDown = (e: Event) => {
      const target = e.target as Node | null
      if (!target) return
      if (triggerRef.current?.contains(target) || menuRef.current?.contains(target)) return
      closeMenu(false)
    }

    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault()
        e.stopPropagation()
        closeMenu(true)
        return
      }
      if (e.key === 'ArrowDown') {
        e.preventDefault()
        e.stopPropagation()
        moveHighlight(1)
        return
      }
      if (e.key === 'ArrowUp') {
        e.preventDefault()
        e.stopPropagation()
        moveHighlight(-1)
        return
      }
      if (e.key === 'Home') {
        e.preventDefault()
        e.stopPropagation()
        const first = options.findIndex((o) => !o.disabled)
        if (first >= 0) setHighlightedIdx(first)
        return
      }
      if (e.key === 'End') {
        e.preventDefault()
        e.stopPropagation()
        for (let i = options.length - 1; i >= 0; i--) {
          if (!options[i].disabled) {
            setHighlightedIdx(i)
            break
          }
        }
        return
      }
      if (e.key === 'Enter' || e.key === ' ') {
        e.preventDefault()
        e.stopPropagation()
        const opt = options[highlightedIdx]
        if (opt && !opt.disabled) selectOption(opt)
        return
      }
      if (e.key === 'Tab') {
        closeMenu(false)
        return
      }
      if (e.key.length === 1 && !e.ctrlKey && !e.metaKey && !e.altKey) {
        const now = Date.now()
        const prev = typeaheadRef.current
        const buf = now - prev.ts > 650 ? e.key.toLowerCase() : prev.buf + e.key.toLowerCase()
        typeaheadRef.current = { buf, ts: now }
        const start = Math.max(0, highlightedIdx + 1)
        for (let offset = 0; offset < options.length; offset++) {
          const i = (start + offset) % options.length
          const o = options[i]
          if (!o.disabled && o.text.toLowerCase().startsWith(buf)) {
            setHighlightedIdx(i)
            break
          }
        }
      }
    }

    const onScrollOrResize = (e: Event) => {
      if (e.type === 'scroll' && menuRef.current && e.target instanceof Node && menuRef.current.contains(e.target)) {
        return
      }
      closeMenu(false)
    }

    window.addEventListener('pointerdown', onPointerDown, true)
    window.addEventListener('keydown', onKeyDown, true)
    window.addEventListener('resize', onScrollOrResize)
    window.addEventListener('scroll', onScrollOrResize, true)
    return () => {
      window.removeEventListener('pointerdown', onPointerDown, true)
      window.removeEventListener('keydown', onKeyDown, true)
      window.removeEventListener('resize', onScrollOrResize)
      window.removeEventListener('scroll', onScrollOrResize, true)
    }
  }, [open, closeMenu, highlightedIdx, moveHighlight, options, selectOption])

  const handleTriggerKeyDown = (e: React.KeyboardEvent<HTMLButtonElement>) => {
    if (disabled || open) return
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp' || e.key === 'Enter' || e.key === ' ') {
      e.preventDefault()
      openMenu()
    }
  }

  const isDarkSurface = surface === 'dark'
  let optionCursor = -1

  return (
    <>
      {name ? <input type="hidden" name={name} value={currentValue} disabled={disabled} /> : null}
      <button
        ref={triggerRef}
        type="button"
        id={id}
        data-slot="select"
        data-testid={dataTestId}
        data-select-variant={variant === 'default' ? undefined : variant}
        data-select-surface={isDarkSurface ? 'dark' : undefined}
        disabled={disabled}
        tabIndex={tabIndex}
        autoFocus={autoFocus}
        title={title ?? displayText}
        aria-label={ariaLabel}
        aria-labelledby={ariaLabelledBy}
        aria-describedby={ariaDescribedBy}
        aria-invalid={ariaInvalid}
        aria-haspopup="listbox"
        aria-expanded={open}
        role="combobox"
        style={style}
        onClick={(e) => {
          e.stopPropagation()
          if (open) closeMenu(false)
          else openMenu()
        }}
        onBlur={onBlur as unknown as React.FocusEventHandler<HTMLButtonElement> | undefined}
        onFocus={onFocus as unknown as React.FocusEventHandler<HTMLButtonElement> | undefined}
        onKeyDown={handleTriggerKeyDown}
        className={cn(
          variant === 'bare'
            ? 'inline-flex min-w-0 max-w-full cursor-pointer select-none items-center justify-between gap-1 overflow-hidden bg-transparent text-left text-xs text-foreground outline-none transition-colors disabled:pointer-events-none disabled:opacity-50'
            : 'inline-flex min-w-0 max-w-full cursor-pointer select-none items-center justify-between gap-1.5 overflow-hidden border border-border-accent/90 bg-card/85 text-left text-foreground shadow-[0_1px_2px_rgba(0,0,0,0.03)] transition-[border-color,background-color,box-shadow] duration-150 outline-none hover:border-border-accent focus-visible:border-brand/70 focus-visible:ring-[3px] focus-visible:ring-brand/15 disabled:pointer-events-none disabled:cursor-not-allowed disabled:opacity-50 aria-invalid:border-destructive dark:bg-input/70',
          variant !== 'bare' && SIZE_CLASSES[size],
          open && variant !== 'bare' && 'border-brand/70 ring-[3px] ring-brand/15',
          className,
        )}
      >
        <span className="min-w-0 flex-1 truncate">{displayLabel}</span>
        <ChevronDown
          className={cn(
            'shrink-0 transition-transform duration-150',
            variant === 'compact' || variant === 'bare' ? 'size-3' : 'size-3.5',
            isDarkSurface ? 'text-zinc-400' : 'text-muted-foreground/80',
            open && (isDarkSurface ? 'rotate-180 text-zinc-100' : 'rotate-180 text-foreground'),
          )}
        />
      </button>

      {open &&
        coords &&
        typeof document !== 'undefined' &&
        createPortal(
          <div
            ref={menuRef}
            role="listbox"
            data-custom-select-menu="true"
            onPointerDown={(e) => e.stopPropagation()}
            onMouseDown={(e) => e.stopPropagation()}
            style={{
              left: coords.left,
              top: coords.top,
              bottom: coords.bottom,
              minWidth: coords.minWidth,
              maxWidth: coords.maxWidth,
              maxHeight: coords.maxHeight,
            }}
            className={cn(
              'native-menu pointer-events-auto fixed z-[200] overflow-y-auto rounded-xl p-1 backdrop-blur-xl',
              isDarkSurface
                ? 'border border-white/12 bg-zinc-900/98 text-zinc-100 shadow-[0_18px_44px_-10px_rgba(0,0,0,0.75)] ring-1 ring-white/[0.06]'
                : 'border border-border-accent/85 bg-popover/98 text-popover-foreground shadow-[var(--shadow-popover)] ring-1 ring-white/[0.05]',
              coords.placement === 'top' ? 'origin-bottom' : 'origin-top',
            )}
          >
            {entries.map((entry) => {
              if (entry.type === 'group') {
                return (
                  <div
                    key={entry.key}
                    className={cn(
                      'select-none px-2.5 pb-1 pt-2 text-[10px] font-semibold uppercase tracking-wider first:pt-1',
                      isDarkSurface ? 'text-zinc-400' : 'text-muted-foreground/75',
                    )}
                  >
                    {entry.label}
                  </div>
                )
              }

              optionCursor += 1
              const idx = optionCursor
              const isSelected = entry.value === currentValue
              const isHighlighted = idx === highlightedIdx

              return (
                <button
                  key={entry.key}
                  ref={(el) => {
                    if (el) optionRefs.current.set(idx, el)
                    else optionRefs.current.delete(idx)
                  }}
                  type="button"
                  role="option"
                  aria-selected={isSelected}
                  disabled={entry.disabled}
                  onMouseEnter={() => {
                    if (!entry.disabled) setHighlightedIdx(idx)
                  }}
                  onMouseDown={(e) => {
                    e.preventDefault()
                    e.stopPropagation()
                  }}
                  onClick={(e) => {
                    e.stopPropagation()
                    selectOption(entry)
                  }}
                  className={cn(
                    'flex w-full cursor-pointer select-none items-center justify-between gap-2 rounded-lg px-2.5 py-1.5 text-left text-xs leading-snug transition-colors duration-75',
                    entry.disabled
                      ? 'pointer-events-none opacity-40'
                      : isDarkSurface
                        ? isHighlighted
                          ? 'bg-white/10 text-white'
                          : 'text-zinc-200'
                        : isHighlighted
                          ? 'bg-menu-hover text-foreground'
                          : 'text-popover-foreground/90',
                    isSelected && (isDarkSurface ? 'font-medium text-white' : 'font-medium text-foreground'),
                  )}
                >
                  <span className="min-w-0 flex-1 truncate">{entry.label}</span>
                  {isSelected && (
                    <Check
                      className={cn('size-3.5 shrink-0', isDarkSurface ? 'text-emerald-400' : 'text-brand')}
                    />
                  )}
                </button>
              )
            })}
          </div>,
          document.body,
        )}
    </>
  )
}

export { Select }
