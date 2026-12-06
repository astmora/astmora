import { type ClassValue, clsx } from 'clsx'
import { twMerge } from 'tailwind-merge'

export function cn(...inputs: ClassValue[]) {
  return twMerge(clsx(inputs))
}

export function cleanDisplayPath(path: string): string {
  return path.replace(/^\\\\\?\\/, '')
}
