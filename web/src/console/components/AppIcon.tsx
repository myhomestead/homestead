import {
  Calendar,
  CheckSquare,
  FileText,
  Image,
  LayoutGrid,
  NotebookPen,
  Receipt,
  ShoppingCart,
  Tag,
  Users,
  UtensilsCrossed,
  type LucideIcon,
} from "lucide-react";
import { cn } from "@/lib/utils";

interface AppIconVisual {
  icon: LucideIcon;
  gradientClass: string;
}

const FALLBACK_GRADIENTS = [
  "from-[#3a84b8] to-[#26608a]",
  "from-[#7c6ec2] to-[#56499a]",
  "from-[#35967d] to-[#236f5b]",
  "from-[#cf7b3e] to-[#a35823]",
  "from-[#b85a82] to-[#8c3d5f]",
];

export function appIconVisual(app: { id?: string; display_name?: string } | null | undefined): AppIconVisual {
  const id = String(app?.id || "");
  const name = String(app?.display_name || "");
  const key = `${id} ${name}`.toLowerCase();

  if (key.includes("grocery") || key.includes("shop") || key.includes("cart") || key.includes("pantry")) {
    return { icon: ShoppingCart, gradientClass: "from-[#399d68] to-[#247249]" };
  }
  if (key.includes("tagger") || key.includes("tag")) {
    return { icon: Tag, gradientClass: "from-[#e38637] to-[#b96119]" };
  }
  if (key.includes("receipt") || key.includes("expense") || key.includes("budget") || key.includes("finance")) {
    return { icon: Receipt, gradientClass: "from-[#4388d1] to-[#2761a3]" };
  }
  if (key.includes("document") || key.includes("file") || key.includes("vault")) {
    return { icon: FileText, gradientClass: "from-[#7369c9] to-[#4f46a3]" };
  }
  if (key.includes("note") || key.includes("journal")) {
    return { icon: NotebookPen, gradientClass: "from-[#e3aa32] to-[#b88214]" };
  }
  if (key.includes("chore") || key.includes("task") || key.includes("todo")) {
    return { icon: CheckSquare, gradientClass: "from-[#d9555a] to-[#ad353a]" };
  }
  if (key.includes("calendar") || key.includes("schedule") || key.includes("event")) {
    return { icon: Calendar, gradientClass: "from-[#d9555a] to-[#ad353a]" };
  }
  if (key.includes("photo") || key.includes("media") || key.includes("gallery")) {
    return { icon: Image, gradientClass: "from-[#42a5c2] to-[#277a94]" };
  }
  if (key.includes("recipe") || key.includes("meal") || key.includes("kitchen") || key.includes("cook")) {
    return { icon: UtensilsCrossed, gradientClass: "from-[#d4674a] to-[#a6442a]" };
  }
  if (key.includes("people") || key.includes("contact") || key.includes("family") || key.includes("directory")) {
    return { icon: Users, gradientClass: "from-[#8459ab] to-[#5e3982]" };
  }

  let hash = 0;
  for (let i = 0; i < id.length; i++) {
    hash = (hash * 31 + id.charCodeAt(i)) | 0;
  }
  const idx = Math.abs(hash) % FALLBACK_GRADIENTS.length;
  return { icon: LayoutGrid, gradientClass: FALLBACK_GRADIENTS[idx] };
}

interface AppIconProps {
  app: { id?: string; display_name?: string };
  size?: "sm" | "md" | "lg";
  className?: string;
}

const SIZE_CLASSES = {
  sm: { box: "size-10 rounded-[22%]", icon: "size-5" },
  md: { box: "size-14 rounded-[22%]", icon: "size-7" },
  lg: { box: "size-[68px] sm:size-[76px] rounded-[23%]", icon: "size-8 sm:size-9" },
};

export function AppIcon({ app, size = "lg", className }: AppIconProps) {
  const { icon: Icon, gradientClass } = appIconVisual(app);
  const dims = SIZE_CLASSES[size];

  return (
    <span
      aria-hidden="true"
      className={cn(
        "relative inline-flex aspect-square shrink-0 items-center justify-center bg-gradient-to-br text-white shadow-sm ring-1 ring-inset ring-white/25",
        gradientClass,
        dims.box,
        className,
      )}
    >
      <Icon className={cn("drop-shadow-xs", dims.icon)} strokeWidth={2} />
    </span>
  );
}
