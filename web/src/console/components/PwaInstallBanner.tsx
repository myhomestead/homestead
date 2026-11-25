import { useEffect, useState } from "react";
import { Smartphone, X } from "lucide-react";
import { Button } from "@/components/ui/button";

let deferredPrompt: any = null;
if (typeof window !== "undefined") {
  window.addEventListener("beforeinstallprompt", (ev) => {
    ev.preventDefault();
    deferredPrompt = ev;
  });
}

function isStandalone(): boolean {
  return (
    window.matchMedia?.("(display-mode: standalone)").matches ||
    (window.navigator as any).standalone === true
  );
}

export function PwaInstallBanner() {
  const [dismissed, setDismissed] = useState(() => {
    if (isStandalone()) return true;
    try {
      return localStorage.getItem("homestead.pwaTip.dismissed") === "1";
    } catch {
      return false;
    }
  });
  const [hasPrompt, setHasPrompt] = useState(() => Boolean(deferredPrompt));
  const isIOS = /iPhone|iPad|iPod/.test(navigator.userAgent);

  useEffect(() => {
    const handler = (ev: Event) => {
      ev.preventDefault();
      deferredPrompt = ev;
      setHasPrompt(true);
    };
    window.addEventListener("beforeinstallprompt", handler);
    return () => window.removeEventListener("beforeinstallprompt", handler);
  }, []);

  if (dismissed || (!hasPrompt && !isIOS)) return null;

  const dismiss = () => {
    try {
      localStorage.setItem("homestead.pwaTip.dismissed", "1");
    } catch {
      // ignore
    }
    setDismissed(true);
  };

  return (
    <div className="mb-6 flex flex-wrap items-center justify-between gap-3 rounded-xl border border-primary/25 bg-accent/60 px-4 py-3 text-sm">
      <div className="flex items-center gap-2.5 text-foreground">
        <Smartphone className="size-4 shrink-0 text-primary" />
        <span>
          {hasPrompt
            ? "Add your Homestead to your Home Screen for one-tap access to your apps."
            : 'Tip: tap Share, then "Add to Home Screen" to open your Homestead like a phone app.'}
        </span>
      </div>
      <div className="flex items-center gap-2">
        {hasPrompt && (
          <Button
            size="sm"
            onClick={async () => {
              const p = deferredPrompt;
              deferredPrompt = null;
              setHasPrompt(false);
              if (p) {
                p.prompt();
                await p.userChoice?.catch(() => {});
              }
              dismiss();
            }}
          >
            Add to Home Screen
          </Button>
        )}
        <Button size="icon" variant="ghost" className="size-7" onClick={dismiss} aria-label="Dismiss">
          <X className="size-4" />
        </Button>
      </div>
    </div>
  );
}
