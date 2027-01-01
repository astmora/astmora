import { useCallback, useEffect, useRef, type ClipboardEvent, type KeyboardEvent } from 'react'

import { readDesktopClipboardImage } from '../screenshot'
import { isTauriDesktop } from '../server-base'
import {
  isPasteShortcutKeyDown,
  normalizePastedFile,
  pastedFiles,
  readBrowserClipboardImages,
  shouldFallbackToAsyncClipboardImage,
} from './clipboard-paste'

export type UseClipboardFilePasteOptions = {
  enabled?: boolean
  imagesOnly?: boolean
  onFiles: (files: File[]) => void
  onError?: (message: string) => void
  onRestoreText?: (text: string) => void
}

export function insertTextIntoInput(
  element: HTMLTextAreaElement | HTMLInputElement | null,
  text: string,
  setValue: (updater: (prev: string) => string) => void,
) {
  if (!text) return
  if (!element) {
    setValue((prev) => `${prev}${text}`)
    return
  }
  const start = element.selectionStart ?? element.value.length
  const end = element.selectionEnd ?? start
  setValue((prev) => `${prev.slice(0, start)}${text}${prev.slice(end)}`)
  requestAnimationFrame(() => {
    const caret = start + text.length
    try {
      element.setSelectionRange(caret, caret)
    } catch {
      // Ignore selection restoration errors on unfocused inputs.
    }
  })
}

export function useClipboardFilePaste({
  enabled = true,
  imagesOnly = false,
  onFiles,
  onError,
  onRestoreText,
}: UseClipboardFilePasteOptions) {
  const aliveRef = useRef(true)
  const lastPasteAtRef = useRef(0)
  const asyncLockRef = useRef(false)
  const enabledRef = useRef(enabled)
  const imagesOnlyRef = useRef(imagesOnly)
  const onFilesRef = useRef(onFiles)
  const onErrorRef = useRef(onError)
  const onRestoreTextRef = useRef(onRestoreText)

  enabledRef.current = enabled
  imagesOnlyRef.current = imagesOnly
  onFilesRef.current = onFiles
  onErrorRef.current = onError
  onRestoreTextRef.current = onRestoreText

  useEffect(() => {
    aliveRef.current = true
    return () => {
      aliveRef.current = false
    }
  }, [])

  const tryAsyncClipboardImage = useCallback(async (restorePlainText?: string) => {
    if (!enabledRef.current || asyncLockRef.current) {
      if (restorePlainText) onRestoreTextRef.current?.(restorePlainText)
      return
    }
    asyncLockRef.current = true
    try {
      if (isTauriDesktop()) {
        const file = await readDesktopClipboardImage()
        if (!aliveRef.current) return
        if (file) {
          onFilesRef.current([normalizePastedFile(file, 0)])
          return
        }
      } else {
        const files = await readBrowserClipboardImages()
        if (!aliveRef.current) return
        if (files.length > 0) {
          onFilesRef.current(files)
          return
        }
      }
      if (restorePlainText) {
        onRestoreTextRef.current?.(restorePlainText)
      }
    } catch (caught) {
      if (!aliveRef.current) return
      if (restorePlainText) {
        onRestoreTextRef.current?.(restorePlainText)
      }
      onErrorRef.current?.(
        caught instanceof Error && caught.message ? caught.message : '粘贴图片失败',
      )
    } finally {
      asyncLockRef.current = false
    }
  }, [])

  const handlePaste = useCallback(
    (event: ClipboardEvent<HTMLElement>) => {
      lastPasteAtRef.current = Date.now()
      if (!enabledRef.current) return
      try {
        const pasted = pastedFiles(event.clipboardData, { imagesOnly: imagesOnlyRef.current })
        if (pasted.length > 0) {
          event.preventDefault()
          onFilesRef.current(pasted)
          return
        }
        const fallback = shouldFallbackToAsyncClipboardImage(event.clipboardData)
        if (!fallback.shouldTry) return

        const canReadAsync =
          isTauriDesktop() ||
          (typeof navigator !== 'undefined' && typeof navigator.clipboard?.read === 'function')
        if (!canReadAsync) return

        const plain = event.clipboardData?.getData('text/plain') ?? ''
        const canSafelyPrevent =
          fallback.preventDefault && (!plain || Boolean(onRestoreTextRef.current))
        if (canSafelyPrevent) {
          event.preventDefault()
        }
        void tryAsyncClipboardImage(canSafelyPrevent && plain ? plain : undefined)
      } catch (caught) {
        onErrorRef.current?.(
          caught instanceof Error && caught.message ? caught.message : '粘贴图片失败',
        )
      }
    },
    [tryAsyncClipboardImage],
  )

  const handleKeyDown = useCallback(
    (event: KeyboardEvent<HTMLElement>) => {
      if (!enabledRef.current || !isTauriDesktop()) return
      if (!isPasteShortcutKeyDown(event)) return
      const pressedAt = Date.now()
      window.setTimeout(() => {
        if (!aliveRef.current || !enabledRef.current || lastPasteAtRef.current >= pressedAt) return
        void tryAsyncClipboardImage()
      }, 70)
    },
    [tryAsyncClipboardImage],
  )

  return { handlePaste, handleKeyDown, tryAsyncClipboardImage }
}
