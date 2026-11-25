import { useCallback, useEffect, useMemo, useState } from "react";
import {
  ArrowRight,
  Check,
  ChevronDown,
  Copy,
  Download,
  Globe,
  KeyRound,
  Loader2,
  Lock,
  QrCode as QrCodeIcon,
  Shield,
  ShieldCheck,
  Table2,
  Trash2,
  Wifi,
} from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { idFromName, when } from "@/lib/format";
import { cn } from "@/lib/utils";
import { useHomestead } from "../context/HomesteadContext";
import { InviteCard } from "../components/InviteCard";
import { PageHeader } from "@/components/shared/page-header";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Separator } from "@/components/ui/separator";
import { Skeleton } from "@/components/ui/skeleton";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { AccessFinder, ComparisonMatrix } from "../components/remote-access/AccessFinder";
import { GoalMiniIllustration, NetworkDiagram } from "../components/remote-access/NetworkDiagram";
import {
  FrontDoorSetupFlow,
  HomeSetupFlow,
  TailscaleSetupFlow,
} from "../components/remote-access/SetupWizards";
import {
  GOAL_CARDS,
  type AccessGoalId,
  type DiagramVariant,
  type FrontDoorProviderId,
} from "../components/remote-access/types";

async function copyText(text: string, label = "Copied to clipboard") {
  try {
    await navigator.clipboard.writeText(text);
    toast.success(label);
  } catch {
    window.prompt("Copy this:", text);
  }
}

function triggerBase64Download(b64: string, filename: string, contentType?: string) {
  const raw = atob(b64);
  const bytes = new Uint8Array(raw.length);
  for (let i = 0; i < raw.length; i++) bytes[i] = raw.charCodeAt(i);
  const blob = new Blob([bytes], { type: contentType || "application/octet-stream" });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 5000);
}

function CopyableUrl({ url, className }: { url: string; className?: string }) {
  return (
    <span
      className={cn(
        "inline-flex max-w-full items-center gap-1.5 rounded-md border border-border bg-muted/60 px-2.5 py-1 font-mono text-xs text-foreground",
        className,
      )}
    >
      <span className="truncate">{url}</span>
      <button
        type="button"
        onClick={() => copyText(url, "Address copied")}
        className="shrink-0 text-muted-foreground hover:text-foreground"
        title="Copy address"
        aria-label="Copy address"
      >
        <Copy className="size-3.5" />
      </button>
    </span>
  );
}

export function FrontDoorView({ query }: { query?: string }) {
  const { homestead, me, navigate, refreshHomestead } = useHomestead();
  const params = useMemo(() => new URLSearchParams(query || ""), [query]);
  const deepRelay = params.get("relay") || "";
  const deepGoal = params.get("goal") || "";

  const [loading, setLoading] = useState(true);
  const [fd, setFd] = useState<any>({});
  const [ts, setTs] = useState<any>(null);
  const [lanHttps, setLanHttps] = useState<any>(null);
  const [clientCerts, setClientCerts] = useState<any[]>([]);

  // Consolidated goal navigation
  const [selectedGoal, setSelectedGoal] = useState<AccessGoalId | null>(() => {
    if (deepRelay.startsWith("homestead-relay://")) return "front_door";
    if (deepGoal === "home" || deepGoal === "tailscale" || deepGoal === "front_door") return deepGoal;
    return null;
  });
  const [frontDoorProvider, setFrontDoorProvider] = useState<FrontDoorProviderId>(() =>
    deepRelay.startsWith("homestead-relay://") ? "shared" : "digitalocean",
  );
  const [showCompare, setShowCompare] = useState(false);

  // Active LAN HTTPS card state
  const [lanTestResult, setLanTestResult] = useState<{ ok: boolean; detail: string } | null>(null);
  const [lanTesting, setLanTesting] = useState(false);
  const [lanPhoneInvite, setLanPhoneInvite] = useState<any>(null);
  const [showLanDiagram, setShowLanDiagram] = useState(false);

  // Active Tailscale card state
  const [showTsDiagram, setShowTsDiagram] = useState(false);

  // Active Front Door card state
  const [fdTestResult, setFdTestResult] = useState<{ ok: boolean; detail: string } | null>(null);
  const [fdTesting, setFdTesting] = useState(false);
  const [fdPhoneInvite, setFdPhoneInvite] = useState<any>(null);
  const [removeToken, setRemoveToken] = useState("");

  // Protection policy & mTLS state
  const [policy, setPolicy] = useState("apps_and_shares");
  const [mtls, setMtls] = useState("off");
  const [certLabel, setCertLabel] = useState("This browser");
  const [certDownloadInfo, setCertDownloadInfo] = useState<{
    format: "mobileconfig" | "p12";
    filename: string;
    passphrase?: string;
  } | null>(null);

  const defaultName = useMemo(
    () =>
      idFromName(String(homestead?.display_name || "home"))
        .replace(/^the-/, "")
        .replace(/-homestead$/, "")
        .slice(0, 30) || "home",
    [homestead?.display_name],
  );

  useEffect(() => {
    if (deepRelay.startsWith("homestead-relay://")) {
      setSelectedGoal("front_door");
      setFrontDoorProvider("shared");
    } else if (deepGoal === "home" || deepGoal === "tailscale" || deepGoal === "front_door") {
      setSelectedGoal(deepGoal);
    }
  }, [deepRelay, deepGoal]);

  const loadData = useCallback(async (silent = false) => {
    if (!silent) setLoading(true);
    try {
      const [fdRes, tsRes, lanRes, certsRes] = await Promise.all([
        api<any>("GET", "homestead/front-door"),
        api<any>("GET", "homestead/tailscale").catch(() => null),
        api<any>("GET", "homestead/lan-https").catch(() => null),
        api<{ results?: any[] }>("GET", "homestead/front-door/client-certs").catch(() => ({ results: [] })),
      ]);
      setFd(fdRes || {});
      setTs(tsRes);
      setLanHttps(lanRes);
      setClientCerts(certsRes?.results || []);
      setPolicy(fdRes?.policy || "apps_and_shares");
      setMtls(fdRes?.mtls || "off");
    } catch (e: any) {
      toast.error(e?.message || "Could not load remote access settings");
    } finally {
      if (!silent) setLoading(false);
    }
  }, []);

  useEffect(() => {
    loadData(false);
  }, [loadData]);

  // Poll while a setup/remove job is running
  const job = fd?.job || {};
  useEffect(() => {
    if (job.state !== "running") return;
    const timer = setTimeout(() => {
      loadData(true);
    }, 1500);
    return () => clearTimeout(timer);
  }, [job.state, job.steps, loadData]);

  const meId = String(me?.principal || "").replace("people/", "");
  const remoteBlocked = Boolean(me?.via_front_door);
  const lanOrigin = typeof homestead?.lan_origin === "string" ? homestead.lan_origin : "";

  if (loading) {
    return (
      <div className="space-y-4">
        <Skeleton className="h-10 w-64" />
        <Skeleton className="h-40 w-full rounded-xl" />
        <div className="grid gap-4 md:grid-cols-3">
          <Skeleton className="h-64 rounded-xl" />
          <Skeleton className="h-64 rounded-xl" />
          <Skeleton className="h-64 rounded-xl" />
        </div>
      </div>
    );
  }

  const renderJobBanner = () => {
    if (job.state === "running") {
      const steps: string[] = Array.isArray(job.steps) ? job.steps : [];
      return (
        <Card>
          <CardHeader className="pb-3">
            <CardTitle className="flex items-center gap-2 text-lg">
              <Loader2 className="size-4 animate-spin text-primary" />
              {job.action === "remove" ? "Taking down your front door…" : "Setting up your front door…"}
            </CardTitle>
            <CardDescription>
              This usually takes 1–2 minutes. You can safely leave this page while it finishes.
            </CardDescription>
          </CardHeader>
          <CardContent className="space-y-3">
            <ol className="space-y-2 text-sm">
              {steps.map((st, i) => {
                const isCurrent = i === steps.length - 1;
                return (
                  <li key={`${st}-${i}`} className="flex items-center gap-2.5">
                    {isCurrent ? (
                      <Loader2 className="size-4 shrink-0 animate-spin text-primary" />
                    ) : (
                      <Check className="size-4 shrink-0 text-ok" />
                    )}
                    <span className={isCurrent ? "font-medium text-foreground" : "text-muted-foreground"}>
                      {st}
                    </span>
                  </li>
                );
              })}
            </ol>
          </CardContent>
        </Card>
      );
    }

    if (job.state === "failed") {
      return (
        <Alert variant="destructive">
          <AlertTitle>Setup didn&apos;t finish.</AlertTitle>
          <AlertDescription>{job.error || "Please check your settings and try again."}</AlertDescription>
        </Alert>
      );
    }

    if (job.state === "done") {
      let msg = "";
      if (job.restart_needed) {
        msg =
          job.action === "remove"
            ? "The front door is gone. Quit and reopen Homestead to finish."
            : "Your front door is ready. Quit and reopen Homestead to start using it.";
      } else if (job.action === "set_up") {
        msg = "Your front door is live — no restart needed.";
      } else if (job.action === "remove") {
        msg = "The front door has been removed. Your Homestead is back to local network only.";
      }
      if (msg) {
        return (
          <Alert>
            <AlertDescription>{msg}</AlertDescription>
          </Alert>
        );
      }
    }
    return null;
  };

  const renderActiveLanHttps = () => {
    if (!lanHttps?.enabled) return null;
    const modeLabel =
      lanHttps.mode === "cloudflare"
        ? "Cloudflare DNS-only (private Wi-Fi IP, zero relay traffic)"
        : lanHttps.mode === "dns_helper"
          ? "LAN DNS helper (private Wi-Fi IP, zero relay traffic)"
          : "Local Homestead CA (100% offline)";

    return (
      <Card>
        <CardHeader className="pb-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <CardTitle className="flex items-center gap-2 text-base sm:text-lg">
              <Wifi className="size-4 text-primary" />
              Home Wi-Fi HTTPS is active
            </CardTitle>
            <div className="flex items-center gap-2">
              <Badge>Active</Badge>
              <Button
                type="button"
                variant="ghost"
                size="sm"
                className="h-7 px-2 text-xs text-muted-foreground"
                onClick={() => setShowLanDiagram((v) => !v)}
              >
                {showLanDiagram ? "Hide diagram" : "How it works"}
              </Button>
            </div>
          </div>
          <CardDescription>{modeLabel}</CardDescription>
        </CardHeader>
        <CardContent className="space-y-4">
          {showLanDiagram && (
            <NetworkDiagram
              variant="lan_https"
              previewUrl={lanHttps.origin}
              lanMode={lanHttps.mode}
              compact
            />
          )}

          <div className="flex flex-wrap items-center gap-2 text-sm">
            <span className="text-muted-foreground">Local HTTPS address:</span>
            {lanHttps.origin && <CopyableUrl url={lanHttps.origin} />}
          </div>

          <div className="flex flex-wrap gap-2">
            <Button
              type="button"
              size="sm"
              disabled={lanTesting}
              onClick={async () => {
                setLanTesting(true);
                setLanTestResult(null);
                try {
                  const r = await api<{ ok: boolean; detail?: string }>("POST", "homestead/lan-https:test", {});
                  setLanTestResult({
                    ok: Boolean(r.ok),
                    detail: r.detail || (r.ok ? "Check passed." : "Check failed."),
                  });
                } catch (e: any) {
                  setLanTestResult({ ok: false, detail: e?.message || "Check failed." });
                } finally {
                  setLanTesting(false);
                }
              }}
            >
              {lanTesting && <Loader2 className="mr-1.5 size-3.5 animate-spin" />}
              Test HTTPS
            </Button>
            {lanHttps.ca_cert_url && (
              <Button size="sm" variant="outline" asChild>
                <a href={lanHttps.ca_cert_url}>
                  <Download className="mr-1.5 size-3.5" />
                  Download Local CA (.crt)
                </a>
              </Button>
            )}
            {meId && (
              <Button
                type="button"
                size="sm"
                variant="outline"
                onClick={async () => {
                  try {
                    const inv = await api("POST", "invites", { person: `people/${meId}` });
                    setLanPhoneInvite(inv);
                  } catch (e: any) {
                    toast.error(e?.message || "Could not create phone invite");
                  }
                }}
              >
                <QrCodeIcon className="mr-1.5 size-3.5" />
                Sign in on your phone (QR)
              </Button>
            )}
            <Button
              type="button"
              size="sm"
              variant="ghost"
              className="text-destructive hover:bg-danger-soft hover:text-destructive"
              onClick={async () => {
                try {
                  await api("POST", "homestead/lan-https:disable", {});
                  await refreshHomestead();
                  toast.success("Home Wi-Fi HTTPS turned off");
                  loadData(true);
                } catch (e: any) {
                  toast.error(e?.message || "Could not turn off Home Wi-Fi HTTPS");
                }
              }}
            >
              Turn off
            </Button>
          </div>

          {lanTestResult && (
            <Alert variant={lanTestResult.ok ? "default" : "destructive"}>
              <AlertDescription>{lanTestResult.detail}</AlertDescription>
            </Alert>
          )}
          {lanPhoneInvite && (
            <div className="space-y-2 pt-2">
              <h3 className="text-sm font-semibold">Sign in on your phone</h3>
              <InviteCard invite={lanPhoneInvite} />
            </div>
          )}
        </CardContent>
      </Card>
    );
  };

  if (job.state === "running") {
    return (
      <div className="space-y-5">
        <PageHeader
          backHref="#/settings"
          backLabel="Settings"
          title="Remote access & front door"
          description="Choose how family and guests reach your Homestead—at home on Wi-Fi, privately over Tailscale, or anywhere through a front door."
        />
        {renderActiveLanHttps()}
        {renderJobBanner()}
      </div>
    );
  }

  // =========================================================================
  // Active Public Front Door Management View
  // =========================================================================
  if (fd.kind) {
    const st = fd.status || {};
    const statusLabels: Record<string, string> = {
      connected: "Open",
      connecting: "Connecting…",
      error: "Not working",
    };
    const statusText = statusLabels[st.state] || st.state || "Off";
    const statusVariant: "default" | "secondary" | "destructive" =
      st.state === "connected" ? "default" : st.state === "error" ? "destructive" : "secondary";
    const mtlsSupported = Boolean(fd.mtls_supported);

    const activeVariant: DiagramVariant =
      fd.provider === "cloudflare"
        ? "cloudflare"
        : fd.provider === "digitalocean"
          ? "digitalocean"
          : "shared";

    const enrollBrowser = async (format: "mobileconfig" | "p12") => {
      try {
        const r = await api<any>("POST", "sessions/current:issueClientCert", {
          format,
          label: certLabel.trim() || "This browser",
        });
        triggerBase64Download(r.bundle_base64, r.filename, r.content_type);
        setCertDownloadInfo({ format, filename: r.filename, passphrase: r.passphrase });
        toast.success(`Downloaded ${r.filename}`);
        loadData(true);
      } catch (e: any) {
        toast.error(e?.message || "Could not issue device certificate");
      }
    };

    return (
      <div className="space-y-6">
        <PageHeader
          backHref="#/settings"
          backLabel="Settings"
          title="Remote access & front door"
          description="Your Homestead is reachable anywhere through its front door."
        />

        {renderActiveLanHttps()}
        {renderJobBanner()}

        {/* Active Front Door Hero Card with live diagram */}
        <Card>
          <CardHeader className="pb-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <CardTitle className="flex items-center gap-2 text-lg">
                <Globe className="size-4 text-primary" />
                Front door
              </CardTitle>
              <Badge variant={statusVariant}>
                {fd.active_origin !== fd.origin ? "Restart needed" : statusText}
              </Badge>
            </div>
            <CardDescription>
              {fd.provider === "cloudflare"
                ? "Through Cloudflare Tunnel."
                : fd.provider === "digitalocean"
                  ? `On your DigitalOcean server${fd.server ? ` (${fd.server.ip}, ${fd.server.region})` : ""}.`
                  : "Through a shared front door."}
            </CardDescription>
          </CardHeader>
          <CardContent className="space-y-4">
            <NetworkDiagram variant={activeVariant} previewUrl={fd.origin} compact />

            <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-border bg-muted/25 px-4 py-3">
              <div className="space-y-1">
                <div className="flex flex-wrap items-center gap-2 text-sm">
                  <span className="text-muted-foreground">Public address:</span>
                  {fd.origin && <CopyableUrl url={fd.origin} />}
                </div>
                {fd.active_origin !== fd.origin ? (
                  <p className="text-xs text-muted-foreground">
                    Not in use yet: quit and reopen Homestead.
                  </p>
                ) : (
                  <p className="text-xs text-muted-foreground">
                    Status: <strong className="text-foreground">{statusText}</strong>
                    {st.error ? ` (${st.error})` : ""}
                    {st.certificate_error ? ` · Certificate: ${st.certificate_error}` : ""}
                  </p>
                )}
              </div>

              <div className="flex flex-wrap gap-2">
                <Button
                  type="button"
                  size="sm"
                  disabled={fdTesting}
                  onClick={async () => {
                    setFdTesting(true);
                    setFdTestResult(null);
                    try {
                      const r = await api<{ ok: boolean; detail?: string }>("POST", "homestead/front-door:test", {});
                      setFdTestResult({
                        ok: Boolean(r.ok),
                        detail: r.detail || (r.ok ? "Connected." : "Not reachable yet."),
                      });
                    } catch (e: any) {
                      setFdTestResult({ ok: false, detail: e?.message || "Not reachable yet." });
                    } finally {
                      setFdTesting(false);
                    }
                  }}
                >
                  {fdTesting && <Loader2 className="mr-1.5 size-3.5 animate-spin" />}
                  Test connection
                </Button>
                {meId && (
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    onClick={async () => {
                      try {
                        const inv = await api("POST", "invites", { person: `people/${meId}` });
                        setFdPhoneInvite(inv);
                      } catch (e: any) {
                        toast.error(e?.message || "Could not create phone invite");
                      }
                    }}
                  >
                    <QrCodeIcon className="mr-1.5 size-3.5" />
                    Sign in on phone (QR)
                  </Button>
                )}
              </div>
            </div>

            {fd.caa_record && (
              <p className="text-xs text-muted-foreground">
                Certificate lock (CAA):{" "}
                <code className="rounded bg-muted px-1.5 py-0.5 font-mono">{fd.caa_record}</code>
              </p>
            )}

            {fdTestResult && (
              <Alert variant={fdTestResult.ok ? "default" : "destructive"}>
                <AlertDescription className="space-y-1">
                  <div>{fdTestResult.detail}</div>
                  {!fdTestResult.ok && (
                    <p className="text-xs">
                      Waiting for DNS to finish propagating (usually 30–60 seconds)… Try testing again in a
                      moment.
                    </p>
                  )}
                </AlertDescription>
              </Alert>
            )}

            {fdPhoneInvite && (
              <div className="space-y-2 pt-1">
                <h3 className="text-sm font-semibold">Sign in on your phone</h3>
                <InviteCard invite={fdPhoneInvite} />
              </div>
            )}

            <Separator />

            {/* Tidy collapsible teardown section */}
            <Collapsible>
              <CollapsibleTrigger asChild>
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  className="-ml-2 gap-1.5 px-2 text-xs text-muted-foreground hover:text-destructive"
                >
                  <Trash2 className="size-3.5" />
                  Switch or remove front door…
                  <ChevronDown className="size-3.5" />
                </Button>
              </CollapsibleTrigger>
              <CollapsibleContent className="mt-3 space-y-3 rounded-xl border border-danger-line/60 bg-danger-soft/35 p-4">
                <p className="text-xs text-foreground">
                  Removing the front door returns your Homestead to home Wi-Fi only (and lets you pick a different remote access method).
                  {fd.provider === "digitalocean"
                    ? " This also deletes your DigitalOcean relay server and DNS records."
                    : fd.provider === "cloudflare"
                      ? " This also deletes the Cloudflare Tunnel and its DNS records."
                      : ""}
                </p>
                {fd.provider === "digitalocean" && (
                  <div className="max-w-md space-y-1.5">
                    <Label htmlFor="do-remove-token" className="text-xs">
                      DigitalOcean token (optional — only if the saved one stopped working)
                    </Label>
                    <Input
                      id="do-remove-token"
                      type="password"
                      autoComplete="off"
                      value={removeToken}
                      onChange={(e) => setRemoveToken(e.target.value)}
                      placeholder="Leave blank to use saved token"
                    />
                  </div>
                )}
                <Button
                  type="button"
                  size="sm"
                  variant="destructive"
                  onClick={async () => {
                    const what =
                      fd.provider === "digitalocean"
                        ? "This deletes the server and its DNS records."
                        : fd.provider === "cloudflare"
                          ? "This deletes the tunnel and its DNS records."
                          : "";
                    if (
                      !window.confirm(
                        `Remove the front door? ${what} Family and guests outside your home won't be able to reach your Homestead.`,
                      )
                    ) {
                      return;
                    }
                    try {
                      const body = removeToken.trim() ? { api_token: removeToken.trim() } : {};
                      await api("POST", "homestead/front-door:remove", body);
                      await refreshHomestead();
                      toast.success("Removing front door…");
                      loadData(true);
                    } catch (e: any) {
                      toast.error(e?.message || "Could not remove front door");
                    }
                  }}
                >
                  Remove the front door
                </Button>
              </CollapsibleContent>
            </Collapsible>
          </CardContent>
        </Card>

        {/* Consolidated Tabbed Security Controls */}
        <Card>
          <CardHeader className="pb-3">
            <CardTitle className="flex items-center gap-2 text-lg">
              <Shield className="size-4 text-primary" />
              Front-door security
            </CardTitle>
            <CardDescription>
              Control what crosses your public front door and optionally require enrolled device certificates.
            </CardDescription>
          </CardHeader>
          <CardContent>
            <Tabs defaultValue="policy" className="space-y-4">
              <TabsList>
                <TabsTrigger value="policy" className="gap-1.5">
                  <ShieldCheck className="size-3.5" />
                  Access policy
                </TabsTrigger>
                <TabsTrigger value="mtls" className="gap-1.5">
                  <KeyRound className="size-3.5" />
                  Device certificates (mTLS)
                </TabsTrigger>
              </TabsList>

              <TabsContent value="policy" className="space-y-4">
                {remoteBlocked && (
                  <p className="text-xs text-muted-foreground">
                    Front-door protection settings can only be changed on your home network.
                  </p>
                )}
                <div className="space-y-1.5">
                  <Label htmlFor="fd-policy">What can cross the front door</Label>
                  <select
                    id="fd-policy"
                    value={policy}
                    disabled={remoteBlocked}
                    onChange={(e) => setPolicy(e.target.value)}
                    className="flex h-9 w-full rounded-md border border-input bg-background px-3 py-1 text-sm shadow-xs disabled:opacity-50"
                  >
                    <option value="apps_and_shares">
                      Apps &amp; guest shares only (Recommended — admin controls stay on home network)
                    </option>
                    <option value="shares_only">
                      Guest shares only (Only invite links and shared pages cross the front door)
                    </option>
                    <option value="full_remote">
                      Full remote access (Allows remote admin with passkey confirmation)
                    </option>
                  </select>
                </div>

                {!remoteBlocked && (
                  <div className="flex flex-wrap gap-2">
                    <Button
                      type="button"
                      size="sm"
                      onClick={async () => {
                        try {
                          await api("PATCH", "homestead/front-door", { policy });
                          toast.success("Protection policy saved");
                          loadData(true);
                        } catch (e: any) {
                          toast.error(e?.message || "Could not save protection policy");
                        }
                      }}
                    >
                      Save protection policy
                    </Button>
                    {(fd.policy || "apps_and_shares") === "apps_and_shares" && !fd.remote_admin_until && (
                      <Button
                        type="button"
                        size="sm"
                        variant="outline"
                        onClick={async () => {
                          try {
                            await api("POST", "homestead/front-door:unlockRemoteAdmin", { minutes: 15 });
                            toast.success("Remote admin unlocked for 15 minutes");
                            loadData(true);
                          } catch (e: any) {
                            toast.error(e?.message || "Could not unlock remote admin");
                          }
                        }}
                      >
                        Unlock remote admin for 15 min
                      </Button>
                    )}
                    {fd.remote_admin_until && (
                      <Button
                        type="button"
                        size="sm"
                        variant="destructive"
                        onClick={async () => {
                          try {
                            await api("POST", "homestead/front-door:unlockRemoteAdmin", { minutes: 0 });
                            toast.success("Remote admin locked");
                            loadData(true);
                          } catch (e: any) {
                            toast.error(e?.message || "Could not lock remote admin");
                          }
                        }}
                      >
                        Lock remote admin now
                      </Button>
                    )}
                  </div>
                )}

                {fd.remote_admin_until && (
                  <Alert>
                    <AlertDescription>
                      Remote admin temporarily unlocked until {when(fd.remote_admin_until)} (sensitive actions
                      still require passkey confirmation).
                    </AlertDescription>
                  </Alert>
                )}
              </TabsContent>

              <TabsContent value="mtls" className="space-y-4">
                {!mtlsSupported && (
                  <Alert>
                    <AlertDescription>
                      mTLS requires the relay front door. Cloudflare Tunnel terminates TLS at Cloudflare&apos;s edge.
                    </AlertDescription>
                  </Alert>
                )}

                <div className="space-y-1.5">
                  <Label htmlFor="fd-mtls">Require device certificate on front door</Label>
                  <select
                    id="fd-mtls"
                    value={mtls}
                    disabled={remoteBlocked || !mtlsSupported}
                    onChange={(e) => setMtls(e.target.value)}
                    className="flex h-9 w-full rounded-md border border-input bg-background px-3 py-1 text-sm shadow-xs disabled:opacity-50"
                  >
                    <option value="off">Off (Default — standard HTTPS + passkeys)</option>
                    <option value="required">
                      Required (Only enrolled apps and browsers can complete the TLS handshake)
                    </option>
                  </select>
                </div>

                {!remoteBlocked && mtlsSupported && (
                  <Button
                    type="button"
                    size="sm"
                    onClick={async () => {
                      try {
                        await api("PATCH", "homestead/front-door", { mtls });
                        toast.success("mTLS setting saved");
                        loadData(true);
                      } catch (e: any) {
                        toast.error(e?.message || "Could not save mTLS setting");
                      }
                    }}
                  >
                    Save mTLS setting
                  </Button>
                )}

                {!remoteBlocked && mtlsSupported && (
                  <>
                    <Separator />
                    <div className="space-y-3">
                      <div>
                        <h3 className="text-sm font-semibold">Enable remote browser access</h3>
                        <p className="text-xs text-muted-foreground">
                          Download a device certificate for this browser while on your home Wi-Fi.
                        </p>
                      </div>
                      <div className="max-w-sm space-y-1.5">
                        <Label htmlFor="cert-label">Device label</Label>
                        <Input
                          id="cert-label"
                          value={certLabel}
                          onChange={(e) => setCertLabel(e.target.value)}
                          placeholder="Device or browser name"
                        />
                      </div>
                      <div className="flex flex-wrap gap-2">
                        <Button type="button" size="sm" variant="outline" onClick={() => enrollBrowser("mobileconfig")}>
                          <Download className="mr-1.5 size-3.5" />
                          Download Apple profile (.mobileconfig)
                        </Button>
                        <Button type="button" size="sm" variant="outline" onClick={() => enrollBrowser("p12")}>
                          <Download className="mr-1.5 size-3.5" />
                          Download certificate (.p12)
                        </Button>
                      </div>
                      {certDownloadInfo && (
                        <Alert>
                          <AlertDescription>
                            <strong>Downloaded {certDownloadInfo.filename}.</strong>{" "}
                            {certDownloadInfo.format === "mobileconfig" ? (
                              "Open it in Settings (iOS/iPadOS) or System Settings → Profiles (macOS) to install."
                            ) : (
                              <>
                                Import it into your browser or OS keychain using this one-time passphrase:{" "}
                                <code className="rounded bg-muted px-1.5 py-0.5 font-mono">
                                  {certDownloadInfo.passphrase}
                                </code>
                              </>
                            )}
                          </AlertDescription>
                        </Alert>
                      )}
                    </div>
                  </>
                )}

                <Separator />

                <div className="space-y-2.5">
                  <h3 className="text-sm font-semibold">
                    Enrolled devices ({fd.active_client_certs || 0} active)
                  </h3>
                  {clientCerts.length > 0 ? (
                    <ul className="divide-y divide-border rounded-lg border border-border">
                      {clientCerts.map((c) => (
                        <li
                          key={c.id}
                          className="flex flex-wrap items-center justify-between gap-2 px-3.5 py-2.5 text-sm"
                        >
                          <div className="space-y-0.5">
                            <div className="flex flex-wrap items-center gap-1.5">
                              <span className="font-medium">{c.label}</span>
                              <Badge variant="outline">{c.kind === "app" ? "App" : "Browser"}</Badge>
                              <Badge variant={c.active ? "secondary" : "destructive"}>
                                {c.active ? "Active" : c.revoke_time ? "Revoked" : "Expired"}
                              </Badge>
                            </div>
                            <p className="text-xs text-muted-foreground">
                              {c.person}
                              {c.app_id ? ` · ${c.app_id}` : ""} · expires {when(c.expire_time)}
                              {c.last_used_time ? ` · last used ${when(c.last_used_time)}` : ""}
                            </p>
                          </div>
                          {c.active && (
                            <Button
                              type="button"
                              size="sm"
                              variant="destructive"
                              onClick={async () => {
                                try {
                                  await api(
                                    "DELETE",
                                    `homestead/front-door/client-certs/${encodeURIComponent(c.id)}`,
                                  );
                                  toast.success("Certificate revoked");
                                  loadData(true);
                                } catch (e: any) {
                                  toast.error(e?.message || "Could not revoke certificate");
                                }
                              }}
                            >
                              Revoke
                            </Button>
                          )}
                        </li>
                      ))}
                    </ul>
                  ) : (
                    <p className="text-sm text-muted-foreground">No device certificates enrolled yet.</p>
                  )}
                </div>
              </TabsContent>
            </Tabs>
          </CardContent>
        </Card>
      </div>
    );
  }

  // =========================================================================
  // Consolidated 3-Path Picker & Guided Setup Experience
  // =========================================================================
  const handlePickOption = (goal: AccessGoalId, provider?: FrontDoorProviderId) => {
    setSelectedGoal(goal);
    if (provider) setFrontDoorProvider(provider);
  };

  return (
    <div className="space-y-6">
      <PageHeader
        backHref="#/settings"
        backLabel="Settings"
        title="Remote access & front door"
        description="Pick how family and guests should reach your Homestead. Click any path to see how it works before setting it up."
      />

      {renderActiveLanHttps()}
      {renderJobBanner()}

      {/* Active Tailscale Status Card (if active without a public front door) */}
      {ts?.active && (
        <Card>
          <CardHeader className="pb-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <CardTitle className="flex items-center gap-2 text-base sm:text-lg">
                <Shield className="size-4 text-primary" />
                Tailscale is active
              </CardTitle>
              <div className="flex items-center gap-2">
                <Badge>Active</Badge>
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  className="h-7 px-2 text-xs text-muted-foreground"
                  onClick={() => setShowTsDiagram((v) => !v)}
                >
                  {showTsDiagram ? "Hide diagram" : "How it works"}
                </Button>
              </div>
            </div>
            <CardDescription>Private HTTPS for family devices on your Tailscale network.</CardDescription>
          </CardHeader>
          <CardContent className="space-y-3">
            {showTsDiagram && <NetworkDiagram variant="tailscale" previewUrl={ts.origin} compact />}
            {ts.origin && (
              <div className="flex flex-wrap items-center gap-2 text-sm">
                <span className="text-muted-foreground">Tailscale address:</span>
                <CopyableUrl url={ts.origin} />
              </div>
            )}
            <div className="flex flex-wrap items-center gap-2">
              <Button
                type="button"
                size="sm"
                variant="ghost"
                className="text-destructive hover:bg-danger-soft hover:text-destructive"
                onClick={async () => {
                  try {
                    await api("POST", "homestead/tailscale:disable", {});
                    await refreshHomestead();
                    toast.success("Tailscale turned off");
                    loadData(true);
                  } catch (e: any) {
                    toast.error(e?.message || "Could not turn off Tailscale");
                  }
                }}
              >
                Turn off Tailscale
              </Button>
            </div>
          </CardContent>
        </Card>
      )}

      {/* ==================== 3-PATH CONSOLIDATED PICKER ==================== */}
      {!selectedGoal && (
        <div className="space-y-5">
          {/* Current basic Wi-Fi status note (when neither LAN HTTPS nor Tailscale is on) */}
          {lanOrigin && !lanHttps?.enabled && !ts?.active && (
            <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-border bg-card px-4 py-3 text-sm">
              <div className="flex flex-wrap items-center gap-2">
                <span className="inline-flex size-2 rounded-full bg-ok" />
                <span className="font-medium text-foreground">Home Wi-Fi is already working</span>
                <CopyableUrl url={lanOrigin} />
              </div>
              <span className="text-xs text-muted-foreground">
                Zero setup on home Wi-Fi · Upgrade below for passkeys or away-from-home access
              </span>
            </div>
          )}

          {/* Optional 2-question helper */}
          <AccessFinder
            tailscaleRunning={Boolean(ts?.running && ts?.origin)}
            onSelectRecommendation={handlePickOption}
          />

          {/* Section header + compare toggle */}
          <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
            <div>
              <h2 className="text-base font-semibold text-foreground">
                Where do you want to reach your Homestead?
              </h2>
              <p className="text-xs text-muted-foreground">
                Select a path to see an interactive diagram of how traffic flows and what you&apos;ll need.
              </p>
            </div>
            <Button
              type="button"
              variant="ghost"
              size="sm"
              onClick={() => setShowCompare((v) => !v)}
              className="gap-1.5 text-xs text-muted-foreground"
            >
              <Table2 className="size-3.5" />
              {showCompare ? "Hide comparison table" : "Compare all options"}
            </Button>
          </div>

          {showCompare && (
            <div className="hs-panel-enter">
              <ComparisonMatrix onPick={handlePickOption} />
            </div>
          )}

          {/* The 3 clear goal cards */}
          <div className="grid gap-4 lg:grid-cols-3">
            {GOAL_CARDS.map((card) => {
              const isHomeActive = card.id === "home" && Boolean(lanHttps?.enabled);
              const isTsActive = card.id === "tailscale" && Boolean(ts?.active);
              const isTsReady = card.id === "tailscale" && !ts?.active && Boolean(ts?.running && ts?.origin);
              const Icon = card.id === "home" ? Wifi : card.id === "tailscale" ? Shield : Globe;

              return (
                <button
                  key={card.id}
                  type="button"
                  onClick={() => handlePickOption(card.id)}
                  className={cn(
                    "group flex flex-col items-start gap-3.5 rounded-2xl border bg-card p-5 text-left transition-all hover:border-primary/60 hover:shadow-sm focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring",
                    (isHomeActive || isTsActive) && "border-primary/50 bg-accent/20",
                  )}
                >
                  {/* Top eyebrow + live status pill */}
                  <div className="flex w-full items-center justify-between gap-2">
                    <span className="inline-flex items-center gap-1.5 text-xs font-semibold uppercase tracking-wide text-primary">
                      <Icon className="size-3.5" />
                      {card.eyebrow}
                    </span>
                    {isHomeActive || isTsActive ? (
                      <Badge>Active</Badge>
                    ) : isTsReady ? (
                      <Badge variant="default">Ready · 1 click</Badge>
                    ) : card.id === "front_door" ? (
                      <Badge variant="secondary">3 hosting choices</Badge>
                    ) : null}
                  </div>

                  {/* Mini network architecture thumbnail */}
                  <GoalMiniIllustration goal={card.id} />

                  {/* Title & plain-English tagline */}
                  <div className="space-y-1">
                    <h3 className="text-base font-semibold text-foreground">{card.title}</h3>
                    <p className="text-xs leading-relaxed text-muted-foreground">{card.tagline}</p>
                  </div>

                  {/* Key highlights */}
                  <ul className="space-y-1.5 text-xs text-foreground/85">
                    {card.highlights.map((h) => (
                      <li key={h} className="flex items-start gap-2">
                        <Check className="mt-0.5 size-3.5 shrink-0 text-ok" />
                        <span>{h}</span>
                      </li>
                    ))}
                  </ul>

                  {/* Bottom metadata & action cue */}
                  <div className="mt-auto flex w-full flex-wrap items-center justify-between gap-2 border-t border-border pt-3.5">
                    <div className="flex flex-wrap items-center gap-1.5">
                      <span className="rounded-full bg-muted px-2 py-0.5 text-[11px] font-medium text-foreground">
                        {card.cost}
                      </span>
                      <span className="inline-flex items-center gap-1 rounded-full bg-ok-soft px-2 py-0.5 text-[11px] font-medium text-ok-ink">
                        <Lock className="size-2.5" />
                        {card.privacyLabel}
                      </span>
                    </div>
                    <span className="inline-flex items-center gap-1 text-xs font-semibold text-primary transition-transform group-hover:translate-x-0.5">
                      Explore
                      <ArrowRight className="size-3.5" />
                    </span>
                  </div>
                </button>
              );
            })}
          </div>
        </div>
      )}

      {/* ==================== SELECTED PATH: DIAGRAM + WIZARD ==================== */}
      {selectedGoal === "home" && (
        <HomeSetupFlow
          defaultName={defaultName}
          lanOrigin={lanOrigin}
          lanHttps={lanHttps}
          onBack={() => setSelectedGoal(null)}
          onCompleted={async () => {
            await refreshHomestead();
            setSelectedGoal(null);
            await loadData(true);
          }}
        />
      )}

      {selectedGoal === "tailscale" && (
        <TailscaleSetupFlow
          ts={ts}
          onRecheck={() => loadData(true)}
          onBack={() => setSelectedGoal(null)}
          onCompleted={async () => {
            await refreshHomestead();
            setSelectedGoal(null);
            await loadData(true);
          }}
        />
      )}

      {selectedGoal === "front_door" && (
        <FrontDoorSetupFlow
          defaultName={defaultName}
          initialProvider={frontDoorProvider}
          initialSharedUri={deepRelay.startsWith("homestead-relay://") ? deepRelay : ""}
          onBack={() => setSelectedGoal(null)}
          onCompleted={async (navigateToRoot) => {
            await refreshHomestead();
            setSelectedGoal(null);
            if (navigateToRoot) navigate("/front-door");
            await loadData(true);
          }}
        />
      )}
    </div>
  );
}
