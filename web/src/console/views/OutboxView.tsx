import { useCallback, useEffect, useState } from "react";
import { Check, Copy } from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { when } from "@/lib/format";
import { useHomestead } from "../context/HomesteadContext";
import { PageHeader } from "@/components/shared/page-header";
import { Card, CardContent } from "@/components/ui/card";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Skeleton } from "@/components/ui/skeleton";
import { Table, TableBody, TableCell, TableRow } from "@/components/ui/table";

export function OutboxView() {
  const { refreshBadges } = useHomestead();
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const [pending, setPending] = useState<any[]>([]);
  const [sent, setSent] = useState<any[]>([]);
  const [names, setNames] = useState<Record<string, string>>({});
  const [busyId, setBusyId] = useState<string | null>(null);

  const loadData = useCallback(async () => {
    setError("");
    try {
      const [pendingRes, recentRes, peopleRes] = await Promise.all([
        api("GET", "notifications?state=pending"),
        api("GET", "notifications"),
        api("GET", "people?max_page_size=200"),
      ]);
      const nameMap: Record<string, string> = Object.fromEntries(
        (peopleRes.results || []).map((p: any) => [p.path, p.display_name]),
      );
      setNames(nameMap);
      setPending(pendingRes.results || []);
      setSent((recentRes.results || []).filter((n: any) => n.state !== "pending").slice(0, 20));
    } catch (err: any) {
      setError(err?.message || String(err));
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    loadData();
  }, [loadData]);

  const handleCopy = async (text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      toast.success("Message copied to clipboard");
    } catch {
      window.prompt("Copy this:", text);
    }
  };

  const handleMarkSent = async (n: any) => {
    setBusyId(n.id);
    try {
      await api("POST", `notifications/${n.id}:markSent`, {});
      await refreshBadges();
      toast.success("Marked as sent");
      await loadData();
    } catch (err: any) {
      toast.error(err?.message || "Could not mark message as sent");
    } finally {
      setBusyId(null);
    }
  };

  if (loading) {
    return (
      <div className="space-y-6">
        <PageHeader
          title="Messages to send"
          description="Apps leave messages here. Copy each one into the text or chat you already use with that person, then mark it sent."
        />
        <Skeleton className="h-32 w-full rounded-xl" />
      </div>
    );
  }

  return (
    <div className="space-y-8">
      <PageHeader
        title="Messages to send"
        description="Apps leave messages here. Copy each one into the text or chat you already use with that person, then mark it sent."
      />

      {error && (
        <Alert variant="destructive">
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {pending.length > 0 ? (
        <div className="space-y-3">
          {pending.map((n) => {
            const text = n.link ? `${n.message}\n${n.link}` : n.message;
            return (
              <Card key={n.id}>
                <CardContent className="space-y-3 pt-5">
                  <p className="text-sm">
                    <strong className="text-foreground">To {names[n.person] || n.person}</strong>
                    <span className="text-muted-foreground">
                      {" "}
                      · from {String(n.app || "").replace("apps/", "")} · {when(n.create_time)}
                    </span>
                  </p>
                  <pre className="overflow-x-auto rounded-lg border border-border bg-muted/40 p-3 font-mono text-xs whitespace-pre-wrap text-foreground">
                    {text}
                  </pre>
                  <div className="flex flex-wrap gap-2">
                    <Button type="button" size="sm" onClick={() => handleCopy(text)}>
                      <Copy className="mr-1.5 size-3.5" />
                      Copy
                    </Button>
                    <Button
                      type="button"
                      size="sm"
                      variant="outline"
                      disabled={busyId === n.id}
                      onClick={() => handleMarkSent(n)}
                    >
                      <Check className="mr-1.5 size-3.5" />
                      Mark sent
                    </Button>
                  </div>
                </CardContent>
              </Card>
            );
          })}
        </div>
      ) : (
        <p className="text-sm text-muted-foreground">Nothing to send.</p>
      )}

      {sent.length > 0 && (
        <section className="space-y-3">
          <h2 className="text-lg font-semibold tracking-tight">Sent</h2>
          <Card>
            <Table>
              <TableBody>
                {sent.map((n) => (
                  <TableRow key={n.id}>
                    <TableCell className="font-medium whitespace-nowrap">
                      {names[n.person] || n.person}
                    </TableCell>
                    <TableCell className="text-sm text-muted-foreground">{n.message}</TableCell>
                    <TableCell className="text-right">
                      <Badge variant={n.state === "failed" ? "destructive" : "secondary"}>
                        {n.state === "sent"
                          ? n.channel === "email"
                            ? "emailed"
                            : "sent"
                          : n.state}
                      </Badge>
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </Card>
        </section>
      )}
    </div>
  );
}
