import type { ReactNode } from "react";
import { HomesteadMark } from "@/components/shared/homestead-mark";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";

interface SetupLayoutProps {
  title: string;
  subtitle?: string;
  footer?: ReactNode;
  children: ReactNode;
}

export function SetupLayout({
  title,
  subtitle,
  footer,
  children,
}: SetupLayoutProps) {
  return (
    <div className="flex min-h-dvh flex-col items-center justify-center bg-background px-4 py-8 sm:px-6">
      <div className="flex w-full max-w-md flex-col gap-5">
        <div className="flex items-center justify-center gap-2.5">
          <HomesteadMark className="size-8" />
          <div className="leading-tight">
            <div className="text-sm font-semibold tracking-tight text-foreground">Homestead</div>
            <div className="text-xs text-muted-foreground">Initial Setup</div>
          </div>
        </div>

        <Card>
          <CardHeader>
            <CardTitle className="text-lg">{title}</CardTitle>
            {subtitle && <CardDescription>{subtitle}</CardDescription>}
          </CardHeader>
          <CardContent>{children}</CardContent>
        </Card>

        {footer && (
          <footer className="flex flex-wrap items-center justify-center gap-x-2 gap-y-1 text-center text-xs text-muted-foreground">
            {footer}
          </footer>
        )}
      </div>
    </div>
  );
}
