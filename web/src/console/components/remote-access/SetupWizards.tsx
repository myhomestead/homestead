import { useEffect, useMemo, useState, type FormEvent } from "react";
import {
  AlertTriangle,
  ArrowLeft,
  ArrowRight,
  Check,
  CheckCircle2,
  ChevronDown,
  Circle,
  ExternalLink,
  Eye,
  EyeOff,
  Globe,
  KeyRound,
  Link2,
  Loader2,
  Lock,
  RefreshCw,
  Server,
  Shield,
  ShieldCheck,
  Wifi,
} from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { cn } from "@/lib/utils";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { OptionExplainer } from "./OptionExplainer";
import {
  FRONT_DOOR_PROVIDERS,
  LAN_HTTPS_MODES,
  REGIONS,
  type FrontDoorProviderId,
  type LanHttpsMode,
} from "./types";

function StepIndicator({
  steps,
  current,
  onJump,
}: {
  steps: string[];
  current: number;
  onJump?: (index: number) => void;
}) {
  return (
    <ol className="flex flex-wrap items-center gap-2 text-xs">
      {steps.map((label, idx) => {
        const done = idx < current;
        const active = idx === current;
        const clickable = done && Boolean(onJump);
        return (
          <li key={label} className="flex items-center gap-2">
            <button
              type="button"
              disabled={!clickable}
              onClick={() => clickable && onJump?.(idx)}
              className={cn(
                "inline-flex items-center gap-1.5 rounded-full border px-2.5 py-1 font-medium transition-colors",
                active && "border-primary bg-primary text-primary-foreground",
                done && "border-ok/40 bg-ok-soft text-ok-ink hover:border-ok",
                !active && !done && "border-border bg-muted/40 text-muted-foreground",
                !clickable && "cursor-default",
              )}
            >
              {done ? (
                <Check className="size-3" />
              ) : (
                <span className="font-mono text-[11px]">{idx + 1}</span>
              )}
              <span>{label}</span>
            </button>
            {idx < steps.length - 1 && (
              <span className="hidden text-muted-foreground/50 sm:inline">→</span>
            )}
          </li>
        );
      })}
    </ol>
  );
}

function SecretInput({
  id,
  value,
  onChange,
  placeholder,
  required,
}: {
  id: string;
  value: string;
  onChange: (value: string) => void;
  placeholder?: string;
  required?: boolean;
}) {
  const [visible, setVisible] = useState(false);
  return (
    <div className="relative">
      <Input
        id={id}
        type={visible ? "text" : "password"}
        required={required}
        autoComplete="off"
        value={value}
        onChange={(e) => onChange(e.target.value)}
        placeholder={placeholder}
        className="pr-9 font-mono text-xs"
      />
      <button
        type="button"
        onClick={() => setVisible((v) => !v)}
        className="absolute top-1/2 right-2.5 -translate-y-1/2 text-muted-foreground hover:text-foreground"
        aria-label={visible ? "Hide token" : "Show token"}
      >
        {visible ? <EyeOff className="size-4" /> : <Eye className="size-4" />}
      </button>
    </div>
  );
}

function AddressPreviewPill({ url, warn }: { url: string; warn?: boolean }) {
  return (
    <div
      className={cn(
        "flex flex-wrap items-center justify-between gap-2 rounded-lg border px-3.5 py-2.5 text-sm",
        warn ? "border-warn-ink/30 bg-warn-soft/35" : "border-primary/25 bg-accent/40",
      )}
    >
      <span className="text-xs font-medium text-muted-foreground">Your Homestead address</span>
      <span className="inline-flex items-center gap-1.5 font-mono text-xs font-semibold text-foreground">
        <Lock className={cn("size-3.5", warn ? "text-warn-ink" : "text-ok")} />
        {url}
      </span>
    </div>
  );
}

/* =========================================================================
 * 1. Home Wi-Fi & Home Wi-Fi HTTPS Setup Flow
 * ========================================================================= */

export function HomeSetupFlow({
  defaultName,
  lanOrigin,
  lanHttps,
  onBack,
  onCompleted,
}: {
  defaultName: string;
  lanOrigin: string;
  lanHttps: any;
  onBack: () => void;
  onCompleted: () => Promise<void>;
}) {
  const [lanMode, setLanMode] = useState<LanHttpsMode>("self_signed");
  const [setupName, setSetupName] = useState(defaultName);
  const [lanPort, setLanPort] = useState(() => (lanHttps?.port ? String(lanHttps.port) : "8788"));
  const [lanCfToken, setLanCfToken] = useState("");
  const [lanDomain, setLanDomain] = useState("");
  const [discoveredDomains, setDiscoveredDomains] = useState<string[]>([]);
  const [lanCfChecking, setLanCfChecking] = useState(false);
  const [lanCfStatus, setLanCfStatus] = useState<{ ok: boolean; text: string } | null>(null);
  const [lanHelperUrl, setLanHelperUrl] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState("");

  useEffect(() => {
    setSetupName((prev) => prev || defaultName);
  }, [defaultName]);

  const cleanName = setupName.trim() || defaultName || "home";
  const portSuffix = lanPort && lanPort !== "443" ? `:${lanPort}` : "";
  const previewUrl =
    lanMode === "cloudflare"
      ? `https://${cleanName}.${lanDomain.trim() || "example.com"}${portSuffix}`
      : lanMode === "dns_helper"
        ? `https://${cleanName}.lan.homestead.app${portSuffix}`
        : `https://${cleanName}.local${portSuffix}`;

  const handleCheckCf = async () => {
    if (!lanCfToken.trim()) return;
    setLanCfChecking(true);
    setLanCfStatus(null);
    try {
      const r = await api<{ domains?: string[] }>("POST", "homestead/front-door:checkToken", {
        provider: "cloudflare",
        api_token: lanCfToken.trim(),
      });
      const list = r.domains || [];
      setDiscoveredDomains(list);
      if (list.length > 0) {
        setLanDomain(list[0]);
        setLanCfStatus({ ok: true, text: `Verified — found ${list.length} domain${list.length === 1 ? "" : "s"}` });
      } else {
        setLanCfStatus({ ok: true, text: "Token verified. Enter your domain below." });
      }
    } catch (e: any) {
      setLanCfStatus({ ok: false, text: e?.message || "Could not verify token" });
    } finally {
      setLanCfChecking(false);
    }
  };

  const handleSubmit = async (ev: FormEvent) => {
    ev.preventDefault();
    setError("");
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
      toast.success("Home Wi-Fi HTTPS is active");
      await onCompleted();
    } catch (e: any) {
      setError(e?.message || String(e));
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div className="hs-panel-enter space-y-5">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <Button type="button" variant="ghost" size="sm" onClick={onBack} className="-ml-2 gap-1.5 text-muted-foreground">
          <ArrowLeft className="size-4" />
          All access options
        </Button>
        {lanOrigin && (
          <Badge variant="secondary" className="gap-1.5 font-normal">
            <Wifi className="size-3 text-primary" />
            Basic Wi-Fi ready at <span className="font-mono">{lanOrigin}</span>
          </Badge>
        )}
      </div>

      <OptionExplainer variant="lan_https" previewUrl={previewUrl} lanMode={lanMode} />

      <Card>
        <CardHeader className="pb-4">
          <CardTitle className="flex items-center gap-2 text-lg">
            <Wifi className="size-4 text-primary" />
            Set up Home Wi-Fi HTTPS
          </CardTitle>
          <CardDescription>
            Choose how your Homestead gets its local HTTPS certificate. Traffic always stays inside your Wi-Fi.
          </CardDescription>
        </CardHeader>
        <CardContent>
          <form className="space-y-5" onSubmit={handleSubmit}>
            {/* Visual 3-card certificate mode chooser */}
            <div className="space-y-2">
              <Label className="text-xs font-semibold uppercase tracking-wide text-muted-foreground">
                1. Choose certificate style
              </Label>
              <div className="grid gap-2.5 sm:grid-cols-3">
                {LAN_HTTPS_MODES.map((m) => {
                  const selected = lanMode === m.id;
                  return (
                    <button
                      key={m.id}
                      type="button"
                      onClick={() => setLanMode(m.id)}
                      className={cn(
                        "flex flex-col items-start gap-1.5 rounded-xl border p-3.5 text-left transition-all",
                        selected
                          ? "border-primary bg-accent/55 shadow-2xs ring-1 ring-primary/30"
                          : "border-border bg-card hover:border-primary/40 hover:bg-muted/30",
                      )}
                    >
                      <div className="flex w-full items-center justify-between gap-2">
                        <span className="text-xs font-semibold text-foreground">{m.title}</span>
                        {selected && <CheckCircle2 className="size-4 shrink-0 text-primary" />}
                      </div>
                      {m.badge && (
                        <Badge variant={selected ? "default" : "secondary"} className="text-[10px]">
                          {m.badge}
                        </Badge>
                      )}
                      <p className="text-[11px] leading-relaxed text-muted-foreground">{m.summary}</p>
                    </button>
                  );
                })}
              </div>
            </div>

            {/* Step 2: Fields specific to the chosen certificate mode */}
            <div className="space-y-4 rounded-xl border border-border bg-muted/20 p-4">
              <Label className="text-xs font-semibold uppercase tracking-wide text-muted-foreground">
                2. Details
              </Label>

              <div className="space-y-1.5">
                <Label htmlFor="lan-name">Short name for your Homestead</Label>
                <Input
                  id="lan-name"
                  required
                  value={setupName}
                  onChange={(e) => setSetupName(e.target.value)}
                  placeholder="home"
                />
                <p className="text-xs text-muted-foreground">
                  Lowercase letters, numbers, and hyphens (e.g. <code className="font-mono">ellis</code>).
                </p>
              </div>

              {lanMode === "cloudflare" && (
                <div className="hs-panel-enter space-y-3.5 border-t border-border pt-3.5">
                  <div className="rounded-lg border border-border bg-card p-3 text-xs text-muted-foreground">
                    Points <code className="font-mono text-foreground">{cleanName}.{lanDomain || "your-domain"}</code> directly to your computer&apos;s private Wi-Fi IP (
                    <code className="font-mono text-foreground">{lanHttps?.lan_ip || "local IP"}</code>) with Cloudflare proxying turned <strong>OFF</strong>, and gets a trusted Let&apos;s Encrypt certificate via DNS-01.
                  </div>

                  <div className="space-y-1.5">
                    <div className="flex items-center justify-between gap-2">
                      <Label htmlFor="lan-cf-token">Cloudflare API token</Label>
                      <a
                        href="https://dash.cloudflare.com/profile/api-tokens"
                        target="_blank"
                        rel="noopener noreferrer"
                        className="inline-flex items-center gap-1 text-xs font-medium text-primary hover:underline"
                      >
                        Create token (Zone → DNS → Edit)
                        <ExternalLink className="size-3" />
                      </a>
                    </div>
                    <SecretInput
                      id="lan-cf-token"
                      required
                      value={lanCfToken}
                      onChange={setLanCfToken}
                      placeholder="Paste Cloudflare API token"
                    />
                  </div>

                  <div className="flex flex-wrap items-center gap-2">
                    <Button
                      type="button"
                      variant="outline"
                      size="sm"
                      disabled={lanCfChecking || !lanCfToken.trim()}
                      onClick={handleCheckCf}
                    >
                      {lanCfChecking && <Loader2 className="mr-1.5 size-3.5 animate-spin" />}
                      Verify token &amp; load domains
                    </Button>
                    {lanCfStatus && (
                      <span
                        className={cn(
                          "text-xs font-medium",
                          lanCfStatus.ok ? "text-ok-ink" : "text-destructive",
                        )}
                      >
                        {lanCfStatus.ok ? "✓ " : ""}
                        {lanCfStatus.text}
                      </span>
                    )}
                  </div>

                  <div className="space-y-1.5">
                    <Label htmlFor="lan-domain">Domain</Label>
                    {discoveredDomains.length > 0 && (
                      <div className="flex flex-wrap gap-1.5 pb-1">
                        {discoveredDomains.map((d) => (
                          <button
                            key={d}
                            type="button"
                            onClick={() => setLanDomain(d)}
                            className={cn(
                              "rounded-full border px-2.5 py-1 font-mono text-xs transition-colors",
                              lanDomain === d
                                ? "border-primary bg-primary text-primary-foreground"
                                : "border-border bg-card hover:border-primary/50",
                            )}
                          >
                            {d}
                          </button>
                        ))}
                      </div>
                    )}
                    <Input
                      id="lan-domain"
                      required
                      autoComplete="off"
                      value={lanDomain}
                      onChange={(e) => setLanDomain(e.target.value)}
                      placeholder="example.com"
                    />
                  </div>
                </div>
              )}

              {lanMode === "dns_helper" && (
                <div className="hs-panel-enter space-y-2 border-t border-border pt-3.5">
                  <Label htmlFor="lan-helper-url">LAN DNS helper URL</Label>
                  <Input
                    id="lan-helper-url"
                    required
                    autoComplete="off"
                    value={lanHelperUrl}
                    onChange={(e) => setLanHelperUrl(e.target.value)}
                    placeholder="https://lan-dns.homestead.app"
                  />
                  <p className="text-xs text-muted-foreground">
                    Maps your private Wi-Fi IP to a wildcard hostname while keeping your private certificate key on this computer.
                  </p>
                </div>
              )}

              {lanMode === "self_signed" && (
                <p className="text-xs text-muted-foreground">
                  No accounts or tokens needed. Once turned on, you&apos;ll get a single Local CA certificate file to install on phones so Safari/Chrome trust it cleanly.
                </p>
              )}

              <Collapsible>
                <CollapsibleTrigger asChild>
                  <Button
                    type="button"
                    variant="ghost"
                    size="sm"
                    className="-ml-2 h-7 gap-1.5 px-2 text-xs text-muted-foreground"
                  >
                    <ChevronDown className="size-3.5" />
                    Advanced: Local HTTPS port ({lanPort || "8788"})
                  </Button>
                </CollapsibleTrigger>
                <CollapsibleContent className="mt-2 max-w-[200px] space-y-1.5">
                  <Label htmlFor="lan-port" className="text-xs">
                    Local HTTPS port
                  </Label>
                  <Input
                    id="lan-port"
                    type="number"
                    min={1}
                    max={65535}
                    value={lanPort}
                    onChange={(e) => setLanPort(e.target.value)}
                  />
                </CollapsibleContent>
              </Collapsible>
            </div>

            <AddressPreviewPill url={previewUrl} />

            {error && (
              <Alert variant="destructive">
                <AlertDescription>{error}</AlertDescription>
              </Alert>
            )}

            <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
              <Button type="button" variant="outline" onClick={onBack}>
                Back
              </Button>
              <Button type="submit" disabled={submitting}>
                {submitting && <Loader2 className="mr-1.5 size-4 animate-spin" />}
                Turn on Home Wi-Fi HTTPS
              </Button>
            </div>
          </form>
        </CardContent>
      </Card>
    </div>
  );
}

/* =========================================================================
 * 2. Tailscale Private Network Setup Flow
 * ========================================================================= */

export function TailscaleSetupFlow({
  ts,
  onRecheck,
  onBack,
  onCompleted,
}: {
  ts: any;
  onRecheck: () => Promise<void>;
  onBack: () => void;
  onCompleted: () => Promise<void>;
}) {
  const [rechecking, setRechecking] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState("");

  const installed = Boolean(ts?.installed);
  const running = Boolean(ts?.running);
  const originReady = Boolean(ts?.running && ts?.origin);

  const checklist = [
    {
      done: installed,
      title: "Tailscale installed on this computer",
      detail: installed ? "Detected automatically." : "Download the free Tailscale app for Mac, Windows, or Linux.",
    },
    {
      done: running,
      title: "Signed in and connected",
      detail: running
        ? "Connected to your private tailnet."
        : ts?.detail || "Open Tailscale and sign in to your family network.",
    },
    {
      done: originReady,
      title: "Private HTTPS address ready",
      detail: originReady
        ? `Ready at ${ts.origin}`
        : "Make sure MagicDNS and HTTPS certificates are enabled in Tailscale.",
    },
  ];

  return (
    <div className="hs-panel-enter space-y-5">
      <div className="flex items-center justify-between gap-2">
        <Button type="button" variant="ghost" size="sm" onClick={onBack} className="-ml-2 gap-1.5 text-muted-foreground">
          <ArrowLeft className="size-4" />
          All access options
        </Button>
        {originReady && (
          <Badge variant="default" className="gap-1">
            <Check className="size-3" />
            Ready for 1-click setup
          </Badge>
        )}
      </div>

      <OptionExplainer
        variant="tailscale"
        previewUrl={ts?.origin || "https://your-computer.tailnet.ts.net"}
      />

      <Card>
        <CardHeader className="pb-4">
          <div className="flex flex-wrap items-start justify-between gap-2">
            <div>
              <CardTitle className="flex items-center gap-2 text-lg">
                <Shield className="size-4 text-primary" />
                Turn on Tailscale HTTPS
              </CardTitle>
              <CardDescription>
                Homestead checks Tailscale on this computer and turns on private HTTPS automatically.
              </CardDescription>
            </div>
            <Button
              type="button"
              variant="outline"
              size="sm"
              disabled={rechecking}
              onClick={async () => {
                setRechecking(true);
                try {
                  await onRecheck();
                } finally {
                  setRechecking(false);
                }
              }}
              className="gap-1.5"
            >
              <RefreshCw className={cn("size-3.5", rechecking && "animate-spin")} />
              Re-check status
            </Button>
          </div>
        </CardHeader>
        <CardContent className="space-y-4">
          {/* Readiness checklist */}
          <div className="divide-y divide-border rounded-xl border border-border bg-muted/20">
            {checklist.map((item) => (
              <div key={item.title} className="flex items-start gap-3 px-4 py-3">
                {item.done ? (
                  <CheckCircle2 className="mt-0.5 size-4 shrink-0 text-ok" />
                ) : (
                  <Circle className="mt-0.5 size-4 shrink-0 text-muted-foreground/50" />
                )}
                <div className="min-w-0 space-y-0.5">
                  <p className="text-sm font-medium text-foreground">{item.title}</p>
                  <p className="text-xs text-muted-foreground">{item.detail}</p>
                </div>
              </div>
            ))}
          </div>

          {originReady && <AddressPreviewPill url={ts.origin} />}

          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}

          <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
            <Button type="button" variant="outline" onClick={onBack}>
              Back
            </Button>
            {originReady ? (
              <Button
                type="button"
                disabled={submitting}
                onClick={async () => {
                  setSubmitting(true);
                  setError("");
                  try {
                    await api("POST", "homestead/tailscale:enable", {});
                    toast.success("Tailscale HTTPS is active");
                    await onCompleted();
                  } catch (e: any) {
                    setError(e?.message || String(e));
                  } finally {
                    setSubmitting(false);
                  }
                }}
              >
                {submitting && <Loader2 className="mr-1.5 size-4 animate-spin" />}
                Turn on Tailscale HTTPS
              </Button>
            ) : (
              <Button asChild>
                <a href="https://tailscale.com/download" target="_blank" rel="noopener noreferrer">
                  Download Tailscale
                  <ExternalLink className="ml-1.5 size-3.5" />
                </a>
              </Button>
            )}
          </div>
        </CardContent>
      </Card>
    </div>
  );
}

/* =========================================================================
 * 3. Public Front Door Setup Flow (Consolidates Shared, DigitalOcean, Cloudflare)
 * ========================================================================= */

export function FrontDoorSetupFlow({
  defaultName,
  initialProvider,
  initialSharedUri,
  onBack,
  onCompleted,
}: {
  defaultName: string;
  initialProvider?: FrontDoorProviderId;
  initialSharedUri?: string;
  onBack: () => void;
  onCompleted: (navigateToRoot?: boolean) => Promise<void>;
}) {
  const [provider, setProvider] = useState<FrontDoorProviderId>(initialProvider || "digitalocean");

  useEffect(() => {
    if (initialProvider) setProvider(initialProvider);
  }, [initialProvider]);

  // Shared relay state
  const [sharedUri, setSharedUri] = useState(initialSharedUri || "");
  const [manualRelayHost, setManualRelayHost] = useState("");
  const [manualRelayFp, setManualRelayFp] = useState("");
  const [useManualRelay, setUseManualRelay] = useState(false);

  // Common name state
  const [setupName, setSetupName] = useState(defaultName);
  useEffect(() => {
    setSetupName((prev) => prev || defaultName);
  }, [defaultName]);

  // Cloud wizard state (DigitalOcean & Cloudflare)
  const [step, setStep] = useState(0); // 0: Connect, 1: Address, 2: Review
  const [apiToken, setApiToken] = useState("");
  const [tokenChecking, setTokenChecking] = useState(false);
  const [tokenStatus, setTokenStatus] = useState<{ ok: boolean; text: string } | null>(null);
  const [discoveredDomains, setDiscoveredDomains] = useState<string[]>([]);
  const [domainInput, setDomainInput] = useState("");
  const [dnsProvider, setDnsProvider] = useState<"digitalocean" | "cloudflare">("digitalocean");
  const [doCfToken, setDoCfToken] = useState("");
  const [doCfChecking, setDoCfChecking] = useState(false);
  const [doCfStatus, setDoCfStatus] = useState<{ ok: boolean; text: string } | null>(null);
  const [region, setRegion] = useState<string>(REGIONS[0].id);
  const [agreed, setAgreed] = useState(false);

  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState("");

  // Reset per-provider transient fields cleanly when switching hosting choice
  const switchProvider = (next: FrontDoorProviderId) => {
    if (next === provider) return;
    setProvider(next);
    setStep(0);
    setError("");
    setTokenStatus(null);
    setDoCfStatus(null);
    setDiscoveredDomains([]);
    setAgreed(false);
    setApiToken("");
    setDomainInput("");
  };

  // Parse shared URI for live validation & preview
  const parsedShared = useMemo(() => {
    if (useManualRelay) {
      const host = manualRelayHost.trim().split(":")[0];
      return {
        valid: Boolean(manualRelayHost.trim() && manualRelayFp.trim()),
        host: host || "front.example",
        hasFingerprint: Boolean(manualRelayFp.trim()),
      };
    }
    const raw = sharedUri.trim();
    const m = raw.match(/^homestead-relay:\/\/([^:/?#]+)(?::\d+)?/i);
    const dm = raw.match(/[?&]domain=([^&#]+)/i);
    const fpm = raw.match(/[?&]fp=([^&#]+)/i);
    const dom = dm ? decodeURIComponent(dm[1]) : m ? m[1] : "";
    return {
      valid: Boolean(m),
      host: dom || "front.example",
      hasFingerprint: Boolean(fpm),
    };
  }, [sharedUri, useManualRelay, manualRelayHost, manualRelayFp]);

  const cleanName = setupName.trim() || defaultName || "home";
  const previewUrl =
    provider === "shared"
      ? `https://${cleanName}.${parsedShared.host}`
      : `https://${cleanName}.${domainInput.trim() || "example.com"}`;

  const handleCheckToken = async (targetProvider: "digitalocean" | "cloudflare", token: string, forDoDns = false) => {
    if (!token.trim()) return;
    if (forDoDns) {
      setDoCfChecking(true);
      setDoCfStatus(null);
    } else {
      setTokenChecking(true);
      setTokenStatus(null);
    }
    try {
      const r = await api<{ domains?: string[] }>("POST", "homestead/front-door:checkToken", {
        provider: targetProvider,
        api_token: token.trim(),
      });
      const domains = r.domains || [];
      if (domains.length > 0) {
        setDiscoveredDomains(domains);
        setDomainInput((prev) => prev || domains[0]);
      }
      const msg = domains.length
        ? `Verified — found ${domains.length} domain${domains.length === 1 ? "" : "s"}`
        : "Verified — enter your domain on the next step";
      if (forDoDns) setDoCfStatus({ ok: true, text: msg });
      else setTokenStatus({ ok: true, text: msg });
    } catch (e: any) {
      const msg = e?.message || "Could not verify token";
      if (forDoDns) setDoCfStatus({ ok: false, text: msg });
      else setTokenStatus({ ok: false, text: msg });
    } finally {
      if (forDoDns) setDoCfChecking(false);
      else setTokenChecking(false);
    }
  };

  const submitShared = async (ev: FormEvent) => {
    ev.preventDefault();
    setError("");
    setSubmitting(true);
    try {
      if (useManualRelay) {
        await api("PATCH", "homestead", {
          remote_access: "relay",
          front_door: {
            relay: manualRelayHost.trim(),
            name: setupName.trim(),
            fingerprint: manualRelayFp.trim(),
          },
        });
        toast.success("Front door connected");
        await onCompleted(true);
      } else {
        await api("POST", "homestead/front-door:setUp", {
          provider: "shared",
          connect_uri: sharedUri.trim(),
          name: setupName.trim(),
        });
        await onCompleted(true);
      }
    } catch (e: any) {
      setError(e?.message || String(e));
    } finally {
      setSubmitting(false);
    }
  };

  const submitCloud = async (ev: FormEvent) => {
    ev.preventDefault();
    setError("");
    setSubmitting(true);
    try {
      const body: Record<string, unknown> = {
        provider,
        api_token: apiToken.trim(),
        domain: domainInput.trim(),
        name: setupName.trim(),
      };
      if (provider === "digitalocean") {
        body.dns = dnsProvider;
        body.region = region;
        if (dnsProvider === "cloudflare") body.cloudflare_api_token = doCfToken.trim();
      }
      await api("POST", "homestead/front-door:setUp", body);
      await onCompleted(false);
    } catch (e: any) {
      setError(e?.message || String(e));
    } finally {
      setSubmitting(false);
    }
  };

  const canAdvanceStep0 =
    Boolean(apiToken.trim()) &&
    (provider !== "digitalocean" || dnsProvider !== "cloudflare" || Boolean(doCfToken.trim()));
  const canAdvanceStep1 = Boolean(domainInput.trim() && setupName.trim());

  const selectedRegion = REGIONS.find((r) => r.id === region) || REGIONS[0];

  return (
    <div className="hs-panel-enter space-y-5">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <Button type="button" variant="ghost" size="sm" onClick={onBack} className="-ml-2 gap-1.5 text-muted-foreground">
          <ArrowLeft className="size-4" />
          All access options
        </Button>
        <span className="text-xs text-muted-foreground">
          Step 1: Compare how your front door is hosted
        </span>
      </div>

      {/* Consolidated 3-way front-door hosting switcher */}
      <div className="space-y-2">
        <div className="grid gap-2.5 sm:grid-cols-3">
          {FRONT_DOOR_PROVIDERS.map((p) => {
            const active = provider === p.id;
            const Icon = p.id === "shared" ? Link2 : p.id === "digitalocean" ? Server : Globe;
            const isWarn = p.privacyLevel === "edge";
            return (
              <button
                key={p.id}
                type="button"
                onClick={() => switchProvider(p.id)}
                className={cn(
                  "flex flex-col items-start gap-2 rounded-xl border p-3.5 text-left transition-all",
                  active && !isWarn && "border-primary bg-accent/55 shadow-2xs ring-1 ring-primary/30",
                  active && isWarn && "border-warn-ink/60 bg-warn-soft/45 shadow-2xs ring-1 ring-warn-ink/30",
                  !active && "border-border bg-card hover:border-primary/40 hover:bg-muted/30",
                )}
              >
                <div className="flex w-full items-center justify-between gap-2">
                  <div className="flex items-center gap-2 font-semibold text-sm text-foreground">
                    <Icon className={cn("size-4 shrink-0", isWarn ? "text-warn-ink" : "text-primary")} />
                    <span>{p.title}</span>
                  </div>
                  {active && (
                    <CheckCircle2 className={cn("size-4 shrink-0", isWarn ? "text-warn-ink" : "text-primary")} />
                  )}
                </div>

                <p className="text-xs leading-relaxed text-muted-foreground">{p.tagline}</p>

                <div className="mt-auto flex flex-wrap items-center gap-1.5 pt-1">
                  <Badge variant="outline" className="bg-card/80 text-[10px] font-medium">
                    {p.cost}
                  </Badge>
                  <span
                    className={cn(
                      "inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-[10px] font-medium",
                      isWarn ? "bg-warn-soft text-warn-ink" : "bg-ok-soft text-ok-ink",
                    )}
                  >
                    {isWarn ? <AlertTriangle className="size-2.5" /> : <Lock className="size-2.5" />}
                    {p.privacyShort}
                  </span>
                </div>
              </button>
            );
          })}
        </div>
      </div>

      {/* Animated diagram & plain-English explainer that updates live as you switch! */}
      <OptionExplainer variant={provider} previewUrl={previewUrl} />

      {/* =================================================================
          Shared front door clean 2-part form
         ================================================================= */}
      {provider === "shared" && (
        <Card className="hs-panel-enter">
          <CardHeader className="pb-4">
            <CardTitle className="flex items-center gap-2 text-lg">
              <Link2 className="size-4 text-primary" />
              Connect to a friend&apos;s front door
            </CardTitle>
            <CardDescription>
              Paste the link they shared with you and pick your Homestead&apos;s address name.
            </CardDescription>
          </CardHeader>
          <CardContent>
            <form className="space-y-4" onSubmit={submitShared}>
              {!useManualRelay ? (
                <div className="space-y-1.5">
                  <Label htmlFor="shared-uri">1. Front door link</Label>
                  <Input
                    id="shared-uri"
                    required
                    autoComplete="off"
                    value={sharedUri}
                    onChange={(e) => setSharedUri(e.target.value)}
                    placeholder="homestead-relay://front.example:7835?fp=…"
                    className="font-mono text-xs"
                  />
                  {sharedUri.trim() ? (
                    parsedShared.valid ? (
                      <p className="flex items-center gap-1.5 text-xs font-medium text-ok-ink">
                        <CheckCircle2 className="size-3.5" />
                        Valid link for <span className="font-mono">{parsedShared.host}</span>
                        {parsedShared.hasFingerprint ? " (certificate pinned)" : ""}
                      </p>
                    ) : (
                      <p className="text-xs text-muted-foreground">
                        Links start with <code className="font-mono">homestead-relay://</code>.
                      </p>
                    )
                  ) : (
                    <p className="text-xs text-muted-foreground">
                      Ask whoever runs the front door for their <code className="font-mono">homestead-relay://…</code> link.
                    </p>
                  )}
                </div>
              ) : (
                <div className="space-y-3 rounded-xl border border-border bg-muted/20 p-3.5">
                  <div className="space-y-1.5">
                    <Label htmlFor="manual-relay-host">Relay address (host:port)</Label>
                    <Input
                      id="manual-relay-host"
                      required
                      autoComplete="off"
                      value={manualRelayHost}
                      onChange={(e) => setManualRelayHost(e.target.value)}
                      placeholder="front.example:7835"
                      className="font-mono text-xs"
                    />
                  </div>
                  <div className="space-y-1.5">
                    <Label htmlFor="manual-relay-fp">Certificate fingerprint (SHA-256)</Label>
                    <Input
                      id="manual-relay-fp"
                      required
                      autoComplete="off"
                      value={manualRelayFp}
                      onChange={(e) => setManualRelayFp(e.target.value)}
                      placeholder="64-character SHA-256 printed by homestead-relay"
                      className="font-mono text-xs"
                    />
                  </div>
                </div>
              )}

              <button
                type="button"
                onClick={() => setUseManualRelay((v) => !v)}
                className="text-xs font-medium text-muted-foreground underline underline-offset-4 hover:text-foreground"
              >
                {useManualRelay
                  ? "Use a homestead-relay:// link instead"
                  : "Have a host:port and fingerprint instead of a link?"}
              </button>

              <div className="space-y-1.5">
                <Label htmlFor="shared-name">2. Choose your Homestead&apos;s name</Label>
                <Input
                  id="shared-name"
                  required
                  value={setupName}
                  onChange={(e) => setSetupName(e.target.value)}
                  placeholder="ellis"
                />
                <p className="text-xs text-muted-foreground">
                  Lowercase letters, digits, and hyphens.
                </p>
              </div>

              <AddressPreviewPill url={previewUrl} />

              {error && (
                <Alert variant="destructive">
                  <AlertDescription>{error}</AlertDescription>
                </Alert>
              )}

              <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
                <Button type="button" variant="outline" onClick={onBack}>
                  Back
                </Button>
                <Button type="submit" disabled={submitting}>
                  {submitting && <Loader2 className="mr-1.5 size-4 animate-spin" />}
                  Connect front door
                </Button>
              </div>
            </form>
          </CardContent>
        </Card>
      )}

      {/* =================================================================
          DigitalOcean / Cloudflare Clean 3-Step Guided Wizard
         ================================================================= */}
      {(provider === "digitalocean" || provider === "cloudflare") && (
        <Card className="hs-panel-enter">
          <CardHeader className="space-y-3 pb-4">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <CardTitle className="flex items-center gap-2 text-lg">
                {provider === "digitalocean" ? (
                  <Server className="size-4 text-primary" />
                ) : (
                  <Globe className="size-4 text-warn-ink" />
                )}
                {provider === "digitalocean"
                  ? "Set up your DigitalOcean server"
                  : "Set up Cloudflare Tunnel"}
              </CardTitle>
              <span className="text-xs text-muted-foreground">Step {step + 1} of 3</span>
            </div>

            <StepIndicator
              steps={[
                provider === "digitalocean" ? "Connect DigitalOcean" : "Connect Cloudflare",
                provider === "digitalocean" ? "Address & location" : "Choose address",
                "Review & launch",
              ]}
              current={step}
              onJump={(idx) => setStep(idx)}
            />
          </CardHeader>

          <CardContent>
            <form onSubmit={submitCloud} className="space-y-5">
              {/* STEP 1: Connect API Token */}
              {step === 0 && (
                <div className="hs-panel-enter space-y-4">
                  {/* Compact guided token creation instructions */}
                  <div className="rounded-xl border border-border bg-muted/30 p-3.5 text-xs">
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <strong className="flex items-center gap-1.5 text-foreground">
                        <KeyRound className="size-3.5 text-primary" />
                        {provider === "digitalocean"
                          ? "How to get your DigitalOcean token"
                          : "How to create your Cloudflare token (3 steps)"}
                      </strong>
                      <a
                        href={
                          provider === "digitalocean"
                            ? "https://cloud.digitalocean.com/account/api/tokens"
                            : "https://dash.cloudflare.com/profile/api-tokens"
                        }
                        target="_blank"
                        rel="noopener noreferrer"
                        className="inline-flex items-center gap-1 font-medium text-primary hover:underline"
                      >
                        Open {provider === "digitalocean" ? "DigitalOcean" : "Cloudflare"} Tokens
                        <ExternalLink className="size-3" />
                      </a>
                    </div>
                    {provider === "digitalocean" ? (
                      <ol className="mt-2 list-decimal space-y-1 pl-4 text-muted-foreground">
                        <li>Open DigitalOcean API Tokens and click <strong>Generate New Token</strong>.</li>
                        <li>Grant permission to create/delete <strong>Droplets</strong> and <strong>DNS records</strong>.</li>
                        <li>Copy the token and paste it below.</li>
                      </ol>
                    ) : (
                      <ol className="mt-2 list-decimal space-y-1 pl-4 text-muted-foreground">
                        <li>Click <strong>Create Token → Create Custom Token</strong>.</li>
                        <li className="flex flex-wrap items-center gap-1.5">
                          <span>Add two permissions:</span>
                          <code className="rounded bg-card px-1.5 py-0.5 font-mono text-[11px] text-foreground">
                            Zone → DNS → Edit
                          </code>
                          <span>and</span>
                          <code className="rounded bg-card px-1.5 py-0.5 font-mono text-[11px] text-foreground">
                            Account → Cloudflare Tunnel → Edit
                          </code>
                        </li>
                        <li>Create the token, copy it, and paste it below.</li>
                      </ol>
                    )}
                  </div>

                  <div className="space-y-1.5">
                    <Label htmlFor="fd-api-token">
                      {provider === "digitalocean" ? "DigitalOcean API token" : "Cloudflare API token"}
                    </Label>
                    <SecretInput
                      id="fd-api-token"
                      required
                      value={apiToken}
                      onChange={setApiToken}
                      placeholder={provider === "digitalocean" ? "dop_v1_…" : "Paste your Cloudflare API token"}
                    />
                  </div>

                  <div className="flex flex-wrap items-center gap-2.5">
                    <Button
                      type="button"
                      variant="outline"
                      size="sm"
                      disabled={tokenChecking || !apiToken.trim()}
                      onClick={() => handleCheckToken(provider, apiToken, false)}
                    >
                      {tokenChecking && <Loader2 className="mr-1.5 size-3.5 animate-spin" />}
                      Verify token &amp; find domains
                    </Button>
                    {tokenStatus && (
                      <span
                        className={cn(
                          "text-xs font-medium",
                          tokenStatus.ok ? "text-ok-ink" : "text-destructive",
                        )}
                      >
                        {tokenStatus.ok ? "✓ " : ""}
                        {tokenStatus.text}
                      </span>
                    )}
                  </div>

                  {/* DigitalOcean DNS host choice */}
                  {provider === "digitalocean" && (
                    <div className="space-y-3 border-t border-border pt-4">
                      <div className="space-y-1.5">
                        <Label>Where is your domain&apos;s DNS managed?</Label>
                        <div className="grid gap-2 sm:grid-cols-2">
                          {(
                            [
                              {
                                id: "digitalocean",
                                title: "DigitalOcean DNS",
                                sub: "Uses the same DigitalOcean token above.",
                              },
                              {
                                id: "cloudflare",
                                title: "Cloudflare (DNS-only)",
                                sub: "DNS records only — Cloudflare won't see your traffic.",
                              },
                            ] as const
                          ).map((opt) => (
                            <button
                              key={opt.id}
                              type="button"
                              onClick={() => setDnsProvider(opt.id)}
                              className={cn(
                                "flex flex-col items-start gap-0.5 rounded-lg border p-3 text-left text-xs transition-colors",
                                dnsProvider === opt.id
                                  ? "border-primary bg-accent/50"
                                  : "border-border bg-card hover:border-primary/40",
                              )}
                            >
                              <span className="font-semibold text-foreground">{opt.title}</span>
                              <span className="text-muted-foreground">{opt.sub}</span>
                            </button>
                          ))}
                        </div>
                      </div>

                      {dnsProvider === "cloudflare" && (
                        <div className="hs-panel-enter space-y-2.5 rounded-xl border border-border bg-muted/25 p-3.5">
                          <div className="flex items-center justify-between gap-2">
                            <Label htmlFor="do-cf-token">Cloudflare DNS token (Zone → DNS → Edit)</Label>
                            <a
                              href="https://dash.cloudflare.com/profile/api-tokens"
                              target="_blank"
                              rel="noopener noreferrer"
                              className="inline-flex items-center gap-1 text-xs font-medium text-primary hover:underline"
                            >
                              Create token
                              <ExternalLink className="size-3" />
                            </a>
                          </div>
                          <SecretInput
                            id="do-cf-token"
                            required
                            value={doCfToken}
                            onChange={setDoCfToken}
                            placeholder="Paste Cloudflare DNS-only token"
                          />
                          <div className="flex flex-wrap items-center gap-2">
                            <Button
                              type="button"
                              variant="outline"
                              size="sm"
                              disabled={doCfChecking || !doCfToken.trim()}
                              onClick={() => handleCheckToken("cloudflare", doCfToken, true)}
                            >
                              {doCfChecking && <Loader2 className="mr-1.5 size-3.5 animate-spin" />}
                              Verify Cloudflare token
                            </Button>
                            {doCfStatus && (
                              <span
                                className={cn(
                                  "text-xs font-medium",
                                  doCfStatus.ok ? "text-ok-ink" : "text-destructive",
                                )}
                              >
                                {doCfStatus.ok ? "✓ " : ""}
                                {doCfStatus.text}
                              </span>
                            )}
                          </div>
                        </div>
                      )}
                    </div>
                  )}

                  <div className="flex flex-wrap items-center justify-between gap-2 pt-2">
                    <Button type="button" variant="outline" onClick={onBack}>
                      Back
                    </Button>
                    <Button
                      type="button"
                      disabled={!canAdvanceStep0}
                      onClick={() => {
                        setError("");
                        setStep(1);
                      }}
                      className="gap-1.5"
                    >
                      Continue to address
                      <ArrowRight className="size-4" />
                    </Button>
                  </div>
                </div>
              )}

              {/* STEP 2: Pick Domain, Name & Region */}
              {step === 1 && (
                <div className="hs-panel-enter space-y-4">
                  <div className="space-y-1.5">
                    <Label htmlFor="fd-domain">Your domain name</Label>
                    {discoveredDomains.length > 0 && (
                      <div className="flex flex-wrap gap-1.5 pb-1">
                        {discoveredDomains.map((d) => (
                          <button
                            key={d}
                            type="button"
                            onClick={() => setDomainInput(d)}
                            className={cn(
                              "rounded-full border px-3 py-1 font-mono text-xs transition-colors",
                              domainInput === d
                                ? "border-primary bg-primary text-primary-foreground"
                                : "border-border bg-card hover:border-primary/50",
                            )}
                          >
                            {d}
                          </button>
                        ))}
                      </div>
                    )}
                    <Input
                      id="fd-domain"
                      required
                      autoComplete="off"
                      value={domainInput}
                      onChange={(e) => setDomainInput(e.target.value)}
                      placeholder="example.com"
                    />
                    <p className="text-xs text-muted-foreground">
                      {provider === "cloudflare"
                        ? "Must be an active domain in your Cloudflare account."
                        : dnsProvider === "cloudflare"
                          ? "Managed in your Cloudflare DNS account (DNS-only, unproxied)."
                          : "Must be added under Networking → Domains in DigitalOcean."}
                    </p>
                  </div>

                  <div className="space-y-1.5">
                    <Label htmlFor="fd-setup-name">Your Homestead&apos;s short name</Label>
                    <Input
                      id="fd-setup-name"
                      required
                      value={setupName}
                      onChange={(e) => setSetupName(e.target.value)}
                      placeholder="ellis"
                    />
                    <p className="text-xs text-muted-foreground">
                      Lowercase letters, digits, and hyphens.
                    </p>
                  </div>

                  <AddressPreviewPill url={previewUrl} warn={provider === "cloudflare"} />

                  {provider === "digitalocean" && (
                    <div className="space-y-2 pt-1">
                      <Label>Server location (pick nearest your family)</Label>
                      <div className="grid gap-2 sm:grid-cols-3 lg:grid-cols-5">
                        {REGIONS.map((r) => {
                          const active = region === r.id;
                          return (
                            <button
                              key={r.id}
                              type="button"
                              onClick={() => setRegion(r.id)}
                              className={cn(
                                "flex flex-col items-start rounded-lg border px-3 py-2 text-left transition-colors",
                                active
                                  ? "border-primary bg-accent/60 text-foreground"
                                  : "border-border bg-card hover:border-primary/40",
                              )}
                            >
                              <span className="text-xs font-semibold">{r.label}</span>
                              <span className="text-[11px] text-muted-foreground">{r.area}</span>
                            </button>
                          );
                        })}
                      </div>
                    </div>
                  )}

                  <div className="flex flex-wrap items-center justify-between gap-2 pt-2">
                    <Button type="button" variant="outline" onClick={() => setStep(0)}>
                      Back
                    </Button>
                    <Button
                      type="button"
                      disabled={!canAdvanceStep1}
                      onClick={() => {
                        setError("");
                        setStep(2);
                      }}
                      className="gap-1.5"
                    >
                      Review setup
                      <ArrowRight className="size-4" />
                    </Button>
                  </div>
                </div>
              )}

              {/* STEP 3: Review & Launch */}
              {step === 2 && (
                <div className="hs-panel-enter space-y-4">
                  <div className="divide-y divide-border rounded-xl border border-border bg-muted/20 text-sm">
                    <div className="flex flex-wrap items-center justify-between gap-2 px-4 py-3">
                      <span className="text-xs text-muted-foreground">Web address</span>
                      <span className="font-mono text-xs font-semibold text-foreground">{previewUrl}</span>
                    </div>
                    <div className="flex flex-wrap items-center justify-between gap-2 px-4 py-3">
                      <span className="text-xs text-muted-foreground">Hosting</span>
                      <span className="text-xs font-medium text-foreground">
                        {provider === "digitalocean"
                          ? `DigitalOcean (${selectedRegion.label}) · DNS via ${dnsProvider === "cloudflare" ? "Cloudflare DNS-only" : "DigitalOcean"}`
                          : "Cloudflare Tunnel (no server)"}
                      </span>
                    </div>
                    <div className="flex flex-wrap items-center justify-between gap-2 px-4 py-3">
                      <span className="text-xs text-muted-foreground">Privacy</span>
                      {provider === "digitalocean" ? (
                        <span className="inline-flex items-center gap-1 text-xs font-semibold text-ok-ink">
                          <ShieldCheck className="size-3.5" />
                          End-to-end encrypted + CAA certificate lock
                        </span>
                      ) : (
                        <span className="inline-flex items-center gap-1 text-xs font-semibold text-warn-ink">
                          <AlertTriangle className="size-3.5" />
                          Cloudflare decrypts traffic at its edge
                        </span>
                      )}
                    </div>
                    <div className="flex flex-wrap items-center justify-between gap-2 px-4 py-3">
                      <span className="text-xs text-muted-foreground">Estimated cost</span>
                      <span className="text-xs font-medium text-foreground">
                        {provider === "digitalocean" ? "~$4/month (500 GB transfer included)" : "Free"}
                      </span>
                    </div>
                  </div>

                  {provider === "cloudflare" && (
                    <div className="flex items-start gap-2.5 rounded-xl border border-warn-ink/35 bg-warn-soft/45 p-3.5 text-xs text-warn-ink">
                      <AlertTriangle className="mt-0.5 size-4 shrink-0" />
                      <p>
                        <strong>Privacy reminder:</strong> Cloudflare terminates HTTPS at its edge, meaning Cloudflare can read requests and photos passing through your front door. If you want end-to-end encryption instead, switch to <strong>Your own server</strong> above.
                      </p>
                    </div>
                  )}

                  <label className="flex cursor-pointer items-start gap-2.5 rounded-lg border border-border bg-card p-3.5 text-sm">
                    <input
                      type="checkbox"
                      required
                      checked={agreed}
                      onChange={(e) => setAgreed(e.target.checked)}
                      className="mt-0.5 size-4 rounded border-input accent-primary"
                    />
                    <span className="text-xs leading-relaxed text-foreground">
                      {provider === "digitalocean"
                        ? "I understand Homestead will create a small DigitalOcean server (~$4/month on my DigitalOcean bill) and configure DNS records automatically."
                        : "I understand Cloudflare can see everything that passes through the front door."}
                    </span>
                  </label>

                  {error && (
                    <Alert variant="destructive">
                      <AlertDescription>{error}</AlertDescription>
                    </Alert>
                  )}

                  <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
                    <Button type="button" variant="outline" onClick={() => setStep(1)}>
                      Back
                    </Button>
                    <Button type="submit" disabled={submitting || !agreed}>
                      {submitting && <Loader2 className="mr-1.5 size-4 animate-spin" />}
                      {provider === "digitalocean" ? "Create my front door" : "Set up Cloudflare Tunnel"}
                    </Button>
                  </div>
                </div>
              )}
            </form>
          </CardContent>
        </Card>
      )}
    </div>
  );
}
