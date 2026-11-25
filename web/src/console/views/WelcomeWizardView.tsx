import { useEffect, useMemo, useRef, useState, type FormEvent } from "react";
import {
  ArrowLeft,
  ArrowRight,
  Check,
  CheckCircle2,
  Copy,
  Download,
  FolderCheck,
  KeyRound,
  Printer,
  ShieldCheck,
  Smartphone,
  Sparkles,
  UserPlus,
} from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { downloadText, idFromName } from "@/lib/format";
import { accentEntry, homesteadEmblem } from "@/lib/theme";
import { cn } from "@/lib/utils";
import { useHomestead } from "../context/HomesteadContext";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { QrCode } from "@/components/shared/qr-code";
import { AppIcon } from "../components/AppIcon";
import { WishForAppCard } from "../components/WishForAppCard";
import { bestPhoneInvite } from "../components/InviteCard";
import {
  AppMeshDiagram,
  BackupCloudIcon,
  CelebrationBurst,
  SafetyNetDiagram,
  WifiListeningPill,
} from "../components/SetupDiagrams";
import { HomeLauncherPreview, type PreviewMember } from "../components/HomeLauncherPreview";

const WIZARD_STEP_KEY = "homestead.wizard.step";
const WIZARD_DONE_KEY = "homestead.wizard.done";
const WELCOME_BANNER_KEY = "homestead.welcome.banner";

const STEPS = [
  { n: 1, label: "Starter apps" },
  { n: 2, label: "Connect phone" },
  { n: 3, label: "Safety Net" },
];

const STARTER_PACKS = [
  {
    id: "kitchen",
    title: "Kitchen & Errands",
    description: "Recipes and shared grocery list that work together.",
    appIds: ["grocery-list", "recipes"],
  },
  {
    id: "paperwork",
    title: "Home Paperwork",
    description: "Receipts, automatic tagging, and family documents.",
    appIds: ["receipts", "receipt-tagger", "documents"],
  },
];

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

function printRecoverySheet(homesteadName: string, key: string) {
  const win = window.open("", "_blank", "noopener,noreferrer,width=720,height=640");
  if (!win) {
    toast.error("Allow pop-ups to print your recovery sheet, or use Download key.");
    return;
  }
  const safeName = escapeHtml(homesteadName);
  const safeKey = escapeHtml(key);
  win.document.write(`<!doctype html>
<html>
<head>
  <meta charset="utf-8" />
  <title>${safeName} — Emergency Recovery Key</title>
  <style>
    body { font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif; padding: 40px; color: #1c2328; max-width: 600px; margin: 0 auto; }
    .card { border: 2px solid #2f6f4e; border-radius: 16px; padding: 28px; }
    h1 { margin: 0 0 8px; font-size: 22px; }
    p { margin: 0 0 14px; font-size: 14px; line-height: 1.5; color: #47525c; }
    .key { font-family: ui-monospace, Menlo, Consolas, monospace; font-size: 18px; font-weight: 700; letter-spacing: 0.08em; padding: 16px; background: #f3f6f4; border-radius: 10px; text-align: center; word-break: break-all; margin: 18px 0; }
    ul { margin: 12px 0 0; padding-left: 18px; font-size: 13px; color: #47525c; line-height: 1.6; }
  </style>
</head>
<body>
  <div class="card">
    <h1>${safeName} — Recovery Key</h1>
    <p>All Homestead data and backups are encrypted. Only this key unlocks your account if you lose your devices or restore a backup on a new computer.</p>
    <div class="key">${safeKey}</div>
    <ul>
      <li>Store this paper somewhere safe (like with passports or in a home safe).</li>
      <li>Never share this key—anyone with it can unlock your encrypted backups.</li>
    </ul>
  </div>
  <script>window.onload = function () { window.print(); };</script>
</body>
</html>`);
  win.document.close();
}

export function wizardIsActive(): boolean {
  try {
    return localStorage.getItem(WIZARD_DONE_KEY) === "0";
  } catch {
    return false;
  }
}

export function WelcomeWizardView() {
  const { me, homestead, navigate, refreshTypes } = useHomestead();
  const [step, setStep] = useState<number>(() => {
    try {
      const raw = Number(localStorage.getItem(WIZARD_STEP_KEY) || "1");
      if (Number.isInteger(raw) && raw >= 1 && raw <= STEPS.length) return raw;
    } catch {
      // ignore
    }
    return 1;
  });

  // Step 1: Starter apps + wishes
  const [examples, setExamples] = useState<any[]>([]);
  const [installingId, setInstallingId] = useState<string | null>(null);
  const [installingPackId, setInstallingPackId] = useState<string | null>(null);
  const [wishes, setWishes] = useState<string[]>([]);

  // Step 2: Phone invite + family invite + live connection celebration
  const [invite, setInvite] = useState<any>(null);
  const [inviteLoading, setInviteLoading] = useState(false);
  const [connectedDevice, setConnectedDevice] = useState<string | null>(null);
  const [showFamilyForm, setShowFamilyForm] = useState(false);
  const [familyName, setFamilyName] = useState("");
  const [familyRole, setFamilyRole] = useState<"member" | "admin" | "guest">("member");
  const [familyBusy, setFamilyBusy] = useState(false);
  const [familyInvites, setFamilyInvites] = useState<
    Array<{ id: string; name: string; role: string; invite: any; joined?: boolean }>
  >([]);
  const baselineSessionsRef = useRef<Set<string> | null>(null);
  const pollTimerRef = useRef<number | null>(null);

  // Step 3: Safety Net (backups & recovery key)
  const [backupSettings, setBackupSettings] = useState<any>(null);
  const [recoveryKey, setRecoveryKey] = useState<string | null>(null);
  const [confirmed, setConfirmed] = useState(false);
  const [backupBusy, setBackupBusy] = useState(false);
  const [folderBusy, setFolderBusy] = useState<string | null>(null);
  const [verifyBusy, setVerifyBusy] = useState(false);
  const [backupVerifiedMsg, setBackupVerifiedMsg] = useState<string | null>(null);
  const [finishing, setFinishing] = useState(false);
  const [error, setError] = useState("");

  const homesteadName = (homestead?.display_name as string) || "Your Homestead";
  const emblem = homesteadEmblem(homestead);
  const accent = accentEntry(homestead?.accent_color).hex;

  const stopPolling = () => {
    if (pollTimerRef.current !== null) {
      window.clearInterval(pollTimerRef.current);
      pollTimerRef.current = null;
    }
  };

  const goToStep = (n: number) => {
    stopPolling();
    const clamped = Math.max(1, Math.min(STEPS.length, n));
    setStep(clamped);
    setError("");
    try {
      localStorage.setItem(WIZARD_STEP_KEY, String(clamped));
    } catch {
      // ignore
    }
  };

  const finish = (showFinale = false) => {
    stopPolling();
    try {
      localStorage.setItem(WIZARD_DONE_KEY, "1");
      localStorage.removeItem(WIZARD_STEP_KEY);
      localStorage.setItem(WELCOME_BANNER_KEY, "1");
    } catch {
      // ignore
    }
    const reduced = window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;
    if (showFinale && !reduced) {
      setFinishing(true);
      window.setTimeout(() => {
        navigate("#/");
      }, 950);
    } else {
      navigate("#/");
    }
  };

  // Load step data
  useEffect(() => {
    if (step === 1) {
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
    } else if (step === 2) {
      if (!invite && me?.principal) {
        setInviteLoading(true);
        api("POST", "invites", { person: me.principal, max_devices: 3 })
          .then((inv) => setInvite(inv))
          .catch((e: any) => setError(e?.message || String(e)))
          .finally(() => setInviteLoading(false));
      }
    } else if (step === 3) {
      api<any>("GET", "homestead/backup-settings")
        .then(async (res) => {
          setBackupSettings(res);
          if (res && !res.recovery_key_set && !recoveryKey) {
            setBackupBusy(true);
            try {
              const created = await api<{ recovery_key: string }>("POST", "homestead:createRecoveryKey", {});
              setRecoveryKey(created.recovery_key);
              const refreshed = await api("GET", "homestead/backup-settings").catch(() => null);
              if (refreshed) setBackupSettings(refreshed);
            } catch {
              // User can still create manually with button
            } finally {
              setBackupBusy(false);
            }
          }
        })
        .catch(() => {});
    }
  }, [step, invite, me?.principal, recoveryKey]);

  // Live phone & family-claim celebration polling on Step 2
  useEffect(() => {
    if (step !== 2) {
      stopPolling();
      return;
    }

    let cancelled = false;
    api<any>("GET", "homestead/onboarding-events")
      .then((ev) => {
        if (cancelled) return;
        if (!baselineSessionsRef.current) {
          baselineSessionsRef.current = new Set(
            (ev?.recent_sessions || []).map((s: any) => String(s.id)),
          );
        }
      })
      .catch(() => {});

    pollTimerRef.current = window.setInterval(async () => {
      try {
        const ev = await api<any>("GET", "homestead/onboarding-events");
        if (cancelled || !ev) return;

        const sessions: any[] = ev.recent_sessions || [];
        const baseline = baselineSessionsRef.current || new Set<string>();
        const fresh = sessions.find((s) => !baseline.has(String(s.id)));
        if (fresh) {
          const deviceLabel = fresh.display_name || "Your phone";
          setConnectedDevice((prev) => {
            if (!prev) {
              toast.success(`${deviceLabel} connected!`);
            }
            return prev || deviceLabel;
          });
        }

        const evInvites: any[] = ev.invites || [];
        if (evInvites.length > 0) {
          setFamilyInvites((prev) =>
            prev.map((fi) => {
              if (fi.joined) return fi;
              const match = evInvites.find((x) => x.id === fi.id);
              if (match && Number(match.claimed_devices || 0) > 0) {
                toast.success(`${fi.name} just joined ${homesteadName}!`);
                return { ...fi, joined: true };
              }
              return fi;
            }),
          );
        }
      } catch {
        // Ignore transient polling errors
      }
    }, 2000);

    return () => {
      cancelled = true;
      stopPolling();
    };
  }, [step, homesteadName]);

  const installExample = async (ex: any) => {
    setInstallingId(ex.id);
    setError("");
    try {
      await api("POST", "apps:installExample", { id: ex.id });
      await refreshTypes();
      setExamples((prev) => prev.map((x) => (x.id === ex.id ? { ...x, installed: true } : x)));
      toast.success(`${ex.display_name || ex.id} installed!`);
    } catch (e: any) {
      setError(e?.message || String(e));
    } finally {
      setInstallingId(null);
    }
  };

  const installPack = async (packId: string, appIds: string[]) => {
    const targets = examples.filter((ex) => appIds.includes(ex.id) && !ex.installed);
    if (targets.length === 0) return;
    setInstallingPackId(packId);
    setError("");
    try {
      for (const ex of targets) {
        await api("POST", "apps:installExample", { id: ex.id });
        setExamples((prev) => prev.map((x) => (x.id === ex.id ? { ...x, installed: true } : x)));
      }
      await refreshTypes();
      toast.success(`Installed ${targets.length} starter apps!`);
    } catch (e: any) {
      setError(e?.message || String(e));
    } finally {
      setInstallingPackId(null);
    }
  };

  const addFamilyMember = async (e: FormEvent) => {
    e.preventDefault();
    const trimmed = familyName.trim();
    if (!trimmed) return;
    setFamilyBusy(true);
    setError("");
    try {
      const personId = idFromName(trimmed);
      const person = await api<any>("POST", `people?id=${encodeURIComponent(personId)}`, {
        display_name: trimmed,
        role: familyRole,
      });
      const personPath = person?.path || `people/${person?.id || personId}`;
      const inv = await api<any>("POST", "invites", {
        person: personPath,
        max_devices: 3,
      });
      setFamilyInvites((prev) => [
        { id: inv.id, name: trimmed, role: familyRole, invite: inv, joined: false },
        ...prev,
      ]);
      setFamilyName("");
      toast.success(`Invite ready for ${trimmed}`);
    } catch (err: any) {
      setError(err?.message || String(err));
    } finally {
      setFamilyBusy(false);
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
      toast.success("Recovery key created");
    } catch (e: any) {
      setError(e?.message || String(e));
    } finally {
      setBackupBusy(false);
    }
  };

  const selectBackupFolder = async (folderPath: string, label: string) => {
    setFolderBusy(folderPath);
    setError("");
    try {
      const updated = await api("PATCH", "homestead/backup-settings", {
        enabled: true,
        folder: folderPath,
      });
      setBackupSettings(updated);
      await api("POST", "homestead:backup", {});
      const v = await api<any>("POST", "homestead:verifyBackup", recoveryKey ? { recovery_key: recoveryKey } : {});
      if (v?.ok) {
        setBackupVerifiedMsg(v.detail || `First encrypted backup verified in ${label}.`);
        toast.success(`First encrypted backup verified in ${label}`);
      }
    } catch (e: any) {
      setError(e?.message || String(e));
    } finally {
      setFolderBusy(null);
    }
  };

  const testLatestBackup = async () => {
    setVerifyBusy(true);
    setError("");
    try {
      await api("POST", "homestead:backup", {});
      const v = await api<any>("POST", "homestead:verifyBackup", recoveryKey ? { recovery_key: recoveryKey } : {});
      if (v?.ok) {
        setBackupVerifiedMsg(v.detail || "Latest encrypted backup verified.");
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

  const pickedInvite = bestPhoneInvite(invite);
  const installedApps = useMemo(
    () => examples.filter((ex) => ex.installed).map((ex) => ({ id: ex.id, display_name: ex.display_name || ex.id })),
    [examples],
  );
  const installedIds = useMemo(() => installedApps.map((a) => a.id), [installedApps]);

  const previewMembers = useMemo<PreviewMember[]>(() => {
    const out: PreviewMember[] = [];
    const meName = me?.display_name || String(me?.principal || "").replace(/^people\//, "") || "You";
    out.push({ name: meName, connected: Boolean(connectedDevice) });
    for (const fi of familyInvites) {
      out.push({ name: fi.name, connected: Boolean(fi.joined) });
    }
    return out;
  }, [me, connectedDevice, familyInvites]);

  const availablePacks = useMemo(
    () =>
      STARTER_PACKS.filter((pack) =>
        pack.appIds.some((id) => examples.some((ex) => ex.id === id)),
      ),
    [examples],
  );

  const suggestedFolders: Array<{ name: string; path: string }> = Array.isArray(
    backupSettings?.suggested_folders,
  )
    ? backupSettings.suggested_folders
    : [];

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
    <div className="hs-ambient-stage relative min-h-[calc(100vh-2rem)] rounded-3xl px-2 py-4 sm:px-4">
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

      <div className="mx-auto max-w-5xl space-y-6">
        {/* Top bar */}
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-3">
            <span className="flex size-11 items-center justify-center rounded-2xl bg-primary/12 text-2xl ring-1 ring-primary/20">
              {emblem}
            </span>
            <div>
              <h1 className="text-xl font-semibold tracking-tight text-foreground sm:text-2xl">
                Set up {homesteadName}
              </h1>
              <p className="text-xs text-muted-foreground sm:text-sm">
                Three quick steps to make it feel like home—you can skip anything and revisit later.
              </p>
            </div>
          </div>

          <Button variant="ghost" size="sm" onClick={() => finish(false)}>
            Skip to Home
          </Button>
        </div>

        {/* Stepper */}
        <div className="flex items-center gap-2">
          {STEPS.map((s) => {
            const active = s.n === step;
            const done = s.n < step;
            return (
              <button
                key={s.n}
                type="button"
                onClick={() => goToStep(s.n)}
                className={cn(
                  "flex flex-1 items-center justify-center gap-2 rounded-xl border px-3 py-2.5 text-xs font-medium transition-all",
                  active
                    ? "border-primary bg-accent text-accent-foreground shadow-xs"
                    : done
                      ? "border-border bg-card text-foreground"
                      : "border-border bg-card/50 text-muted-foreground hover:bg-card",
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
                <span className="truncate">{s.label}</span>
              </button>
            );
          })}
        </div>

        {error && (
          <Alert variant="destructive">
            <AlertDescription>{error}</AlertDescription>
          </Alert>
        )}

        {/* Two-column split stage */}
        <div className="grid items-start gap-7 lg:grid-cols-[minmax(0,1fr)_292px]">
          <div key={step} className="hs-anim-step space-y-4">
            {/* STEP 1: STARTER APPS */}
            {step === 1 && (
              <>
                <Card className="border-border/80 shadow-xs">
                  <CardHeader className="pb-3">
                    <CardTitle className="flex items-center gap-2 text-lg">
                      <Sparkles className="size-5 text-primary" />
                      Add starter apps
                    </CardTitle>
                    <CardDescription>
                      Install a couple now so something is ready the moment you scan with your phone.
                    </CardDescription>
                  </CardHeader>
                  <CardContent className="space-y-4">
                    <AppMeshDiagram installedIds={installedIds} />

                    {/* 1-click starter bundles */}
                    {availablePacks.length > 0 && (
                      <div className="grid gap-2.5 sm:grid-cols-2">
                        {availablePacks.map((pack) => {
                          const remaining = pack.appIds.filter((id) =>
                            examples.some((ex) => ex.id === id && !ex.installed),
                          );
                          const allInstalled = remaining.length === 0;
                          return (
                            <div
                              key={pack.id}
                              className="flex items-center justify-between gap-3 rounded-xl border border-primary/20 bg-accent/35 px-3.5 py-2.5"
                            >
                              <div className="min-w-0">
                                <div className="text-xs font-semibold text-foreground">{pack.title}</div>
                                <div className="truncate text-[11px] text-muted-foreground">
                                  {pack.description}
                                </div>
                              </div>
                              {allInstalled ? (
                                <Badge variant="secondary" className="shrink-0 bg-ok-soft text-ok-ink">
                                  <Check className="mr-1 size-3" />
                                  Added
                                </Badge>
                              ) : (
                                <Button
                                  size="sm"
                                  variant="secondary"
                                  disabled={installingPackId === pack.id}
                                  onClick={() => installPack(pack.id, pack.appIds)}
                                  className="h-7 shrink-0 text-xs"
                                >
                                  {installingPackId === pack.id ? "Adding…" : "Add pack"}
                                </Button>
                              )}
                            </div>
                          );
                        })}
                      </div>
                    )}

                    {/* Individual app cards with icons & mini-previews */}
                    <div className="grid gap-3 sm:grid-cols-2">
                      {examples.map((ex) => (
                        <div
                          key={ex.id}
                          className={cn(
                            "flex flex-col justify-between gap-3 rounded-xl border p-3.5 transition-all",
                            ex.installed
                              ? "border-ok/40 bg-ok-soft/35"
                              : "border-border bg-background/70 hover:border-primary/35",
                          )}
                        >
                          <div className="flex items-start gap-3">
                            <AppIcon app={ex} size="sm" className="size-10 shrink-0" />
                            <div className="min-w-0 flex-1">
                              <div className="truncate text-sm font-semibold text-foreground">
                                {ex.display_name || ex.id}
                              </div>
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

                          <div className="flex items-center justify-end">
                            {ex.installed ? (
                              <span className="hs-anim-pop inline-flex items-center gap-1 text-xs font-semibold text-ok-ink">
                                <CheckCircle2 className="size-4 text-ok" />
                                Installed
                              </span>
                            ) : (
                              <Button
                                size="sm"
                                variant="outline"
                                disabled={installingId === ex.id}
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
                      <Button onClick={() => goToStep(2)}>
                        Next: Connect your phone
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

            {/* STEP 2: CONNECT PHONE & INVITE FAMILY */}
            {step === 2 && (
              <Card className="border-border/80 shadow-xs">
                <CardHeader className="pb-3">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <CardTitle className="flex items-center gap-2 text-lg">
                      <Smartphone className="size-5 text-primary" />
                      Connect your phone
                    </CardTitle>
                    {!connectedDevice && <WifiListeningPill />}
                  </div>
                  <CardDescription>
                    Point your phone&apos;s camera at the QR code on home Wi-Fi—no password to type.
                  </CardDescription>
                </CardHeader>
                <CardContent className="space-y-5">
                  {connectedDevice ? (
                    <div className="hs-anim-pop relative overflow-hidden rounded-2xl border border-ok/35 bg-ok-soft/80 p-5">
                      <CelebrationBurst />
                      <div className="flex items-center gap-4">
                        <div className="flex size-12 shrink-0 items-center justify-center rounded-2xl bg-ok text-white shadow-xs">
                          <CheckCircle2 className="size-7" />
                        </div>
                        <div className="min-w-0">
                          <div className="text-base font-semibold text-ok-ink">
                            Phone connected!
                          </div>
                          <p className="mt-0.5 text-sm text-ok-ink/85">
                            {connectedDevice} just signed in to {homesteadName}. Your apps are ready in your pocket.
                          </p>
                        </div>
                      </div>
                    </div>
                  ) : inviteLoading ? (
                    <div className="flex items-center gap-3 rounded-xl border border-border bg-muted/35 p-5 text-sm text-muted-foreground">
                      Creating your personal QR code…
                    </div>
                  ) : pickedInvite.svg || invite?.qr_svg ? (
                    <div className="flex flex-col items-center gap-5 rounded-2xl border border-border/80 bg-muted/25 p-4 sm:flex-row sm:items-center">
                      {/* QR with viewfinder corners + gentle scan line */}
                      <div className="relative shrink-0 rounded-2xl bg-white p-3 shadow-xs ring-1 ring-border">
                        <span className="pointer-events-none absolute top-1.5 left-1.5 size-4 rounded-tl-md border-t-2 border-l-2 border-primary" />
                        <span className="pointer-events-none absolute top-1.5 right-1.5 size-4 rounded-tr-md border-t-2 border-r-2 border-primary" />
                        <span className="pointer-events-none absolute bottom-1.5 left-1.5 size-4 rounded-bl-md border-b-2 border-l-2 border-primary" />
                        <span className="pointer-events-none absolute right-1.5 bottom-1.5 size-4 rounded-br-md border-r-2 border-b-2 border-primary" />
                        <span
                          aria-hidden="true"
                          className="hs-anim-scan pointer-events-none absolute inset-x-3 top-2 h-0.5 rounded-full bg-primary/55"
                        />
                        <QrCode svg={pickedInvite.svg || invite.qr_svg} className="size-40 border-0 p-0" />
                      </div>

                      <div className="min-w-0 flex-1 space-y-3">
                        <p className="text-sm text-foreground">
                          Scan with your phone camera, or send yourself the one-tap link below. This page celebrates automatically the moment your phone connects.
                        </p>
                        <code className="block break-all rounded-lg border border-border bg-card p-2.5 text-xs text-foreground">
                          {pickedInvite.url || invite.invite_link}
                        </code>
                        <div className="flex flex-wrap gap-2">
                          <Button
                            size="sm"
                            variant="outline"
                            onClick={async () => {
                              const url = pickedInvite.url || invite.invite_link;
                              await navigator.clipboard.writeText(url).catch(() => {});
                              toast.success("Invite link copied");
                            }}
                          >
                            <Copy className="mr-1.5 size-3.5" />
                            Copy link
                          </Button>
                          <Button asChild size="sm" variant="ghost">
                            <a href="#/front-door">Reach away from home</a>
                          </Button>
                        </div>
                      </div>
                    </div>
                  ) : (
                    <p className="text-sm text-muted-foreground">
                      You can turn on Home Wi-Fi HTTPS, Tailscale, or a front door anytime in{" "}
                      <a href="#/front-door" className="font-medium text-primary underline">
                        Front door
                      </a>
                      .
                    </p>
                  )}

                  {/* Inline quick family invite */}
                  <div className="space-y-3 rounded-xl border border-border/80 bg-background/60 p-3.5">
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <div className="flex items-center gap-2 text-sm font-medium text-foreground">
                        <UserPlus className="size-4 text-primary" />
                        Invite someone else in your household
                      </div>
                      <Button
                        type="button"
                        size="sm"
                        variant="outline"
                        onClick={() => setShowFamilyForm((v) => !v)}
                      >
                        {showFamilyForm ? "Hide" : "Add a person"}
                      </Button>
                    </div>

                    {showFamilyForm && (
                      <form onSubmit={addFamilyMember} className="flex flex-col gap-2 pt-1 sm:flex-row">
                        <Input
                          value={familyName}
                          onChange={(e) => setFamilyName(e.target.value)}
                          placeholder="Partner, kid, or housemate's name"
                          className="flex-1"
                          required
                        />
                        <select
                          aria-label="Role"
                          value={familyRole}
                          onChange={(e) => setFamilyRole(e.target.value as any)}
                          className="h-9 rounded-md border border-input bg-card px-2.5 text-sm text-foreground"
                        >
                          <option value="member">Family member</option>
                          <option value="admin">Admin</option>
                          <option value="guest">Guest</option>
                        </select>
                        <Button type="submit" size="sm" disabled={familyBusy}>
                          {familyBusy ? "Creating…" : "Create invite"}
                        </Button>
                      </form>
                    )}

                    {familyInvites.length > 0 && (
                      <div className="space-y-2 pt-1">
                        {familyInvites.map((fi) => {
                          const picked = bestPhoneInvite(fi.invite);
                          const link = picked.url || fi.invite?.invite_link || "";
                          const friendlyMsg = `Hi ${fi.name}! You're invited to ${emblem} ${homesteadName}. Tap this link on your phone to join — no password needed:\n${link}`;
                          return (
                            <div
                              key={fi.id}
                              className={cn(
                                "hs-anim-pop flex flex-wrap items-center justify-between gap-2 rounded-xl border px-3 py-2.5 text-xs",
                                fi.joined
                                  ? "border-ok/40 bg-ok-soft text-ok-ink"
                                  : "border-border bg-card text-foreground",
                              )}
                            >
                              <div className="min-w-0">
                                <div className="font-semibold">
                                  {fi.joined ? `${fi.name} just joined ${homesteadName}!` : `${fi.name} (${fi.role})`}
                                </div>
                                {!fi.joined && (
                                  <div className="truncate text-[11px] text-muted-foreground">
                                    Ready to text or AirDrop
                                  </div>
                                )}
                              </div>
                              {!fi.joined && (
                                <Button
                                  type="button"
                                  size="sm"
                                  variant="outline"
                                  className="h-7 text-xs"
                                  onClick={async () => {
                                    await navigator.clipboard.writeText(friendlyMsg).catch(() => {});
                                    toast.success(`Friendly message copied for ${fi.name}`);
                                  }}
                                >
                                  <Copy className="mr-1.5 size-3" />
                                  Copy friendly text
                                </Button>
                              )}
                            </div>
                          );
                        })}
                      </div>
                    )}
                  </div>

                  <div className="flex justify-between pt-1">
                    <Button variant="outline" onClick={() => goToStep(1)}>
                      <ArrowLeft className="mr-1.5 size-4" />
                      Back
                    </Button>
                    <Button onClick={() => goToStep(3)}>
                      Next: Your Safety Net
                      <ArrowRight className="ml-1.5 size-4" />
                    </Button>
                  </div>
                </CardContent>
              </Card>
            )}

            {/* STEP 3: SAFETY NET (BACKUPS & RECOVERY) */}
            {step === 3 && (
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
                    backupDone={Boolean(backupVerifiedMsg)}
                  />

                  {/* Action block 1: Tactile Recovery Key passcard */}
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
                          Your recovery key is already active and encrypting backups in{" "}
                          <span className="font-mono text-xs">{backupSettings.folder || "your default folder"}</span>.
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
                            Download key
                          </Button>
                          <Button
                            size="sm"
                            variant="outline"
                            onClick={() => printRecoverySheet(homesteadName, recoveryKey)}
                          >
                            <Printer className="mr-1.5 size-3.5" />
                            Print sheet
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

                  {/* Action block 2: Daily backup folder */}
                  <div className="space-y-2.5">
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
                        onClick={testLatestBackup}
                      >
                        {verifyBusy ? "Checking backup…" : "Test latest backup"}
                      </Button>
                    </div>

                    {suggestedFolders.length > 0 ? (
                      <div className="grid gap-2 sm:grid-cols-2">
                        {suggestedFolders.map((sf) => {
                          const selected = backupSettings?.folder === sf.path;
                          const isSaving = folderBusy === sf.path;
                          return (
                            <button
                              key={sf.path}
                              type="button"
                              disabled={isSaving}
                              onClick={() => selectBackupFolder(sf.path, sf.name)}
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
                                  <div className="truncate text-xs font-semibold text-foreground">
                                    {sf.name}
                                  </div>
                                  <div className="truncate text-[10.5px] text-muted-foreground">
                                    {sf.path}
                                  </div>
                                </div>
                              </div>
                              {selected ? (
                                <FolderCheck className="size-4 shrink-0 text-ok" />
                              ) : (
                                <span className="shrink-0 text-[11px] font-medium text-primary">
                                  {isSaving ? "Saving…" : "Use"}
                                </span>
                              )}
                            </button>
                          );
                        })}
                      </div>
                    ) : (
                      <p className="rounded-xl border border-border/70 bg-muted/30 px-3.5 py-2.5 text-xs text-muted-foreground">
                        Saving daily encrypted backups locally to{" "}
                        <span className="font-mono text-foreground">{backupSettings?.folder || "this computer"}</span>.
                        You can point backups to iCloud Drive, Dropbox, Google Drive, or an external drive anytime in{" "}
                        <a href="#/settings" className="font-medium text-primary underline">
                          Settings
                        </a>
                        .
                      </p>
                    )}

                    {backupVerifiedMsg && (
                      <div className="hs-anim-pop flex items-center gap-2 rounded-xl border border-ok/35 bg-ok-soft px-3 py-2 text-xs font-medium text-ok-ink">
                        <CheckCircle2 className="size-4 shrink-0 text-ok" />
                        <span>{backupVerifiedMsg}</span>
                      </div>
                    )}
                  </div>

                  <div className="flex justify-between pt-2">
                    <Button variant="outline" onClick={() => goToStep(2)}>
                      <ArrowLeft className="mr-1.5 size-4" />
                      Back
                    </Button>
                    <Button
                      onClick={() => finish(true)}
                      disabled={Boolean(recoveryKey && !confirmed)}
                    >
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
              phoneConnected={Boolean(connectedDevice)}
              connectedDeviceName={connectedDevice}
              backupReady={Boolean(backupVerifiedMsg || confirmed)}
            />
          </div>
        </div>
      </div>
    </div>
  );
}
