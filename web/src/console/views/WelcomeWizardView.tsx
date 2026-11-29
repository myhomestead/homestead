import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import {
  ArrowLeft,
  Check,
  CheckCircle2,
  Copy,
  Download,
  FolderOpen,
  Loader2,
  Printer,
  Share2,
  ShieldCheck,
  Sparkles,
  UserPlus,
} from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { desktopBridge } from "@/lib/desktop-bridge";
import { downloadText, idFromName } from "@/lib/format";
import { homesteadEmblem } from "@/lib/theme";
import { cn } from "@/lib/utils";
import { useHomestead } from "../context/HomesteadContext";
import { AppIcon } from "../components/AppIcon";
import { bestPhoneInvite } from "../components/InviteCard";
import { SetupLayout } from "../components/SetupLayout";
import { QrCode } from "@/components/shared/qr-code";
import { Button } from "@/components/ui/button";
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

type WizardViewMode = "apps" | "phone" | "backups" | "assistant";

export function wizardIsActive(): boolean {
  try {
    return localStorage.getItem(WIZARD_DONE_KEY) === "0";
  } catch {
    return false;
  }
}

function viewFromQuery(query?: string): WizardViewMode | null {
  const params = new URLSearchParams(query || "");
  const raw = (params.get("step") || "").trim().toLowerCase();
  if (raw === "apps" || raw === "2") return "apps";
  if (raw === "phone" || raw === "connect" || raw === "3" || raw === "4") return "phone";
  if (raw === "backups" || raw === "recovery" || raw === "5") return "backups";
  if (raw === "assistant" || raw === "agent" || raw === "ai") return "assistant";
  return null;
}

export function WelcomeWizardView({ query }: { query?: string }) {
  const { me, homestead, navigate, refreshTypes, refreshHomestead } = useHomestead();
  const isDesktop = desktopBridge.isDesktop();
  const desktopInfo = desktopBridge.initialState();

  const [view, setView] = useState<WizardViewMode>(() => {
    const fromQ = viewFromQuery(query);
    if (fromQ) return fromQ;
    try {
      const raw = localStorage.getItem(WIZARD_STEP_KEY);
      if (raw === "3" || raw === "phone") return "phone";
    } catch {
      // ignore
    }
    return "apps";
  });

  useEffect(() => {
    const fromQ = viewFromQuery(query);
    if (fromQ) setView(fromQ);
  }, [query]);

  // Step 2: Starter apps (pre-selected recommended apps, 1-click install & continue)
  const [examples, setExamples] = useState<any[]>([]);
  const [examplesLoaded, setExamplesLoaded] = useState(false);
  const [selectedIds, setSelectedIds] = useState<Set<string>>(
    () => new Set(RECOMMENDED_STARTER_IDS),
  );
  const [showMoreApps, setShowMoreApps] = useState(false);
  const [installingApps, setInstallingApps] = useState(false);

  // Step 3: Phone invite + live sign-in detection + Tailscale + quick family invite + Launch at Login
  const [invite, setInvite] = useState<any>(null);
  const [inviteLoading, setInviteLoading] = useState(false);
  const [phoneConnectedDevice, setPhoneConnectedDevice] = useState<string | null>(null);
  const baselineSessionsRef = useRef<Set<string> | null>(null);
  const [tailscale, setTailscale] = useState<any>(null);
  const [tailscaleBusy, setTailscaleBusy] = useState(false);
  const [launchAtLogin, setLaunchAtLogin] = useState(Boolean(desktopInfo?.launchAtLogin));
  const [familyModalOpen, setFamilyModalOpen] = useState(false);
  const [familyName, setFamilyName] = useState("");
  const [familyRole, setFamilyRole] = useState("member");
  const [familyBusy, setFamilyBusy] = useState(false);
  const [familyInvite, setFamilyInvite] = useState<{ name: string; invite: any } | null>(null);

  // Optional deep-linked Backups view
  const [backupSettings, setBackupSettings] = useState<any>(null);
  const [recoveryKey, setRecoveryKey] = useState<string | null>(null);
  const [backupBusy, setBackupBusy] = useState(false);
  const [folderBusy, setFolderBusy] = useState(false);
  const [backupStatusMsg, setBackupStatusMsg] = useState("");

  const [error, setError] = useState("");

  const goToView = useCallback((next: WizardViewMode) => {
    setView(next);
    setError("");
    try {
      if (next === "apps") localStorage.setItem(WIZARD_STEP_KEY, "2");
      else if (next === "phone") localStorage.setItem(WIZARD_STEP_KEY, "3");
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

  // Load view-specific data
  useEffect(() => {
    if (view === "apps") {
      api<{ results?: any[] }>("GET", "examples")
        .then((res) => {
          const list = res.results || [];
          setExamples(list);
          setSelectedIds((prev) => {
            const next = new Set<string>();
            for (const ex of list) {
              if (!ex.installed && prev.has(ex.id)) {
                next.add(ex.id);
              }
            }
            return next;
          });
        })
        .catch(() => {})
        .finally(() => setExamplesLoaded(true));
    } else if (view === "phone") {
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
    } else if (view === "backups") {
      api<any>("GET", "homestead/backup-settings")
        .then((res) => {
          setBackupSettings(res);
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
  }, [view, invite, me?.principal, recoveryKey]);

  // Live phone-connected polling on Phone step
  useEffect(() => {
    if (view !== "phone" || phoneConnectedDevice) return;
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
        const ids = new Set<string>(
          sessions.map((s) => String(s.id || s.token_id || "")).filter(Boolean),
        );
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
          toast.success("Phone connected");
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
  }, [view, phoneConnectedDevice]);

  const toggleAppSelection = (id: string) => {
    setSelectedIds((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  const selectStarterPack = (ids: string[], label: string) => {
    setSelectedIds((prev) => {
      const next = new Set(prev);
      for (const id of ids) next.add(id);
      return next;
    });
    setShowMoreApps(true);
    toast.success(`Selected ${label}`);
  };

  const handleInstallAndContinue = async () => {
    const toInstall = examples.filter((ex) => !ex.installed && selectedIds.has(ex.id));
    if (toInstall.length === 0) {
      goToView("phone");
      return;
    }
    setInstallingApps(true);
    setError("");
    try {
      for (const ex of toInstall) {
        await api("POST", "apps:installExample", { id: ex.id });
        setExamples((prev) => prev.map((x) => (x.id === ex.id ? { ...x, installed: true } : x)));
      }
      await refreshTypes();
      desktopBridge.notifyStateChanged();
      toast.success(
        toInstall.length === 1
          ? `${toInstall[0].display_name || toInstall[0].id} added`
          : `Added ${toInstall.length} apps`,
      );
      goToView("phone");
    } catch (e: any) {
      setError(e?.message || String(e));
    } finally {
      setInstallingApps(false);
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
      toast.success("Tailscale turned on");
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
      toast.success(`${person.display_name || trimmed} invited`);
    } catch (err: any) {
      toast.error(err?.message || "Could not invite person");
    } finally {
      setFamilyBusy(false);
    }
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
      setBackupStatusMsg(`Daily backups save to ${label || folderPath}.`);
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
      if (picked) await chooseBackupFolderPath(picked);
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
      `<!doctype html><html><head><title>${home} Recovery Key</title><style>body{font-family:-apple-system,system-ui,sans-serif;padding:40px;color:#111}h1{font-size:22px;margin:0 0 8px}p{color:#444;line-height:1.5}.key{margin:24px 0;padding:18px;border:2px solid #222;border-radius:10px;font-family:ui-monospace,monospace;font-size:20px;font-weight:700;letter-spacing:0.12em;text-align:center;word-break:break-all}</style></head><body><h1>${home} Recovery Key</h1><p>Keep this somewhere safe. It unlocks your encrypted backups if you ever switch computers.</p><div class="key">${recoveryKey}</div><p>Saved on ${new Date().toLocaleDateString()}.</p></body></html>`,
    );
    w.document.close();
    w.focus();
    w.print();
  };

  const emblem = homesteadEmblem(homestead);
  const skipLink = (
    <button
      type="button"
      onClick={() => finish(true)}
      className="text-[13px] font-medium text-muted-foreground transition-colors duration-150 hover:text-foreground"
    >
      {isDesktop ? "Open Homestead" : "Skip to Home"}
    </button>
  );

  // Order recommended starter apps first, hide the rest behind a quiet disclosure
  const recommendedExamples = examples.filter((ex) => RECOMMENDED_STARTER_IDS.includes(ex.id));
  const extraExamples = examples.filter((ex) => !RECOMMENDED_STARTER_IDS.includes(ex.id));
  const visibleExamples =
    recommendedExamples.length > 0
      ? showMoreApps
        ? [...recommendedExamples, ...extraExamples]
        : recommendedExamples
      : examples;
  const selectedInstallCount = examples.filter(
    (ex) => !ex.installed && selectedIds.has(ex.id),
  ).length;

  const pickedInvite = bestPhoneInvite(invite);
  const inviteUrl = pickedInvite.url || invite?.invite_link || "";
  const inviteSvg = pickedInvite.svg || invite?.qr_svg || "";
  const suggestedFolders: Array<{ name: string; path: string }> = Array.isArray(
    backupSettings?.suggested_folders,
  )
    ? backupSettings.suggested_folders
    : [];

  return (
    <>
      {/* Step 2 of 3: Starter Apps */}
      {view === "apps" && (
        <SetupLayout
          step={2}
          onSelectStep={(n) => goToView(n === 2 ? "apps" : "phone")}
          topRight={skipLink}
          emblem={emblem}
          title="Add starter apps"
          subtitle="We picked three to start with. Uncheck any you don't need."
        >
          <div className="space-y-5">
            {error && (
              <Alert variant="destructive">
                <AlertDescription>{error}</AlertDescription>
              </Alert>
            )}

            {!examplesLoaded ? (
              <div className="flex items-center gap-2 py-8 text-sm text-muted-foreground">
                <Loader2 className="size-4 animate-spin" />
                Loading starter apps…
              </div>
            ) : (
              <>
                <div className="grid gap-2.5 sm:grid-cols-2">
                  <button
                    type="button"
                    disabled={installingApps}
                    onClick={() => selectStarterPack(["documents", "receipts"], "Paperwork Autopilot Pack")}
                    className="rounded-xl border border-primary/25 bg-accent/30 p-3 text-left transition-colors hover:bg-accent/55"
                  >
                    <div className="text-sm font-semibold text-foreground">Paperwork Autopilot</div>
                    <p className="mt-0.5 text-xs text-muted-foreground">
                      Documents → Receipts: drop bills or PDFs into Inbox and auto-file them.
                    </p>
                  </button>
                  <button
                    type="button"
                    disabled={installingApps}
                    onClick={() => selectStarterPack(["recipes", "grocery-list"], "Kitchen & Groceries Pack")}
                    className="rounded-xl border border-primary/25 bg-accent/30 p-3 text-left transition-colors hover:bg-accent/55"
                  >
                    <div className="text-sm font-semibold text-foreground">Kitchen &amp; Groceries</div>
                    <p className="mt-0.5 text-xs text-muted-foreground">
                      Recipes ↔ Grocery List: save recipes and push ingredients to the shared list.
                    </p>
                  </button>
                </div>
                <div className="divide-y divide-border/70 border-y border-border/70">
                {visibleExamples.map((ex) => {
                  const installed = Boolean(ex.installed);
                  const checked = installed || selectedIds.has(ex.id);
                  return (
                    <button
                      key={ex.id}
                      type="button"
                      role="checkbox"
                      aria-checked={checked}
                      disabled={installed || installingApps}
                      onClick={() => !installed && toggleAppSelection(ex.id)}
                      className={cn(
                        "flex w-full items-center gap-3.5 py-3.5 text-left transition-colors duration-150 ease-[cubic-bezier(0.22,1,0.36,1)] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring",
                        !installed && "hover:bg-muted/40",
                        installed && "cursor-default",
                      )}
                    >
                      <AppIcon app={ex} size="sm" />
                      <div className="min-w-0 flex-1">
                        <div className="text-[15px] font-medium text-foreground">
                          {ex.display_name || ex.id}
                        </div>
                        {ex.description && (
                          <p className="line-clamp-2 text-sm leading-snug text-muted-foreground">
                            {ex.description}
                          </p>
                        )}
                      </div>
                      <div className="shrink-0 pl-2">
                        {installed ? (
                          <span className="inline-flex items-center gap-1 text-[13px] font-medium text-primary">
                            <Check className="size-4" />
                            Added
                          </span>
                        ) : (
                          <span
                            aria-hidden="true"
                            className={cn(
                              "flex size-5 items-center justify-center rounded-full border transition-[background-color,border-color,color] duration-150",
                              checked
                                ? "border-primary bg-primary text-primary-foreground"
                                : "border-input bg-background text-transparent",
                            )}
                          >
                            <Check className="size-3 stroke-[3]" />
                          </span>
                        )}
                      </div>
                    </button>
                  );
                })}
                </div>
              </>
            )}

            {extraExamples.length > 0 && (
              <div className="text-center">
                <button
                  type="button"
                  onClick={() => setShowMoreApps((prev) => !prev)}
                  className="text-[13px] font-medium text-muted-foreground transition-colors duration-150 hover:text-foreground"
                >
                  {showMoreApps
                    ? "Show fewer apps"
                    : `See ${extraExamples.length} more starter apps`}
                </button>
              </div>
            )}

            <div className="flex items-center justify-between gap-3 pt-1">
              <button
                type="button"
                disabled={installingApps}
                onClick={() => goToView("phone")}
                className="text-sm font-medium text-muted-foreground transition-colors duration-150 hover:text-foreground disabled:opacity-50"
              >
                Skip apps
              </button>
              <Button
                type="button"
                className="h-11 px-6 text-[15px] font-medium"
                disabled={installingApps}
                onClick={handleInstallAndContinue}
              >
                {installingApps ? (
                  <>
                    <Loader2 className="mr-2 size-4 animate-spin" />
                    Adding apps…
                  </>
                ) : selectedInstallCount > 0 ? (
                  `Add ${selectedInstallCount} ${selectedInstallCount === 1 ? "app" : "apps"}`
                ) : (
                  "Continue"
                )}
              </Button>
            </div>
          </div>
        </SetupLayout>
      )}

      {/* Step 3 of 3: Connect Your Phone */}
      {view === "phone" && (
        <SetupLayout
          step={3}
          onSelectStep={(n) => goToView(n === 2 ? "apps" : "phone")}
          topRight={skipLink}
          emblem={
            phoneConnectedDevice ? (
              <CheckCircle2 className="size-6 text-primary" />
            ) : (
              emblem
            )
          }
          title={phoneConnectedDevice ? "Phone connected" : "Connect your phone"}
          subtitle={
            phoneConnectedDevice
              ? `${phoneConnectedDevice} joined your Homestead and is ready to use.`
              : "Scan this code with your phone camera on the same Wi-Fi."
          }
          footer={
            <>
              <button
                type="button"
                onClick={() => {
                  setFamilyInvite(null);
                  setFamilyModalOpen(true);
                }}
                className="inline-flex items-center gap-1.5 font-medium text-foreground underline decoration-border underline-offset-4 transition-colors duration-150 hover:text-primary hover:decoration-primary"
              >
                <UserPlus className="size-3.5" />
                Invite someone else
              </button>
              <span aria-hidden="true" className="hidden text-border sm:inline">·</span>
              <span>Backups and AI are always ready in Settings.</span>
            </>
          }
        >
          <div className="space-y-4">
            {error && (
              <Alert variant="destructive">
                <AlertDescription>{error}</AlertDescription>
              </Alert>
            )}

            {phoneConnectedDevice ? (
              <div className="rounded-xl bg-accent/55 px-4 py-4 text-sm text-foreground">
                You can open your apps from your phone anytime, and add it to your Home Screen from
                the browser share menu.
              </div>
            ) : inviteLoading ? (
              <div className="flex flex-col items-center justify-center gap-2.5 py-10 text-sm text-muted-foreground">
                <Loader2 className="size-5 animate-spin text-primary" />
                <span>Preparing your personal QR code…</span>
              </div>
            ) : inviteSvg ? (
              <div className="flex flex-col items-center space-y-3.5">
                <div className="rounded-2xl bg-white p-3 shadow-xs ring-1 ring-border/70">
                  <QrCode svg={inviteSvg} className="size-40 border-0 p-0 shadow-none" />
                </div>

                <div className="flex items-center gap-2">
                  <Button
                    type="button"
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
                    type="button"
                    size="sm"
                    variant="outline"
                    onClick={() => handleShareUrl(inviteUrl)}
                  >
                    <Share2 className="mr-1.5 size-3.5" />
                    Share
                  </Button>
                </div>

                <p className="text-center text-[13px] text-muted-foreground">
                  No password needed. Waiting for your phone to scan…
                </p>
              </div>
            ) : (
              <div className="rounded-xl bg-muted/45 px-4 py-4 text-sm text-muted-foreground">
                Your Homestead is only reachable on this computer right now. Turn on Tailscale or a
                front door in Remote access to connect phones.
              </div>
            )}

            {tailscale?.running && !tailscale?.active && tailscale?.origin && (
              <div className="flex items-center justify-between gap-3 border-t border-border/70 pt-4">
                <div className="min-w-0">
                  <div className="text-sm font-medium text-foreground">Tailscale detected</div>
                  <p className="text-[13px] text-muted-foreground">
                    Reach your Homestead away from home too.
                  </p>
                </div>
                <Button
                  type="button"
                  size="sm"
                  variant="outline"
                  disabled={tailscaleBusy}
                  onClick={handleEnableTailscale}
                >
                  {tailscaleBusy ? "Turning on…" : "Turn on"}
                </Button>
              </div>
            )}

            {isDesktop && (
              <div className="flex items-center justify-between gap-3 border-t border-border/70 pt-4">
                <div className="min-w-0">
                  <Label htmlFor="wizard-launch-login" className="text-sm font-medium">
                    Start Homestead when I log in
                  </Label>
                  <p className="text-[13px] text-muted-foreground">
                    Runs quietly in your menu bar so phones stay connected.
                  </p>
                </div>
                <Switch
                  id="wizard-launch-login"
                  checked={launchAtLogin}
                  onCheckedChange={async (checked) => {
                    setLaunchAtLogin(checked);
                    const actual = await desktopBridge
                      .setLaunchAtLogin(checked)
                      .catch(() => !checked);
                    setLaunchAtLogin(actual);
                  }}
                />
              </div>
            )}

            <div className="flex items-center justify-between gap-3 pt-1">
              <Button type="button" variant="ghost" onClick={() => goToView("apps")}>
                <ArrowLeft className="mr-1.5 size-4" />
                Back
              </Button>
              <Button
                type="button"
                className="h-11 px-6 text-[15px] font-medium"
                onClick={() => finish(true)}
              >
                Open your Homestead
              </Button>
            </div>
          </div>
        </SetupLayout>
      )}

      {/* Optional direct deep-link: Backups & recovery */}
      {view === "backups" && (
        <SetupLayout
          step={null}
          topRight={skipLink}
          emblem={<ShieldCheck className="size-5 text-primary" />}
          title="Backups & recovery"
          subtitle="Encrypted daily backups stay on your computer. Save this key to unlock them if you switch devices."
        >
          <div className="space-y-5">
            {error && (
              <Alert variant="destructive">
                <AlertDescription>{error}</AlertDescription>
              </Alert>
            )}

            <div className="space-y-3">
              {backupSettings?.recovery_key_set && !recoveryKey ? (
                <p className="rounded-xl bg-accent/55 px-4 py-3.5 text-sm text-foreground">
                  Your recovery key is set and encrypted backups are active.
                </p>
              ) : recoveryKey ? (
                <div className="space-y-3">
                  <div className="rounded-xl border border-primary/25 bg-accent/45 px-4 py-3.5 text-center font-mono text-sm font-semibold tracking-wider text-foreground break-all select-all">
                    {recoveryKey}
                  </div>
                  <div className="flex flex-wrap gap-2">
                    <Button
                      type="button"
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
                        type="button"
                        size="sm"
                        variant="outline"
                        onClick={() => desktopBridge.saveRecoveryPdf(recoveryKey).catch(() => {})}
                      >
                        <Download className="mr-1.5 size-3.5" />
                        Save PDF
                      </Button>
                    ) : (
                      <Button
                        type="button"
                        size="sm"
                        variant="outline"
                        onClick={() =>
                          downloadText(
                            "homestead-recovery-key.txt",
                            `Homestead Recovery Key\n\n${recoveryKey}\n\nKeep this somewhere safe.`,
                          )
                        }
                      >
                        <Download className="mr-1.5 size-3.5" />
                        Download
                      </Button>
                    )}
                    <Button type="button" size="sm" variant="outline" onClick={handlePrintRecoveryKey}>
                      <Printer className="mr-1.5 size-3.5" />
                      Print
                    </Button>
                  </div>
                </div>
              ) : (
                <Button type="button" variant="outline" onClick={generateRecoveryKey} disabled={backupBusy}>
                  {backupBusy ? "Creating recovery key…" : "Create recovery key"}
                </Button>
              )}
            </div>

            {(suggestedFolders.length > 0 || isDesktop) && (
              <div className="space-y-2.5 border-t border-border/70 pt-4">
                <div className="text-sm font-medium text-foreground">Backup folder</div>
                {suggestedFolders.length > 0 && (
                  <div className="divide-y divide-border/70 border-y border-border/70">
                    {suggestedFolders.map((sf) => {
                      const selected = backupSettings?.folder === sf.path;
                      return (
                        <div
                          key={sf.path}
                          className="flex items-center justify-between gap-3 py-2.5"
                        >
                          <div className="min-w-0">
                            <div className="text-sm font-medium text-foreground">{sf.name}</div>
                            <div className="truncate font-mono text-[13px] text-muted-foreground">
                              {sf.path}
                            </div>
                          </div>
                          {selected ? (
                            <span className="inline-flex shrink-0 items-center gap-1 text-[13px] font-medium text-primary">
                              <Check className="size-4" />
                              Active
                            </span>
                          ) : (
                            <Button
                              type="button"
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

                {isDesktop && (
                  <div className="flex items-center justify-between gap-3 pt-1">
                    <span className="truncate font-mono text-[13px] text-muted-foreground">
                      {backupSettings?.folder || "On this Mac"}
                    </span>
                    <Button
                      type="button"
                      size="sm"
                      variant="outline"
                      disabled={folderBusy}
                      onClick={handleNativeFolderPick}
                    >
                      <FolderOpen className="mr-1.5 size-3.5" />
                      Choose folder
                    </Button>
                  </div>
                )}
                {backupStatusMsg && (
                  <p className="text-[13px] text-primary">{backupStatusMsg}</p>
                )}
              </div>
            )}

            <div className="flex items-center justify-between gap-3 pt-1">
              <Button type="button" variant="ghost" onClick={() => goToView("phone")}>
                <ArrowLeft className="mr-1.5 size-4" />
                Back
              </Button>
              <Button
                type="button"
                className="h-11 px-6 text-[15px] font-medium"
                onClick={() => finish(true)}
              >
                Open your Homestead
              </Button>
            </div>
          </div>
        </SetupLayout>
      )}

      {/* Optional direct deep-link: AI Assistant */}
      {view === "assistant" && (
        <SetupLayout
          step={null}
          topRight={skipLink}
          emblem={<Sparkles className="size-5 text-primary" />}
          title="Connect your AI assistant"
          subtitle="Connect Claude, ChatGPT, Gemini, or Cursor once over MCP with scoped household permissions."
        >
          <div className="space-y-5">
            <div className="rounded-xl border border-border bg-muted/30 p-4 text-sm text-muted-foreground">
              Manage your MCP endpoint, per-collection agent grants, and copyable Backend Prompt
              anytime from <strong>AI &amp; Agents</strong>.
            </div>
            <div className="flex items-center justify-between gap-3 pt-1">
              <Button type="button" variant="ghost" onClick={() => goToView("apps")}>
                <ArrowLeft className="mr-1.5 size-4" />
                Back
              </Button>
              <div className="flex items-center gap-2">
                <Button type="button" variant="outline" onClick={() => navigate("/ai")}>
                  Open AI &amp; Agents
                </Button>
                <Button
                  type="button"
                  className="h-11 px-6 text-[15px] font-medium"
                  onClick={() => goToView("phone")}
                >
                  Continue
                </Button>
              </div>
            </div>
          </div>
        </SetupLayout>
      )}

      {/* Quick Invite Family Modal */}
      <Dialog open={familyModalOpen} onOpenChange={setFamilyModalOpen}>
        <DialogContent className="sm:max-w-md">
          <DialogHeader>
            <DialogTitle>Invite someone else</DialogTitle>
            <DialogDescription>
              They can scan the QR code or tap the link on their phone. No password needed.
            </DialogDescription>
          </DialogHeader>
          {familyInvite ? (
            <div className="space-y-4">
              <p className="text-sm text-foreground">
                Invite ready for <strong>{familyInvite.name}</strong>.
              </p>
              {(() => {
                const picked = bestPhoneInvite(familyInvite.invite);
                const url = picked.url || familyInvite.invite?.invite_link || "";
                const svg = picked.svg || familyInvite.invite?.qr_svg || "";
                return (
                  <>
                    {svg && (
                      <div className="flex justify-center">
                        <div className="rounded-2xl bg-white p-3 ring-1 ring-border/70">
                          <QrCode svg={svg} className="size-44 border-0 p-0 shadow-none" />
                        </div>
                      </div>
                    )}
                    <div className="flex flex-wrap items-center gap-2">
                      <Button
                        type="button"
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
                      <Button type="button" size="sm" variant="outline" onClick={() => handleShareUrl(url)}>
                        <Share2 className="mr-1.5 size-3.5" />
                        Share
                      </Button>
                      <Button
                        type="button"
                        size="sm"
                        className="ml-auto"
                        onClick={() => setFamilyModalOpen(false)}
                      >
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
                <Label htmlFor="wiz-fam-name" className="text-sm font-medium">
                  Name
                </Label>
                <Input
                  id="wiz-fam-name"
                  value={familyName}
                  onChange={(e) => setFamilyName(e.target.value)}
                  placeholder="Sam"
                  className="h-11 text-[15px]"
                  required
                  autoFocus
                />
              </div>
              <div className="space-y-1.5">
                <Label htmlFor="wiz-fam-role" className="text-sm font-medium">
                  Role
                </Label>
                <Select value={familyRole} onValueChange={setFamilyRole}>
                  <SelectTrigger id="wiz-fam-role" className="h-11 w-full">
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
                <Button type="button" variant="ghost" onClick={() => setFamilyModalOpen(false)}>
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
    </>
  );
}
