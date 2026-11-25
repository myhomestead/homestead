import { useCallback, useEffect, useMemo, useRef, useState, type FormEvent } from "react";
import {
  ArrowLeft,
  ArrowRight,
  Bot,
  Check,
  CheckCircle2,
  Copy,
  Download,
  FolderCheck,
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
import { accentEntry, homesteadEmblem } from "@/lib/theme";
import { cn } from "@/lib/utils";
import { registerPasskey } from "@/lib/webauthn";
import { useHomestead } from "../context/HomesteadContext";
import { AppIcon } from "../components/AppIcon";
import { AgentConnectPanel, type AgentHarnessesResponse } from "../components/AgentConnectPanel";
import { bestPhoneInvite } from "../components/InviteCard";
import { WishForAppCard } from "../components/WishForAppCard";
import {
  AppMeshDiagram,
  BackupCloudIcon,
  CelebrationBurst,
  SafetyNetDiagram,
  WifiListeningPill,
} from "../components/SetupDiagrams";
import { HomeLauncherPreview, type PreviewMember } from "../components/HomeLauncherPreview";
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
const WELCOME_BANNER_KEY = "homestead.welcome.banner";

const RECOMMENDED_STARTER_IDS = ["grocery-list", "receipts", "documents"];

const ALL_STEPS = [
  { n: 1, key: "welcome", label: "Make it yours" },
  { n: 2, key: "apps", label: "Apps" },
  { n: 3, key: "assistant", label: "AI" },
  { n: 4, key: "phone", label: "Phone" },
  { n: 5, key: "backups", label: "Safety Net" },
] as const;

function appSnippetPreview(id: string): string {
  const key = id.toLowerCase();
  if (key.includes("grocery")) return "✓ Milk · ○ Sourdough · ○ Avocados";
  if (key.includes("recipe")) return "Weeknight Pasta → Send to Grocery";
  if (key.includes("tagger")) return "Auto-tags: #Groceries · #Home";
  if (key.includes("receipt")) return "$42.80 · Farmer's Market · Today";
  if (key.includes("document")) return "Passports · Warranties · Insurance";
  if (key.includes("people")) return "Birthdays · Allergies · Addresses";
  return "Private family app on your Homestead";
}

function escapeHtml(raw: string): string {
  return raw
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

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

  // Step 2: Starter apps + wishes
  const [examples, setExamples] = useState<any[]>([]);
  const [installingId, setInstallingId] = useState<string | null>(null);
  const [installingPack, setInstallingPack] = useState(false);
  const [wishes, setWishes] = useState<string[]>([]);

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
  const [invitedMembers, setInvitedMembers] = useState<Array<{ id: string; name: string; joined?: boolean }>>([]);

  // Step 5: Safety Net — Backups, cloud folders, recovery key, passkey, macOS Launch at Login
  const [backupSettings, setBackupSettings] = useState<any>(null);
  const [customFolder, setCustomFolder] = useState("");
  const [folderBusy, setFolderBusy] = useState(false);
  const [verifyBusy, setVerifyBusy] = useState(false);
  const [backupStatusMsg, setBackupStatusMsg] = useState("");
  const [recoveryKey, setRecoveryKey] = useState<string | null>(null);
  const [confirmed, setConfirmed] = useState(false);
  const [backupBusy, setBackupBusy] = useState(false);
  const [launchAtLogin, setLaunchAtLogin] = useState(Boolean(desktopInfo?.launchAtLogin));
  const [passkeySaved, setPasskeySaved] = useState(false);
  const [passkeyBusy, setPasskeyBusy] = useState(false);
  const [finishing, setFinishing] = useState(false);

  const [error, setError] = useState("");

  const homesteadName = (homestead?.display_name as string) || "Your Homestead";
  const emblem = homesteadEmblem(homestead);
  const accent = accentEntry(homestead?.accent_color).hex;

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

  const finish = async (openConsole = true, showFinale = false) => {
    try {
      localStorage.setItem(WIZARD_DONE_KEY, "1");
      localStorage.removeItem(WIZARD_STEP_KEY);
      localStorage.setItem(WELCOME_BANNER_KEY, "1");
    } catch {
      // ignore
    }
    const reduced = window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;
    if (showFinale && !reduced && !isDesktop) {
      setFinishing(true);
      window.setTimeout(() => {
        navigate("#/");
      }, 900);
      return;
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
      Promise.all([
        api<{ results?: any[] }>("GET", "examples").catch(() => ({ results: [] })),
        api<{ results?: any[] }>("GET", "apps").catch(() => ({ results: [] })),
      ]).then(([exRes, appRes]) => {
        const installedSet = new Set((appRes.results || []).map((a: any) => a.id));
        setExamples(
          (exRes.results || []).map((ex: any) => ({
            ...ex,
            installed: Boolean(ex.installed || installedSet.has(ex.id)),
          })),
        );
      });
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

  // Live phone-connected & invite-claim polling on Step 4
  useEffect(() => {
    if (step !== 4) return;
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
          const deviceLabel = newlyJoined.display_name || newlyJoined.device_name || "Your phone";
          setPhoneConnectedDevice((prev) => {
            if (!prev) {
              toast.success("Phone connected!");
              desktopBridge.notifyStateChanged();
            }
            return prev || deviceLabel;
          });
        }
        const evInvites: any[] = Array.isArray(res?.invites) ? res.invites : [];
        if (evInvites.length > 0) {
          setInvitedMembers((prev) =>
            prev.map((m) => {
              if (m.joined) return m;
              const match = evInvites.find((inv) => inv.id === m.id);
              if (match && Number(match.claimed_devices || 0) > 0) {
                toast.success(`${m.name} just joined ${homesteadName}!`);
                return { ...m, joined: true };
              }
              return m;
            }),
          );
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
  }, [step, homesteadName]);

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
      const personLabel = person.display_name || trimmed;
      setFamilyInvite({ name: personLabel, invite: inv });
      setInvitedMembers((prev) => [{ id: inv.id, name: personLabel, joined: false }, ...prev]);
      setFamilyName("");
      toast.success(`${personLabel} added`);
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
      if (updated?.recovery_key_set || recoveryKey) {
        await api("POST", "homestead:backup", {}).catch(() => {});
        const v = await api<any>(
          "POST",
          "homestead:verifyBackup",
          recoveryKey ? { recovery_key: recoveryKey } : {},
        ).catch(() => null);
        if (v?.ok) {
          setBackupStatusMsg(v.detail || `First encrypted backup verified in ${label || folderPath}.`);
        } else {
          setBackupStatusMsg(`Daily encrypted backups will save to ${label || folderPath}.`);
        }
      } else {
        setBackupStatusMsg(`Daily encrypted backups will save to ${label || folderPath}.`);
      }
      desktopBridge.notifyStateChanged();
      toast.success("Backup folder saved");
    } catch (e: any) {
      setError(e?.message || String(e));
    } finally {
      setFolderBusy(false);
    }
  };

  const handleTestLatestBackup = async () => {
    setVerifyBusy(true);
    setError("");
    try {
      await api("POST", "homestead:backup", {});
      const v = await api<any>(
        "POST",
        "homestead:verifyBackup",
        recoveryKey ? { recovery_key: recoveryKey } : {},
      );
      if (v?.ok) {
        setBackupStatusMsg(v.detail || "Latest encrypted backup verified.");
        toast.success("Latest encrypted backup verified");
      } else {
        setError(v?.detail || "Backup check did not succeed.");
      }
    } catch (e: any) {
      setError(e?.message || String(e));
    } finally {
      setVerifyBusy(false);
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
    const safeHome = escapeHtml(homesteadName);
    const safeKey = escapeHtml(recoveryKey);
    w.document.write(
      `<!doctype html><html><head><title>${safeHome} — Recovery Key</title><style>body{font-family:-apple-system,system-ui,sans-serif;padding:40px;color:#111}h1{font-size:22px;margin:0 0 8px}p{color:#444;line-height:1.5}.key{margin:24px 0;padding:18px;border:2px solid #2f6f4e;border-radius:10px;font-family:ui-monospace,monospace;font-size:20px;font-weight:700;letter-spacing:0.12em;text-align:center;word-break:break-all}</style></head><body><h1>${safeHome} — Emergency Recovery Key</h1><p>All Homestead data and backups are encrypted. Keep this paper somewhere safe (like with your passports) so you never get locked out and can restore encrypted backups on a new computer.</p><div class="key">${safeKey}</div><p>Saved on ${new Date().toLocaleDateString()}.</p></body></html>`,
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
        await navigator.share({ title: homesteadName, url });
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

  const installedApps = useMemo(
    () => examples.filter((ex) => ex.installed).map((ex) => ({ id: ex.id, display_name: ex.display_name || ex.id })),
    [examples],
  );
  const installedIds = useMemo(() => installedApps.map((a) => a.id), [installedApps]);

  const previewMembers = useMemo<PreviewMember[]>(() => {
    const out: PreviewMember[] = [];
    const meName = me?.display_name || String(me?.principal || "").replace(/^people\//, "") || "You";
    out.push({ name: meName, connected: Boolean(phoneConnectedDevice) });
    for (const m of invitedMembers) {
      out.push({ name: m.name, connected: Boolean(m.joined) });
    }
    return out;
  }, [me, phoneConnectedDevice, invitedMembers]);

  const activeFolderLabel = useMemo(() => {
    const current = String(backupSettings?.folder || "");
    const match = suggestedFolders.find((sf) => sf.path === current);
    if (match) return match.name;
    if (current) {
      const seg = current.split("/").filter(Boolean).pop();
      return seg || "Backup folder";
    }
    return "This computer";
  }, [backupSettings?.folder, suggestedFolders]);

  return (
    <div className="hs-ambient-stage relative min-h-[calc(100vh-2rem)] rounded-3xl px-2 py-3 sm:px-4 sm:py-4">
      {/* Grand finale transition overlay */}
      {finishing && (
        <div className="fixed inset-0 z-50 flex flex-col items-center justify-center bg-background/95 backdrop-blur-md">
          <div className="hs-anim-pop relative flex flex-col items-center gap-3 text-center">
            <CelebrationBurst />
            <div className="flex size-20 items-center justify-center rounded-3xl bg-primary text-4xl shadow-lg">
              {emblem}
            </div>
            <h2 className="text-2xl font-semibold tracking-tight text-foreground">
              Welcome home to {homesteadName}
            </h2>
            <p className="text-sm text-muted-foreground">Opening your Home Screen…</p>
          </div>
        </div>
      )}

      <div className="mx-auto max-w-5xl space-y-5">
        {/* Top bar */}
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-3">
            <span className="flex size-11 items-center justify-center rounded-2xl bg-primary/12 text-2xl ring-1 ring-primary/20">
              {emblem}
            </span>
            <div>
              <h1 className="text-xl font-semibold tracking-tight text-foreground sm:text-2xl">
                Welcome to {homesteadName}
              </h1>
              <p className="text-xs text-muted-foreground sm:text-sm">
                Let&apos;s get a few essentials ready. You can skip any step and come back later.
              </p>
            </div>
          </div>
          <Button variant="ghost" size="sm" onClick={() => finish(true, false)}>
            {isDesktop ? "Open Homestead" : "Skip to Home"}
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
                className={cn(
                  "flex flex-1 items-center justify-center gap-1.5 rounded-xl border px-2 py-2 text-xs font-medium transition-all",
                  active
                    ? "border-primary bg-accent text-accent-foreground shadow-xs"
                    : done
                      ? "border-border bg-card text-foreground"
                      : "border-border bg-card/55 text-muted-foreground hover:bg-card",
                  !clickable && "cursor-default opacity-80",
                )}
              >
                <span
                  className={cn(
                    "flex size-5 items-center justify-center rounded-full text-[11px] font-semibold",
                    active
                      ? "bg-primary text-primary-foreground"
                      : done
                        ? "bg-ok-soft text-ok-ink"
                        : "bg-muted text-muted-foreground",
                  )}
                >
                  {done ? <Check className="size-3" /> : s.n}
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

        {/* Two-column split stage with persistent live phone preview */}
        <div className="grid items-start gap-7 lg:grid-cols-[minmax(0,1fr)_286px]">
          <div key={step} className="hs-anim-step space-y-4">
            {/* Step 2: Starter Apps */}
            {step === 2 && (
              <>
                <Card className="border-border/80 shadow-xs">
                  <CardHeader className="pb-3">
                    <div className="flex flex-wrap items-start justify-between gap-3">
                      <div>
                        <CardTitle className="flex items-center gap-2 text-lg">
                          <Sparkles className="size-5 text-primary" />
                          Add starter apps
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
                    <AppMeshDiagram installedIds={installedIds} />

                    <div className="grid gap-3 sm:grid-cols-2">
                      {examples.map((ex) => (
                        <div
                          key={ex.id}
                          className={cn(
                            "flex flex-col justify-between gap-2.5 rounded-xl border p-3.5 transition-all",
                            ex.installed
                              ? "border-ok/40 bg-ok-soft/35"
                              : "border-border bg-background/70 hover:border-primary/35",
                          )}
                        >
                          <div className="flex items-start gap-3">
                            <AppIcon app={ex} size="sm" />
                            <div className="min-w-0">
                              <div className="font-semibold text-foreground">{ex.display_name || ex.id}</div>
                              {ex.description && (
                                <p className="mt-0.5 line-clamp-2 text-xs text-muted-foreground">
                                  {ex.description}
                                </p>
                              )}
                            </div>
                          </div>

                          <div className="rounded-lg border border-border/60 bg-card/80 px-2.5 py-1.5 font-mono text-[10.5px] text-muted-foreground">
                            {appSnippetPreview(ex.id)}
                          </div>

                          <div className="flex justify-end">
                            {ex.installed ? (
                              <span className="hs-anim-pop inline-flex items-center gap-1 text-xs font-semibold text-ok-ink">
                                <CheckCircle2 className="size-4 text-ok" />
                                Installed
                              </span>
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
                      <Button onClick={() => goToStep(3)}>
                        Next: Connect AI assistant
                        <ArrowRight className="ml-1.5 size-4" />
                      </Button>
                    </div>
                  </CardContent>
                </Card>

                <WishForAppCard
                  source="wizard"
                  onWishCreated={(created) => {
                    if (created?.title) {
                      setWishes((prev) => [created.title, ...prev]);
                    }
                  }}
                />
              </>
            )}

            {/* Step 3: Connect your AI assistant */}
            {step === 3 && (
              <Card className="border-border/80 shadow-xs">
                <CardHeader>
                  <CardTitle className="flex items-center gap-2 text-lg">
                    <Bot className="size-5 text-primary" />
                    Connect your AI assistant
                  </CardTitle>
                  <CardDescription>
                    Connect once so App Studio can build and customize family apps right on your Homestead. You can skip this and connect anytime in Settings.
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
                      <ArrowLeft className="mr-1.5 size-4" />
                      Back
                    </Button>
                    <Button type="button" onClick={() => goToStep(4)}>
                      {agentInfo?.default_agent ? "Next: Connect your phone" : "Skip for now"}
                      <ArrowRight className="ml-1.5 size-4" />
                    </Button>
                  </div>
                </CardContent>
              </Card>
            )}

            {/* Step 4: Connect Phone & Invite Family */}
            {step === 4 && (
              <Card className="border-border/80 shadow-xs">
                <CardHeader className="pb-3">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <CardTitle className="flex items-center gap-2 text-lg">
                      <Smartphone className="size-5 text-primary" />
                      Connect your phone
                    </CardTitle>
                    {!phoneConnectedDevice && <WifiListeningPill />}
                  </div>
                  <CardDescription>
                    Scan this QR code with your phone camera on home Wi-Fi to sign in without a password.
                  </CardDescription>
                </CardHeader>
                <CardContent className="space-y-4">
                  {phoneConnectedDevice ? (
                    <div className="hs-anim-pop relative overflow-hidden rounded-2xl border border-ok/35 bg-ok-soft/80 p-5">
                      <CelebrationBurst />
                      <div className="flex items-center gap-4">
                        <div className="flex size-12 shrink-0 items-center justify-center rounded-2xl bg-ok text-white shadow-xs">
                          <CheckCircle2 className="size-7" />
                        </div>
                        <div>
                          <div className="text-base font-semibold text-ok-ink">Phone connected!</div>
                          <p className="mt-0.5 text-sm text-ok-ink/85">
                            {phoneConnectedDevice} signed in and can now open your Homestead apps.
                          </p>
                        </div>
                      </div>
                    </div>
                  ) : inviteLoading ? (
                    <div className="flex items-center gap-2 py-6 text-sm text-muted-foreground">
                      <Loader2 className="size-4 animate-spin" />
                      Creating your personal phone QR code…
                    </div>
                  ) : inviteSvg ? (
                    <div className="flex flex-col items-center gap-5 rounded-2xl border border-border/80 bg-muted/25 p-4 sm:flex-row sm:items-center">
                      <div className="relative shrink-0 rounded-2xl bg-white p-3 shadow-xs ring-1 ring-border">
                        <span className="pointer-events-none absolute top-1.5 left-1.5 size-4 rounded-tl-md border-t-2 border-l-2 border-primary" />
                        <span className="pointer-events-none absolute top-1.5 right-1.5 size-4 rounded-tr-md border-t-2 border-r-2 border-primary" />
                        <span className="pointer-events-none absolute bottom-1.5 left-1.5 size-4 rounded-bl-md border-b-2 border-l-2 border-primary" />
                        <span className="pointer-events-none absolute right-1.5 bottom-1.5 size-4 rounded-br-md border-r-2 border-b-2 border-primary" />
                        <span
                          aria-hidden="true"
                          className="hs-anim-scan pointer-events-none absolute inset-x-3 top-2 h-0.5 rounded-full bg-primary/55"
                        />
                        <QrCode svg={inviteSvg} className="size-40 border-0 p-0" />
                      </div>

                      <div className="min-w-0 flex-1 space-y-3">
                        <p className="text-sm text-foreground">
                          Point your phone&apos;s camera at the QR code, or send yourself the link below. This screen celebrates automatically once you connect.
                        </p>
                        <code className="block break-all rounded-lg border border-border bg-card p-2.5 text-xs">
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
                      <ArrowLeft className="mr-1.5 size-4" />
                      Back
                    </Button>
                    <Button onClick={() => goToStep(5)}>
                      Next: Your Safety Net
                      <ArrowRight className="ml-1.5 size-4" />
                    </Button>
                  </div>
                </CardContent>
              </Card>
            )}

            {/* Step 5: Safety Net (Backups & recovery) */}
            {step === 5 && (
              <Card className="border-border/80 shadow-xs">
                <CardHeader className="pb-3">
                  <div className="flex items-center justify-between gap-2">
                    <CardTitle className="flex items-center gap-2 text-lg">
                      <ShieldCheck className="size-5 text-primary" />
                      Your Safety Net
                    </CardTitle>
                    <Badge variant="secondary" className="text-[11px]">
                      Backups &amp; recovery
                    </Badge>
                  </div>
                  <CardDescription>
                    All Homestead data and backups are encrypted—only your recovery key unlocks them.
                  </CardDescription>
                </CardHeader>
                <CardContent className="space-y-5">
                  <SafetyNetDiagram
                    folderLabel={activeFolderLabel}
                    keySaved={confirmed || Boolean(backupSettings?.recovery_key_set && !recoveryKey)}
                    backupDone={Boolean(backupStatusMsg)}
                  />

                  {/* 1. Recovery key passcard */}
                  <div className="space-y-3">
                    <div className="flex items-center justify-between">
                      <span className="text-xs font-semibold uppercase tracking-wider text-muted-foreground">
                        1. Save your Recovery Key
                      </span>
                      {confirmed && (
                        <span className="hs-anim-pop inline-flex items-center gap-1 rounded-full bg-ok-soft px-2.5 py-0.5 text-xs font-semibold text-ok-ink">
                          <CheckCircle2 className="size-3.5 text-ok" />
                          Key saved
                        </span>
                      )}
                    </div>

                    {backupSettings?.recovery_key_set && !recoveryKey ? (
                      <Alert>
                        <AlertDescription>
                          Your recovery key is already set and encrypted backups are active.
                        </AlertDescription>
                      </Alert>
                    ) : recoveryKey ? (
                      <div className="hs-keycard-surface space-y-3 rounded-2xl border border-primary/30 p-4 shadow-xs">
                        <div className="flex items-center justify-between text-xs text-muted-foreground">
                          <span className="inline-flex items-center gap-1.5 font-medium text-foreground">
                            <KeyRound className="size-3.5 text-primary" />
                            {homesteadName} Recovery Key
                          </span>
                          <span>Shown once</span>
                        </div>

                        <div className="select-all rounded-xl border border-border/80 bg-background/90 px-4 py-3 text-center font-mono text-sm font-bold tracking-widest text-foreground break-all sm:text-base">
                          {recoveryKey}
                        </div>

                        <p className="text-xs text-muted-foreground">
                          Keep it somewhere safe—like a password manager or printed with important papers—so you never get locked out.
                        </p>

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
                                  `${homesteadName} — Recovery Key\n\n${recoveryKey}\n\nAll Homestead data and backups are encrypted. Keep this key somewhere safe so you never get locked out and can restore backups on a new computer.`,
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
                          <Label htmlFor="wizard-rec-confirm" className="cursor-pointer text-sm font-medium">
                            I&apos;ve saved my recovery key somewhere safe
                          </Label>
                        </div>
                      </div>
                    ) : (
                      <Button onClick={generateRecoveryKey} disabled={backupBusy}>
                        {backupBusy ? "Creating recovery key…" : "Create recovery key"}
                      </Button>
                    )}
                  </div>

                  {/* 2. Daily backup folder */}
                  <div className="space-y-2.5 border-t border-border pt-4">
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <span className="text-xs font-semibold uppercase tracking-wider text-muted-foreground">
                        2. Daily encrypted backups
                      </span>
                      <Button
                        type="button"
                        size="sm"
                        variant="ghost"
                        className="h-7 text-xs"
                        disabled={verifyBusy || (!recoveryKey && !backupSettings?.recovery_key_set)}
                        onClick={handleTestLatestBackup}
                      >
                        {verifyBusy ? "Checking backup…" : "Test latest backup"}
                      </Button>
                    </div>

                    {suggestedFolders.length > 0 && (
                      <div className="grid gap-2 sm:grid-cols-2">
                        {suggestedFolders.map((sf) => {
                          const selected = backupSettings?.folder === sf.path;
                          return (
                            <button
                              key={sf.path}
                              type="button"
                              disabled={folderBusy}
                              onClick={() => chooseBackupFolderPath(sf.path, sf.name)}
                              className={cn(
                                "flex items-center justify-between gap-2 rounded-xl border px-3.5 py-2.5 text-left transition-all",
                                selected
                                  ? "border-ok/50 bg-ok-soft/50"
                                  : "border-border bg-background/70 hover:border-primary/40 hover:bg-accent/35",
                              )}
                            >
                              <div className="flex min-w-0 items-center gap-2.5">
                                <BackupCloudIcon name={sf.name} />
                                <div className="min-w-0">
                                  <div className="truncate text-xs font-semibold text-foreground">{sf.name}</div>
                                  <div className="truncate font-mono text-[10.5px] text-muted-foreground">
                                    {sf.path}
                                  </div>
                                </div>
                              </div>
                              {selected ? (
                                <FolderCheck className="size-4 shrink-0 text-ok" />
                              ) : (
                                <span className="shrink-0 text-[11px] font-medium text-primary">Use</span>
                              )}
                            </button>
                          );
                        })}
                      </div>
                    )}

                    {isDesktop ? (
                      <div className="flex items-center justify-between gap-3 rounded-xl border border-border bg-muted/30 px-3 py-2">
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
                      <div className="hs-anim-pop flex items-center gap-2 rounded-xl border border-ok/35 bg-ok-soft px-3 py-2 text-xs font-medium text-ok-ink">
                        <CheckCircle2 className="size-4 shrink-0 text-ok" />
                        <span>{backupStatusMsg}</span>
                      </div>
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
                      <ArrowLeft className="mr-1.5 size-4" />
                      Back
                    </Button>
                    <Button onClick={() => finish(true, true)} disabled={Boolean(recoveryKey && !confirmed)}>
                      Finish &amp; open your Homestead
                      <Sparkles className="ml-1.5 size-4" />
                    </Button>
                  </div>
                </CardContent>
              </Card>
            )}
          </div>

          {/* Persistent Live Home Screen Preview */}
          <div className="hidden lg:sticky lg:top-6 lg:block">
            <HomeLauncherPreview
              homesteadName={homesteadName}
              emblem={emblem}
              accentColor={accent}
              installedApps={installedApps}
              wishes={wishes}
              members={previewMembers}
              phoneConnected={Boolean(phoneConnectedDevice)}
              connectedDeviceName={phoneConnectedDevice}
              backupReady={Boolean(backupStatusMsg || confirmed)}
            />
          </div>
        </div>
      </div>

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
