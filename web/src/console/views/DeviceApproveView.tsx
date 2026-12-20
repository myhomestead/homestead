import { useCallback, useEffect, useState, type FormEvent } from "react";
import { CheckCircle2, ShieldAlert, Terminal, XCircle } from "lucide-react";
import { api } from "@/lib/api";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { Alert, AlertDescription } from "@/components/ui/alert";

interface DeviceInfo {
  id: string;
  user_code: string;
  client_id: string;
  client_name: string;
  requested_scopes: string[];
  requested_ttl_seconds: number;
  status: string;
  expire_time: string;
}

export function DeviceApproveView({ initialCode = "" }: { initialCode?: string }) {
  const [codeInput, setCodeInput] = useState(initialCode);
  const [info, setInfo] = useState<DeviceInfo | null>(null);
  const [scopesText, setScopesText] = useState("");
  const [ttlSeconds, setTtlSeconds] = useState("3600");
  const [celConstraint, setCelConstraint] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [doneState, setDoneState] = useState<"approved" | "denied" | null>(null);

  const lookupCode = useCallback(async (raw: string) => {
    const trimmed = raw.trim();
    if (!trimmed) return;
    setBusy(true);
    setError("");
    setDoneState(null);
    try {
      const res = await api<DeviceInfo>(
        "GET",
        `device-authorizations/${encodeURIComponent(trimmed)}`,
      );
      setInfo(res);
      setScopesText((res.requested_scopes || []).join(", "));
      setTtlSeconds(String(res.requested_ttl_seconds || 3600));
    } catch (e: any) {
      setInfo(null);
      setError(e?.message || "Code not found or expired");
    } finally {
      setBusy(false);
    }
  }, []);

  useEffect(() => {
    if (initialCode) {
      lookupCode(initialCode);
    }
  }, [initialCode, lookupCode]);

  const handleLookup = (e: FormEvent) => {
    e.preventDefault();
    lookupCode(codeInput);
  };

  const handleApprove = async (e: FormEvent) => {
    e.preventDefault();
    if (!info) return;
    setBusy(true);
    setError("");
    try {
      const scopes = scopesText
        .split(/[,\s]+/)
        .map((s) => s.trim())
        .filter(Boolean);
      await api("POST", `device-authorizations/${encodeURIComponent(info.user_code)}:approve`, {
        scopes: scopes.length > 0 ? scopes : undefined,
        ttl_seconds: Number(ttlSeconds) || 3600,
        cel_constraint: celConstraint.trim() || undefined,
      });
      setDoneState("approved");
    } catch (err: any) {
      setError(err?.message || "Could not approve device");
    } finally {
      setBusy(false);
    }
  };

  const handleDeny = async () => {
    if (!info) return;
    setBusy(true);
    setError("");
    try {
      await api("POST", `device-authorizations/${encodeURIComponent(info.user_code)}:deny`, {});
      setDoneState("denied");
    } catch (err: any) {
      setError(err?.message || "Could not deny device");
    } finally {
      setBusy(false);
    }
  };

  if (doneState === "approved") {
    return (
      <Card>
        <CardContent className="flex flex-col items-center gap-3 py-10 text-center">
          <CheckCircle2 className="size-10 text-emerald-600" />
          <h2 className="text-xl font-semibold">Agent approved</h2>
          <p className="max-w-sm text-sm text-muted-foreground">
            <strong>{info?.client_name}</strong> received a scoped, time-bounded agent token. You can
            return to your terminal now.
          </p>
          <Button variant="outline" asChild className="mt-2">
            <a href="#/">Back to Console</a>
          </Button>
        </CardContent>
      </Card>
    );
  }

  if (doneState === "denied") {
    return (
      <Card>
        <CardContent className="flex flex-col items-center gap-3 py-10 text-center">
          <XCircle className="size-10 text-destructive" />
          <h2 className="text-xl font-semibold">Request declined</h2>
          <p className="max-w-sm text-sm text-muted-foreground">
            No token was issued for <strong>{info?.client_name}</strong>.
          </p>
          <Button variant="outline" asChild className="mt-2">
            <a href="#/">Back to Console</a>
          </Button>
        </CardContent>
      </Card>
    );
  }

  return (
    <Card>
      <CardHeader>
        <div className="flex items-center gap-2">
          <Terminal className="size-5 text-primary" />
          <CardTitle>Authorize CLI or Agent Device</CardTitle>
        </div>
        <CardDescription>
          Enter the code displayed by your terminal or agent to grant a scoped, revocable token
          without sharing your password.
        </CardDescription>
      </CardHeader>
      <CardContent className="space-y-5">
        <form onSubmit={handleLookup} className="flex items-end gap-2">
          <div className="flex-1 space-y-1.5">
            <Label htmlFor="device-code">Verification code</Label>
            <Input
              id="device-code"
              value={codeInput}
              onChange={(e) => setCodeInput(e.target.value.toUpperCase())}
              placeholder="BCDF-2345"
              className="font-mono text-base tracking-wider uppercase"
              required
            />
          </div>
          <Button type="submit" variant="secondary" disabled={busy}>
            Look up
          </Button>
        </form>

        {error && (
          <Alert variant="destructive">
            <AlertDescription>{error}</AlertDescription>
          </Alert>
        )}

        {info && (
          <form onSubmit={handleApprove} className="space-y-4 border-t pt-4">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div>
                <div className="text-base font-semibold">{info.client_name}</div>
                <div className="text-xs text-muted-foreground">
                  Client ID: <code className="font-mono">{info.client_id}</code>
                </div>
              </div>
              <Badge variant={info.status === "pending" ? "default" : "secondary"}>
                {info.status}
              </Badge>
            </div>

            {info.status !== "pending" ? (
              <Alert>
                <ShieldAlert className="size-4" />
                <AlertDescription>
                  This code is already <strong>{info.status}</strong> and cannot be approved again.
                </AlertDescription>
              </Alert>
            ) : (
              <>
                <div className="space-y-1.5">
                  <Label htmlFor="device-scopes">Approved scopes (comma or space separated)</Label>
                  <Input
                    id="device-scopes"
                    value={scopesText}
                    onChange={(e) => setScopesText(e.target.value)}
                    className="font-mono text-sm"
                    required
                  />
                  <p className="text-xs text-muted-foreground">
                    You can narrow scopes before approving. The issued token always runs with{" "}
                    <code className="font-mono">is_agent = true</code> and never inherits superuser
                    bypass.
                  </p>
                </div>

                <div className="grid gap-3 sm:grid-cols-2">
                  <div className="space-y-1.5">
                    <Label>Token lifetime</Label>
                    <Select value={ttlSeconds} onValueChange={setTtlSeconds}>
                      <SelectTrigger>
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        <SelectItem value="900">15 minutes</SelectItem>
                        <SelectItem value="3600">1 hour</SelectItem>
                        <SelectItem value="86400">24 hours</SelectItem>
                        <SelectItem value="604800">7 days</SelectItem>
                      </SelectContent>
                    </Select>
                  </div>

                  <div className="space-y-1.5">
                    <Label htmlFor="device-cel">Optional CEL constraint</Label>
                    <Input
                      id="device-cel"
                      value={celConstraint}
                      onChange={(e) => setCelConstraint(e.target.value)}
                      placeholder='e.g. record.status != "locked"'
                      className="font-mono text-xs"
                    />
                  </div>
                </div>

                <div className="flex items-center justify-end gap-2 pt-2">
                  <Button type="button" variant="outline" disabled={busy} onClick={handleDeny}>
                    Decline
                  </Button>
                  <Button type="submit" disabled={busy}>
                    Approve agent
                  </Button>
                </div>
              </>
            )}
          </form>
        )}
      </CardContent>
    </Card>
  );
}
