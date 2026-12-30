/** Astmora Triad Hex-Core mark — 3 isometric prism shields cradling a central core cube. */
export function AstmoraLogo({ className = 'size-[18px]' }: { className?: string }) {
  return (
    <svg
      viewBox="0 0 24 24"
      fill="currentColor"
      className={className}
      aria-hidden="true"
    >
      <path d="M 11.64,2.14 Q 12.00,1.93 12.36,2.14 L 19.32,6.16 Q 20.23,6.68 19.32,7.20 L 15.44,9.44 Q 15.23,9.57 15.02,9.44 L 12.21,7.82 Q 12.00,7.70 11.79,7.82 L 8.98,9.44 Q 8.77,9.57 8.56,9.44 L 4.68,7.20 Q 3.77,6.68 4.68,6.16 Z" />
      <path d="M 3.41,17.65 Q 3.04,17.44 3.04,17.02 L 3.04,8.98 Q 3.04,7.94 3.95,8.46 L 7.83,10.71 Q 8.04,10.83 8.04,11.07 L 8.04,14.31 Q 8.04,14.56 8.25,14.68 L 11.06,16.30 Q 11.27,16.42 11.27,16.66 L 11.27,21.15 Q 11.27,22.19 10.37,21.67 Z" />
      <path d="M 20.96,17.02 Q 20.96,17.44 20.59,17.65 L 13.63,21.67 Q 12.73,22.19 12.73,21.15 L 12.73,16.66 Q 12.73,16.42 12.94,16.30 L 15.75,14.68 Q 15.96,14.56 15.96,14.31 L 15.96,11.07 Q 15.96,10.83 16.17,10.71 L 20.05,8.46 Q 20.96,7.94 20.96,8.98 Z" />
      <path d="M 11.76,9.40 Q 12.00,9.26 12.24,9.40 L 14.36,10.63 Q 14.60,10.77 14.60,11.05 L 14.60,13.50 Q 14.60,13.77 14.36,13.91 L 12.24,15.14 Q 12.00,15.28 11.76,15.14 L 9.64,13.91 Q 9.40,13.77 9.40,13.50 L 9.40,11.05 Q 9.40,10.77 9.64,10.63 Z" />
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
