import { useCallback, useEffect, useMemo, useState } from "react";
import { RefreshCw, Receipt, Sparkles, Tag } from "lucide-react";
import { toast } from "@homestead/ui";
import { connect as connectHomestead } from "@homestead/sdk";
type HomesteadClient = any;
type HomesteadRecord = any;
import { applyTheme } from "@homestead/ui";
import { Button } from "@homestead/ui";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@homestead/ui";
import { Badge } from "@homestead/ui";
import { Skeleton } from "@homestead/ui";
import { Alert, AlertDescription } from "@homestead/ui";
import {
  Table,
  TableBody,
  TableCell,
  TableFooter,
  TableHead,
  TableHeader,
  TableRow,
} from "@homestead/ui";
import { Toaster } from "@homestead/ui";
import { EmptyState } from "@homestead/ui";
import { PageHeader } from "@homestead/ui";

interface ReceiptRecord {
  merchant?: string;
  purchase_time?: string;
  total?: {
    amount?: number;
    currency_code?: string;
  };
  ext?: {
    receipt_tagger?: {
      category?: string;
    };
  };
}

interface CategorySummary {
  category: string;
  amount: number;
  count: number;
}

export function App() {
  const [hs, setHs] = useState<HomesteadClient | null>(null);
  const [loading, setLoading] = useState(true);
  const [retagging, setRetagging] = useState(false);
  const [status, setStatus] = useState<string>("");
  const [error, setError] = useState<string>("");
  const [receipts, setReceipts] = useState<HomesteadRecord<ReceiptRecord>[]>([]);

  const monthLabel = useMemo(
    () => new Intl.DateTimeFormat(undefined, { month: "long", year: "numeric" }).format(new Date()),
    [],
  );

  const loadReceipts = useCallback(async (client: HomesteadClient) => {
    const start = new Date();
    start.setDate(1);
    start.setHours(0, 0, 0, 0);
    const results = await client.records.listAll<ReceiptRecord>("receipts", {
      filter: `purchase_time >= timestamp("${start.toISOString()}")`,
    });
    setReceipts(results);
  }, []);

  useEffect(() => {
    let cancelled = false;
    let stopWatch: (() => void) | null = null;

    (async () => {
      try {
        const client = await connectHomestead();
        if (cancelled) return;
        setHs(client);
        client.info?.().then((info) => applyTheme(info)).catch(() => {});
        await loadReceipts(client);
        if (cancelled) return;
        stopWatch = client.records.watch("receipts", () => {
          loadReceipts(client).catch(() => {});
        });
      } catch (err: any) {
        if (!cancelled) {
          setError(err?.message || "Could not connect to Homestead.");
        }
      } finally {
        if (!cancelled) setLoading(false);
      }
    })();

    return () => {
      cancelled = true;
      if (stopWatch) stopWatch();
    };
  }, [loadReceipts]);

  const { entries, currency, grandTotal } = useMemo(() => {
    const totals = new Map<string, { amount: number; count: number }>();
    let detectedCurrency = "USD";
    let sum = 0;

    for (const r of receipts) {
      const c = r.ext?.receipt_tagger?.category || "untagged";
      const amt = r.total?.amount || 0;
      const cur = totals.get(c) || { amount: 0, count: 0 };
      cur.amount += amt;
      cur.count += 1;
      totals.set(c, cur);
      sum += amt;
      if (r.total?.currency_code) {
        detectedCurrency = r.total.currency_code;
      }
    }

    const sorted: CategorySummary[] = [...totals.entries()]
      .map(([category, info]) => ({ category, amount: info.amount, count: info.count }))
      .sort((a, b) => b.amount - a.amount);

    return { entries: sorted, currency: detectedCurrency, grandTotal: sum };
  }, [receipts]);

  const money = useMemo(
    () => new Intl.NumberFormat(undefined, { style: "currency", currency }),
    [currency],
  );

  const handleRetag = async () => {
    if (!hs || retagging) return;
    setRetagging(true);
    setError("");
    setStatus("Tagging…");
    try {
      const run = await hs.handlers.run("retag");
      if (run?.error) {
        setStatus(run.error);
        setError(run.error);
        toast.error(run.error);
      } else {
        const changed = run?.result?.changed ?? 0;
        const msg = `Updated ${changed} ${changed === 1 ? "receipt" : "receipts"}.`;
        setStatus(msg);
        toast.success(msg);
      }
      await loadReceipts(hs);
    } catch (err: any) {
      const msg = err?.message || "Could not run receipt tagger.";
      setStatus(msg);
      setError(msg);
      toast.error(msg);
    } finally {
      setRetagging(false);
    }
  };

  return (
    <div className="min-h-screen bg-background text-foreground">
      <main className="mx-auto max-w-3xl px-4 py-8 sm:px-6">
        <PageHeader
          title={
            <span className="inline-flex items-center gap-2.5">
              <span>This month&apos;s spending</span>
              <Badge variant="secondary" className="font-normal">
                {monthLabel}
              </Badge>
            </span>
          }
          description="New receipts are tagged automatically by merchant."
          actions={
            <Button onClick={handleRetag} disabled={loading || retagging || !hs}>
              <RefreshCw className={retagging ? "size-4 animate-spin" : "size-4"} />
              {retagging ? "Tagging…" : "Tag everything again"}
            </Button>
          }
        />

        {error && (
          <Alert variant="destructive" className="mb-4">
            <AlertDescription>{error}</AlertDescription>
          </Alert>
        )}

        {status && !error && (
          <div className="mb-4 flex items-center gap-2 rounded-lg border border-border bg-accent/60 px-3.5 py-2 text-sm text-accent-foreground">
            <Sparkles className="size-4 shrink-0 text-primary" />
            <span>{status}</span>
          </div>
        )}

        {loading ? (
          <Card>
            <CardHeader>
              <Skeleton className="h-5 w-40" />
              <Skeleton className="h-4 w-56" />
            </CardHeader>
            <CardContent className="space-y-3">
              <Skeleton className="h-10 w-full" />
              <Skeleton className="h-10 w-full" />
              <Skeleton className="h-10 w-full" />
            </CardContent>
          </Card>
        ) : entries.length === 0 ? (
          <EmptyState
            icon={<Receipt className="size-6 text-muted-foreground" />}
            title="No receipts recorded this month yet."
            detail="When receipts are added for this month, they will be categorized automatically and summarized here."
          />
        ) : (
          <Card>
            <CardHeader className="flex flex-row items-center justify-between space-y-0 pb-3">
              <div>
                <CardTitle className="text-base">Spending by category</CardTitle>
                <CardDescription>
                  {receipts.length} {receipts.length === 1 ? "receipt" : "receipts"} across{" "}
                  {entries.length} {entries.length === 1 ? "category" : "categories"}
                </CardDescription>
              </div>
              <div className="text-right">
                <p className="text-xs font-medium uppercase tracking-wider text-muted-foreground">
                  Month total
                </p>
                <p className="text-xl font-semibold tabular-nums text-foreground">
                  {money.format(grandTotal)}
                </p>
              </div>
            </CardHeader>
            <CardContent className="pt-0">
              <Table>
                <TableHeader>
                  <TableRow>
                    <TableHead>Category</TableHead>
                    <TableHead className="hidden w-40 sm:table-cell">Share</TableHead>
                    <TableHead className="text-right">Receipts</TableHead>
                    <TableHead className="text-right">Amount</TableHead>
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {entries.map((entry) => {
                    const pct = grandTotal > 0 ? Math.round((entry.amount / grandTotal) * 100) : 0;
                    const isUntagged = entry.category === "untagged";
                    return (
                      <TableRow key={entry.category}>
                        <TableCell className="font-medium">
                          <div className="flex items-center gap-2">
                            <Tag className="size-3.5 text-muted-foreground" />
                            <span className="capitalize">{entry.category}</span>
                            {isUntagged && (
                              <Badge variant="outline" className="text-[11px] font-normal">
                                needs review
                              </Badge>
                            )}
                          </div>
                        </TableCell>
                        <TableCell className="hidden sm:table-cell">
                          <div className="flex items-center gap-2">
                            <div className="h-2 flex-1 overflow-hidden rounded-full bg-muted">
                              <div
                                className="h-full rounded-full bg-primary transition-all"
                                style={{ width: `${Math.max(pct, entry.amount > 0 ? 4 : 0)}%` }}
                              />
                            </div>
                            <span className="w-9 text-right text-xs tabular-nums text-muted-foreground">
                              {pct}%
                            </span>
                          </div>
                        </TableCell>
                        <TableCell className="text-right tabular-nums text-muted-foreground">
                          {entry.count}
                        </TableCell>
                        <TableCell className="text-right font-medium tabular-nums">
                          {money.format(entry.amount)}
                        </TableCell>
                      </TableRow>
                    );
                  })}
                </TableBody>
                <TableFooter>
                  <TableRow>
                    <TableCell colSpan={2} className="hidden font-semibold sm:table-cell">
                      Total
                    </TableCell>
                    <TableCell className="font-semibold sm:hidden">Total</TableCell>
                    <TableCell className="text-right tabular-nums text-muted-foreground">
                      {receipts.length}
                    </TableCell>
                    <TableCell className="text-right font-semibold tabular-nums">
                      {money.format(grandTotal)}
                    </TableCell>
                  </TableRow>
                </TableFooter>
              </Table>
            </CardContent>
          </Card>
        )}
      </main>
      <Toaster position="bottom-right" />
    </div>
  );
}
