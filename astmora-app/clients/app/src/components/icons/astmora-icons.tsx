/** Astmora Tri-Prism Split mark — 3 optical geometric shards forming 'A' with parallel refraction seams. */
export function AstmoraLogo({ className = 'size-[18px]' }: { className?: string }) {
  return (
    <svg
      viewBox="0 0 24 24"
      fill="currentColor"
      className={className}
      aria-hidden="true"
    >
      <path d="M 11.49,3.22 Q 12.00,2.20 12.51,3.22 L 14.01,6.23 Q 14.10,6.40 14.01,6.57 L 6.56,21.48 Q 6.40,21.80 6.05,21.80 L 3.23,21.80 Q 2.20,21.80 2.66,20.88 Z" />
      <path d="M 14.62,8.80 Q 14.96,8.12 15.30,8.80 L 21.34,20.88 Q 21.80,21.80 20.77,21.80 L 17.95,21.80 Q 17.60,21.80 17.44,21.48 L 12.94,12.49 Q 12.86,12.32 12.94,12.15 Z" />
      <path d="M 11.54,14.57 Q 12.00,13.65 12.46,14.57 L 14.88,19.41 Q 15.31,20.27 14.37,20.04 L 12.08,19.46 Q 12.00,19.45 11.92,19.46 L 9.63,20.04 Q 8.69,20.27 9.12,19.41 Z" />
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
