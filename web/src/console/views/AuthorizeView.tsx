import { useEffect, useState } from "react";
import { AlertTriangle, ShieldAlert } from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { title } from "@/lib/format";
import { useHomestead, type CollectionType } from "../context/HomesteadContext";
import {
  OverlapApprovalSection,
  buildCollectionResolutions,
  type OverlapChoiceMode,
} from "../components/OverlapApprovalSection";
import { AiPrivacySection } from "../components/InstallCard";
import { Card, CardContent } from "@/components/ui/card";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Label } from "@/components/ui/label";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Skeleton } from "@/components/ui/skeleton";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";

function ConnectAppFlow({ id, req }: { id: string; req: any }) {
  const { homestead, me, refreshTypes } = useHomestead();
  const admin = me?.role === "admin";

  const [aiSettings, setAiSettings] = useState<any>(null);
  const [choices, setChoices] = useState<Record<string, OverlapChoiceMode>>({});
  const [busy, setBusy] = useState(false);
  const [statusMsg, setStatusMsg] = useState("");
  const [error, setError] = useState("");

  const reqScopes = String(req.scope || "")
    .split(/\s+/)
    .filter(Boolean);
  const hasAiScope =
    Boolean(req.ai) || reqScopes.some((s) => s === "ai:use" || s === "ai:vision");

  useEffect(() => {
    if (!hasAiScope || !admin) return;
    let cancelled = false;
    api("GET", "homestead/ai-settings")
      .then((res) => {
        if (!cancelled) setAiSettings(res);
      })
      .catch(() => {
        if (!cancelled) setAiSettings({ mode: "off" });
      });
    return () => {
      cancelled = true;
    };
  }, [hasAiScope, admin]);

  const decide = async (what: "approve" | "deny") => {
    setBusy(true);
    setError("");
    try {
      const payload: Record<string, unknown> = {};
      if (what === "approve" && admin && req.household !== "ready") {
        const collection_resolutions = buildCollectionResolutions(
          req.app_key || req.client_id,
          req.collections,
          req.overlap_suggestions,
          choices,
        );
        if (Object.keys(collection_resolutions).length) {
          payload.collection_resolutions = collection_resolutions;
        }
      }
      const r = await api("POST", `oauth-requests/${id}:${what}`, payload);
      if (what === "approve") await refreshTypes();
      setStatusMsg(
        what === "approve" ? "Connected. You can go back to the app." : "Not connected.",
      );
      if (r?.redirect_uri) {
        window.location.href = r.redirect_uri;
      }
    } catch (err: any) {
      setError(err?.message || String(err));
      toast.error(err?.message || "Could not complete request");
    } finally {
      setBusy(false);
    }
  };

  const householdBanner = (() => {
    switch (req.household) {
      case "pending":
        return (
          <Alert className="border-primary/25 bg-accent/50">
            <AlertDescription className="text-foreground">
              An admin hasn&apos;t allowed this app yet. You can connect now; it starts working once
              they do.
            </AlertDescription>
          </Alert>
        );
      case "new":
        return (
          <Alert className="border-primary/25 bg-accent/50">
            <AlertDescription className="text-foreground">
              {admin
                ? "Connecting allows this app for the whole family: anyone can then connect it, and it acts for whoever does."
                : "An admin needs to allow this app for the family first. You can connect now, and we'll ask them; it starts working once they say yes."}
            </AlertDescription>
          </Alert>
        );
      case "more":
        return (
          <Alert className="border-primary/25 bg-accent/50">
            <AlertDescription className="text-foreground">
              {admin
                ? "This asks for more than the family allowed before. Connecting allows the rest too."
                : "This asks for more than the family allowed before. We'll ask an admin."}
            </AlertDescription>
          </Alert>
        );
      case "declined":
        return admin ? (
          <Alert className="border-primary/25 bg-accent/50">
            <AlertDescription className="text-foreground">
              An admin said no to this app before. Connecting allows it now.
            </AlertDescription>
          </Alert>
        ) : (
          <Alert className="border-amber-500/40 bg-amber-500/10 text-amber-950 dark:text-amber-200">
            <AlertTriangle className="size-4 text-amber-600 dark:text-amber-400" />
            <AlertDescription className="text-amber-900/90 dark:text-amber-200/90">
              An admin said no to this app before. Connecting asks them again.
            </AlertDescription>
          </Alert>
        );
      default:
        return null;
    }
  })();

  return (
    <div className="mx-auto max-w-xl py-8 space-y-5">
      <h1 className="text-2xl font-semibold tracking-tight text-foreground">
        Connect {req.client_name}?
      </h1>

      <Card>
        <CardContent className="space-y-4 pt-6">
          {req.publisher && (
            <p className="text-sm text-muted-foreground">From {req.publisher}</p>
          )}

          <Alert className="border-primary/25 bg-accent/50">
            <ShieldAlert className="size-4 text-primary" />
            <AlertDescription className="text-foreground">
              This phone app runs outside your Homestead. Only share collections you&apos;re
              comfortable sending to it.
            </AlertDescription>
          </Alert>

          {aiSettings && (
            <AiPrivacySection
              aiMeta={req.ai || null}
              hasAiScope={hasAiScope}
              aiSettings={aiSettings}
            />
          )}

          <p className="text-sm text-foreground">
            <strong>{req.client_name}</strong> wants to use{" "}
            <strong>{(homestead?.display_name as string) || "your Homestead"}</strong> as you. It
            will be able to:
          </p>

          {Array.isArray(req.permissions) && req.permissions.length > 0 && (
            <ul className="list-disc space-y-1 pl-5 text-sm text-muted-foreground">
              {req.permissions.map((p: string, idx: number) => (
                <li key={idx}>{p}</li>
              ))}
            </ul>
          )}

          <OverlapApprovalSection
            appKey={req.app_key || req.client_id}
            collections={req.collections}
            overlapSuggestions={req.overlap_suggestions}
            allowChoice={Boolean(admin && req.household !== "ready")}
            choices={choices}
            onChoiceChange={(collName, mode) =>
              setChoices((prev) => ({ ...prev, [collName]: mode }))
            }
          />

          <p className="text-xs text-muted-foreground">It can never do more than you can.</p>

          {householdBanner}

          <p className="text-xs text-muted-foreground">
            Signing in finishes in {req.redirect_host}.
          </p>

          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}

          <div className="flex flex-wrap gap-2 pt-1">
            <Button type="button" disabled={busy} onClick={() => decide("approve")}>
              {admin && req.household !== "ready" ? "Allow and connect" : "Connect"}
            </Button>
            <Button type="button" variant="outline" disabled={busy} onClick={() => decide("deny")}>
              Don&apos;t connect
            </Button>
          </div>

          {statusMsg && <p className="text-sm font-medium text-foreground">{statusMsg}</p>}
        </CardContent>
      </Card>
    </div>
  );
}

function ConnectAgentFlow({ id, req }: { id: string; req: any }) {
  const { homestead, me, types: ctxTypes } = useHomestead();
  const [types, setTypes] = useState<CollectionType[]>(ctxTypes);
  const [allowRead, setAllowRead] = useState(false);
  const [selectedCollections, setSelectedCollections] = useState<Record<string, boolean>>({});
  const [readSeconds, setReadSeconds] = useState("3600");
  const [busy, setBusy] = useState(false);
  const [statusMsg, setStatusMsg] = useState("");
  const [error, setError] = useState("");

  useEffect(() => {
    if (ctxTypes.length > 0) {
      setTypes(ctxTypes);
      return;
    }
    api<{ results?: CollectionType[] }>("GET", "types")
      .then((res) => setTypes(res.results || []))
      .catch(() => {});
  }, [ctxTypes]);

  const selectableTypes = types.filter((t) => t.name !== "people" || me?.role === "admin");

  const decide = async (what: "approve" | "deny") => {
    setBusy(true);
    setError("");
    try {
      const body: Record<string, unknown> = {};
      if (what === "approve" && allowRead) {
        body.read = selectableTypes
          .filter((t) => selectedCollections[t.name])
          .map((t) => t.name);
        body.read_seconds = Number(readSeconds);
      }
      const r = await api("POST", `oauth-requests/${id}:${what}`, body);
      setStatusMsg(
        what === "approve" ? "Connected. You can go back to the agent." : "Not connected.",
      );
      if (r?.redirect_uri) {
        window.location.href = r.redirect_uri;
      }
    } catch (err: any) {
      setError(err?.message || String(err));
      toast.error(err?.message || "Could not complete request");
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="mx-auto max-w-xl py-8 space-y-5">
      <h1 className="text-2xl font-semibold tracking-tight text-foreground">
        Connect {req.client_name}?
      </h1>

      <Card>
        <CardContent className="space-y-4 pt-6">
          <p className="text-sm text-foreground">
            <strong>{req.client_name}</strong> wants to build apps for{" "}
            <strong>{(homestead?.display_name as string) || "your Homestead"}</strong>.
          </p>

          <div className="space-y-1.5">
            <p className="text-sm font-medium text-foreground">It will be able to:</p>
            <ul className="list-disc space-y-1 pl-5 text-sm text-muted-foreground">
              <li>See what kinds of records your Homestead keeps, and which apps are installed</li>
              <li>Build and test apps in practice copies with made-up data</li>
              <li>Suggest installing apps, which an admin approves under Proposals</li>
            </ul>
          </div>

          <p className="text-sm text-foreground">
            It won&apos;t see your family&apos;s real data unless you allow it below.
          </p>

          <div className="space-y-3 rounded-lg border border-border bg-muted/25 p-3">
            <div className="flex items-center gap-2.5">
              <Checkbox
                id="agent-allow-read"
                checked={allowRead}
                onCheckedChange={(v) => setAllowRead(Boolean(v))}
              />
              <Label htmlFor="agent-allow-read" className="cursor-pointer text-sm font-normal">
                Also let it read some real records for a while
              </Label>
            </div>

            {allowRead && (
              <div className="space-y-3 pl-6 pt-1">
                <div className="flex flex-wrap gap-3">
                  {selectableTypes.map((t) => (
                    <label
                      key={t.name}
                      className="flex cursor-pointer items-center gap-2 text-sm text-foreground"
                    >
                      <Checkbox
                        checked={Boolean(selectedCollections[t.name])}
                        onCheckedChange={(v) =>
                          setSelectedCollections((prev) => ({ ...prev, [t.name]: Boolean(v) }))
                        }
                      />
                      <span>{title(t.name)}</span>
                    </label>
                  ))}
                </div>

                <div className="space-y-1.5 max-w-44">
                  <Label htmlFor="agent-read-duration">For</Label>
                  <Select value={readSeconds} onValueChange={setReadSeconds}>
                    <SelectTrigger id="agent-read-duration" className="w-full">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value="3600">1 hour</SelectItem>
                      <SelectItem value="14400">4 hours</SelectItem>
                      <SelectItem value="86400">1 day</SelectItem>
                    </SelectContent>
                  </Select>
                </div>
              </div>
            )}
          </div>

          <p className="text-xs text-muted-foreground">
            {req.loopback
              ? "Signing in finishes in the agent on this computer. Only continue if you just started connecting an agent here."
              : `Signing in finishes at ${req.redirect_host}. Only continue if you trust that address.`}
          </p>

          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}

          <div className="flex flex-wrap gap-2 pt-1">
            <Button type="button" disabled={busy} onClick={() => decide("approve")}>
              Connect
            </Button>
            <Button type="button" variant="outline" disabled={busy} onClick={() => decide("deny")}>
              Don&apos;t connect
            </Button>
          </div>

          {statusMsg && <p className="text-sm font-medium text-foreground">{statusMsg}</p>}
        </CardContent>
      </Card>
    </div>
  );
}

export function AuthorizeView({ id }: { id: string }) {
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const [req, setReq] = useState<any>(null);

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    setError("");
    api("GET", `oauth-requests/${id}`)
      .then((res) => {
        if (!cancelled) setReq(res);
      })
      .catch((err: any) => {
        if (!cancelled) setError(err?.message || String(err));
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [id]);

  if (loading) {
    return (
      <div className="mx-auto max-w-xl py-8 space-y-4">
        <Skeleton className="h-8 w-56" />
        <Skeleton className="h-64 w-full rounded-xl" />
      </div>
    );
  }

  if (error || !req) {
    return (
      <div className="mx-auto max-w-xl py-8">
        <Alert variant="destructive">
          <AlertDescription>{error || "Authorization request not found."}</AlertDescription>
        </Alert>
      </div>
    );
  }

  if (req.kind === "app") {
    return <ConnectAppFlow id={id} req={req} />;
  }
  return <ConnectAgentFlow id={id} req={req} />;
}
