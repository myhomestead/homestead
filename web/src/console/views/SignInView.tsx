import { useEffect, useRef, useState, type FormEvent } from "react";
import { ChevronDown, KeyRound, Mail, ShieldAlert, Smartphone, UserRound } from "lucide-react";
import { api } from "@/lib/api";
import { idFromName } from "@/lib/format";
import { homesteadEmblem } from "@/lib/theme";
import { passkeySignIn } from "@/lib/webauthn";
import { cn } from "@/lib/utils";
import { useHomestead } from "../context/HomesteadContext";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible";

export function safeSignInNext(hash: string): string | null {
  const m = hash.match(/^#\/signin\?next=(.+)$/);
  if (!m) return null;
  let next: string;
  try {
    next = decodeURIComponent(m[1]);
  } catch {
    return null;
  }
  if (
    /^(?:\/sandboxes\/[a-z0-9-]+)?\/v1\/(?:apps\/[a-z0-9-]+:authorizePage(?:\?[^#\s]*)?|shares\/[a-z0-9-]+:open)$/.test(
      next,
    )
  ) {
    return next;
  }
  return null;
}

export function SignInView() {
  const { homestead, capabilities, hash } = useHomestead();
  const isHomebase = !capabilities.features.apps;
  const passkeysOk = Boolean(window.isSecureContext && window.PublicKeyCredential);
  const [passkeyErr, setPasskeyErr] = useState("");
  const [passkeyBusy, setPasskeyBusy] = useState(false);

  // Email + Password sign-in (Auth v2 superuser operator sign-in)
  const [pwEmail, setPwEmail] = useState("");
  const [pwPassword, setPwPassword] = useState("");
  const [pwBusy, setPwBusy] = useState(false);
  const [pwErr, setPwErr] = useState("");
  const [pwOpen, setPwOpen] = useState(false);

  // 6-digit pairing state
  const [pairCode, setPairCode] = useState<string | null>(null);
  const [pairStatus, setPairStatus] = useState("");
  const [pairErr, setPairErr] = useState("");
  const [pairBusy, setPairBusy] = useState(false);
  const claimTimerRef = useRef<ReturnType<typeof setInterval> | null>(null);

  // Secondary options disclosures
  const [altMethodOpen, setAltMethodOpen] = useState(false);
  const [who, setWho] = useState(() => {
    try {
      return localStorage.getItem("homestead.person") || "";
    } catch {
      return "";
    }
  });
  const [namedErr, setNamedErr] = useState("");
  const [namedOpen, setNamedOpen] = useState(false);

  const [recKey, setRecKey] = useState("");
  const [recErr, setRecErr] = useState("");
  const [recOpen, setRecOpen] = useState(false);

  useEffect(() => {
    return () => {
      if (claimTimerRef.current) clearInterval(claimTimerRef.current);
    };
  }, []);

  const startPairing = async () => {
    if (claimTimerRef.current) clearInterval(claimTimerRef.current);
    setPairErr("");
    setPairBusy(true);
    setPairStatus("Getting a 6-digit code…");
    try {
      const started = await api<any>("POST", "device-pairings", {});
      setPairCode(started.code);
      setPairStatus("Enter this code on your Homestead computer to approve.");
      claimTimerRef.current = setInterval(async () => {
        try {
          const res = await api<any>("POST", `device-pairings/${started.id}:claim`, {
            poll_secret: started.poll_secret,
            set_cookie: true,
          });
          if (res.state === "approved") {
            if (claimTimerRef.current) clearInterval(claimTimerRef.current);
            setPairStatus("Approved. Signing you in…");
            window.location.reload();
          } else if (res.state === "denied") {
            if (claimTimerRef.current) clearInterval(claimTimerRef.current);
            setPairCode(null);
            setPairErr("That sign-in request was declined. You can request a fresh code below.");
          } else if (typeof res.expires_in === "number") {
            const mins = Math.floor(res.expires_in / 60);
            const secs = String(res.expires_in % 60).padStart(2, "0");
            setPairStatus(
              `Enter this code on your Homestead computer and tap Approve (${mins}:${secs} left).`,
            );
          }
        } catch (e: any) {
          if (e?.status === 404) {
            if (claimTimerRef.current) clearInterval(claimTimerRef.current);
            setPairCode(null);
            setPairStatus("That code expired. Request a fresh code below.");
          }
        }
      }, 2000);
    } catch (err: any) {
      setPairErr(err?.message || String(err));
      setPairStatus("");
    } finally {
      setPairBusy(false);
    }
  };

  const handleOneTapPasskey = async () => {
    setPasskeyErr("");
    setPasskeyBusy(true);
    try {
      await passkeySignIn();
      window.location.reload();
    } catch (err: any) {
      setPasskeyErr(err?.message || String(err));
    } finally {
      setPasskeyBusy(false);
    }
  };

  const handleNamedSignIn = async (e: FormEvent) => {
    e.preventDefault();
    setNamedErr("");
    const person = idFromName(who);
    try {
      await passkeySignIn(person);
      try {
        localStorage.setItem("homestead.person", person);
      } catch {
        // ignore
      }
      window.location.reload();
    } catch (err: any) {
      setNamedErr(err?.message || String(err));
    }
  };

  const handlePasswordSignIn = async (e: FormEvent) => {
    e.preventDefault();
    setPwErr("");
    setPwBusy(true);
    try {
      await api("POST", "superusers:signInWithPassword", {
        email: pwEmail.trim(),
        password: pwPassword,
        set_cookie: true,
      });
      window.location.reload();
    } catch (err: any) {
      setPwErr(err?.message || String(err));
    } finally {
      setPwBusy(false);
    }
  };

  const handleRecover = async (e: FormEvent) => {
    e.preventDefault();
    setRecErr("");
    try {
      await api("POST", "sessions:recover", { recovery_key: recKey.trim(), set_cookie: true });
      window.location.reload();
    } catch (err: any) {
      setRecErr(err?.message || String(err));
    }
  };

  const next = safeSignInNext(hash);
  const homeName = (homestead?.display_name as string) || (isHomebase ? "Homebase" : "Your Homestead");
  const emblem = homesteadEmblem(homestead);

  const passwordForm = (
    <form onSubmit={handlePasswordSignIn} className="space-y-3">
      <div className="space-y-1.5">
        <Label htmlFor="signin-email" className="text-sm font-medium">
          Superuser email
        </Label>
        <Input
          id="signin-email"
          type="email"
          value={pwEmail}
          onChange={(e) => setPwEmail(e.target.value)}
          placeholder="admin@example.com"
          autoComplete="email"
          required
        />
      </div>
      <div className="space-y-1.5">
        <Label htmlFor="signin-password" className="text-sm font-medium">
          Password
        </Label>
        <Input
          id="signin-password"
          type="password"
          value={pwPassword}
          onChange={(e) => setPwPassword(e.target.value)}
          autoComplete="current-password"
          required
        />
      </div>
      {pwErr && (
        <Alert variant="destructive">
          <AlertDescription>{pwErr}</AlertDescription>
        </Alert>
      )}
      <Button type="submit" disabled={pwBusy} className="h-11 w-full text-[15px] font-medium">
        <Mail className="mr-2 size-4" />
        {pwBusy ? "Signing in…" : "Sign in with email & password"}
      </Button>
    </form>
  );

  const pairingSection = (
    <div className="space-y-3">
      {pairCode ? (
        <div className="space-y-3 text-center">
          <div
            aria-live="polite"
            className="rounded-xl border border-primary/25 bg-accent/55 py-4 font-mono text-3xl font-bold tracking-[0.25em] text-foreground tabular-nums"
          >
            {pairCode}
          </div>
          {pairStatus && <p className="text-[13px] text-muted-foreground">{pairStatus}</p>}
          <Button type="button" variant="outline" size="sm" onClick={startPairing}>
            Get a new code
          </Button>
        </div>
      ) : (
        <Button
          type="button"
          variant={passkeysOk ? "outline" : "default"}
          disabled={pairBusy}
          onClick={startPairing}
          className="h-11 w-full text-[15px] font-medium"
        >
          <Smartphone className="mr-2 size-4" />
          {pairBusy ? "Getting code…" : "Get a 6-digit code"}
        </Button>
      )}
      {pairErr && (
        <Alert variant="destructive">
          <AlertDescription>{pairErr}</AlertDescription>
        </Alert>
      )}
    </div>
  );

  return (
    <div className="hs-setup-canvas flex min-h-dvh flex-col items-center justify-center bg-background px-4 py-8 sm:px-6">
      <div className="w-full max-w-[440px] space-y-5">
        <section className="hs-panel-enter overflow-hidden rounded-2xl border border-border/80 bg-card shadow-[0_1px_2px_rgba(16,24,20,0.04),0_16px_40px_-14px_rgba(16,24,20,0.1)]">
          {/* Art-directed welcoming doorway header */}
          <div className="relative h-44 w-full overflow-hidden border-b border-border/60 bg-[#eef2ea] dark:bg-[#1a211d]">
            <img
              src="/console/art/welcome-doorway.jpg"
              alt=""
              className="size-full object-cover object-center dark:brightness-90 dark:contrast-105"
            />
            <div
              aria-hidden="true"
              className="pointer-events-none absolute inset-x-0 bottom-0 h-10 bg-gradient-to-t from-card/60 to-transparent"
            />
          </div>

          <div className="space-y-6 p-6 sm:p-7">
            <div className="space-y-1.5 text-center">
              <div className="mx-auto mb-2 inline-flex size-10 items-center justify-center rounded-xl border border-primary/20 bg-accent text-xl">
                {emblem}
              </div>
              <h1 className="text-[1.65rem] leading-[1.15] font-semibold tracking-[-0.025em] text-foreground">
                Welcome to {homeName}
              </h1>
              <p className="text-[15px] leading-[1.45] text-muted-foreground">
                {isHomebase
                  ? "Sign in with your operator email and password."
                  : next
                    ? next.includes("/v1/shares/")
                      ? "Sign in to open what your family shared with you."
                      : "Sign in to continue to your app."
                    : passkeysOk
                      ? "Use Face ID, Touch ID, or your device passkey."
                      : "Get a 6-digit code on home Wi-Fi to sign in without a password."}
              </p>
            </div>

            {/* Primary sign-in action */}
            {isHomebase ? (
              passwordForm
            ) : passkeysOk ? (
              <div className="space-y-3">
                <Button
                  type="button"
                  disabled={passkeyBusy}
                  onClick={handleOneTapPasskey}
                  className="h-11 w-full text-[15px] font-medium"
                >
                  <KeyRound className="mr-2 size-4" />
                  {passkeyBusy ? "Signing in…" : "Sign in with a passkey"}
                </Button>
                {passkeyErr && (
                  <Alert variant="destructive">
                    <AlertDescription>{passkeyErr}</AlertDescription>
                  </Alert>
                )}
              </div>
            ) : (
              pairingSection
            )}

            {/* Quiet secondary sign-in options separated by 1px hairlines */}
            <div className="divide-y divide-border/70 border-t border-border/70 pt-1">
              {!isHomebase && (
                <Collapsible open={pwOpen} onOpenChange={setPwOpen}>
                  <CollapsibleTrigger asChild>
                    <button
                      type="button"
                      className="flex w-full items-center justify-between py-3 text-sm font-medium text-muted-foreground transition-colors duration-150 hover:text-foreground"
                    >
                      <span className="flex items-center gap-2">
                        <Mail className="size-4" />
                        Sign in with email & password
                      </span>
                      <ChevronDown
                        className={cn(
                          "size-4 transition-transform duration-200 ease-[cubic-bezier(0.22,1,0.36,1)]",
                          pwOpen && "rotate-180",
                        )}
                      />
                    </button>
                  </CollapsibleTrigger>
                  <CollapsibleContent className="pb-4">{passwordForm}</CollapsibleContent>
                </Collapsible>
              )}
              <Collapsible open={altMethodOpen} onOpenChange={setAltMethodOpen}>
                <CollapsibleTrigger asChild>
                  <button
                    type="button"
                    className="flex w-full items-center justify-between py-3 text-sm font-medium text-muted-foreground transition-colors duration-150 hover:text-foreground"
                  >
                    <span className="flex items-center gap-2">
                      {passkeysOk ? (
                        <>
                          <Smartphone className="size-4" />
                          Sign in with a 6-digit code
                        </>
                      ) : (
                        <>
                          <KeyRound className="size-4" />
                          Passkey sign-in
                        </>
                      )}
                    </span>
                    <ChevronDown
                      className={cn(
                        "size-4 transition-transform duration-200 ease-[cubic-bezier(0.22,1,0.36,1)]",
                        altMethodOpen && "rotate-180",
                      )}
                    />
                  </button>
                </CollapsibleTrigger>
                <CollapsibleContent className="pb-4">
                  {passkeysOk ? (
                    <div className="space-y-3">
                      <p className="text-[13px] text-muted-foreground">
                        On home Wi-Fi without a passkey on this device? Request a code and approve
                        it on your Homestead computer.
                      </p>
                      {pairingSection}
                    </div>
                  ) : (
                    <p className="text-[13px] text-muted-foreground">
                      Passkeys require HTTPS. Turn on Tailscale or a front door under Remote Access
                      to enable one-tap Face ID or Touch ID sign-in.
                    </p>
                  )}
                </CollapsibleContent>
              </Collapsible>

              {passkeysOk && (
                <Collapsible open={namedOpen} onOpenChange={setNamedOpen}>
                  <CollapsibleTrigger asChild>
                    <button
                      type="button"
                      className="flex w-full items-center justify-between py-3 text-sm font-medium text-muted-foreground transition-colors duration-150 hover:text-foreground"
                    >
                      <span className="flex items-center gap-2">
                        <UserRound className="size-4" />
                        Sign in by name
                      </span>
                      <ChevronDown
                        className={cn(
                          "size-4 transition-transform duration-200 ease-[cubic-bezier(0.22,1,0.36,1)]",
                          namedOpen && "rotate-180",
                        )}
                      />
                    </button>
                  </CollapsibleTrigger>
                  <CollapsibleContent className="pb-4">
                    <form onSubmit={handleNamedSignIn} className="space-y-3">
                      <div className="space-y-1.5">
                        <Label htmlFor="signin-name" className="text-sm font-medium">
                          Your name in this Homestead
                        </Label>
                        <Input
                          id="signin-name"
                          value={who}
                          onChange={(e) => setWho(e.target.value)}
                          placeholder="alex"
                          autoComplete="username"
                          required
                        />
                      </div>
                      {namedErr && (
                        <Alert variant="destructive">
                          <AlertDescription>{namedErr}</AlertDescription>
                        </Alert>
                      )}
                      <Button type="submit" variant="outline" className="w-full">
                        Continue with passkey
                      </Button>
                    </form>
                  </CollapsibleContent>
                </Collapsible>
              )}

              <Collapsible open={recOpen} onOpenChange={setRecOpen}>
                <CollapsibleTrigger asChild>
                  <button
                    type="button"
                    className="flex w-full items-center justify-between py-3 text-sm font-medium text-muted-foreground transition-colors duration-150 hover:text-foreground"
                  >
                    <span className="flex items-center gap-2">
                      <ShieldAlert className="size-4" />
                      Use a recovery key
                    </span>
                    <ChevronDown
                      className={cn(
                        "size-4 transition-transform duration-200 ease-[cubic-bezier(0.22,1,0.36,1)]",
                        recOpen && "rotate-180",
                      )}
                    />
                  </button>
                </CollapsibleTrigger>
                <CollapsibleContent className="pb-2">
                  <form onSubmit={handleRecover} className="space-y-3">
                    <div className="space-y-1.5">
                      <Label htmlFor="signin-recovery" className="text-sm font-medium">
                        Emergency recovery key
                      </Label>
                      <Input
                        id="signin-recovery"
                        value={recKey}
                        onChange={(e) => setRecKey(e.target.value)}
                        placeholder="XXXX-XXXX-XXXX-…"
                        autoComplete="off"
                        className="font-mono"
                        required
                      />
                    </div>
                    {recErr && (
                      <Alert variant="destructive">
                        <AlertDescription>{recErr}</AlertDescription>
                      </Alert>
                    )}
                    <Button type="submit" variant="outline" className="w-full">
                      Recover access
                    </Button>
                  </form>
                </CollapsibleContent>
              </Collapsible>
            </div>
          </div>
        </section>

        {Boolean(homestead?.local_sign_in) && (
          <p className="text-center text-[13px] text-muted-foreground">
            On this computer, you can also open Homestead from your menu bar to sign in right away.
          </p>
        )}
      </div>
    </div>
  );
}
