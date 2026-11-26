import { useState, type FormEvent } from "react";
import { Copy, Sparkles } from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { Input } from "@/components/ui/input";
import { Button } from "@/components/ui/button";
import { Alert, AlertDescription } from "@/components/ui/alert";

const WISH_EXAMPLES = [
  "Illustrated family recipe book",
  "Kids' chore chart with star stickers",
  "Track our dog's meds and vet visits",
  "Home garden and planting log",
];

export function promptForAgentTask(task: any): string {
  const id = task?.id || "";
  const title = task?.title || "this Homestead task";
  return `Please check my Homestead agent tasks (especially task ${id}: "${title}") using the Homestead MCP tools, build or prepare what's requested with cohesive custom SVG artwork and warm editorial design, and submit a proposal for me to approve.`;
}

interface WishForAppCardProps {
  source?: string;
  onWishCreated?: (created: any) => void;
}

export function WishForAppCard({ source = "wizard", onWishCreated }: WishForAppCardProps) {
  const [text, setText] = useState("");
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  const [created, setCreated] = useState<any>(null);

  const submitWish = async (raw: string) => {
    const trimmed = raw.trim();
    if (!trimmed) {
      setError("Type a short idea for an app first.");
      return;
    }
    setSaving(true);
    setError("");
    try {
      const res = await api("POST", "agent-tasks", {
        kind: "build_app",
        title: trimmed,
        detail: trimmed,
        context: { source },
      });
      setText("");
      setCreated(res);
      onWishCreated?.(res);
      toast.success("Added to your AI assistant's wishlist");
    } catch (err: any) {
      setError(err?.message || String(err));
    } finally {
      setSaving(false);
    }
  };

  const onSubmit = async (e: FormEvent) => {
    e.preventDefault();
    await submitWish(text);
  };

  return (
    <section className="rounded-2xl border border-border/80 bg-card p-6 shadow-2xs">
      <div className="space-y-1">
        <h2 className="flex items-center gap-2 text-base font-semibold tracking-tight text-foreground">
          <Sparkles className="size-4 text-primary" />
          Wish for an app
        </h2>
        <p className="max-w-[58ch] text-sm text-muted-foreground">
          Want something made just for your household? Save an idea here for App Studio or your AI
          assistant.
        </p>
      </div>

      <div className="mt-4 space-y-3">
        <form onSubmit={onSubmit} className="flex flex-col gap-2.5 sm:flex-row">
          <Input
            value={text}
            onChange={(e) => setText(e.target.value)}
            placeholder="Describe an app you wish you had, like 'Track our dog's meds'"
            autoComplete="off"
            className="h-10 flex-1"
          />
          <Button type="submit" className="h-10 px-5" disabled={saving}>
            {saving ? "Saving…" : "Save wish"}
          </Button>
        </form>

        <div className="flex flex-wrap items-center gap-2">
          <span className="text-[13px] text-muted-foreground">Ideas:</span>
          {WISH_EXAMPLES.map((example) => (
            <button
              key={example}
              type="button"
              onClick={() => setText(example)}
              className="rounded-full border border-border bg-background/80 px-3 py-1 text-[13px] text-muted-foreground transition-[border-color,background-color,color] duration-150 hover:border-primary/40 hover:bg-accent hover:text-accent-foreground"
            >
              {example}
            </button>
          ))}
        </div>

        {error && (
          <Alert variant="destructive">
            <AlertDescription>{error}</AlertDescription>
          </Alert>
        )}

        {created && (
          <div className="hs-anim-pop flex flex-wrap items-center justify-between gap-3 rounded-xl border border-primary/20 bg-accent/50 px-4 py-3 text-sm">
            <div className="min-w-0">
              <span className="font-medium text-foreground">{created.title}</span>
              <span className="ml-2 text-[13px] text-muted-foreground">
                Saved for your AI assistant
              </span>
            </div>
            <Button
              type="button"
              size="sm"
              variant="outline"
              onClick={async () => {
                try {
                  await navigator.clipboard.writeText(promptForAgentTask(created));
                  toast.success("Prompt copied to clipboard");
                } catch {
                  window.prompt("Copy this:", promptForAgentTask(created));
                }
              }}
            >
              <Copy className="mr-1.5 size-3.5" />
              Copy prompt
            </Button>
          </div>
        )}
      </div>
    </section>
  );
}
