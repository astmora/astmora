/** Astmora Astral Prism mark — sculpted 'A' arch, ascending orbital bridge, and star crest. */
export function AstmoraLogo({ className = 'size-[18px]' }: { className?: string }) {
  return (
    <svg
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth={2.2}
      strokeLinecap="round"
      strokeLinejoin="round"
      className={className}
      aria-hidden="true"
    >
      <path d="M5.4 19.5 11.15 4.9a.9.9 0 0 1 1.7 0L18.6 19.5" />
      <path d="M4.1 14.6c2.5 1.9 10.7 0 15.3-4.9" strokeWidth={1.9} />
      <path
        d="M19.6 7.3Q19.6 9.5 21.8 9.5Q19.6 9.5 19.6 11.7Q19.6 9.5 17.4 9.5Q19.6 9.5 19.6 7.3Z"
        fill="currentColor"
        stroke="none"
      />
    </svg>
  )
}

export function GroupStackIcon({ size = 18, className }: { size?: number; className?: string }) {
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      stroke="currentColor"
      strokeWidth={2.1}
      strokeLinecap="round"
      strokeLinejoin="round"
      className={className}
      aria-hidden="true"
    >
      <rect x="3.5" y="9" width="17" height="11.5" rx="2.5" />
      <path d="M7.25 5.5h9.5a4 4 0 0 1 4 4v.25" />
      <path d="M3.25 9.75V9.5a4 4 0 0 1 4-4" />
    </svg>
  )
}

export function NavDevicesIcon({ size = 18, className }: { size?: number; className?: string }) {
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      stroke="currentColor"
      strokeWidth={2.1}
      strokeLinecap="round"
      strokeLinejoin="round"
      className={className}
      aria-hidden="true"
    >
      <rect x="3" y="5" width="18" height="11.5" rx="2.5" />
      <path d="M9 20.5h6" />
      <path d="M12 16.5v4" />
    </svg>
  )
}

export function NavSkillsIcon({ size = 18, className }: { size?: number; className?: string }) {
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      stroke="currentColor"
      strokeWidth={2.1}
      strokeLinecap="round"
      strokeLinejoin="round"
      className={className}
      aria-hidden="true"
    >
      <path d="M4 20 14.5 9.5" />
      <path d="M13.25 6.25 17.75 10.75" />
      <path d="M19.5 3v3.5" />
      <path d="M21.25 4.75h-3.5" />
      <path d="M8 4v3" />
      <path d="M9.5 5.5h-3" />
    </svg>
  )
}
