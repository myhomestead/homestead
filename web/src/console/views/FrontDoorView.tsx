import { useCallback, useEffect, useState, type FormEvent } from "react";
import {
  CheckCircle2,
  Cloud,
  Copy,
  ExternalLink,
  Loader2,
  Lock,
  Shield,
  Terminal,
  Trash2,
  Wifi,
} from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { idFromName } from "@/lib/format";
import { useHomestead } from "../context/HomesteadContext";
import { PageHeader } from "@/components/shared/page-header";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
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
import { Skeleton } from "@/components/ui/skeleton";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";

async function copyText(text: string, label = "Copied to clipboard") {
  try {
    await navigator.clipboard.writeText(text);
    toast.success(label);
  } catch {
    window.prompt("Copy this:", text);
  }
}

export function FrontDoorView({ query: _query }: { query?: string }) {
  const { homestead, refreshHomestead } = useHomestead();
  const [loading, setLoading] = useState(true);
  const [fd, setFd] = useState<any>(null);
  const [ts, setTs] = useState<any>(null);

  // Shared name + E2E Relay state
  const [name, setName] = useState("");
  const [relayUri, setRelayUri] = useState("");

  // Cloudflare guided flow state
  const [cfToken, setCfToken] = useState("");
  const [checkingToken, setCheckingToken] = useState(false);
  const [zones, setZones] = useState<string[]>([]);
  const [domain, setDomain] = useState("");

  const [settingUp, setSettingUp] = useState(false);
  const [removing, setRemoving] = useState(false);
  const [testing, setTesting] = useState(false);
  const [tsBusy, setTsBusy] = useState(false);

  const load = useCallback(async () => {
    const [fdRes, tsRes] = await Promise.all([
      api<any>("GET", "homestead/front-door").catch(() => ({})),
      api<any>("GET", "homestead/tailscale").catch(() => null),
    ]);
    setFd(fdRes || {});
    setTs(tsRes);
    setLoading(false);
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  useEffect(() => {
    if (!name && homestead?.display_name) {
      setName(idFromName(String(homestead.display_name)) || "home");
    }
  }, [homestead?.display_name, name]);

  // Poll job while Front Door setup is running
  useEffect(() => {
    if (fd?.job?.state !== "running") return;
    const timer = window.setInterval(async () => {
      const next = await api<any>("GET", "homestead/front-door").catch(() => null);
      if (next) {
        setFd(next);
        if (next.job?.state === "done") {
          setSettingUp(false);
          toast.success("Front door is ready");
          await refreshHomestead();
        } else if (next.job?.state === "failed") {
          setSettingUp(false);
          toast.error(next.job?.error || "Front door setup failed");
        }
      }
    }, 1500);
    return () => window.clearInterval(timer);
  }, [fd?.job?.state, refreshHomestead]);

  const checkCloudflareToken = async () => {
    const token = cfToken.trim();
    if (!token) return;
    setCheckingToken(true);
    try {
      const res = await api<{ domains?: string[] }>("POST", "homestead/front-door:listZones", {
        provider: "cloudflare",
        api_token: token,
      });
      const found = res.domains || [];
      setZones(found);
      if (found.length > 0 && !domain) setDomain(found[0]);
      if (found.length === 0) {
        toast.message("Token valid, but no active domains were found in this Cloudflare account");
      } else {
        toast.success(`Found ${found.length} ${found.length === 1 ? "domain" : "domains"} in Cloudflare`);
      }
    } catch (err: any) {
      toast.error(err?.message || "Could not verify Cloudflare token");
    } finally {
      setCheckingToken(false);
    }
  };

  const setupRelay = async (e: FormEvent) => {
    e.preventDefault();
    if (!relayUri.trim() || !name.trim()) {
      toast.error("Paste your relay link and choose a Homestead name.");
      return;
    }
    setSettingUp(true);
    try {
      await api("POST", "homestead/front-door:setUp", {
        provider: "shared",
        connect_uri: relayUri.trim(),
        name: name.trim().toLowerCase(),
      });
      await load();
    } catch (err: any) {
      setSettingUp(false);
      toast.error(err?.message || "Could not connect to relay");
    }
  };

  const setupCloudflare = async (e: FormEvent) => {
    e.preventDefault();
    if (!cfToken.trim() || !domain.trim() || !name.trim()) {
      toast.error("Paste your Cloudflare token, choose a domain, and enter a name.");
      return;
    }
    setSettingUp(true);
    try {
      await api("POST", "homestead/front-door:setUp", {
        provider: "cloudflare",
        api_token: cfToken.trim(),
        domain: domain.trim(),
        name: name.trim().toLowerCase(),
      });
      await load();
    } catch (err: any) {
      setSettingUp(false);
      toast.error(err?.message || "Could not start Cloudflare Tunnel setup");
    }
  };

  const testFrontDoor = async () => {
    setTesting(true);
    try {
      const res = await api<{ ok?: boolean; detail?: string }>("POST", "homestead/front-door:test", {});
      if (res.ok) {
        toast.success(res.detail || "Front door is reachable over HTTPS");
      } else {
        toast.error(res.detail || "Front door check did not pass yet");
      }
      await load();
    } catch (err: any) {
      toast.error(err?.message || "Could not test front door");
    } finally {
      setTesting(false);
    }
  };

  const removeFrontDoor = async () => {
    setRemoving(true);
    try {
      await api("POST", "homestead/front-door:remove", {});
      toast.success("Front door removed");
      await refreshHomestead();
      await load();
    } catch (err: any) {
      toast.error(err?.message || "Could not remove front door");
    } finally {
      setRemoving(false);
    }
  };

  const toggleTailscale = async (enable: boolean) => {
    setTsBusy(true);
    try {
      await api("POST", enable ? "homestead/tailscale:enable" : "homestead/tailscale:disable", {});
      toast.success(enable ? "Tailscale remote access enabled" : "Tailscale remote access disabled");
      await refreshHomestead();
      await load();
    } catch (err: any) {
      toast.error(err?.message || "Could not update Tailscale");
    } finally {
      setTsBusy(false);
    }
  };

  if (loading) {
    return (
      <div className="space-y-4">
        <Skeleton className="h-10 w-64" />
        <Skeleton className="h-44 w-full rounded-xl" />
      </div>
    );
  }

  const hasFrontDoor = Boolean(fd?.configured || fd?.origin);
  const isRelay = hasFrontDoor && fd?.kind === "relay";
  const isCloudflare = hasFrontDoor && fd?.kind === "cloudflare";
  const tailscaleEnabled = Boolean(ts?.enabled);
  const currentMode = isRelay
    ? "E2E Encrypted Relay"
    : isCloudflare
      ? "Cloudflare Tunnel Front Door"
      : tailscaleEnabled
        ? "Tailscale Private Mesh"
        : "At Home Only (Home Wi-Fi)";

  return (
    <div className="space-y-6">
      <PageHeader
        title="Remote Access"
        description="Stay on Home Wi-Fi, connect via an end-to-end encrypted Relay to easily share apps with extended family, or use Cloudflare Tunnel or Tailscale."
      />

      <Card className="border-primary/25 bg-accent/30">
        <CardContent className="flex flex-wrap items-center justify-between gap-3 py-4">
          <div className="space-y-0.5">
            <div className="flex items-center gap-2 text-sm font-semibold text-foreground">
              <CheckCircle2 className="size-4 text-emerald-600" />
              <span>Current mode: {currentMode}</span>
            </div>
            <p className="text-xs text-muted-foreground">
              Active address: <code>{fd?.active_origin || window.location.origin}</code>
            </p>
          </div>
          <Button
            type="button"
            size="sm"
            variant="outline"
            onClick={() => copyText(fd?.active_origin || window.location.origin, "Address copied")}
          >
            <Copy className="mr-1.5 size-3.5" />
            Copy address
          </Button>
        </CardContent>
      </Card>

      <div className="grid gap-4 sm:grid-cols-2">
        {/* Card 1: At Home Only */}
        <Card>
          <CardHeader className="pb-2">
            <div className="flex items-center justify-between">
              <Wifi className="size-5 text-primary" />
              {!hasFrontDoor && !tailscaleEnabled && <Badge>Active</Badge>}
            </div>
            <CardTitle className="pt-2 text-base">At Home Only</CardTitle>
            <CardDescription className="text-xs">
              <strong>Best for local-only use.</strong> Zero internet exposure — family phones
              connect automatically on home Wi-Fi via QR code or 6-digit pairing.
            </CardDescription>
          </CardHeader>
          <CardContent className="text-xs text-muted-foreground">
            Works immediately with local AI tools (Claude Code, Claude Desktop, Cursor) and the CLI.
          </CardContent>
        </Card>

        {/* Card 2: E2E Encrypted Relay */}
        <Card>
          <CardHeader className="pb-2">
            <div className="flex items-center justify-between">
              <Lock className="size-5 text-primary" />
              {isRelay && <Badge>Active</Badge>}
            </div>
            <CardTitle className="pt-2 text-base">E2E Encrypted Relay</CardTitle>
            <CardDescription className="text-xs">
              <strong>Best for sharing with extended family privately.</strong> TLS terminates on
              your home computer so the relay sees only ciphertext — paired with sandboxed guest
              surfaces, no VPN required.
            </CardDescription>
          </CardHeader>
          <CardContent className="text-xs text-muted-foreground">
            Connect to a shared or self-hosted <code>homestead-relay</code> with one link.
          </CardContent>
        </Card>

        {/* Card 3: Cloudflare Tunnel */}
        <Card>
          <CardHeader className="pb-2">
            <div className="flex items-center justify-between">
              <Cloud className="size-5 text-primary" />
              {isCloudflare && <Badge>Active</Badge>}
            </div>
            <CardTitle className="pt-2 text-base">Cloudflare Tunnel</CardTitle>
            <CardDescription className="text-xs">
              <strong>Best for your own domain &amp; cloud AI.</strong> Free public HTTPS with
              automatic per-app DNS via <code>cloudflared</code> — unlocks phones without VPNs,
              guest invites, and <code>claude.ai</code> / <code>chatgpt.com</code> MCP.
            </CardDescription>
          </CardHeader>
          <CardContent className="text-xs text-muted-foreground">
            Privacy note: Cloudflare terminates TLS at its edge, so Cloudflare can see traffic
            passing through the tunnel.
          </CardContent>
        </Card>

        {/* Card 4: Tailscale */}
        <Card>
          <CardHeader className="pb-2">
            <div className="flex items-center justify-between">
              <Shield className="size-5 text-primary" />
              {tailscaleEnabled && <Badge>Active</Badge>}
            </div>
            <CardTitle className="pt-2 text-base">Tailscale (Private Mesh)</CardTitle>
            <CardDescription className="text-xs">
              <strong>Best for just your own devices.</strong> End-to-end encrypted private network
              for your phones and laptops — zero third-party TLS termination and no public URL.
            </CardDescription>
          </CardHeader>
          <CardContent className="space-y-3 text-xs">
            {ts?.available ? (
              <>
                {ts.url && (
                  <p className="font-mono text-[11px] text-foreground break-all">{ts.url}</p>
                )}
                <Button
                  type="button"
                  size="sm"
                  variant={tailscaleEnabled ? "outline" : "default"}
                  disabled={tsBusy}
                  onClick={() => toggleTailscale(!tailscaleEnabled)}
                >
                  {tsBusy
                    ? "Updating…"
                    : tailscaleEnabled
                      ? "Disable Tailscale"
                      : "Enable Tailscale (1-click)"}
                </Button>
              </>
            ) : (
              <p className="text-muted-foreground">
                Install and sign into{" "}
                <a
                  href="https://tailscale.com/download"
                  target="_blank"
                  rel="noreferrer"
                  className="text-primary underline"
                >
                  Tailscale
                </a>{" "}
                on this computer to enable 1-click private remote access.
              </p>
            )}
          </CardContent>
        </Card>
      </div>

      {/* Front Door Active Status or Setup */}
      <Card>
        <CardHeader>
          <CardTitle className="text-base">
            {hasFrontDoor
              ? isRelay
                ? "E2E Encrypted Relay"
                : "Cloudflare Tunnel Front Door"
              : "Open a Public Front Door"}
          </CardTitle>
          <CardDescription>
            {hasFrontDoor
              ? "Your Homestead is reachable over HTTPS for family phones, extended-family invites, and cloud AI."
              : "Choose an end-to-end encrypted Relay (zero-knowledge TLS on your home machine) or Cloudflare Tunnel on your own domain."}
          </CardDescription>
        </CardHeader>
        <CardContent className="space-y-4">
          {hasFrontDoor ? (
            <div className="space-y-3 rounded-xl border border-border bg-muted/20 p-4">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div>
                  <div className="text-sm font-medium text-foreground">
                    Front door address: <code>{fd.origin}</code>
                  </div>
                  <p className="text-xs text-muted-foreground">
                    Type: <strong>{isRelay ? "E2E Encrypted Relay" : "Cloudflare Tunnel"}</strong>{" "}
                    · Status: <strong>{fd.status?.state || "configured"}</strong>
                    {fd.status?.error ? ` — ${fd.status.error}` : ""}
                  </p>
                </div>
                <div className="flex flex-wrap items-center gap-2">
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    disabled={testing}
                    onClick={testFrontDoor}
                  >
                    {testing ? "Testing…" : "Test HTTPS"}
                  </Button>
                  <Button
                    type="button"
                    size="sm"
                    variant="destructive"
                    disabled={removing}
                    onClick={removeFrontDoor}
                  >
                    <Trash2 className="mr-1.5 size-3.5" />
                    {removing ? "Removing…" : "Remove front door"}
                  </Button>
                </div>
              </div>
            </div>
          ) : (
            <Tabs defaultValue="relay" className="space-y-4">
              <TabsList>
                <TabsTrigger value="relay" className="gap-1.5">
                  <Lock className="size-3.5" />
                  E2E Encrypted Relay
                </TabsTrigger>
                <TabsTrigger value="cloudflare" className="gap-1.5">
                  <Cloud className="size-3.5" />
                  Cloudflare Tunnel
                </TabsTrigger>
              </TabsList>

              <TabsContent value="relay">
                <form onSubmit={setupRelay} className="space-y-4">
                  <p className="text-xs text-muted-foreground">
                    Paste the <code>homestead-relay://</code> connection link from a Homestead
                    relay (self-hosted or shared). TLS certificates are issued and terminated on
                    this computer, so the relay only forwards encrypted bytes.
                  </p>
                  <div className="space-y-1.5">
                    <Label htmlFor="relay-uri">1. Relay connection link</Label>
                    <Input
                      id="relay-uri"
                      value={relayUri}
                      onChange={(e) => setRelayUri(e.target.value)}
                      placeholder="homestead-relay://front.example.com:7835?fp=..."
                    />
                  </div>
                  <div className="space-y-1.5 max-w-sm">
                    <Label htmlFor="relay-name">2. Homestead subdomain name</Label>
                    <Input
                      id="relay-name"
                      value={name}
                      onChange={(e) => setName(e.target.value)}
                      placeholder="ellis"
                    />
                  </div>
                  {fd?.job?.state === "running" && fd?.job?.provider === "shared" && (
                    <div className="rounded-lg border border-border bg-muted/30 p-3 text-xs space-y-1">
                      <div className="flex items-center gap-2 font-medium text-foreground">
                        <Loader2 className="size-3.5 animate-spin" />
                        Connecting to relay…
                      </div>
                      {(fd.job.steps || []).map((s: string, i: number) => (
                        <div key={i} className="text-muted-foreground">
                          • {s}
                        </div>
                      ))}
                    </div>
                  )}
                  <Button type="submit" disabled={settingUp || fd?.job?.state === "running"}>
                    {settingUp || fd?.job?.state === "running"
                      ? "Connecting relay…"
                      : "Connect E2E Relay"}
                  </Button>
                </form>
              </TabsContent>

              <TabsContent value="cloudflare" className="space-y-4">
                {!fd?.cloudflared_found && (
                  <Alert>
                    <Terminal className="size-4" />
                    <AlertTitle className="text-sm">cloudflared not detected yet</AlertTitle>
                    <AlertDescription className="text-xs space-y-1.5">
                      <p>
                        Install <code>cloudflared</code> once on this computer so Homestead can keep
                        your free tunnel open:
                      </p>
                      <div className="flex items-center gap-2">
                        <code className="rounded bg-muted px-2 py-1 font-mono text-[11px]">
                          brew install cloudflared
                        </code>
                        <Button
                          type="button"
                          size="sm"
                          variant="outline"
                          className="h-7 text-xs"
                          onClick={() => copyText("brew install cloudflared", "Install command copied")}
                        >
                          Copy
                        </Button>
                      </div>
                    </AlertDescription>
                  </Alert>
                )}

                <form onSubmit={setupCloudflare} className="space-y-4">
                  <div className="space-y-1.5">
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <Label htmlFor="cf-token">1. Scoped Cloudflare API Token</Label>
                      <a
                        href="https://dash.cloudflare.com/profile/api-tokens"
                        target="_blank"
                        rel="noreferrer"
                        className="inline-flex items-center gap-1 text-xs text-primary underline"
                      >
                        Create token in Cloudflare
                        <ExternalLink className="size-3" />
                      </a>
                    </div>
                    <p className="text-xs text-muted-foreground">
                      Grant two permissions: <strong>Zone → DNS → Edit</strong> and{" "}
                      <strong>Account → Cloudflare Tunnel → Edit</strong>.
                    </p>
                    <div className="flex gap-2">
                      <Input
                        id="cf-token"
                        type="password"
                        value={cfToken}
                        onChange={(e) => setCfToken(e.target.value)}
                        placeholder="Paste Cloudflare API token…"
                      />
                      <Button
                        type="button"
                        variant="outline"
                        disabled={checkingToken || !cfToken.trim()}
                        onClick={checkCloudflareToken}
                      >
                        {checkingToken ? (
                          <Loader2 className="size-4 animate-spin" />
                        ) : (
                          "Load domains"
                        )}
                      </Button>
                    </div>
                  </div>

                  <div className="grid gap-3 sm:grid-cols-2">
                    <div className="space-y-1.5">
                      <Label htmlFor="cf-domain">2. Domain</Label>
                      {zones.length > 0 ? (
                        <Select value={domain} onValueChange={setDomain}>
                          <SelectTrigger id="cf-domain">
                            <SelectValue placeholder="Choose a domain" />
                          </SelectTrigger>
                          <SelectContent>
                            {zones.map((z) => (
                              <SelectItem key={z} value={z}>
                                {z}
                              </SelectItem>
                            ))}
                          </SelectContent>
                        </Select>
                      ) : (
                        <Input
                          id="cf-domain"
                          value={domain}
                          onChange={(e) => setDomain(e.target.value)}
                          placeholder="example.com"
                        />
                      )}
                    </div>

                    <div className="space-y-1.5">
                      <Label htmlFor="cf-name">3. Subdomain name</Label>
                      <Input
                        id="cf-name"
                        value={name}
                        onChange={(e) => setName(e.target.value)}
                        placeholder="ellis"
                      />
                    </div>
                  </div>

                  {name && domain && (
                    <p className="text-xs text-muted-foreground">
                      Your Homestead will live at{" "}
                      <code className="font-semibold text-foreground">
                        https://{name.trim().toLowerCase()}.{domain.trim().toLowerCase()}
                      </code>
                    </p>
                  )}

                  {fd?.job?.state === "running" && fd?.job?.provider === "cloudflare" && (
                    <div className="rounded-lg border border-border bg-muted/30 p-3 text-xs space-y-1">
                      <div className="flex items-center gap-2 font-medium text-foreground">
                        <Loader2 className="size-3.5 animate-spin" />
                        Setting up Cloudflare Tunnel…
                      </div>
                      {(fd.job.steps || []).map((s: string, i: number) => (
                        <div key={i} className="text-muted-foreground">
                          • {s}
                        </div>
                      ))}
                    </div>
                  )}

                  <Button type="submit" disabled={settingUp || fd?.job?.state === "running"}>
                    {settingUp || fd?.job?.state === "running"
                      ? "Opening front door…"
                      : "Turn on Cloudflare Front Door"}
                  </Button>
                </form>
              </TabsContent>
            </Tabs>
          )}
        </CardContent>
      </Card>
    </div>
  );
}
