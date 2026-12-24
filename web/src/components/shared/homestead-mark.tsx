import { cn } from "@/lib/utils";

interface HomesteadMarkProps {
  className?: string;
}

/** Minimal geometric roofline mark for Homestead Console branding. */
export function HomesteadMark({ className }: HomesteadMarkProps) {
  return (
    <span
      aria-hidden="true"
      className={cn(
        "inline-flex size-7 shrink-0 items-center justify-center rounded-md border border-border bg-card text-primary shadow-2xs",
        className,
      )}
    >
      <svg
        width="15"
        height="15"
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        strokeWidth="2"
        strokeLinecap="round"
        strokeLinejoin="round"
        aria-hidden="true"
      >
        <path d="M3 10.5 12 3l9 7.5" />
        <path d="M5.5 9.5V20h13V9.5" />
        <path d="M10 20v-5.5h4V20" />
      </svg>
    </span>
  );
}
