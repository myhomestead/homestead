import type { ReactNode } from "react";
import { Inbox } from "lucide-react";
import { cn } from "@/lib/utils";
import {
  Empty,
  EmptyContent,
  EmptyDescription,
  EmptyHeader,
  EmptyMedia,
  EmptyTitle,
} from "@/components/ui/empty";

interface EmptyStateProps {
  icon?: ReactNode;
  title: string;
  detail?: string;
  action?: ReactNode;
  className?: string;
}

export function EmptyState({
  icon,
  title,
  detail,
  action,
  className,
}: EmptyStateProps) {
  return (
    <Empty className={cn("border border-border bg-card/50 py-10", className)}>
      <EmptyHeader>
        <EmptyMedia variant="icon">
          {icon ?? <Inbox className="size-5 text-muted-foreground" />}
        </EmptyMedia>
        <EmptyTitle className="text-base font-medium">{title}</EmptyTitle>
        {detail && <EmptyDescription>{detail}</EmptyDescription>}
      </EmptyHeader>
      {action && <EmptyContent>{action}</EmptyContent>}
    </Empty>
  );
}
