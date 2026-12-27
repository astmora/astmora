/**
 * @astmora/app-sdk — Frontend Zero-Iframe Native ESM Helpers for Astmora Workbench Apps (zero dependencies)
 */

/**
 * Normalizes a Workbench App mount definition for export from `ui/entry.mjs` or `ui/panel.mjs`.
 *
 * @param {Function | { mount: Function, unmount?: Function }} definition
 */
export function defineApp(definition) {
  if (typeof definition === 'function') {
    return { mount: definition }
  }
  if (!definition || typeof definition.mount !== 'function') {
    throw new TypeError('defineApp() requires a mount(container, sdk) function')
  }
  return {
    mount: definition.mount,
    ...(typeof definition.unmount === 'function' ? { unmount: definition.unmount } : {}),
  }
}

/**
 * Performs an optimistic-lock read-modify-write against Host A `sdk.storage`.
 * Retries automatically on HTTP 409 version conflict so multi-device edits never clobber each other.
 *
 * @template T
 * @param {{ storage: { get: Function, set: Function } }} sdk
 * @param {string} key
 * @param {(current: T | null, version: number) => T} updater
 * @param {number} [maxRetries=3]
 */
export async function saveWithOptimisticRetry(sdk, key, updater, maxRetries = 3) {
  const attempts = Math.max(1, Math.min(10, Number(maxRetries) || 3))
  let lastError = null
  for (let i = 0; i < attempts; i += 1) {
    const existing = await sdk.storage.get(key)
    const currentValue = existing ? existing.value : null
    const currentVersion = existing ? Number(existing.version || 0) : 0
    const nextValue = updater(currentValue, currentVersion)
    try {
      return await sdk.storage.set(key, nextValue, currentVersion)
    } catch (err) {
      lastError = err
      const status = err && typeof err === 'object' ? err.status : undefined
      if (status !== 409 || i === attempts - 1) {
        throw err
      }
    }
  }
  throw lastError || new Error('saveWithOptimisticRetry exhausted')
}

/**
 * Formats `sdk.app.source` (or `sdk.plugin.source`) into a concise user-facing badge label.
 *
 * @param {string} source
 */
export function formatModuleSourceLabel(source) {
  if (source === 'local-disk') return '客户端本机已安装'
  if (source === 'idb-cache') return '浏览器缓存命中'
  return 'P2P 已同步'
}

/**
 * Tiny XSS-safe DOM element builder (strings are always inserted via text nodes, never innerHTML).
 *
 * @param {string} tag
 * @param {Record<string, unknown> | null} [attrs]
 * @param  {...unknown} children
 */
export function el(tag, attrs = null, ...children) {
  const node = document.createElement(tag)
  if (attrs && typeof attrs === 'object') {
    for (const [key, val] of Object.entries(attrs)) {
      if (val === undefined || val === null || val === false) continue
      if (key === 'className' || key === 'class') {
        node.className = String(val)
      } else if (key === 'dataset' && typeof val === 'object') {
        for (const [dk, dv] of Object.entries(val)) {
          if (dv !== undefined && dv !== null) node.dataset[dk] = String(dv)
        }
      } else if (key === 'style' && typeof val === 'object') {
        Object.assign(node.style, val)
      } else if (key.startsWith('on') && typeof val === 'function') {
        node.addEventListener(key.slice(2).toLowerCase(), val)
      } else if (val === true) {
        node.setAttribute(key, '')
      } else {
        node.setAttribute(key, String(val))
      }
    }
  }
  for (const child of children.flat(Infinity)) {
    if (child === null || child === undefined || child === false) continue
    if (typeof child === 'string' || typeof child === 'number') {
      node.appendChild(document.createTextNode(String(child)))
    } else if (child instanceof Node) {
      node.appendChild(child)
    }
  }
  return node
}
