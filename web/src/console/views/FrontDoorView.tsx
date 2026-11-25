import { useCallback, useEffect, useMemo, useState, type FormEvent } from "react";
import {
  Check,
  ChevronDown,
  Copy,
  Download,
  ExternalLink,
  Globe,
  KeyRound,
  Loader2,
  Lock,
  QrCode as QrCodeIcon,
  Server,
  Shield,
  Wifi,
} from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { idFromName, when } from "@/lib/format";
import { useHomestead } from "../context/HomesteadContext";
import { InviteCard } from "../components/InviteCard";
import { PageHeader } from "@/components/shared/page-header";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Skeleton } from "@/components/ui/skeleton";
import { Separator } from "@/components/ui/separator";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible";

const REGIONS = [
  ["sfo3", "San Francisco"],
  ["nyc1", "New York"],
  ["ams3", "Amsterdam"],
  ["fra1", "Frankfurt"],
  ["sgp1", "Singapore"],
] as const;

type ProviderId = "lan_https" | "shared" | "tailscale" | "digitalocean" | "cloudflare";
type LanHttpsMode = "cloudflare" | "dns_helper" | "self_signed";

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
      className={`inline-flex max-w-full items-center gap-1.5 rounded-md border border-border bg-muted/60 px-2 py-0.5 font-mono text-xs text-foreground ${className || ""}`}
    >
      <span className="truncate">{url}</span>
      <button
        type="button"
        onClick={() => copyText(url, "Address copied")}
        className="shrink-0 text-muted-foreground hover:text-foreground"
        title="Copy address"
      >
        <Copy className="size-3" />
      </button>
    </span>
  );
}

export function FrontDoorView({ query }: { query?: string }) {
  const { homestead, me, navigate, refreshHomestead } = useHomestead();
  const params = useMemo(() => new URLSearchParams(query || ""), [query]);
  const deepRelay = params.get("relay") || "";

  const [loading, setLoading] = useState(true);
  const [fd, setFd] = useState<any>({});
  const [ts, setTs] = useState<any>(null);
  const [lanHttps, setLanHttps] = useState<any>(null);
  const [clientCerts, setClientCerts] = useState<any[]>([]);

  const [provider, setProvider] = useState<ProviderId | null>(() =>
    deepRelay.startsWith("homestead-relay://") ? "shared" : null,
  );
  const [sharedUri, setSharedUri] = useState(() =>
    deepRelay.startsWith("homestead-relay://") ? deepRelay : "",
  );

  // Active LAN HTTPS card state
  const [lanTestResult, setLanTestResult] = useState<{ ok: boolean; detail: string } | null>(null);
  const [lanTesting, setLanTesting] = useState(false);
  const [lanPhoneInvite, setLanPhoneInvite] = useState<any>(null);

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

  // Setup form shared fields
  const defaultName = useMemo(
    () =>
      idFromName(String(homestead?.display_name || "home"))
        .replace(/^the-/, "")
        .replace(/-homestead$/, "")
        .slice(0, 30),
    [homestead?.display_name],
  );
  const [setupName, setSetupName] = useState("");
  const [setupError, setSetupError] = useState("");
  const [submitting, setSubmitting] = useState(false);

  // LAN HTTPS setup state
  const [lanMode, setLanMode] = useState<LanHttpsMode>("cloudflare");
  const [lanPort, setLanPort] = useState("8788");
  const [lanCfToken, setLanCfToken] = useState("");
  const [lanDomain, setLanDomain] = useState("");
  const [lanCfStatus, setLanCfStatus] = useState("");
  const [lanHelperUrl, setLanHelperUrl] = useState("");

  // DigitalOcean / Cloudflare setup state
  const [apiToken, setApiToken] = useState("");
  const [tokenCheckMsg, setTokenCheckMsg] = useState("");
  const [discoveredDomains, setDiscoveredDomains] = useState<string[]>([]);
  const [domainSelectValue, setDomainSelectValue] = useState("");
  const [domainInput, setDomainInput] = useState("");
  const [dnsProvider, setDnsProvider] = useState<"digitalocean" | "cloudflare">("digitalocean");
  const [doCfToken, setDoCfToken] = useState("");
  const [doCfCheckMsg, setDoCfCheckMsg] = useState("");
  const [region, setRegion] = useState<string>(REGIONS[0][0]);
  const [agreed, setAgreed] = useState(false);

  useEffect(() => {
    if (deepRelay.startsWith("homestead-relay://")) {
      setProvider("shared");
      setSharedUri(deepRelay);
    }
  }, [deepRelay]);

  useEffect(() => {
    setSetupName((prev) => prev || defaultName);
  }, [defaultName]);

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
      if (lanRes?.port) setLanPort(String(lanRes.port));
    } catch (e: any) {
      toast.error(e?.message || "Could not load front door settings");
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

  const resetSetupForm = (next: ProviderId | null) => {
    setProvider(next);
    setSetupError("");
    setTokenCheckMsg("");
    setDoCfCheckMsg("");
    setLanCfStatus("");
    setDiscoveredDomains([]);
    setDomainSelectValue("");
    setAgreed(false);
  };

  if (loading) {
    return (
      <div className="space-y-4">
        <Skeleton className="h-10 w-64" />
        <Skeleton className="h-44 w-full" />
        <Skeleton className="h-44 w-full" />
      </div>
    );
  }

  const lanOrigin = typeof homestead?.lan_origin === "string" ? homestead.lan_origin : "";

  const renderLanHttpsStatus = () => {
    if (lanHttps && lanHttps.enabled) {
      const modeLabel =
        lanHttps.mode === "cloudflare"
          ? "Cloudflare DNS-only (private Wi-Fi IP, zero relay traffic)"
          : lanHttps.mode === "dns_helper"
            ? "LAN DNS helper (private Wi-Fi IP, zero relay traffic)"
            : "Self-signed local Homestead CA (offline)";

      return (
        <Card>
          <CardHeader className="pb-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <CardTitle className="flex items-center gap-2 text-lg">
                <Wifi className="size-4 text-primary" />
                Home Wi-Fi HTTPS is active
              </CardTitle>
              <Badge>Active</Badge>
            </div>
            <CardDescription>{modeLabel}</CardDescription>
          </CardHeader>
          <CardContent className="space-y-4">
            <div className="flex flex-wrap items-center gap-2 text-sm">
              <span>Your Homestead answers over local HTTPS at</span>
              {lanHttps.origin && <CopyableUrl url={lanHttps.origin} />}
            </div>
            <p className="text-xs text-muted-foreground">
              100% of app traffic stays inside your home Wi-Fi—enabling Face ID / Touch ID passkeys,
              service workers, and installable web apps on phones.
            </p>
            <div className="flex flex-wrap gap-2">
              <Button
                type="button"
                disabled={lanTesting}
                onClick={async () => {
                  setLanTesting(true);
                  setLanTestResult(null);
                  try {
                    const r = await api<{ ok: boolean; detail?: string }>("POST", "homestead/lan-https:test", {});
                    setLanTestResult({ ok: Boolean(r.ok), detail: r.detail || (r.ok ? "Check passed." : "Check failed.") });
                  } catch (e: any) {
                    setLanTestResult({ ok: false, detail: e?.message || "Check failed." });
                  } finally {
                    setLanTesting(false);
                  }
                }}
              >
                {lanTesting && <Loader2 className="mr-1.5 size-4 animate-spin" />}
                Test HTTPS
              </Button>
              {lanHttps.ca_cert_url && (
                <Button variant="outline" asChild>
                  <a href={lanHttps.ca_cert_url}>
                    <Download className="mr-1.5 size-4" />
                    Download Local CA (.crt)
                  </a>
                </Button>
              )}
              {meId && (
                <Button
                  type="button"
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
                  <QrCodeIcon className="mr-1.5 size-4" />
                  Sign in on your phone (QR)
                </Button>
              )}
              <Button
                type="button"
                variant="destructive"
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
                Turn off Home Wi-Fi HTTPS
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
    }

    if (lanOrigin) {
      return (
        <Card>
          <CardContent className="space-y-2 pt-5">
            <div className="flex flex-wrap items-center gap-2">
              <Wifi className="size-4 text-primary" />
              <strong className="text-sm">Home Wi-Fi is already ready</strong>
              <Badge variant="secondary">Local network</Badge>
            </div>
            <p className="text-sm text-muted-foreground">
              Phones on the same Wi-Fi can open <CopyableUrl url={lanOrigin} className="mx-1" /> with zero
              setup (and sign in using a 6-digit code). Turn on Home Wi-Fi HTTPS below for Face ID passkeys
              and installable PWAs on Wi-Fi.
            </p>
          </CardContent>
        </Card>
      );
    }
    return null;
  };

  const renderJobBanner = () => {
    if (job.state === "running") {
      const steps: string[] = Array.isArray(job.steps) ? job.steps : [];
      return (
        <Card>
          <CardHeader className="pb-3">
            <CardTitle className="flex items-center gap-2 text-lg">
              <Loader2 className="size-4 animate-spin text-primary" />
              {job.action === "remove" ? "Taking it down…" : "Setting it up…"}
            </CardTitle>
          </CardHeader>
          <CardContent className="space-y-3">
            <ol className="list-decimal space-y-1.5 pl-5 text-sm">
              {steps.map((st, i) => (
                <li key={`${st}-${i}`} className="flex items-center gap-2">
                  <span>{st}</span>
                  {i === steps.length - 1 ? (
                    <Loader2 className="size-3.5 animate-spin text-muted-foreground" />
                  ) : (
                    <Check className="size-3.5 text-primary" />
                  )}
                </li>
              ))}
            </ol>
            <p className="text-xs text-muted-foreground">
              This can take a minute or two. You can leave this page.
            </p>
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

  if (job.state === "running") {
    return (
      <div className="space-y-4">
        <PageHeader
          backHref="#/settings"
          backLabel="Settings"
          title="Remote access & front door"
          description="Choose how family and guests reach your Homestead—at home on Wi-Fi, over Tailscale, or from anywhere through a front door."
        />
        {renderLanHttpsStatus()}
        {renderJobBanner()}
      </div>
    );
  }

  // Active front door management view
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
          description="Choose how family and guests reach your Homestead—at home on Wi-Fi, over Tailscale, or from anywhere through a front door."
        />

        {renderLanHttpsStatus()}
        {renderJobBanner()}

        {/* Front door status card */}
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
            <div className="flex flex-wrap items-center gap-2 text-sm">
              <span>Your Homestead is at</span>
              {fd.origin && <CopyableUrl url={fd.origin} />}
            </div>

            {fd.active_origin !== fd.origin ? (
              <p className="text-sm text-muted-foreground">
                Not in use yet: quit and reopen Homestead.
              </p>
            ) : (
              <p className="text-sm">
                Status: <strong>{statusText}</strong>
                {st.error ? ` (${st.error})` : ""}
                {st.certificate_error ? `. Certificate: ${st.certificate_error}` : ""}
              </p>
            )}

            {fd.caa_record && (
              <p className="text-xs text-muted-foreground">
                Certificate lock (CAA): <code className="rounded bg-muted px-1.5 py-0.5">{fd.caa_record}</code>
              </p>
            )}

            <div className="flex flex-wrap gap-2">
              <Button
                type="button"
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
                {fdTesting && <Loader2 className="mr-1.5 size-4 animate-spin" />}
                Test connection
              </Button>
              {meId && (
                <Button
                  type="button"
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
                  <QrCodeIcon className="mr-1.5 size-4" />
                  Sign in on your phone (QR)
                </Button>
              )}
            </div>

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
              <div className="space-y-2 pt-2">
                <h3 className="text-sm font-semibold">Sign in on your phone</h3>
                <InviteCard invite={fdPhoneInvite} />
              </div>
            )}

            <Separator />

            <div className="space-y-3">
              {fd.provider === "digitalocean" && (
                <div className="space-y-1.5">
                  <Label htmlFor="do-remove-token">DigitalOcean token (for removal)</Label>
                  <Input
                    id="do-remove-token"
                    type="password"
                    autoComplete="off"
                    value={removeToken}
                    onChange={(e) => setRemoveToken(e.target.value)}
                    placeholder="Only if the saved one stopped working"
                  />
                </div>
              )}
              <Button
                type="button"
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
            </div>
          </CardContent>
        </Card>

        {/* Front-door protection card */}
        <Card>
          <CardHeader className="pb-3">
            <CardTitle className="flex items-center gap-2 text-lg">
              <Shield className="size-4 text-primary" />
              Front-door protection
            </CardTitle>
            <CardDescription>
              Control what can cross your public front door. By default, backups, app installs, invites,
              and settings stay strictly on your home network even if someone signs in remotely.
            </CardDescription>
          </CardHeader>
          <CardContent className="space-y-4">
            {remoteBlocked && (
              <p className="text-xs text-muted-foreground">
                Front-door protection settings can only be changed on your home network.
              </p>
            )}
            <div className="space-y-1.5">
              <Label htmlFor="fd-policy">Access through the front door</Label>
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
          </CardContent>
        </Card>

        {/* Device certificates (mTLS) card */}
        <Card>
          <CardHeader className="pb-3">
            <CardTitle className="flex items-center gap-2 text-lg">
              <KeyRound className="size-4 text-primary" />
              Device certificates (mTLS)
            </CardTitle>
            <CardDescription>
              Optional transport-level lock for the relay front door. Native apps enroll automatically when
              they sign in on your home Wi-Fi; browsers can install a profile below. Enroll at least one
              device before turning requirement on.
            </CardDescription>
          </CardHeader>
          <CardContent className="space-y-4">
            {!mtlsSupported && (
              <p className="text-xs text-muted-foreground">
                mTLS requires the relay front door. Cloudflare Tunnel terminates TLS at Cloudflare&apos;s
                edge.
              </p>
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
                  <div className="space-y-1.5">
                    <Label htmlFor="cert-label">Device label</Label>
                    <Input
                      id="cert-label"
                      value={certLabel}
                      onChange={(e) => setCertLabel(e.target.value)}
                      placeholder="Device or browser name"
                    />
                  </div>
                  <div className="flex flex-wrap gap-2">
                    <Button type="button" variant="outline" onClick={() => enrollBrowser("mobileconfig")}>
                      <Download className="mr-1.5 size-4" />
                      Download Apple profile (.mobileconfig)
                    </Button>
                    <Button type="button" variant="outline" onClick={() => enrollBrowser("p12")}>
                      <Download className="mr-1.5 size-4" />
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
          </CardContent>
        </Card>
      </div>
    );
  }

  // No active front door yet: show Tailscale status if active, plus choice cards or setup form
  const tsDetail =
    ts && ts.running && ts.origin
      ? `Ready on ${ts.origin} — 1-click HTTPS, no relay or domain needed.`
      : (ts && ts.detail) || "Private HTTPS for family on Tailscale, with no relay or domain.";

  const sharedPreview = (() => {
    const m = sharedUri.trim().match(/^homestead-relay:\/\/([^:/?#]+)/i);
    const dm = sharedUri.trim().match(/[?&]domain=([^&#]+)/i);
    const dom = dm ? decodeURIComponent(dm[1]) : m ? m[1] : "front.example";
    return `https://${setupName.trim() || "name"}.${dom}`;
  })();

  const effectiveDomain =
    discoveredDomains.length > 0 && domainSelectValue !== "__other__" ? domainSelectValue : domainInput;
  const cloudPreview = `https://${setupName.trim() || "name"}.${effectiveDomain.trim() || "example.com"}`;

  const applyDiscoveredDomains = (domains?: string[]) => {
    if (!domains || !domains.length) return;
    setDiscoveredDomains(domains);
    setDomainSelectValue(domains[0]);
    setDomainInput(domains[0]);
  };

  return (
    <div className="space-y-6">
      <PageHeader
        backHref="#/settings"
        backLabel="Settings"
        title="Remote access & front door"
        description="Choose how family and guests reach your Homestead—at home on Wi-Fi, over Tailscale, or from anywhere through a front door."
      />

      {renderLanHttpsStatus()}
      {renderJobBanner()}

      {ts && ts.active && (
        <Card>
          <CardHeader className="pb-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <CardTitle className="text-lg">Tailscale is active</CardTitle>
              <Badge>Active</Badge>
            </div>
          </CardHeader>
          <CardContent className="space-y-3">
            {ts.origin && (
              <div className="flex flex-wrap items-center gap-2 text-sm">
                <span>Your Homestead is at</span>
                <CopyableUrl url={ts.origin} />
                <span>on your tailnet (HTTPS, no relay, no domain needed).</span>
              </div>
            )}
            <p className="text-xs text-muted-foreground">
              Great for the console, passkeys, and phone apps anywhere on your Tailscale network. For
              installed web apps on phones, use Home Wi-Fi or a front door so each app keeps its own
              isolated address.
            </p>
            <Button
              type="button"
              variant="destructive"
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
          </CardContent>
        </Card>
      )}

      {/* Guided Provider Picker */}
      {!provider && (
        <div className="space-y-4">
          <div className="space-y-1">
            <h2 className="text-base font-semibold tracking-tight text-foreground">
              How do you want your family to connect?
            </h2>
            <p className="text-xs text-muted-foreground">
              Start with the simplest option that fits your household — you can switch anytime.
            </p>
          </div>

          <div className="grid gap-3 sm:grid-cols-3">
            <button
              type="button"
              onClick={() => resetSetupForm("lan_https")}
              className="flex flex-col items-start gap-2 rounded-xl border border-border bg-card p-4 text-left transition-colors hover:border-primary/50 hover:bg-accent/30"
            >
              <div className="flex w-full items-center justify-between gap-2">
                <span className="flex items-center gap-2 font-semibold text-foreground">
                  <Wifi className="size-4 text-primary" />
                  At home only
                </span>
                <Badge variant="secondary" className="text-[10px]">
                  Private
                </Badge>
              </div>
              <p className="text-xs text-muted-foreground">
                Add local HTTPS on your home Wi-Fi for Face ID passkeys and installable phone apps.
              </p>
              <span className="mt-auto text-xs font-medium text-primary">
                100% stays on your home Wi-Fi
              </span>
            </button>

            <button
              type="button"
              onClick={() => resetSetupForm("tailscale")}
              className="flex flex-col items-start gap-2 rounded-xl border border-primary/35 bg-accent/20 p-4 text-left transition-colors hover:border-primary hover:bg-accent/40"
            >
              <div className="flex w-full items-center justify-between gap-2">
                <span className="flex items-center gap-2 font-semibold text-foreground">
                  <Shield className="size-4 text-primary" />
                  Away from home
                </span>
                <Badge variant="default" className="text-[10px]">
                  Easiest
                </Badge>
              </div>
              <p className="text-xs text-muted-foreground">{tsDetail}</p>
              <span className="mt-auto text-xs font-medium text-primary">
                Free private HTTPS via Tailscale — no domain needed
              </span>
            </button>

            <button
              type="button"
              onClick={() => resetSetupForm("shared")}
              className="flex flex-col items-start gap-2 rounded-xl border border-border bg-card p-4 text-left transition-colors hover:border-primary/50 hover:bg-accent/30"
            >
              <div className="flex w-full items-center justify-between gap-2">
                <span className="flex items-center gap-2 font-semibold text-foreground">
                  <Lock className="size-4 text-primary" />
                  Join a friend&apos;s front door
                </span>
              </div>
              <p className="text-xs text-muted-foreground">
                Paste a single <code className="font-mono text-[11px]">homestead-relay://</code> link
                from a friend or family member.
              </p>
              <span className="mt-auto text-xs font-medium text-primary">
                End-to-end encrypted, no domain or server
              </span>
            </button>
          </div>

          <Collapsible>
            <CollapsibleTrigger asChild>
              <Button
                type="button"
                variant="ghost"
                size="sm"
                className="gap-1.5 px-2 text-xs text-muted-foreground hover:text-foreground"
              >
                <ChevronDown className="size-3.5" />
                Advanced &amp; self-hosted options (own domain, DigitalOcean, Cloudflare Tunnel)
              </Button>
            </CollapsibleTrigger>
            <CollapsibleContent className="pt-3">
              <div className="grid gap-3 sm:grid-cols-2">
                <button
                  type="button"
                  onClick={() => resetSetupForm("digitalocean")}
                  className="flex flex-col items-start gap-2 rounded-xl border border-border bg-card p-4 text-left transition-colors hover:border-primary/50 hover:bg-accent/30"
                >
                  <div className="flex items-center gap-2 font-semibold text-foreground">
                    <Server className="size-4 text-primary" />
                    Your own front door server (DigitalOcean)
                  </div>
                  <p className="text-xs text-muted-foreground">
                    About $4/month with your own domain. End-to-end encrypted with automatic
                    certificate locking — ideal if you want guests to open links with zero VPNs.
                  </p>
                  <span className="mt-auto text-xs font-medium text-primary">
                    End-to-end encrypted · requires a domain
                  </span>
                </button>

                <button
                  type="button"
                  onClick={() => resetSetupForm("cloudflare")}
                  className="flex flex-col items-start gap-2 rounded-xl border border-border bg-card p-4 text-left transition-colors hover:border-primary/50 hover:bg-accent/30"
                >
                  <div className="flex items-center gap-2 font-semibold text-foreground">
                    <Globe className="size-4 text-primary" />
                    Cloudflare Tunnel
                  </div>
                  <p className="text-xs text-muted-foreground">
                    Free with a domain you manage on Cloudflare, with no server to look after.
                  </p>
                  <span className="mt-auto text-xs font-medium text-amber-600 dark:text-amber-400">
                    Note: Cloudflare terminates TLS and can see traffic passing through.
                  </span>
                </button>
              </div>
            </CollapsibleContent>
          </Collapsible>
        </div>
      )}

      {/* Setup: Home Wi-Fi HTTPS */}
      {provider === "lan_https" && (
        <Card>
          <CardHeader>
            <CardTitle>Turn on Home Wi-Fi HTTPS</CardTitle>
          </CardHeader>
          <CardContent>
            <form
              className="space-y-4"
              onSubmit={async (ev: FormEvent) => {
                ev.preventDefault();
                setSetupError("");
                setSubmitting(true);
                try {
                  const payload: Record<string, unknown> = {
                    mode: lanMode,
                    name: setupName.trim(),
                    port: Number(lanPort) || 8788,
                  };
                  if (lanMode === "cloudflare") {
                    payload.api_token = lanCfToken.trim();
                    payload.domain = lanDomain.trim();
                  } else if (lanMode === "dns_helper") {
                    payload.helper_url = lanHelperUrl.trim();
                  }
                  await api("POST", "homestead/lan-https:setUp", payload);
                  await refreshHomestead();
                  toast.success("Home Wi-Fi HTTPS enabled");
                  resetSetupForm(null);
                  loadData(true);
                } catch (e: any) {
                  setSetupError(e?.message || String(e));
                } finally {
                  setSubmitting(false);
                }
              }}
            >
              <div className="space-y-1.5">
                <Label htmlFor="lan-mode">Certificate mode</Label>
                <select
                  id="lan-mode"
                  value={lanMode}
                  onChange={(e) => setLanMode(e.target.value as LanHttpsMode)}
                  className="flex h-9 w-full rounded-md border border-input bg-background px-3 py-1 text-sm shadow-xs"
                >
                  <option value="cloudflare">
                    Cloudflare DNS-only (Let&apos;s Encrypt cert, zero relay)
                  </option>
                  <option value="dns_helper">
                    LAN DNS helper (zero-domain wildcard DNS, Plex-style)
                  </option>
                  <option value="self_signed">Instant self-signed local CA (offline, no account)</option>
                </select>
              </div>

              <div className="space-y-1.5">
                <Label htmlFor="lan-name">Short name for your Homestead</Label>
                <Input
                  id="lan-name"
                  required
                  value={setupName}
                  onChange={(e) => setSetupName(e.target.value)}
                />
              </div>

              {lanMode === "cloudflare" && (
                <div className="space-y-3">
                  <p className="text-xs text-muted-foreground">
                    Points <code>{setupName || defaultName}.your-domain</code> and{" "}
                    <code>*.apps.{setupName || defaultName}.your-domain</code> directly to your
                    computer&apos;s private Wi-Fi IP (<code>{lanHttps?.lan_ip || "local IP"}</code>) with
                    Cloudflare proxying turned OFF, then gets a browser-recognized Let&apos;s Encrypt
                    wildcard certificate over DNS-01.
                  </p>
                  <div className="space-y-1.5">
                    <Label htmlFor="lan-cf-token">Cloudflare API token (Zone DNS Edit)</Label>
                    <Input
                      id="lan-cf-token"
                      type="password"
                      autoComplete="off"
                      value={lanCfToken}
                      onChange={(e) => setLanCfToken(e.target.value)}
                      placeholder="Cloudflare API token (Zone DNS Edit)"
                    />
                  </div>
                  <div className="flex flex-wrap items-center gap-2">
                    <Button
                      type="button"
                      variant="outline"
                      size="sm"
                      onClick={async () => {
                        setLanCfStatus("Checking token…");
                        try {
                          const r = await api<{ domains?: string[] }>("POST", "homestead/front-door:checkToken", {
                            provider: "cloudflare",
                            api_token: lanCfToken.trim(),
                          });
                          if (r.domains?.length) {
                            setLanDomain(r.domains[0]);
                            setLanCfStatus(`✓ Found domains: ${r.domains.join(", ")}`);
                          } else {
                            setLanCfStatus("Token accepted. Enter your domain below.");
                          }
                        } catch (e: any) {
                          setLanCfStatus(e?.message || "Could not check token");
                        }
                      }}
                    >
                      Check token &amp; load domains
                    </Button>
                    {lanCfStatus && <span className="text-xs text-muted-foreground">{lanCfStatus}</span>}
                  </div>
                  <div className="space-y-1.5">
                    <Label htmlFor="lan-domain">Domain</Label>
                    <Input
                      id="lan-domain"
                      autoComplete="off"
                      value={lanDomain}
                      onChange={(e) => setLanDomain(e.target.value)}
                      placeholder="example.com"
                    />
                  </div>
                </div>
              )}

              {lanMode === "dns_helper" && (
                <div className="space-y-3">
                  <p className="text-xs text-muted-foreground">
                    Connects to a lightweight LAN DNS helper that maps your private Wi-Fi IP to a wildcard
                    domain and solves DNS-01 challenges while your private key stays strictly on this
                    computer.
                  </p>
                  <div className="space-y-1.5">
                    <Label htmlFor="lan-helper-url">LAN DNS helper URL</Label>
                    <Input
                      id="lan-helper-url"
                      autoComplete="off"
                      value={lanHelperUrl}
                      onChange={(e) => setLanHelperUrl(e.target.value)}
                      placeholder="https://lan-dns.homestead.app"
                    />
                  </div>
                </div>
              )}

              {lanMode === "self_signed" && (
                <p className="text-xs text-muted-foreground">
                  Creates a local Homestead certificate authority right on this computer with zero external
                  accounts. Download the Local CA certificate on phones to install it cleanly.
                </p>
              )}

              <div className="space-y-1.5">
                <Label htmlFor="lan-port">Local HTTPS port</Label>
                <Input
                  id="lan-port"
                  type="number"
                  min={1}
                  max={65535}
                  value={lanPort}
                  onChange={(e) => setLanPort(e.target.value)}
                />
              </div>

              {setupError && (
                <Alert variant="destructive">
                  <AlertDescription>{setupError}</AlertDescription>
                </Alert>
              )}

              <div className="flex flex-wrap gap-2">
                <Button type="submit" disabled={submitting}>
                  {submitting && <Loader2 className="mr-1.5 size-4 animate-spin" />}
                  Turn on Home Wi-Fi HTTPS
                </Button>
                <Button type="button" variant="outline" onClick={() => resetSetupForm(null)}>
                  Back
                </Button>
              </div>
            </form>
          </CardContent>
        </Card>
      )}

      {/* Setup: Tailscale */}
      {provider === "tailscale" && (
        <Card>
          <CardHeader>
            <CardTitle>Turn on Tailscale HTTPS</CardTitle>
          </CardHeader>
          <CardContent className="space-y-4">
            {ts && ts.running && ts.origin ? (
              <p className="text-sm">
                Tailscale is running on this computer. Turning it on makes your Homestead reachable at{" "}
                <strong>{ts.origin}</strong> for anyone in your Tailscale network—no relay, no domain
                purchase.
              </p>
            ) : (
              <Alert variant="destructive">
                <AlertDescription>
                  {(ts && ts.detail) ||
                    "Install and sign in to Tailscale on this computer first, then come back here."}
                </AlertDescription>
              </Alert>
            )}
            <p className="text-xs text-muted-foreground">
              Note: Tailscale gives your Homestead one private HTTPS address (great for the console,
              passkeys, and native phone apps). For isolated web app origins away from home, use a front
              door.
            </p>
            {setupError && (
              <Alert variant="destructive">
                <AlertDescription>{setupError}</AlertDescription>
              </Alert>
            )}
            <div className="flex flex-wrap gap-2">
              {ts && ts.running && ts.origin ? (
                <Button
                  type="button"
                  disabled={submitting}
                  onClick={async () => {
                    setSubmitting(true);
                    setSetupError("");
                    try {
                      await api("POST", "homestead/tailscale:enable", {});
                      await refreshHomestead();
                      toast.success("Tailscale HTTPS enabled");
                      resetSetupForm(null);
                      loadData(true);
                    } catch (e: any) {
                      setSetupError(e?.message || String(e));
                    } finally {
                      setSubmitting(false);
                    }
                  }}
                >
                  {submitting && <Loader2 className="mr-1.5 size-4 animate-spin" />}
                  Turn on Tailscale
                </Button>
              ) : (
                <Button asChild>
                  <a href="https://tailscale.com/download" target="_blank" rel="noopener noreferrer">
                    Get Tailscale
                    <ExternalLink className="ml-1.5 size-3.5" />
                  </a>
                </Button>
              )}
              <Button type="button" variant="outline" onClick={() => resetSetupForm(null)}>
                Back
              </Button>
            </div>
          </CardContent>
        </Card>
      )}

      {/* Setup: Shared front door */}
      {provider === "shared" && (
        <Card>
          <CardHeader>
            <CardTitle>Connect to a shared front door</CardTitle>
          </CardHeader>
          <CardContent>
            <form
              className="space-y-4"
              onSubmit={async (ev: FormEvent) => {
                ev.preventDefault();
                setSetupError("");
                setSubmitting(true);
                try {
                  await api("POST", "homestead/front-door:setUp", {
                    provider: "shared",
                    connect_uri: sharedUri.trim(),
                    name: setupName.trim(),
                  });
                  resetSetupForm(null);
                  navigate("/front-door");
                  loadData(true);
                } catch (e: any) {
                  setSetupError(e?.message || String(e));
                } finally {
                  setSubmitting(false);
                }
              }}
            >
              <div className="space-y-1.5">
                <Label htmlFor="shared-uri">Front door link</Label>
                <Input
                  id="shared-uri"
                  required
                  autoComplete="off"
                  value={sharedUri}
                  onChange={(e) => setSharedUri(e.target.value)}
                  placeholder="homestead-relay://front.example:7835?fp=…"
                />
                <p className="text-xs text-muted-foreground">
                  Paste the homestead-relay://… link given to you by whoever runs the front door.
                </p>
              </div>
              <div className="space-y-1.5">
                <Label htmlFor="shared-name">Your Homestead&apos;s name</Label>
                <Input
                  id="shared-name"
                  required
                  value={setupName}
                  onChange={(e) => setSetupName(e.target.value)}
                />
                <p className="text-xs text-muted-foreground">Lowercase letters, digits and hyphens.</p>
              </div>
              <p className="text-sm">
                Your Homestead will be at <strong>{sharedPreview}</strong>
              </p>
              {setupError && (
                <Alert variant="destructive">
                  <AlertDescription>{setupError}</AlertDescription>
                </Alert>
              )}
              <div className="flex flex-wrap gap-2">
                <Button type="submit" disabled={submitting}>
                  {submitting && <Loader2 className="mr-1.5 size-4 animate-spin" />}
                  Connect
                </Button>
                <Button type="button" variant="outline" onClick={() => resetSetupForm(null)}>
                  Back
                </Button>
              </div>
            </form>
          </CardContent>
        </Card>
      )}

      {/* Setup: DigitalOcean or Cloudflare Tunnel */}
      {(provider === "digitalocean" || provider === "cloudflare") && (
        <Card>
          <CardHeader>
            <CardTitle>
              {provider === "digitalocean" ? "Your own server on DigitalOcean" : "Cloudflare Tunnel"}
            </CardTitle>
          </CardHeader>
          <CardContent>
            <form
              className="space-y-4"
              onSubmit={async (ev: FormEvent) => {
                ev.preventDefault();
                setSetupError("");
                setSubmitting(true);
                try {
                  const body: Record<string, unknown> = {
                    provider,
                    api_token: apiToken.trim(),
                    domain: effectiveDomain.trim(),
                    name: setupName.trim(),
                  };
                  if (provider === "digitalocean") {
                    body.dns = dnsProvider;
                    body.region = region;
                    if (dnsProvider === "cloudflare") body.cloudflare_api_token = doCfToken.trim();
                  }
                  await api("POST", "homestead/front-door:setUp", body);
                  resetSetupForm(null);
                  loadData(true);
                } catch (e: any) {
                  setSetupError(e?.message || String(e));
                } finally {
                  setSubmitting(false);
                }
              }}
            >
              {provider === "cloudflare" && (
                <div className="space-y-1.5 rounded-lg border border-border bg-muted/40 p-3.5 text-sm">
                  <strong className="block">Create your Cloudflare API token in 3 steps</strong>
                  <ol className="list-decimal space-y-1 pl-5 text-xs text-muted-foreground">
                    <li>
                      Open{" "}
                      <a
                        href="https://dash.cloudflare.com/profile/api-tokens"
                        target="_blank"
                        rel="noopener noreferrer"
                        className="font-medium text-primary underline underline-offset-4"
                      >
                        Cloudflare API Tokens ↗
                      </a>{" "}
                      and click Create Token → Create Custom Token.
                    </li>
                    <li>
                      Add two permissions: Zone → DNS → Edit and Account → Cloudflare Tunnel → Edit.
                    </li>
                    <li>Click Create Token, copy it, and paste it below.</li>
                  </ol>
                </div>
              )}

              <div className="space-y-1.5">
                <Label htmlFor="fd-api-token">
                  {provider === "digitalocean" ? "DigitalOcean token" : "Cloudflare token"}
                </Label>
                <Input
                  id="fd-api-token"
                  type="password"
                  required
                  autoComplete="off"
                  value={apiToken}
                  onChange={(e) => setApiToken(e.target.value)}
                />
                <p className="text-xs text-muted-foreground">
                  {provider === "digitalocean" ? (
                    <>
                      Needs permission to create/delete Droplets and DNS records.{" "}
                      <a
                        href="https://cloud.digitalocean.com/account/api/tokens"
                        target="_blank"
                        rel="noopener noreferrer"
                        className="font-medium text-primary underline underline-offset-4"
                      >
                        Open DigitalOcean API Tokens ↗
                      </a>
                    </>
                  ) : (
                    <>
                      Needs Zone → DNS → Edit and Account → Cloudflare Tunnel → Edit.{" "}
                      <a
                        href="https://dash.cloudflare.com/profile/api-tokens"
                        target="_blank"
                        rel="noopener noreferrer"
                        className="font-medium text-primary underline underline-offset-4"
                      >
                        Open Cloudflare API Tokens ↗
                      </a>
                    </>
                  )}
                </p>
              </div>

              <div className="flex flex-wrap items-center gap-2">
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  onClick={async () => {
                    setTokenCheckMsg("Checking token…");
                    try {
                      const r = await api<{ domains?: string[] }>("POST", "homestead/front-door:checkToken", {
                        provider,
                        api_token: apiToken.trim(),
                      });
                      const domains = r.domains || [];
                      applyDiscoveredDomains(domains);
                      setTokenCheckMsg(
                        domains.length
                          ? `✓ Token works — found ${domains.length} domain${domains.length === 1 ? "" : "s"} in your account.`
                          : "✓ Token works. Type your domain below.",
                      );
                    } catch (e: any) {
                      setTokenCheckMsg(e?.message || "Could not check token");
                    }
                  }}
                >
                  Check token &amp; find domains
                </Button>
                {tokenCheckMsg && <span className="text-xs text-muted-foreground">{tokenCheckMsg}</span>}
              </div>

              {provider === "digitalocean" && (
                <>
                  <div className="space-y-1.5">
                    <Label htmlFor="do-dns">Where your domain&apos;s DNS is</Label>
                    <select
                      id="do-dns"
                      value={dnsProvider}
                      onChange={(e) => setDnsProvider(e.target.value as "digitalocean" | "cloudflare")}
                      className="flex h-9 w-full rounded-md border border-input bg-background px-3 py-1 text-sm shadow-xs"
                    >
                      <option value="digitalocean">DigitalOcean</option>
                      <option value="cloudflare">Cloudflare (DNS only; it won&apos;t see your traffic)</option>
                    </select>
                  </div>

                  {dnsProvider === "cloudflare" && (
                    <div className="space-y-2 rounded-lg border border-border bg-muted/30 p-3.5">
                      <div className="space-y-1.5">
                        <Label htmlFor="do-cf-token">Cloudflare token</Label>
                        <Input
                          id="do-cf-token"
                          type="password"
                          autoComplete="off"
                          value={doCfToken}
                          onChange={(e) => setDoCfToken(e.target.value)}
                        />
                        <p className="text-xs text-muted-foreground">
                          Needs Zone → DNS → Edit.{" "}
                          <a
                            href="https://dash.cloudflare.com/profile/api-tokens"
                            target="_blank"
                            rel="noopener noreferrer"
                            className="font-medium text-primary underline underline-offset-4"
                          >
                            Create Cloudflare token ↗
                          </a>
                        </p>
                      </div>
                      <div className="flex flex-wrap items-center gap-2">
                        <Button
                          type="button"
                          variant="outline"
                          size="sm"
                          onClick={async () => {
                            setDoCfCheckMsg("Checking Cloudflare token…");
                            try {
                              const r = await api<{ domains?: string[] }>(
                                "POST",
                                "homestead/front-door:checkToken",
                                { provider: "cloudflare", api_token: doCfToken.trim() },
                              );
                              const domains = r.domains || [];
                              applyDiscoveredDomains(domains);
                              setDoCfCheckMsg(
                                domains.length
                                  ? `✓ Found ${domains.length} Cloudflare domain${domains.length === 1 ? "" : "s"}.`
                                  : "✓ Cloudflare token works.",
                              );
                            } catch (e: any) {
                              setDoCfCheckMsg(e?.message || "Could not check Cloudflare token");
                            }
                          }}
                        >
                          Check Cloudflare token
                        </Button>
                        {doCfCheckMsg && <span className="text-xs text-muted-foreground">{doCfCheckMsg}</span>}
                      </div>
                    </div>
                  )}
                </>
              )}

              <div className="space-y-1.5">
                <Label htmlFor="fd-domain">Your domain</Label>
                {discoveredDomains.length > 0 && (
                  <select
                    value={domainSelectValue}
                    onChange={(e) => {
                      setDomainSelectValue(e.target.value);
                      if (e.target.value !== "__other__") setDomainInput(e.target.value);
                      else setDomainInput("");
                    }}
                    className="mb-2 flex h-9 w-full rounded-md border border-input bg-background px-3 py-1 text-sm shadow-xs"
                  >
                    {discoveredDomains.map((d) => (
                      <option key={d} value={d}>
                        {d}
                      </option>
                    ))}
                    <option value="__other__">Enter another domain…</option>
                  </select>
                )}
                {(discoveredDomains.length === 0 || domainSelectValue === "__other__") && (
                  <Input
                    id="fd-domain"
                    required
                    autoComplete="off"
                    value={domainInput}
                    onChange={(e) => setDomainInput(e.target.value)}
                    placeholder="example.com"
                  />
                )}
                {provider === "cloudflare" && (
                  <p className="text-xs text-muted-foreground">It has to be in your Cloudflare account.</p>
                )}
              </div>

              <div className="space-y-1.5">
                <Label htmlFor="fd-setup-name">Your Homestead&apos;s name</Label>
                <Input
                  id="fd-setup-name"
                  required
                  value={setupName}
                  onChange={(e) => setSetupName(e.target.value)}
                />
              </div>

              <p className="text-sm">
                Your Homestead will be at <strong>{cloudPreview}</strong>
              </p>

              {provider === "digitalocean" && (
                <div className="space-y-1.5">
                  <Label htmlFor="do-region">Server location</Label>
                  <select
                    id="do-region"
                    value={region}
                    onChange={(e) => setRegion(e.target.value)}
                    className="flex h-9 w-full rounded-md border border-input bg-background px-3 py-1 text-sm shadow-xs"
                  >
                    {REGIONS.map(([val, labelText]) => (
                      <option key={val} value={val}>
                        {labelText}
                      </option>
                    ))}
                  </select>
                  <p className="text-xs text-muted-foreground">Pick the one nearest most of your family.</p>
                </div>
              )}

              <label className="flex items-start gap-2.5 text-sm">
                <input
                  type="checkbox"
                  required
                  checked={agreed}
                  onChange={(e) => setAgreed(e.target.checked)}
                  className="mt-0.5 size-4 rounded border-input accent-primary"
                />
                <span>
                  {provider === "digitalocean"
                    ? "I understand this adds about $4 a month to my DigitalOcean bill."
                    : "I understand Cloudflare can see everything that passes through the front door."}
                </span>
              </label>

              {setupError && (
                <Alert variant="destructive">
                  <AlertDescription>{setupError}</AlertDescription>
                </Alert>
              )}

              <div className="flex flex-wrap gap-2">
                <Button type="submit" disabled={submitting}>
                  {submitting && <Loader2 className="mr-1.5 size-4 animate-spin" />}
                  Set it up
                </Button>
                <Button type="button" variant="outline" onClick={() => resetSetupForm(null)}>
                  Back
                </Button>
              </div>
            </form>
          </CardContent>
        </Card>
      )}
    </div>
  );
}
