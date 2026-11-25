import { useEffect, useRef, useState, type FormEvent } from "react";
import { ChevronDown, KeyRound, ShieldAlert, Smartphone, UserRound } from "lucide-react";
import { api } from "@/lib/api";
import { idFromName } from "@/lib/format";
import { homesteadTitle } from "@/lib/theme";
import { passkeySignIn } from "@/lib/webauthn";
import { useHomestead } from "../context/HomesteadContext";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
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
  const { homestead, hash } = useHomestead();
  const passkeysOk = Boolean(window.isSecureContext && window.PublicKeyCredential);
  const [passkeyErr, setPasskeyErr] = useState("");
  const [passkeyBusy, setPasskeyBusy] = useState(false);

  // 6-digit pairing state
  const [pairCode, setPairCode] = useState<string | null>(null);
  const [pairStatus, setPairStatus] = useState("");
  const [pairErr, setPairErr] = useState("");
  const [pairBusy, setPairBusy] = useState(false);
  const claimTimerRef = useRef<ReturnType<typeof setInterval> | null>(null);

  // Named passkey sign-in
  const [who, setWho] = useState(() => {
    try {
      return localStorage.getItem("homestead.person") || "";
    } catch {
      return "";
    }
  });
  const [namedErr, setNamedErr] = useState("");
  const [namedOpen, setNamedOpen] = useState(false);

  // Recovery key sign-in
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
      setPairStatus("Waiting for approval on your Homestead computer…");
      claimTimerRef.current = setInterval(async () => {
        try {
          const res = await api<any>("POST", `device-pairings/${started.id}:claim`, {
            poll_secret: started.poll_secret,
            set_cookie: true,
          });
          if (res.state === "approved") {
            if (claimTimerRef.current) clearInterval(claimTimerRef.current);
            setPairStatus("Approved! Signing you in…");
            window.location.reload();
          } else if (res.state === "denied") {
            if (claimTimerRef.current) clearInterval(claimTimerRef.current);
            setPairCode(null);
            setPairErr("That sign-in request was declined. You can request a fresh code below.");
          } else if (typeof res.expires_in === "number") {
            const mins = Math.floor(res.expires_in / 60);
            const secs = String(res.expires_in % 60).padStart(2, "0");
            setPairStatus(`Enter this code on your Homestead computer and tap Approve (${mins}:${secs} left)…`);
          }
        } catch (e: any) {
          if (e?.status === 404) {
            if (claimTimerRef.current) clearInterval(claimTimerRef.current);
            setPairCode(null);
            setPairStatus("That code expired. Tap below to get a new 6-digit code.");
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

  const PasskeyCard = (
    <Card>
      <CardHeader className="pb-3">
        <CardTitle className="flex items-center gap-2 text-base">
          <KeyRound className="size-4 text-primary" />
          Sign in with a passkey
        </CardTitle>
        <CardDescription>
          {passkeysOk
            ? "Tap below to sign in with Face ID, Touch ID, or a passkey saved on this device."
            : "Passkeys need HTTPS. Turn on Home Wi-Fi HTTPS in Settings, or sign in right now with a 6-digit code."}
        </CardDescription>
      </CardHeader>
      <CardContent className="space-y-3">
        <Button
          type="button"
          variant={passkeysOk ? "default" : "outline"}
          disabled={!passkeysOk || passkeyBusy}
          onClick={handleOneTapPasskey}
          className="w-full"
        >
          {passkeyBusy ? "Signing in…" : "Sign in with a passkey"}
        </Button>
        {passkeyErr && (
          <Alert variant="destructive">
            <AlertDescription>{passkeyErr}</AlertDescription>
          </Alert>
        )}
      </CardContent>
    </Card>
  );

  const PairingCard = (
    <Card>
      <CardHeader className="pb-3">
        <CardTitle className="flex items-center gap-2 text-base">
          <Smartphone className="size-4 text-primary" />
          Sign in with a 6-digit code (Home Wi-Fi)
        </CardTitle>
        <CardDescription>
          {passkeysOk
            ? "On Home Wi-Fi without a passkey on this device yet? Get a 6-digit code and enter it on your Homestead computer to approve."
            : "On Home Wi-Fi, get a 6-digit code and enter it on your Homestead computer—no passkey or password needed."}
        </CardDescription>
      </CardHeader>
      <CardContent className="space-y-3">
        {pairCode ? (
          <div className="space-y-3 text-center">
            <div
              aria-live="polite"
              className="rounded-xl border border-primary/25 bg-accent/50 py-4 font-mono text-3xl font-bold tracking-[0.25em] text-foreground"
            >
              {pairCode}
            </div>
            {pairStatus && <p className="text-xs text-muted-foreground">{pairStatus}</p>}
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
            className="w-full"
          >
            {pairBusy ? "Getting code…" : "Get a 6-digit code"}
          </Button>
        )}
        {pairErr && (
          <Alert variant="destructive">
            <AlertDescription>{pairErr}</AlertDescription>
          </Alert>
        )}
      </CardContent>
    </Card>
  );

  return (
    <div className="flex min-h-screen flex-col items-center justify-center bg-background px-4 py-12">
      <div className="w-full max-w-md space-y-4">
        <div className="text-center space-y-1">
          <h1 className="text-2xl font-semibold tracking-tight text-foreground">
            Sign in to {homesteadTitle(homestead, "your Homestead")}
          </h1>
          {next && (
            <p className="text-sm text-muted-foreground">
              {next.includes("/v1/shares/")
                ? "Sign in to open what was shared with you. If you don't have a passkey, ask your family for a fresh invite link."
                : "Sign in to continue to your app."}
            </p>
          )}
        </div>

        {passkeysOk ? (
          <>
            {PasskeyCard}
            {PairingCard}
          </>
        ) : (
          <>
            {PairingCard}
            {PasskeyCard}
          </>
        )}

        {Boolean(homestead?.local_sign_in) && (
          <p className="text-center text-xs text-muted-foreground">
            On the computer that runs your Homestead, open it from the Homestead app to sign in without a passkey.
          </p>
        )}

        <Collapsible open={namedOpen} onOpenChange={setNamedOpen}>
          <CollapsibleTrigger asChild>
            <Button variant="ghost" size="sm" className="w-full justify-between text-muted-foreground">
              <span className="flex items-center gap-2">
                <UserRound className="size-4" />
                Sign in by name instead
              </span>
              <ChevronDown className={`size-4 transition-transform ${namedOpen ? "rotate-180" : ""}`} />
            </Button>
          </CollapsibleTrigger>
          <CollapsibleContent className="pt-2">
            <Card>
              <CardContent className="pt-5">
                <form onSubmit={handleNamedSignIn} className="space-y-3">
                  <div className="space-y-1.5">
                    <Label htmlFor="signin-name">Your name in this Homestead</Label>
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
                  <Button type="submit" variant="secondary" className="w-full">
                    Sign in by name
                  </Button>
                </form>
              </CardContent>
            </Card>
          </CollapsibleContent>
        </Collapsible>

        <Collapsible open={recOpen} onOpenChange={setRecOpen}>
          <CollapsibleTrigger asChild>
            <Button variant="ghost" size="sm" className="w-full justify-between text-muted-foreground">
              <span className="flex items-center gap-2">
                <ShieldAlert className="size-4" />
                Lost every device? Use your recovery key
              </span>
              <ChevronDown className={`size-4 transition-transform ${recOpen ? "rotate-180" : ""}`} />
            </Button>
          </CollapsibleTrigger>
          <CollapsibleContent className="pt-2">
            <Card>
              <CardContent className="pt-5">
                <form onSubmit={handleRecover} className="space-y-3">
                  <div className="space-y-1.5">
                    <Label htmlFor="signin-recovery">Recovery key</Label>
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
                  <Button type="submit" variant="secondary" className="w-full">
                    Sign in
                  </Button>
                </form>
              </CardContent>
            </Card>
          </CollapsibleContent>
        </Collapsible>
      </div>
    </div>
  );
}
