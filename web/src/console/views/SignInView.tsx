import { useState, type FormEvent } from "react";
import { ChevronDown, Eye, EyeOff, KeyRound, ShieldAlert } from "lucide-react";
import { api } from "@/lib/api";
import { passkeySignIn } from "@/lib/webauthn";
import { cn } from "@/lib/utils";
import { useHomestead } from "../context/HomesteadContext";
import { HomesteadMark } from "@/components/shared/homestead-mark";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible";
import { Field, FieldGroup, FieldLabel } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { Separator } from "@/components/ui/separator";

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
  const [showPassword, setShowPassword] = useState(false);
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

  return (
    <div className="flex min-h-dvh flex-col items-center justify-center bg-background px-4 py-8 sm:px-6">
      <div className="flex w-full max-w-sm flex-col gap-5">
        <div className="flex items-center justify-center gap-2.5">
          <HomesteadMark className="size-8" />
          <div className="leading-tight">
            <div className="text-sm font-semibold tracking-tight text-foreground">Homestead</div>
            <div className="text-xs text-muted-foreground">Admin Console</div>
          </div>
        </div>

        <Card>
          <CardHeader>
            <CardTitle className="text-lg">Sign in</CardTitle>
            <CardDescription>
              Use your operator credentials or a registered passkey.
            </CardDescription>
          </CardHeader>

          <CardContent className="flex flex-col gap-5">
            <form onSubmit={handlePasswordSignIn} className="flex flex-col gap-4">
              <FieldGroup className="gap-4">
                <Field>
                  <FieldLabel htmlFor="signin-email">Email</FieldLabel>
                  <Input
                    id="signin-email"
                    name="email"
                    type="email"
                    value={pwEmail}
                    onChange={(e) => setPwEmail(e.target.value)}
                    placeholder="admin@example.com"
                    autoComplete="username"
                    autoCorrect="off"
                    autoCapitalize="none"
                    spellCheck={false}
                    required
                  />
                </Field>

                <Field>
                  <FieldLabel htmlFor="signin-password">Password</FieldLabel>
                  <div className="relative">
                    <Input
                      id="signin-password"
                      name="password"
                      type={showPassword ? "text" : "password"}
                      value={pwPassword}
                      onChange={(e) => setPwPassword(e.target.value)}
                      autoComplete="current-password"
                      className="pr-9"
                      required
                    />
                    <Button
                      type="button"
                      variant="ghost"
                      size="icon"
                      className="absolute top-0 right-0 size-9 text-muted-foreground hover:bg-transparent hover:text-foreground"
                      onClick={() => setShowPassword((v) => !v)}
                      aria-label={showPassword ? "Hide password" : "Show password"}
                      aria-pressed={showPassword}
                    >
                      {showPassword ? <EyeOff className="size-4" /> : <Eye className="size-4" />}
                    </Button>
                  </div>
                </Field>
              </FieldGroup>

              {pwErr && (
                <Alert variant="destructive">
                  <AlertDescription>{pwErr}</AlertDescription>
                </Alert>
              )}

              <Button type="submit" disabled={pwBusy} className="w-full">
                {pwBusy ? "Signing in…" : "Sign in"}
              </Button>
            </form>

            {passkeysOk && (
              <div className="flex flex-col gap-3">
                <div className="relative flex items-center justify-center">
                  <Separator />
                  <span className="absolute bg-card px-2 text-xs text-muted-foreground">or</span>
                </div>
                <Button
                  type="button"
                  variant="outline"
                  disabled={passkeyBusy}
                  onClick={handleOneTapPasskey}
                  className="w-full"
                >
                  <KeyRound data-icon="inline-start" />
                  {passkeyBusy ? "Signing in…" : "Sign in with passkey"}
                </Button>
                {passkeyErr && (
                  <Alert variant="destructive">
                    <AlertDescription>{passkeyErr}</AlertDescription>
                  </Alert>
                )}
              </div>
            )}

            <Separator />

            <Collapsible open={recOpen} onOpenChange={setRecOpen}>
              <CollapsibleTrigger asChild>
                <Button
                  type="button"
                  variant="ghost"
                  className="h-auto w-full justify-between px-0 py-1 text-xs font-medium text-muted-foreground hover:bg-transparent hover:text-foreground"
                >
                  <span className="flex items-center gap-2">
                    <ShieldAlert className="size-3.5" />
                    Use a recovery key
                  </span>
                  <ChevronDown
                    className={cn(
                      "size-4 transition-transform duration-150",
                      recOpen && "rotate-180",
                    )}
                  />
                </Button>
              </CollapsibleTrigger>
              <CollapsibleContent className="pt-3">
                <form onSubmit={handleRecover} className="flex flex-col gap-3">
                  <Field>
                    <FieldLabel htmlFor="signin-recovery">Emergency recovery key</FieldLabel>
                    <Input
                      id="signin-recovery"
                      name="recovery_key"
                      value={recKey}
                      onChange={(e) => setRecKey(e.target.value)}
                      placeholder="XXXX-XXXX-XXXX-…"
                      autoComplete="off"
                      autoCorrect="off"
                      spellCheck={false}
                      className="font-mono text-xs"
                      required
                    />
                  </Field>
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
          </CardContent>
        </Card>

        {Boolean(homestead?.local_sign_in) && (
          <p className="text-center text-xs text-muted-foreground">
            On this machine, you can also open Homestead from the menu bar to sign in automatically.
          </p>
        )}
      </div>
    </div>
  );
}
