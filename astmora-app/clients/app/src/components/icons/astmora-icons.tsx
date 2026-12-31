/** Astmora Flat-Top Tri-Prism A mark (P2) — matched-width flat-top parallelogram A with emerald prism core. */
export function AstmoraLogo({ className = 'size-[18px]' }: { className?: string }) {
  return (
    <svg
      viewBox="0 0 24 24"
      fill="currentColor"
      className={className}
      aria-hidden="true"
    >
      <path d="M 9.78,3.15 Q 9.92,2.81 10.28,2.81 L 13.44,2.81 Q 14.08,2.81 13.83,3.41 L 6.45,20.85 Q 6.30,21.19 5.94,21.19 L 3.06,21.19 Q 2.14,21.19 2.50,20.34 Z" />
      <path d="M 14.51,5.42 Q 14.85,4.62 15.19,5.42 L 21.50,20.34 Q 21.86,21.19 20.94,21.19 L 18.06,21.19 Q 17.70,21.19 17.55,20.85 L 12.83,9.68 Q 12.76,9.54 12.83,9.40 Z" />
      <path d="M 11.56,13.96 Q 12.00,13.10 12.44,13.96 L 14.94,18.87 Q 15.37,19.72 14.45,19.48 L 12.08,18.88 Q 12.00,18.86 11.92,18.88 L 9.55,19.48 Q 8.63,19.72 9.06,18.87 Z" />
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
