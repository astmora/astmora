import { createContext } from 'react'
import type { ChatFileLinkHandler } from '@/components/chat-markdown-body'

export const ChatFileLinkContext = createContext<ChatFileLinkHandler | null>(null)
export const ChatActionReplyContext = createContext<((reply: string) => void) | null>(null)
