import { useState, type FormEvent } from "react";
import { Copy, Sparkles } from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Alert, AlertDescription } from "@/components/ui/alert";

export function promptForAgentTask(task: any): string {
  const id = task?.id || "";
  const title = task?.title || "this Homestead task";
  return `Please check my Homestead agent tasks (especially task ${id}: "${title}") using the Homestead MCP tools, build or prepare what's requested, and submit a proposal for me to approve.`;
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

  const onSubmit = async (e: FormEvent) => {
    e.preventDefault();
    const trimmed = text.trim();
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

  return (
    <Card>
      <CardHeader className="pb-3">
        <CardTitle className="flex items-center gap-2 text-base">
          <Sparkles className="size-4 text-primary" />
          Wish for an app
        </CardTitle>
        <CardDescription>
          Tell your AI assistant what you'd love for your Homestead. No API key needed — just paste the prompt whenever you're ready.
        </CardDescription>
      </CardHeader>
      <CardContent className="space-y-3">
        <form onSubmit={onSubmit} className="flex flex-col gap-2 sm:flex-row">
          <Input
            value={text}
            onChange={(e) => setText(e.target.value)}
            placeholder="Missing something? Describe an app you wish you had, like 'Track our dog's meds'"
            autoComplete="off"
            className="flex-1"
          />
          <Button type="submit" disabled={saving}>
            {saving ? "Saving…" : "Save wish"}
          </Button>
        </form>
        {error && (
          <Alert variant="destructive">
            <AlertDescription>{error}</AlertDescription>
          </Alert>
        )}
        {created && (
          <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-primary/25 bg-accent/50 px-3 py-2.5 text-sm">
            <div className="flex flex-wrap items-center gap-2">
              <Badge variant="secondary">Added to your AI assistant's wishlist</Badge>
              <span className="font-medium text-foreground">{created.title}</span>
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
              Copy prompt for your AI assistant
            </Button>
          </div>
        )}
      </CardContent>
    </Card>
  );
}
