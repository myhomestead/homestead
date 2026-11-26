import { useEffect, useState } from "react";
import { Check, Copy, Download, ShieldCheck, Smartphone, Sparkles } from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { downloadText } from "@/lib/format";
import { useHomestead } from "../context/HomesteadContext";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Checkbox } from "@/components/ui/checkbox";
import { Label } from "@/components/ui/label";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { QrCode } from "@/components/shared/qr-code";
import { WishForAppCard } from "../components/WishForAppCard";
import { bestPhoneInvite } from "../components/InviteCard";

const WIZARD_STEP_KEY = "homestead.wizard.step";
const WIZARD_DONE_KEY = "homestead.wizard.done";

const STEPS = [
  { n: 1, label: "Apps" },
  { n: 2, label: "Phone" },
  { n: 3, label: "Backups" },
];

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

  // Step 1: Starter apps
  const [examples, setExamples] = useState<any[]>([]);
  const [installingId, setInstallingId] = useState<string | null>(null);

  // Step 2: Phone invite
  const [invite, setInvite] = useState<any>(null);
  const [inviteLoading, setInviteLoading] = useState(false);

  // Step 3: Backups & recovery key
  const [backupSettings, setBackupSettings] = useState<any>(null);
  const [recoveryKey, setRecoveryKey] = useState<string | null>(null);
  const [confirmed, setConfirmed] = useState(false);
  const [backupBusy, setBackupBusy] = useState(false);
  const [error, setError] = useState("");

  const goToStep = (n: number) => {
    const clamped = Math.max(1, Math.min(STEPS.length, n));
    setStep(clamped);
    setError("");
    try {
      localStorage.setItem(WIZARD_STEP_KEY, String(clamped));
    } catch {
      // ignore
    }
  };

  const finish = () => {
    try {
      localStorage.setItem(WIZARD_DONE_KEY, "1");
      localStorage.removeItem(WIZARD_STEP_KEY);
    } catch {
      // ignore
    }
    navigate("#/");
  };

  useEffect(() => {
    if (step === 1) {
      api<{ results?: any[] }>("GET", "examples")
        .then((res) => setExamples(res.results || []))
        .catch(() => {});
    } else if (step === 2) {
      if (!invite && me?.principal) {
        const personId = me.principal.replace(/^people\//, "");
        setInviteLoading(true);
        api("POST", `people/${personId}:createInvite`, { max_devices: 3 })
          .then((inv) => setInvite(inv))
          .catch((e: any) => setError(e?.message || String(e)))
          .finally(() => setInviteLoading(false));
      }
    } else if (step === 3) {
      api("GET", "homestead/backup-settings")
        .then((res) => setBackupSettings(res))
        .catch(() => {});
    }
  }, [step, invite, me?.principal]);

  const installPack = async (ids: string[], packLabel: string) => {
    setInstallingId(packLabel);
    setError("");
    try {
      for (const id of ids) {
        const match = examples.find((x) => x.id === id);
        if (match && !match.installed) {
          await api("POST", "apps:installExample", { id });
        }
      }
      await refreshTypes();
      setExamples((prev) => prev.map((x) => (ids.includes(x.id) ? { ...x, installed: true } : x)));
      toast.success(`${packLabel} installed! Drop your first item into the Home Screen Inbox.`);
    } catch (e: any) {
      setError(e?.message || String(e));
    } finally {
      setInstallingId(null);
    }
  };

  const installExample = async (ex: any) => {
    setInstallingId(ex.id);
    setError("");
    try {
      await api("POST", "apps:installExample", { id: ex.id });
      await refreshTypes();
      setExamples((prev) => prev.map((x) => (x.id === ex.id ? { ...x, installed: true } : x)));
      toast.success(`${ex.display_name} installed!`);
    } catch (e: any) {
      setError(e?.message || String(e));
    } finally {
      setInstallingId(null);
    }
  };

  const generateRecoveryKey = async () => {
    setBackupBusy(true);
    setError("");
    try {
      const res = await api<any>("POST", "homestead:generateRecoveryKey", {});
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

  const pickedInvite = bestPhoneInvite(invite);

  return (
    <div className="mx-auto max-w-2xl space-y-6 py-4">
      <div className="flex items-center justify-between">
        <div>
          <h1 className="text-2xl font-semibold tracking-tight text-foreground">
            Welcome to {(homestead?.display_name as string) || "Your Homestead"}
          </h1>
          <p className="text-sm text-muted-foreground">
            Let's get a few essentials ready. You can skip any step and come back later.
          </p>
        </div>
        <Button variant="ghost" size="sm" onClick={finish}>
          Skip setup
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
              className={`flex flex-1 items-center justify-center gap-2 rounded-lg border px-3 py-2 text-xs font-medium transition-colors ${
                active
                  ? "border-primary bg-primary/10 text-primary"
                  : done
                    ? "border-border bg-card text-foreground"
                    : "border-border bg-muted/40 text-muted-foreground"
              }`}
            >
              <span className="flex size-5 items-center justify-center rounded-full bg-background text-[11px] font-semibold">
                {done ? <Check className="size-3 text-primary" /> : s.n}
              </span>
              {s.label}
            </button>
          );
        })}
      </div>

      {error && (
        <Alert variant="destructive">
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {step === 1 && (
        <div className="space-y-4">
          <Card>
            <CardHeader>
              <CardTitle className="flex items-center gap-2 text-lg">
                <Sparkles className="size-5 text-primary" />
                Pick a meshed starter pack
              </CardTitle>
              <CardDescription>
                Everything stays in one private SQLite vault on your computer. Starter packs connect
                automatically — drop a PDF or recipe into your Home Screen Inbox and watch it file
                and mesh across apps.
              </CardDescription>
            </CardHeader>
            <CardContent className="space-y-4">
              <div className="grid gap-3 sm:grid-cols-2">
                <div className="flex flex-col justify-between gap-3 rounded-xl border border-primary/25 bg-accent/30 p-4">
                  <div>
                    <div className="font-semibold text-sm text-foreground">
                      Paperwork Autopilot Pack
                    </div>
                    <p className="mt-1 text-xs text-muted-foreground">
                      <strong>Documents → Receipts:</strong> Drop any bill, scan, or tax PDF once;
                      local AI classifies it and mirrors medical/charitable receipts automatically.
                    </p>
                  </div>
                  <Button
                    size="sm"
                    disabled={installingId !== null}
                    onClick={() => installPack(["documents", "receipts"], "Paperwork Pack")}
                  >
                    {installingId === "Paperwork Pack" ? "Installing…" : "Install Paperwork Pack"}
                  </Button>
                </div>

                <div className="flex flex-col justify-between gap-3 rounded-xl border border-primary/25 bg-accent/30 p-4">
                  <div>
                    <div className="font-semibold text-sm text-foreground">
                      Kitchen &amp; Groceries Pack
                    </div>
                    <p className="mt-1 text-xs text-muted-foreground">
                      <strong>Recipes ↔ Grocery List:</strong> Save recipes from text or photos, push
                      ingredients to the live shared grocery list, and drop quick items in the Inbox.
                    </p>
                  </div>
                  <Button
                    size="sm"
                    disabled={installingId !== null}
                    onClick={() => installPack(["recipes", "grocery-list"], "Kitchen Pack")}
                  >
                    {installingId === "Kitchen Pack" ? "Installing…" : "Install Kitchen Pack"}
                  </Button>
                </div>
              </div>

              <div className="grid gap-3 sm:grid-cols-2">
                {examples.map((ex) => (
                  <div
                    key={ex.id}
                    className="flex flex-col justify-between gap-3 rounded-xl border border-border bg-background/60 p-4"
                  >
                    <div>
                      <div className="font-medium text-foreground">{ex.display_name || ex.id}</div>
                      {ex.description && (
                        <p className="mt-1 text-xs text-muted-foreground">{ex.description}</p>
                      )}
                    </div>
                    <div>
                      {ex.installed ? (
                        <Badge variant="secondary">Installed</Badge>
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
              <div className="flex justify-end pt-2">
                <Button onClick={() => goToStep(2)}>Next: Connect your phone</Button>
              </div>
            </CardContent>
          </Card>

          <WishForAppCard source="wizard" />
        </div>
      )}

      {step === 2 && (
        <Card>
          <CardHeader>
            <CardTitle className="flex items-center gap-2 text-lg">
              <Smartphone className="size-5 text-primary" />
              Connect your phone
            </CardTitle>
            <CardDescription>
              Scan this QR code with your phone camera to open your Homestead without typing a password.
            </CardDescription>
          </CardHeader>
          <CardContent className="space-y-4">
            {inviteLoading ? (
              <p className="text-sm text-muted-foreground">Creating your phone invite…</p>
            ) : pickedInvite.svg || invite?.qr_svg ? (
              <div className="flex flex-col items-center gap-4 sm:flex-row sm:items-start">
                <QrCode svg={pickedInvite.svg || invite.qr_svg} />
                <div className="min-w-0 flex-1 space-y-3">
                  <p className="text-sm text-foreground">
                    Point your phone's camera at the QR code, or copy the link below.
                  </p>
                  <code className="block break-all rounded-lg border border-border bg-muted/60 p-2.5 text-xs">
                    {pickedInvite.url || invite.invite_link}
                  </code>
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
                </div>
              </div>
            ) : (
              <p className="text-sm text-muted-foreground">
                You can set up Home Wi-Fi HTTPS, Tailscale, or a front door anytime in{" "}
                <a href="#/front-door" className="font-medium text-primary underline">
                  Front door
                </a>
                .
              </p>
            )}
            <div className="flex justify-between pt-2">
              <Button variant="outline" onClick={() => goToStep(1)}>
                Back
              </Button>
              <Button onClick={() => goToStep(3)}>Next: Encrypted backups</Button>
            </div>
          </CardContent>
        </Card>
      )}

      {step === 3 && (
        <Card>
          <CardHeader>
            <CardTitle className="flex items-center gap-2 text-lg">
              <ShieldCheck className="size-5 text-primary" />
              Turn on encrypted backups
            </CardTitle>
            <CardDescription>
              Your recovery key encrypts your backups and lets you restore your Homestead if this computer is ever lost.
            </CardDescription>
          </CardHeader>
          <CardContent className="space-y-4">
            {backupSettings?.recovery_key_set && !recoveryKey ? (
              <Alert>
                <AlertDescription>
                  Encrypted backups are already configured and saving to{" "}
                  <span className="font-mono text-xs">{backupSettings.folder || "default folder"}</span>.
                </AlertDescription>
              </Alert>
            ) : recoveryKey ? (
              <div className="space-y-3">
                <div className="rounded-xl border border-primary/30 bg-accent/50 p-4 font-mono text-sm font-semibold tracking-wider text-foreground break-all">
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
                  <Button
                    size="sm"
                    variant="outline"
                    onClick={() =>
                      downloadText(
                        "homestead-recovery-key.txt",
                        `Homestead Recovery Key\n\n${recoveryKey}\n\nKeep this in a safe place (like a password manager or printed in a folder).`,
                      )
                    }
                  >
                    <Download className="mr-1.5 size-3.5" />
                    Download key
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

            <div className="flex justify-between pt-2">
              <Button variant="outline" onClick={() => goToStep(2)}>
                Back
              </Button>
              <Button
                onClick={finish}
                disabled={Boolean(recoveryKey && !confirmed)}
              >
                Finish & open your Homestead
              </Button>
            </div>
          </CardContent>
        </Card>
      )}
    </div>
  );
}
