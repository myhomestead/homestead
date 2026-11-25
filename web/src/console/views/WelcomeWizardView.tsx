import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import {
  Bot,
  Check,
  CheckCircle2,
  Copy,
  Download,
  FolderOpen,
  Globe,
  KeyRound,
  Loader2,
  Printer,
  Share2,
  ShieldCheck,
  Smartphone,
  Sparkles,
  UserPlus,
} from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { desktopBridge } from "@/lib/desktop-bridge";
import { downloadText, idFromName } from "@/lib/format";
import { registerPasskey } from "@/lib/webauthn";
import { useHomestead } from "../context/HomesteadContext";
import { AppIcon } from "../components/AppIcon";
import { AgentConnectPanel, type AgentHarnessesResponse } from "../components/AgentConnectPanel";
import { bestPhoneInvite } from "../components/InviteCard";
import { QrCode } from "@/components/shared/qr-code";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";
import { Alert, AlertDescription } from "@/components/ui/alert";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";

const WIZARD_STEP_KEY = "homestead.wizard.step";
const WIZARD_DONE_KEY = "homestead.wizard.done";

const RECOMMENDED_STARTER_IDS = ["grocery-list", "receipts", "documents"];

const ALL_STEPS = [
  { n: 1, key: "welcome", label: "Make it yours" },
  { n: 2, key: "apps", label: "Apps" },
  { n: 3, key: "assistant", label: "AI" },
  { n: 4, key: "phone", label: "Phone" },
  { n: 5, key: "backups", label: "Backups" },
] as const;

export function wizardIsActive(): boolean {
  try {
    return localStorage.getItem(WIZARD_DONE_KEY) === "0";
  } catch {
    return false;
  }
}

function stepFromQuery(query?: string): number | null {
  const params = new URLSearchParams(query || "");
  const raw = (params.get("step") || "").trim().toLowerCase();
  if (raw === "apps" || raw === "2") return 2;
  if (raw === "assistant" || raw === "agent" || raw === "ai" || raw === "3") return 3;
  if (raw === "phone" || raw === "connect" || raw === "4") return 4;
  if (raw === "backups" || raw === "recovery" || raw === "5") return 5;
  return null;
}

export function WelcomeWizardView({ query }: { query?: string }) {
  const { me, homestead, navigate, refreshTypes, refreshHomestead } = useHomestead();
  const isDesktop = desktopBridge.isDesktop();
  const desktopInfo = desktopBridge.initialState();

  const [step, setStep] = useState<number>(() => {
    const fromQ = stepFromQuery(query);
    if (fromQ) return fromQ;
    try {
      const raw = Number(localStorage.getItem(WIZARD_STEP_KEY) || "2");
      if (Number.isInteger(raw) && raw >= 2 && raw <= 5) return raw;
    } catch {
      // ignore
    }
    return 2;
  });

  useEffect(() => {
    const fromQ = stepFromQuery(query);
    if (fromQ) setStep(fromQ);
  }, [query]);

  // Step 2: Starter apps
  const [examples, setExamples] = useState<any[]>([]);
  const [installingId, setInstallingId] = useState<string | null>(null);
  const [installingPack, setInstallingPack] = useState(false);

  // Step 3: AI assistant (1-click OAuth / default agent)
  const [agentInfo, setAgentInfo] = useState<AgentHarnessesResponse | null>(null);

  // Step 4: Phone invite + live sign-in detection + Tailscale + quick family invite
  const [invite, setInvite] = useState<any>(null);
  const [inviteLoading, setInviteLoading] = useState(false);
  const [phoneConnectedDevice, setPhoneConnectedDevice] = useState<string | null>(null);
  const baselineSessionsRef = useRef<Set<string> | null>(null);
  const [tailscale, setTailscale] = useState<any>(null);
  const [tailscaleBusy, setTailscaleBusy] = useState(false);
  const [familyModalOpen, setFamilyModalOpen] = useState(false);
  const [familyName, setFamilyName] = useState("");
  const [familyRole, setFamilyRole] = useState("member");
  const [familyBusy, setFamilyBusy] = useState(false);
  const [familyInvite, setFamilyInvite] = useState<{ name: string; invite: any } | null>(null);

  // Step 5: Backups, cloud folders, recovery key, passkey, macOS Launch at Login
  const [backupSettings, setBackupSettings] = useState<any>(null);
  const [customFolder, setCustomFolder] = useState("");
  const [folderBusy, setFolderBusy] = useState(false);
  const [backupStatusMsg, setBackupStatusMsg] = useState("");
  const [recoveryKey, setRecoveryKey] = useState<string | null>(null);
  const [confirmed, setConfirmed] = useState(false);
  const [backupBusy, setBackupBusy] = useState(false);
  const [launchAtLogin, setLaunchAtLogin] = useState(Boolean(desktopInfo?.launchAtLogin));
  const [passkeySaved, setPasskeySaved] = useState(false);
  const [passkeyBusy, setPasskeyBusy] = useState(false);

  const [error, setError] = useState("");

  const passkeysOk = Boolean(
    !isDesktop && typeof window !== "undefined" && window.isSecureContext && window.PublicKeyCredential,
  );

  const goToStep = useCallback((n: number) => {
    const clamped = Math.max(2, Math.min(5, n));
    setStep(clamped);
    setError("");
    try {
      localStorage.setItem(WIZARD_STEP_KEY, String(clamped));
    } catch {
      // ignore
    }
  }, []);

  const finish = async (openConsole = true) => {
    try {
      localStorage.setItem(WIZARD_DONE_KEY, "1");
      localStorage.removeItem(WIZARD_STEP_KEY);
    } catch {
      // ignore
    }
    if (isDesktop) {
      await desktopBridge.finishSetup(openConsole);
      return;
    }
    navigate("#/");
  };

  // Load step-specific data
  useEffect(() => {
    if (step === 2) {
      api<{ results?: any[] }>("GET", "examples")
        .then((res) => setExamples(res.results || []))
        .catch(() => {});
    } else if (step === 3) {
      api<AgentHarnessesResponse>("GET", "homestead/agent-harnesses")
        .then((res) => setAgentInfo(res))
        .catch(() => {});
    } else if (step === 4) {
      api("GET", "homestead/tailscale")
        .then((ts) => setTailscale(ts))
        .catch(() => {});
      if (!invite && me?.principal) {
        const personId = me.principal.replace(/^people\//, "");
        setInviteLoading(true);
        api("POST", "invites", { person: `people/${personId}`, max_devices: 3 })
          .then((inv) => setInvite(inv))
          .catch((e: any) => setError(e?.message || String(e)))
          .finally(() => setInviteLoading(false));
      }
    } else if (step === 5) {
      api<any>("GET", "homestead/backup-settings")
        .then((res) => {
          setBackupSettings(res);
          setCustomFolder(res?.folder || "");
          if (res && !res.recovery_key_set && !recoveryKey) {
            setBackupBusy(true);
            api<{ recovery_key: string }>("POST", "homestead:createRecoveryKey", {})
              .then((created) => {
                setRecoveryKey(created.recovery_key);
                setBackupSettings((prev: any) => (prev ? { ...prev, recovery_key_set: true } : prev));
              })
              .catch(() => {})
              .finally(() => setBackupBusy(false));
          }
        })
        .catch(() => {});
    }
  }, [step, invite, me?.principal, recoveryKey]);

  // Live phone-connected polling on Step 4
  useEffect(() => {
    if (step !== 4 || phoneConnectedDevice) return;
    let cancelled = false;
    let timer: ReturnType<typeof setInterval> | null = null;

    const pollOnce = async () => {
      try {
        const res = await api<any>("GET", "homestead/onboarding-events");
        if (cancelled) return;
        const sessions: any[] = Array.isArray(res?.recent_sessions)
          ? res.recent_sessions
          : Array.isArray(res?.sessions)
            ? res.sessions
            : [];
        const ids = new Set<string>(sessions.map((s) => String(s.id || s.token_id || "")).filter(Boolean));
        if (baselineSessionsRef.current === null) {
          baselineSessionsRef.current = ids;
          return;
        }
        const newlyJoined = sessions.find((s) => {
          const id = String(s.id || s.token_id || "");
          return id && !baselineSessionsRef.current!.has(id);
        });
        if (newlyJoined) {
          setPhoneConnectedDevice(newlyJoined.display_name || newlyJoined.device_name || "Your phone");
          toast.success("Phone connected!");
          desktopBridge.notifyStateChanged();
        }
      } catch {
        // ignore transient poll errors
      }
    };

    pollOnce();
    timer = setInterval(pollOnce, 2500);
    return () => {
      cancelled = true;
      if (timer) clearInterval(timer);
    };
  }, [step, phoneConnectedDevice]);

  const installExample = async (ex: any) => {
    setInstallingId(ex.id);
    setError("");
    try {
      await api("POST", "apps:installExample", { id: ex.id });
      await refreshTypes();
      setExamples((prev) => prev.map((x) => (x.id === ex.id ? { ...x, installed: true } : x)));
      desktopBridge.notifyStateChanged();
      toast.success(`${ex.display_name || ex.id} installed`);
    } catch (e: any) {
      setError(e?.message || String(e));
    } finally {
      setInstallingId(null);
    }
  };

  const installRecommendedPack = async () => {
    const toInstall = examples.filter(
      (ex) => !ex.installed && RECOMMENDED_STARTER_IDS.includes(ex.id),
    );
    if (toInstall.length === 0) return;
    setInstallingPack(true);
    setError("");
    try {
      for (const ex of toInstall) {
        await api("POST", "apps:installExample", { id: ex.id });
        setExamples((prev) => prev.map((x) => (x.id === ex.id ? { ...x, installed: true } : x)));
      }
      await refreshTypes();
      desktopBridge.notifyStateChanged();
      toast.success(`Installed ${toInstall.length} starter apps!`);
    } catch (e: any) {
      setError(e?.message || String(e));
    } finally {
      setInstallingPack(false);
    }
  };

  const handleEnableTailscale = async () => {
    setTailscaleBusy(true);
    setError("");
    try {
      await api("POST", "homestead/tailscale:enable", {});
      await refreshHomestead();
      const updated = await api("GET", "homestead/tailscale").catch(() => null);
      setTailscale(updated);
      if (me?.principal) {
        const personId = me.principal.replace(/^people\//, "");
        const fresh = await api("POST", "invites", { person: `people/${personId}`, max_devices: 3 });
        setInvite(fresh);
      }
      desktopBridge.notifyStateChanged();
      toast.success("Tailscale HTTPS enabled");
    } catch (e: any) {
      setError(e?.message || String(e));
    } finally {
      setTailscaleBusy(false);
    }
  };

  const handleCreateFamilyInvite = async (e: FormEvent) => {
    e.preventDefault();
    const trimmed = familyName.trim();
    if (!trimmed) return;
    setFamilyBusy(true);
    try {
      const person = await api<any>("POST", `people?id=${encodeURIComponent(idFromName(trimmed))}`, {
        display_name: trimmed,
        role: familyRole,
      });
      const inv = await api<any>("POST", "invites", { person: `people/${person.id}` });
      setFamilyInvite({ name: person.display_name || trimmed, invite: inv });
      setFamilyName("");
      toast.success(`${person.display_name || trimmed} added`);
    } catch (err: any) {
      toast.error(err?.message || "Could not invite person");
    } finally {
      setFamilyBusy(false);
    }
  };

  const chooseBackupFolderPath = async (folderPath: string, label?: string) => {
    setFolderBusy(true);
    setError("");
    setBackupStatusMsg("");
    try {
      const updated = await api<any>("PATCH", "homestead/backup-settings", {
        folder: folderPath,
        enabled: true,
      });
      setBackupSettings(updated);
      setCustomFolder(updated?.folder || folderPath);
      setBackupStatusMsg(`Daily backups will save to ${label || folderPath}.`);
      desktopBridge.notifyStateChanged();
      toast.success("Backup folder saved");
    } catch (e: any) {
      setError(e?.message || String(e));
    } finally {
      setFolderBusy(false);
    }
  };

  const handleNativeFolderPick = async () => {
    try {
      const picked = await desktopBridge.chooseBackupFolder();
      if (picked) {
        await chooseBackupFolderPath(picked);
      }
    } catch (e: any) {
      setError(e?.message || String(e));
    }
  };

  const generateRecoveryKey = async () => {
    setBackupBusy(true);
    setError("");
    try {
      const res = await api<{ recovery_key: string }>("POST", "homestead:createRecoveryKey", {});
      setRecoveryKey(res.recovery_key);
      const updated = await api("GET", "homestead/backup-settings").catch(() => null);
      if (updated) setBackupSettings(updated);
      desktopBridge.notifyStateChanged();
      toast.success("Recovery key created");
    } catch (e: any) {
      setError(e?.message || String(e));
    } finally {
      setBackupBusy(false);
    }
  };

  const handlePrintRecoveryKey = async () => {
    if (!recoveryKey) return;
    if (isDesktop) {
      await desktopBridge.printRecoveryKey(recoveryKey).catch(() => {});
      return;
    }
    const w = window.open("", "_blank", "width=640,height=480");
    if (!w) {
      window.print();
      return;
    }
    const home = (homestead?.display_name as string) || "Your Homestead";
    w.document.write(
      `<!doctype html><html><head><title>${home} — Recovery Key</title><style>body{font-family:-apple-system,system-ui,sans-serif;padding:40px;color:#111}h1{font-size:22px;margin:0 0 8px}p{color:#444;line-height:1.5}.key{margin:24px 0;padding:18px;border:2px solid #222;border-radius:10px;font-family:ui-monospace,monospace;font-size:20px;font-weight:700;letter-spacing:0.12em;text-align:center;word-break:break-all}</style></head><body><h1>${home} — Emergency Recovery Key</h1><p>Keep this paper somewhere safe (like with your passports). It unlocks your encrypted backups and lets you regain access if you lose every device.</p><div class="key">${recoveryKey}</div><p>Saved on ${new Date().toLocaleDateString()}.</p></body></html>`,
    );
    w.document.close();
    w.focus();
    w.print();
  };

  const handleShareUrl = async (url: string) => {
    if (isDesktop) {
      await desktopBridge.shareUrl(url).catch(() => {});
      return;
    }
    if (typeof navigator !== "undefined" && navigator.share) {
      try {
        await navigator.share({ title: (homestead?.display_name as string) || "Homestead", url });
        return;
      } catch {
        // fallback to clipboard
      }
    }
    await navigator.clipboard.writeText(url).catch(() => {});
    toast.success("Invite link copied");
  };

  const handleAddPasskey = async () => {
    if (!me?.principal) return;
    setPasskeyBusy(true);
    try {
      await registerPasskey(me.principal.replace(/^people\//, ""));
      setPasskeySaved(true);
      toast.success("Passkey saved on this device");
    } catch (e: any) {
      toast.error(e?.message || "Could not save passkey");
    } finally {
      setPasskeyBusy(false);
    }
  };

  const pickedInvite = bestPhoneInvite(invite);
  const inviteUrl = pickedInvite.url || invite?.invite_link || "";
  const inviteSvg = pickedInvite.svg || invite?.qr_svg || "";
  const uninstalledRecommendedCount = examples.filter(
    (ex) => !ex.installed && RECOMMENDED_STARTER_IDS.includes(ex.id),
  ).length;
  const suggestedFolders: Array<{ name: string; path: string }> = Array.isArray(
    backupSettings?.suggested_folders,
  )
    ? backupSettings.suggested_folders
    : [];

  return (
    <div className="mx-auto max-w-2xl space-y-5 py-2 sm:py-4">
      <div className="flex items-start justify-between gap-3">
        <div>
          <h1 className="text-2xl font-semibold tracking-tight text-foreground">
            Welcome to {(homestead?.display_name as string) || "Your Homestead"}
          </h1>
          <p className="text-sm text-muted-foreground">
            Let&apos;s get a few essentials ready. You can skip any step and come back later.
          </p>
        </div>
        <Button variant="ghost" size="sm" onClick={() => finish(true)}>
          {isDesktop ? "Open Homestead" : "Skip setup"}
        </Button>
      </div>

      {/* Unified 5-step stepper */}
      <div className="flex items-center gap-1.5 sm:gap-2">
        {ALL_STEPS.map((s) => {
          const active = s.n === step;
          const done = s.n < step;
          const clickable = s.n >= 2;
          return (
            <button
              key={s.n}
              type="button"
              disabled={!clickable}
              onClick={() => clickable && goToStep(s.n)}
              className={`flex flex-1 items-center justify-center gap-1.5 rounded-lg border px-2 py-2 text-xs font-medium transition-colors ${
                active
                  ? "border-primary bg-primary/10 text-primary"
                  : done
                    ? "border-border bg-card text-foreground"
                    : "border-border bg-muted/40 text-muted-foreground"
              } ${!clickable ? "cursor-default opacity-80" : ""}`}
            >
              <span className="flex size-5 items-center justify-center rounded-full bg-background text-[11px] font-semibold">
                {done ? <Check className="size-3 text-primary" /> : s.n}
              </span>
              <span className="hidden sm:inline">{s.label}</span>
            </button>
          );
        })}
      </div>

      {error && (
        <Alert variant="destructive">
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {/* Step 2: Starter Apps */}
      {step === 2 && (
        <Card>
          <CardHeader>
            <div className="flex flex-wrap items-start justify-between gap-3">
              <div>
                <CardTitle className="flex items-center gap-2 text-lg">
                  <Sparkles className="size-5 text-primary" />
                  Pick starter apps
                </CardTitle>
                <CardDescription>
                  Pick one or two so something is ready the moment you connect your phone.
                </CardDescription>
              </div>
              {uninstalledRecommendedCount > 1 && (
                <Button
                  size="sm"
                  disabled={installingPack || installingId !== null}
                  onClick={installRecommendedPack}
                >
                  {installingPack ? (
                    <>
                      <Loader2 className="mr-1.5 size-3.5 animate-spin" />
                      Installing…
                    </>
                  ) : (
                    `Install starter pack (${uninstalledRecommendedCount})`
                  )}
                </Button>
              )}
            </div>
          </CardHeader>
          <CardContent className="space-y-4">
            <div className="grid gap-3 sm:grid-cols-2">
              {examples.map((ex) => (
                <div
                  key={ex.id}
                  className="flex flex-col justify-between gap-3 rounded-xl border border-border bg-background/60 p-3.5"
                >
                  <div className="flex items-start gap-3">
                    <AppIcon app={ex} size="sm" />
                    <div className="min-w-0">
                      <div className="font-medium text-foreground">{ex.display_name || ex.id}</div>
                      {ex.description && (
                        <p className="mt-0.5 line-clamp-2 text-xs text-muted-foreground">
                          {ex.description}
                        </p>
                      )}
                    </div>
                  </div>
                  <div className="flex justify-end">
                    {ex.installed ? (
                      <Badge variant="secondary" className="gap-1">
                        <Check className="size-3 text-primary" />
                        Installed
                      </Badge>
                    ) : (
                      <Button
                        size="sm"
                        variant="outline"
                        disabled={installingId === ex.id || installingPack}
                        onClick={() => installExample(ex)}
                      >
                        {installingId === ex.id ? "Installing…" : "Install"}
                      </Button>
                    )}
                  </div>
                </div>
              ))}
            </div>

            <div className="flex justify-end pt-1">
              <Button onClick={() => goToStep(3)}>Next: Connect AI assistant</Button>
            </div>
          </CardContent>
        </Card>
      )}

      {/* Step 3: Connect your AI assistant */}
      {step === 3 && (
        <Card>
          <CardHeader>
            <CardTitle className="flex items-center gap-2 text-lg">
              <Bot className="size-5 text-primary" />
              Connect your AI assistant
            </CardTitle>
            <CardDescription>
              Connect once so App Studio is ready to build and customize family apps without asking
              again. You can skip this and connect anytime in Settings.
            </CardDescription>
          </CardHeader>
          <CardContent className="space-y-4">
            <AgentConnectPanel
              harnessInfo={agentInfo}
              onChange={(updated) => setAgentInfo(updated)}
              variant="wizard"
            />
            <div className="flex justify-between pt-2">
              <Button type="button" variant="outline" onClick={() => goToStep(2)}>
                Back
              </Button>
              <Button type="button" onClick={() => goToStep(4)}>
                {agentInfo?.default_agent ? "Next: Connect your phone" : "Skip for now"}
              </Button>
            </div>
          </CardContent>
        </Card>
      )}

      {/* Step 4: Connect Phone & Invite Family */}
      {step === 4 && (
        <Card>
          <CardHeader>
            <CardTitle className="flex items-center gap-2 text-lg">
              <Smartphone className="size-5 text-primary" />
              Connect your phone
            </CardTitle>
            <CardDescription>
              Scan this QR code with your phone camera on the same Wi-Fi to sign in without a password.
            </CardDescription>
          </CardHeader>
          <CardContent className="space-y-4">
            {phoneConnectedDevice ? (
              <div className="flex items-center gap-3.5 rounded-xl border border-emerald-500/30 bg-emerald-500/10 p-4">
                <CheckCircle2 className="size-8 shrink-0 text-emerald-600 dark:text-emerald-400" />
                <div>
                  <div className="font-semibold text-foreground">Phone connected!</div>
                  <p className="text-sm text-muted-foreground">
                    {phoneConnectedDevice} signed in and can now open your Homestead apps.
                  </p>
                </div>
              </div>
            ) : inviteLoading ? (
              <div className="flex items-center gap-2 py-6 text-sm text-muted-foreground">
                <Loader2 className="size-4 animate-spin" />
                Creating your personal phone QR code…
              </div>
            ) : inviteSvg ? (
              <div className="flex flex-col items-center gap-4 sm:flex-row sm:items-start">
                <QrCode svg={inviteSvg} className="size-44 shrink-0" />
                <div className="min-w-0 flex-1 space-y-3">
                  <p className="text-sm text-foreground">
                    Point your phone&apos;s camera at the QR code, or send yourself the link below.
                  </p>
                  <code className="block break-all rounded-lg border border-border bg-muted/60 p-2.5 text-xs">
                    {inviteUrl}
                  </code>
                  <div className="flex flex-wrap gap-2">
                    <Button
                      size="sm"
                      variant="outline"
                      onClick={async () => {
                        await navigator.clipboard.writeText(inviteUrl).catch(() => {});
                        toast.success("Invite link copied");
                      }}
                    >
                      <Copy className="mr-1.5 size-3.5" />
                      Copy link
                    </Button>
                    <Button
                      size="sm"
                      variant="outline"
                      onClick={() => handleShareUrl(inviteUrl)}
                    >
                      <Share2 className="mr-1.5 size-3.5" />
                      Share
                    </Button>
                  </div>
                </div>
              </div>
            ) : (
              <div className="space-y-3 rounded-xl border border-border bg-muted/40 p-4 text-sm text-muted-foreground">
                <p>
                  Right now your Homestead is only reachable on this computer. Turn on Tailscale or
                  remote access so phones can connect.
                </p>
              </div>
            )}

            {tailscale?.running && !tailscale?.active && tailscale?.origin && (
              <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-primary/25 bg-accent/40 p-3.5">
                <div className="text-sm">
                  <div className="font-medium text-foreground">Tailscale detected</div>
                  <p className="text-xs text-muted-foreground">
                    Turn on Tailscale HTTPS ({tailscale.origin}) to reach your Homestead from anywhere.
                  </p>
                </div>
                <Button size="sm" disabled={tailscaleBusy} onClick={handleEnableTailscale}>
                  {tailscaleBusy ? "Enabling…" : "Turn on Tailscale"}
                </Button>
              </div>
            )}

            <div className="flex flex-wrap gap-2 border-t border-border pt-3">
              <Button
                type="button"
                size="sm"
                variant="outline"
                onClick={() => {
                  setFamilyInvite(null);
                  setFamilyModalOpen(true);
                }}
              >
                <UserPlus className="mr-1.5 size-3.5" />
                Invite family member…
              </Button>
              {!isDesktop && (
                <Button asChild size="sm" variant="outline">
                  <a href="#/front-door">
                    <Globe className="mr-1.5 size-3.5" />
                    Reach away from home
                  </a>
                </Button>
              )}
            </div>

            <div className="flex justify-between pt-1">
              <Button variant="outline" onClick={() => goToStep(3)}>
                Back
              </Button>
              <Button onClick={() => goToStep(5)}>Next: Backups &amp; recovery</Button>
            </div>
          </CardContent>
        </Card>
      )}

      {/* Step 5: Safety Net */}
      {step === 5 && (
        <Card>
          <CardHeader>
            <CardTitle className="flex items-center gap-2 text-lg">
              <ShieldCheck className="size-5 text-primary" />
              Set up your Safety Net
            </CardTitle>
            <CardDescription>
              Daily encrypted backups protect your household&apos;s data. Your recovery key is the only
              way to unlock them.
            </CardDescription>
          </CardHeader>
          <CardContent className="space-y-5">
            <div className="space-y-3">
              <div className="text-xs font-semibold uppercase tracking-wider text-muted-foreground">
                Emergency recovery key
              </div>
              {backupSettings?.recovery_key_set && !recoveryKey ? (
                <Alert>
                  <AlertDescription>
                    Your recovery key is already set and encrypted backups are active.
                  </AlertDescription>
                </Alert>
              ) : recoveryKey ? (
                <div className="space-y-3">
                  <div className="rounded-xl border border-primary/30 bg-accent/50 p-3.5 text-center font-mono text-sm font-semibold tracking-wider text-foreground break-all select-all">
                    {recoveryKey}
                  </div>
                  <div className="flex flex-wrap gap-2">
                    <Button
                      size="sm"
                      variant="outline"
                      onClick={async () => {
                        await navigator.clipboard.writeText(recoveryKey).catch(() => {});
                        toast.success("Recovery key copied");
                      }}
                    >
                      <Copy className="mr-1.5 size-3.5" />
                      Copy key
                    </Button>
                    {isDesktop ? (
                      <Button
                        size="sm"
                        variant="outline"
                        onClick={() => desktopBridge.saveRecoveryPdf(recoveryKey).catch(() => {})}
                      >
                        <Download className="mr-1.5 size-3.5" />
                        Save PDF…
                      </Button>
                    ) : (
                      <Button
                        size="sm"
                        variant="outline"
                        onClick={() =>
                          downloadText(
                            "homestead-recovery-key.txt",
                            `Homestead Recovery Key\n\n${recoveryKey}\n\nKeep this in a safe place (like a password manager or printed with your passports).`,
                          )
                        }
                      >
                        <Download className="mr-1.5 size-3.5" />
                        Download
                      </Button>
                    )}
                    <Button size="sm" variant="outline" onClick={handlePrintRecoveryKey}>
                      <Printer className="mr-1.5 size-3.5" />
                      Print…
                    </Button>
                  </div>
                  <div className="flex items-center gap-2 pt-1">
                    <Checkbox
                      id="wizard-rec-confirm"
                      checked={confirmed}
                      onCheckedChange={(v) => setConfirmed(Boolean(v))}
                    />
                    <Label htmlFor="wizard-rec-confirm" className="text-sm font-normal">
                      I saved my recovery key somewhere safe.
                    </Label>
                  </div>
                </div>
              ) : (
                <Button onClick={generateRecoveryKey} disabled={backupBusy}>
                  {backupBusy ? "Creating recovery key…" : "Create recovery key"}
                </Button>
              )}
            </div>

            <div className="space-y-2.5 border-t border-border pt-4">
              <div className="text-xs font-semibold uppercase tracking-wider text-muted-foreground">
                Daily backup folder
              </div>
              {suggestedFolders.length > 0 && (
                <div className="space-y-2">
                  {suggestedFolders.map((sf) => {
                    const selected = backupSettings?.folder === sf.path;
                    return (
                      <div
                        key={sf.path}
                        className="flex items-center justify-between gap-3 rounded-lg border border-border bg-card px-3 py-2"
                      >
                        <div className="min-w-0">
                          <div className="text-sm font-medium text-foreground">{sf.name}</div>
                          <div className="truncate font-mono text-xs text-muted-foreground">
                            {sf.path}
                          </div>
                        </div>
                        {selected ? (
                          <Badge variant="secondary" className="shrink-0 gap-1">
                            <Check className="size-3 text-primary" />
                            Selected
                          </Badge>
                        ) : (
                          <Button
                            size="sm"
                            variant="outline"
                            disabled={folderBusy}
                            onClick={() => chooseBackupFolderPath(sf.path, sf.name)}
                          >
                            Use
                          </Button>
                        )}
                      </div>
                    );
                  })}
                </div>
              )}

              {isDesktop ? (
                <div className="flex items-center justify-between gap-3 rounded-lg border border-border bg-muted/30 px-3 py-2">
                  <span className="truncate font-mono text-xs text-muted-foreground">
                    {backupSettings?.folder || "On this Mac"}
                  </span>
                  <Button
                    size="sm"
                    variant="outline"
                    disabled={folderBusy}
                    onClick={handleNativeFolderPick}
                  >
                    <FolderOpen className="mr-1.5 size-3.5" />
                    Choose Folder…
                  </Button>
                </div>
              ) : (
                <div className="flex gap-2">
                  <Input
                    value={customFolder}
                    onChange={(e) => setCustomFolder(e.target.value)}
                    placeholder="Custom folder path (optional)"
                    className="font-mono text-xs"
                  />
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    disabled={folderBusy || !customFolder.trim() || customFolder.trim() === backupSettings?.folder}
                    onClick={() => chooseBackupFolderPath(customFolder.trim())}
                  >
                    Save folder
                  </Button>
                </div>
              )}
              {backupStatusMsg && (
                <p className="text-xs text-emerald-700 dark:text-emerald-400">{backupStatusMsg}</p>
              )}
            </div>

            {(isDesktop || passkeysOk) && (
              <div className="space-y-3 border-t border-border pt-4">
                {isDesktop && (
                  <div className="flex items-center justify-between gap-3">
                    <div>
                      <Label htmlFor="wizard-launch-login" className="text-sm font-medium">
                        Start Homestead when I log in
                      </Label>
                      <p className="text-xs text-muted-foreground">
                        Stays running quietly in your menu bar so phones stay connected.
                      </p>
                    </div>
                    <Switch
                      id="wizard-launch-login"
                      checked={launchAtLogin}
                      onCheckedChange={async (checked) => {
                        setLaunchAtLogin(checked);
                        const actual = await desktopBridge.setLaunchAtLogin(checked).catch(() => !checked);
                        setLaunchAtLogin(actual);
                      }}
                    />
                  </div>
                )}

                {passkeysOk && (
                  <div className="flex items-center justify-between gap-3">
                    <div>
                      <div className="text-sm font-medium text-foreground">Quick sign-in with Passkey</div>
                      <p className="text-xs text-muted-foreground">
                        Save Face ID, Touch ID, or your browser passkey for one-tap sign-in.
                      </p>
                    </div>
                    {passkeySaved ? (
                      <Badge variant="secondary" className="gap-1">
                        <Check className="size-3 text-primary" />
                        Saved
                      </Badge>
                    ) : (
                      <Button
                        type="button"
                        size="sm"
                        variant="outline"
                        disabled={passkeyBusy}
                        onClick={handleAddPasskey}
                      >
                        <KeyRound className="mr-1.5 size-3.5" />
                        {passkeyBusy ? "Saving…" : "Add passkey"}
                      </Button>
                    )}
                  </div>
                )}
              </div>
            )}

            <div className="flex justify-between pt-2">
              <Button variant="outline" onClick={() => goToStep(4)}>
                Back
              </Button>
              <Button onClick={() => finish(true)} disabled={Boolean(recoveryKey && !confirmed)}>
                Finish &amp; open your Homestead
              </Button>
            </div>
          </CardContent>
        </Card>
      )}

      {/* Quick Invite Family Modal */}
      <Dialog open={familyModalOpen} onOpenChange={setFamilyModalOpen}>
        <DialogContent className="sm:max-w-md">
          <DialogHeader>
            <DialogTitle>Invite a family member or guest</DialogTitle>
            <DialogDescription>
              They&apos;ll scan a QR code or open a link on their phone — no password needed.
            </DialogDescription>
          </DialogHeader>
          {familyInvite ? (
            <div className="space-y-4">
              <p className="text-sm text-foreground">
                Invite ready for <strong>{familyInvite.name}</strong>:
              </p>
              {(() => {
                const picked = bestPhoneInvite(familyInvite.invite);
                const url = picked.url || familyInvite.invite?.invite_link || "";
                const svg = picked.svg || familyInvite.invite?.qr_svg || "";
                return (
                  <>
                    {svg && (
                      <div className="flex justify-center">
                        <QrCode svg={svg} className="size-44" />
                      </div>
                    )}
                    <code className="block break-all rounded-lg border border-border bg-muted/60 p-2.5 text-xs">
                      {url}
                    </code>
                    <div className="flex flex-wrap gap-2">
                      <Button
                        size="sm"
                        variant="outline"
                        onClick={async () => {
                          await navigator.clipboard.writeText(url).catch(() => {});
                          toast.success("Invite link copied");
                        }}
                      >
                        <Copy className="mr-1.5 size-3.5" />
                        Copy link
                      </Button>
                      <Button size="sm" variant="outline" onClick={() => handleShareUrl(url)}>
                        <Share2 className="mr-1.5 size-3.5" />
                        Share
                      </Button>
                      <Button size="sm" className="ml-auto" onClick={() => setFamilyModalOpen(false)}>
                        Done
                      </Button>
                    </div>
                  </>
                );
              })()}
            </div>
          ) : (
            <form onSubmit={handleCreateFamilyInvite} className="space-y-4">
              <div className="space-y-1.5">
                <Label htmlFor="wiz-fam-name">Name</Label>
                <Input
                  id="wiz-fam-name"
                  value={familyName}
                  onChange={(e) => setFamilyName(e.target.value)}
                  placeholder="Sam"
                  required
                  autoFocus
                />
              </div>
              <div className="space-y-1.5">
                <Label htmlFor="wiz-fam-role">Role</Label>
                <Select value={familyRole} onValueChange={setFamilyRole}>
                  <SelectTrigger id="wiz-fam-role" className="w-full">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="member">Family member (uses all apps)</SelectItem>
                    <SelectItem value="guest">Guest (sees only shared pages)</SelectItem>
                    <SelectItem value="admin">Admin (manages Homestead)</SelectItem>
                  </SelectContent>
                </Select>
              </div>
              <div className="flex justify-end gap-2">
                <Button type="button" variant="outline" onClick={() => setFamilyModalOpen(false)}>
                  Cancel
                </Button>
                <Button type="submit" disabled={familyBusy || !familyName.trim()}>
                  {familyBusy ? "Creating…" : "Create invite"}
                </Button>
              </div>
            </form>
          )}
        </DialogContent>
      </Dialog>
    </div>
  );
}
