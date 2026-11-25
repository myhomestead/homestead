import { useEffect, useRef } from "react";
import { cn } from "@/lib/utils";

interface QrCodeProps {
  svg: string;
  className?: string;
}

/**
 * Safely renders a hub-generated QR SVG string using DOMParser (no innerHTML).
 */
export function QrCode({ svg, className }: QrCodeProps) {
  const ref = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    el.replaceChildren();
    if (!svg) return;
    const doc = new DOMParser().parseFromString(svg, "image/svg+xml");
    const root = doc.documentElement;
    if (root && root.nodeName.toLowerCase() === "svg") {
      root.setAttribute("class", "w-full h-full");
      el.appendChild(document.importNode(root, true));
    }
  }, [svg]);

  return (
    <div
      ref={ref}
      aria-label="QR code"
      className={cn(
        "inline-flex size-44 items-center justify-center rounded-xl border border-border bg-white p-3 shadow-xs",
        className,
      )}
    />
  );
}
