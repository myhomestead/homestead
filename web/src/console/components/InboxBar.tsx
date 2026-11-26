import { useCallback, useEffect, useRef, useState, type DragEvent, type FormEvent } from "react";
import {
  CheckCircle2,
  ChevronDown,
  ChevronUp,
  Inbox,
  Loader2,
  Paperclip,
  Send,
  Undo2,
  X,
} from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { when } from "@/lib/format";
import { cn } from "@/lib/utils";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";

interface InboxHandler {
  app_id: string;
  display_name: string;
  handler_id: string;
  description: string;
}

interface InboxItem {
  id: string;
  source: string;
  text: string;
  blob?: string;
  mime_type?: string;
  file_name?: string;
  status: string;
  routed_app?: string;
  suggested_app?: string;
  confidence?: number;
  reason?: string;
  created_records: string[];
  error?: string;
  create_time: string;
}

function arrayBufferToBase64(buffer: ArrayBuffer): string {
  const bytes = new Uint8Array(buffer);
  let binary = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(binary);
}

export function InboxBar() {
  const [handlers, setHandlers] = useState<InboxHandler[]>([]);
  const [items, setItems] = useState<InboxItem[]>([]);
  const [text, setText] = useState("");
  const [busy, setBusy] = useState(false);
  const [dragging, setDragging] = useState(false);
  const [open, setOpen] = useState(false);
  const [lastResult, setLastResult] = useState<InboxItem | null>(null);
  const fileRef = useRef<HTMLInputElement | null>(null);

  const load = useCallback(async () => {
    const [hRes, iRes] = await Promise.all([
      api<{ results?: InboxHandler[] }>("GET", "inbox/handlers").catch(() => ({ results: [] })),
      api<{ results?: InboxItem[] }>("GET", "inbox?max_page_size=20").catch(() => ({ results: [] })),
    ]);
    setHandlers(hRes.results || []);
    setItems(iRes.results || []);
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  const needsReview = items.filter((i) => i.status === "needs_review");

  const submitPayload = async (payload: Record<string, unknown>) => {
    setBusy(true);
    try {
      const item = await api<InboxItem>("POST", "inbox", payload);
      setLastResult(item);
      if (item.status === "routed") {
        const target =
          handlers.find((h) => h.app_id === item.routed_app)?.display_name || item.routed_app;
        toast.success(`Filed into ${target}`);
      } else if (item.status === "needs_review") {
        setOpen(true);
        toast.message("Saved to Inbox — pick an app to file it");
      } else if (item.status === "failed") {
        setOpen(true);
        toast.error(item.error || "Could not file item");
      }
      await load();
    } catch (err: any) {
      toast.error(err?.message || "Could not add to Inbox");
    } finally {
      setBusy(false);
    }
  };

  const onSubmitText = async (e: FormEvent) => {
    e.preventDefault();
    const trimmed = text.trim();
    if (!trimmed) return;
    setText("");
    await submitPayload({ text: trimmed, source: "web" });
  };

  const handleFiles = async (files: FileList | null) => {
    if (!files || files.length === 0) return;
    for (const file of Array.from(files)) {
      const buf = await file.arrayBuffer();
      const b64 = arrayBufferToBase64(buf);
      await submitPayload({
        file_base64: b64,
        file_name: file.name,
        mime_type: file.type || undefined,
        text: text.trim(),
        source: "web",
      });
    }
    setText("");
  };

  const onDrop = async (e: DragEvent) => {
    e.preventDefault();
    setDragging(false);
    if (e.dataTransfer?.files?.length) {
      await handleFiles(e.dataTransfer.files);
    }
  };

  const routeManually = async (itemId: string, appId: string) => {
    try {
      const updated = await api<InboxItem>("POST", `inbox/${itemId}:route`, { app_id: appId });
      setLastResult(updated);
      const target = handlers.find((h) => h.app_id === appId)?.display_name || appId;
      toast.success(`Filed into ${target}`);
      await load();
    } catch (err: any) {
      toast.error(err?.message || "Could not file item");
    }
  };

  const undoItem = async (itemId: string) => {
    try {
      await api("POST", `inbox/${itemId}:undo`, {});
      toast.success("Undone");
      if (lastResult?.id === itemId) setLastResult(null);
      await load();
    } catch (err: any) {
      toast.error(err?.message || "Could not undo");
    }
  };

  const dismissItem = async (itemId: string) => {
    try {
      await api("POST", `inbox/${itemId}:dismiss`, {});
      if (lastResult?.id === itemId) setLastResult(null);
      await load();
    } catch (err: any) {
      toast.error(err?.message || "Could not dismiss");
    }
  };

  return (
    <section
      aria-label="Household Inbox"
      onDragOver={(e) => {
        e.preventDefault();
        setDragging(true);
      }}
      onDragLeave={() => setDragging(false)}
      onDrop={onDrop}
      className={cn(
        "rounded-2xl border bg-card/85 p-3.5 shadow-2xs transition-colors",
        dragging ? "border-primary bg-accent/50" : "border-border/80",
      )}
    >
      <form onSubmit={onSubmitText} className="flex flex-wrap items-center gap-2 sm:flex-nowrap">
        <div className="relative flex-1 min-w-[200px]">
          <Inbox className="pointer-events-none absolute top-1/2 left-3 size-4 -translate-y-1/2 text-muted-foreground" />
          <Input
            value={text}
            onChange={(e) => setText(e.target.value)}
            disabled={busy}
            placeholder="Drop a receipt, PDF, recipe, or type “add oat milk and eggs”… (use #app to direct)"
            className="h-10 rounded-xl bg-background pl-9 pr-3 text-sm"
          />
        </div>
        <input
          ref={fileRef}
          type="file"
          multiple
          className="hidden"
          onChange={(e) => {
            void handleFiles(e.target.files);
            e.target.value = "";
          }}
        />
        <Button
          type="button"
          variant="outline"
          size="sm"
          className="h-10 gap-1.5 rounded-xl"
          disabled={busy}
          onClick={() => fileRef.current?.click()}
        >
          <Paperclip className="size-4" />
          <span className="hidden sm:inline">Attach</span>
        </Button>
        <Button type="submit" size="sm" className="h-10 gap-1.5 rounded-xl" disabled={busy || !text.trim()}>
          {busy ? <Loader2 className="size-4 animate-spin" /> : <Send className="size-4" />}
          <span>Drop</span>
        </Button>
        <Button
          type="button"
          variant="ghost"
          size="sm"
          className="h-10 gap-1.5 rounded-xl text-xs text-muted-foreground"
          onClick={() => setOpen((v) => !v)}
        >
          {needsReview.length > 0 && (
            <Badge variant="default" className="h-5 px-1.5 text-[10px]">
              {needsReview.length}
            </Badge>
          )}
          <span>Inbox</span>
          {open ? <ChevronUp className="size-3.5" /> : <ChevronDown className="size-3.5" />}
        </Button>
      </form>

      {lastResult && lastResult.status === "routed" && !open && (
        <div className="mt-2.5 flex items-center justify-between gap-2 rounded-lg bg-accent/40 px-3 py-1.5 text-xs">
          <span className="flex items-center gap-1.5 text-foreground">
            <CheckCircle2 className="size-3.5 text-emerald-600" />
            Filed into{" "}
            <strong>
              {handlers.find((h) => h.app_id === lastResult.routed_app)?.display_name ||
                lastResult.routed_app}
            </strong>
            {lastResult.created_records.length > 0 && (
              <span className="text-muted-foreground">
                ({lastResult.created_records.length}{" "}
                {lastResult.created_records.length === 1 ? "record" : "records"})
              </span>
            )}
          </span>
          <div className="flex items-center gap-1">
            {lastResult.created_records.length > 0 && (
              <Button
                type="button"
                variant="ghost"
                size="sm"
                className="h-6 gap-1 px-2 text-xs"
                onClick={() => undoItem(lastResult.id)}
              >
                <Undo2 className="size-3" />
                Undo
              </Button>
            )}
            <Button
              type="button"
              variant="ghost"
              size="icon-xs"
              onClick={() => setLastResult(null)}
              aria-label="Dismiss notice"
            >
              <X className="size-3" />
            </Button>
          </div>
        </div>
      )}

      {open && (
        <div className="mt-3 space-y-2 border-t border-border/70 pt-3">
          {items.length === 0 ? (
            <p className="text-xs text-muted-foreground">
              Nothing in your Inbox yet. Drop a PDF, photo, recipe, or shopping item above — or drop
              files into your local Watched Folder configured in Settings.
            </p>
          ) : (
            <div className="space-y-2">
              {items.slice(0, 10).map((item) => (
                <div
                  key={item.id}
                  className="flex flex-col gap-2 rounded-xl border border-border/70 bg-background px-3 py-2.5 text-xs sm:flex-row sm:items-center sm:justify-between"
                >
                  <div className="min-w-0 space-y-0.5">
                    <div className="flex flex-wrap items-center gap-1.5">
                      <span className="truncate font-medium text-foreground">
                        {item.file_name || item.text.slice(0, 80) || "Uploaded item"}
                      </span>
                      <Badge
                        variant={
                          item.status === "needs_review"
                            ? "default"
                            : item.status === "routed"
                              ? "secondary"
                              : "outline"
                        }
                        className="text-[10px]"
                      >
                        {item.status.replace("_", " ")}
                      </Badge>
                      <span className="text-[11px] text-muted-foreground">
                        {item.source} · {when(item.create_time)}
                      </span>
                    </div>
                    {item.reason && (
                      <p className="text-[11px] text-muted-foreground">{item.reason}</p>
                    )}
                    {item.error && <p className="text-[11px] text-destructive">{item.error}</p>}
                  </div>

                  <div className="flex flex-wrap items-center gap-1.5 shrink-0">
                    {item.status === "needs_review" &&
                      handlers.map((h) => (
                        <Button
                          key={h.app_id}
                          type="button"
                          size="sm"
                          variant={item.suggested_app === h.app_id ? "default" : "outline"}
                          className="h-7 px-2 text-xs"
                          onClick={() => routeManually(item.id, h.app_id)}
                        >
                          {h.display_name}
                        </Button>
                      ))}
                    {item.status === "routed" && item.created_records.length > 0 && (
                      <Button
                        type="button"
                        size="sm"
                        variant="outline"
                        className="h-7 gap-1 px-2 text-xs"
                        onClick={() => undoItem(item.id)}
                      >
                        <Undo2 className="size-3" />
                        Undo
                      </Button>
                    )}
                    {(item.status === "needs_review" || item.status === "failed") && (
                      <Button
                        type="button"
                        size="icon-xs"
                        variant="ghost"
                        onClick={() => dismissItem(item.id)}
                        aria-label="Dismiss"
                      >
                        <X className="size-3.5" />
                      </Button>
                    )}
                  </div>
                </div>
              ))}
            </div>
          )}
        </div>
      )}
    </section>
  );
}
