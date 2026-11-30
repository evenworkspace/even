// The even mark: three italic bars (a capital E without its spine / an equals
// sign with a third line), slanted 13°. Uses currentColor so it takes the brand
// green from `text-primary` (green on dark, deeper green on light).
export function BrandMark({ size = 18, className }: { size?: number; className?: string }) {
  return (
    <svg
      viewBox="-317.7 -310 635.4 620"
      width={size}
      height={size}
      fill="currentColor"
      className={className}
      role="img"
      aria-label="Even"
    >
      <g transform="skewX(-13)">
        <rect x="-240" y="-302" width="480" height="132" rx="66" />
        <rect x="-240" y="-66" width="480" height="132" rx="66" />
        <rect x="-240" y="170" width="480" height="132" rx="66" />
      </g>
    </svg>
  );
}
