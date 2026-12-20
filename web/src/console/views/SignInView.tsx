import { useState, type FormEvent } from "react";
import { ChevronDown, KeyRound, Mail, ShieldAlert } from "lucide-react";
import { api } from "@/lib/api";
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
  if (/^\/oauth\/authorize(?:\?[^#\s]*)?$/.test(next)) {
    return next;
  }
  return null;
}

export function SignInView() {
  const { homestead } = useHomestead();
  const passkeysOk = Boolean(window.isSecureContext && window.PublicKeyCredential);
  const [passkeyErr, setPasskeyErr] = useState("");
  const [passkeyBusy, setPasskeyBusy] = useState(false);

  const [pwEmail, setPwEmail] = useState("");
  const [pwPassword, setPwPassword] = useState("");
  const [pwBusy, setPwBusy] = useState(false);
  const [pwErr, setPwErr] = useState("");

  const [recKey, setRecKey] = useState("");
  const [recErr, setRecErr] = useState("");
  const [recOpen, setRecOpen] = useState(false);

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

  const handlePasswordSignIn = async (e: FormEvent) => {
    e.preventDefault();
    setPwErr("");
    setPwBusy(true);
    const payload = {
      email: pwEmail.trim(),
      password: pwPassword,
      set_cookie: true,
    };
    try {
      try {
        await api("POST", "superusers:signInWithPassword", payload);
      } catch (suErr: any) {
        if (suErr?.status === 401 || suErr?.status === 403 || suErr?.status === 404) {
          await api("POST", "auth:signInWithPassword", payload);
        } else {
          throw suErr;
        }
      }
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

  const homeName = (homestead?.display_name as string) || "Homestead";
  const emblem = homesteadEmblem(homestead);

  return (
    <div className="hs-setup-canvas flex min-h-dvh flex-col items-center justify-center bg-background px-4 py-8 sm:px-6">
      <div className="w-full max-w-[440px] space-y-5">
        <section className="hs-panel-enter overflow-hidden rounded-2xl border border-border/80 bg-card shadow-[0_1px_2px_rgba(16,24,20,0.04),0_16px_40px_-14px_rgba(16,24,20,0.1)]">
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
                Sign in to {homeName}
              </h1>
              <p className="text-[15px] leading-[1.45] text-muted-foreground">
                Sign in with your email and password, or use a registered passkey.
              </p>
            </div>

            <form onSubmit={handlePasswordSignIn} className="space-y-3">
              <div className="space-y-1.5">
                <Label htmlFor="signin-email" className="text-sm font-medium">
                  Email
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

            {passkeysOk && (
              <div className="space-y-2">
                <Button
                  type="button"
                  variant="outline"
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
            )}

            <div className="divide-y divide-border/70 border-t border-border/70 pt-1">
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
            On this computer, you can also open Homestead from the menu bar to sign in automatically.
          </p>
        )}
      </div>
    </div>
  );
}
