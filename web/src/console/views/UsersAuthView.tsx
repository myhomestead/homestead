import { useCallback, useEffect, useState, type FormEvent } from "react";
import {
  Ban,
  Check,
  Copy,
  Fingerprint,
  KeyRound,
  LogOut,
  Plus,
  RefreshCw,
  ShieldCheck,
  Trash2,
  UserCheck,
  UserPlus,
  Users,
} from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { registerPasskey } from "@/lib/webauthn";
import { useHomestead } from "../context/HomesteadContext";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Alert, AlertDescription } from "@/components/ui/alert";

interface UserRecord {
  path: string;
  id: string;
  email?: string;
  email_verified?: boolean;
  display_name: string;
  disabled?: boolean;
  create_time?: string;
}

interface SuperuserRecord {
  path: string;
  id: string;
  email: string;
  display_name: string;
  create_time: string;
}

interface AuthSettings {
  signup_mode: "open" | "invite_only" | "closed";
  password_min_length: number;
  require_email_verification: boolean;
  allow_passkeys: boolean;
  update_time: string;
}

interface OAuthProviderRecord {
  id: string;
  kind: "google" | "github" | "oidc" | string;
  display_name: string;
  client_id: string;
  has_client_secret: boolean;
  auth_url: string;
  token_url: string;
  userinfo_url: string;
  enabled: boolean;
}

interface PasskeyRecord {
  id: string;
  display_name?: string;
  create_time?: string;
  last_used_time?: string;
}

export function UsersAuthView() {
  const { me } = useHomestead();
  const isSuperuser = Boolean(me?.is_superuser);
  const passkeysOk = Boolean(
    typeof window !== "undefined" && window.isSecureContext && window.PublicKeyCredential,
  );

  const [users, setUsers] = useState<UserRecord[]>([]);
  const [superusers, setSuperusers] = useState<SuperuserRecord[]>([]);
  const [oauthProviders, setOauthProviders] = useState<OAuthProviderRecord[]>([]);
  const [settings, setSettings] = useState<AuthSettings | null>(null);
  const [myPasskeys, setMyPasskeys] = useState<PasskeyRecord[]>([]);
  const [addingPasskey, setAddingPasskey] = useState(false);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");

  // Create user dialog
  const [createUserOpen, setCreateUserOpen] = useState(false);
  const [newUserEmail, setNewUserEmail] = useState("");
  const [newUserName, setNewUserName] = useState("");
  const [newUserPassword, setNewUserPassword] = useState("");
  const [creatingUser, setCreatingUser] = useState(false);

  // Set password dialog
  const [pwTarget, setPwTarget] = useState<UserRecord | null>(null);
  const [pwValue, setPwValue] = useState("");
  const [pwBusy, setPwBusy] = useState(false);

  // One-time minted token display (reset / impersonate / invite)
  const [mintedSecret, setMintedSecret] = useState<{
    title: string;
    detail: string;
    token: string;
  } | null>(null);
  const [copied, setCopied] = useState(false);

  // Invite form
  const [inviteEmail, setInviteEmail] = useState("");
  const [inviteBusy, setInviteBusy] = useState(false);

  // Create superuser form
  const [suEmail, setSuEmail] = useState("");
  const [suName, setSuName] = useState("");
  const [suPassword, setSuPassword] = useState("");
  const [suBusy, setSuBusy] = useState(false);

  // External OAuth2/OIDC provider form
  const [opKind, setOpKind] = useState<"google" | "github" | "oidc">("google");
  const [opId, setOpId] = useState("google");
  const [opClientId, setOpClientId] = useState("");
  const [opClientSecret, setOpClientSecret] = useState("");
  const [opAuthUrl, setOpAuthUrl] = useState("");
  const [opTokenUrl, setOpTokenUrl] = useState("");
  const [opUserinfoUrl, setOpUserinfoUrl] = useState("");
  const [opBusy, setOpBusy] = useState(false);

  const [savingSettings, setSavingSettings] = useState(false);

  const loadAll = useCallback(async () => {
    setLoading(true);
    setError("");
    try {
      const [usersRes, pkRes] = await Promise.all([
        api<{ results?: UserRecord[] }>("GET", "users?max_page_size=200"),
        api<{ results?: PasskeyRecord[] }>("GET", "auth/passkeys").catch(() => ({ results: [] })),
      ]);
      setUsers(usersRes.results || []);
      setMyPasskeys(pkRes.results || []);
      if (isSuperuser) {
        const [suRes, cfgRes, opRes] = await Promise.all([
          api<{ results?: SuperuserRecord[] }>("GET", "superusers"),
          api<AuthSettings>("GET", "auth/settings"),
          api<{ results?: OAuthProviderRecord[] }>("GET", "auth/oauth/providers"),
        ]);
        setSuperusers(suRes.results || []);
        setSettings(cfgRes);
        setOauthProviders(opRes.results || []);
      }
    } catch (e: any) {
      setError(e?.message || String(e));
    } finally {
      setLoading(false);
    }
  }, [isSuperuser]);

  useEffect(() => {
    loadAll();
  }, [loadAll]);

  const copyToken = async (tok: string) => {
    try {
      await navigator.clipboard.writeText(tok);
      setCopied(true);
      setTimeout(() => setCopied(false), 1800);
    } catch {
      toast.error("Could not copy to clipboard");
    }
  };

  const handleCreateUser = async (e: FormEvent) => {
    e.preventDefault();
    setCreatingUser(true);
    try {
      const body: Record<string, unknown> = {
        display_name: newUserName.trim() || newUserEmail.split("@")[0] || "User",
      };
      if (newUserEmail.trim()) body.email = newUserEmail.trim();
      if (newUserPassword) body.password = newUserPassword;
      await api<UserRecord>("POST", "users", body);
      toast.success("User created");
      setCreateUserOpen(false);
      setNewUserEmail("");
      setNewUserName("");
      setNewUserPassword("");
      await loadAll();
    } catch (err: any) {
      toast.error(err?.message || "Could not create user");
    } finally {
      setCreatingUser(false);
    }
  };

  const handleAddPasskey = async () => {
    setAddingPasskey(true);
    try {
      await registerPasskey();
      toast.success("Passkey saved on this device");
      await loadAll();
    } catch (err: any) {
      toast.error(err?.message || "Could not register passkey");
    } finally {
      setAddingPasskey(false);
    }
  };

  const handleDeletePasskey = async (id: string) => {
    try {
      await api("DELETE", `auth/passkeys/${encodeURIComponent(id)}`);
      toast.success("Passkey removed");
      await loadAll();
    } catch (err: any) {
      toast.error(err?.message || "Could not remove passkey");
    }
  };

  const handleToggleDisabled = async (u: UserRecord) => {
    try {
      await api("PATCH", `users/${u.id}`, { disabled: !u.disabled });
      toast.success(u.disabled ? `Enabled ${u.display_name}` : `Disabled ${u.display_name} and revoked sessions`);
      await loadAll();
    } catch (err: any) {
      toast.error(err?.message || "Could not update user");
    }
  };

  const handleSetPassword = async (e: FormEvent) => {
    e.preventDefault();
    if (!pwTarget) return;
    setPwBusy(true);
    try {
      await api("POST", `users/${pwTarget.id}:setPassword`, {
        password: pwValue,
        revoke_sessions: true,
      });
      toast.success(`Updated password for ${pwTarget.display_name}`);
      setPwTarget(null);
      setPwValue("");
    } catch (err: any) {
      toast.error(err?.message || "Could not set password");
    } finally {
      setPwBusy(false);
    }
  };

  const handleRevokeSessions = async (u: UserRecord) => {
    try {
      const res = await api<{ revoked: number }>("POST", `users/${u.id}:revokeSessions`, {});
      toast.success(`Revoked ${res.revoked} active session(s) for ${u.display_name}`);
    } catch (err: any) {
      toast.error(err?.message || "Could not revoke sessions");
    }
  };

  const handleResetToken = async (u: UserRecord) => {
    try {
      const res = await api<{ token: string; expire_time: string }>(
        "POST",
        `users/${u.id}:createPasswordResetToken`,
        {},
      );
      setMintedSecret({
        title: `Password reset token for ${u.display_name}`,
        detail: `One-time token valid until ${res.expire_time}. Submit via POST /v1/auth:confirmPasswordReset.`,
        token: res.token,
      });
    } catch (err: any) {
      toast.error(err?.message || "Could not mint reset token");
    }
  };

  const handleImpersonate = async (u: UserRecord) => {
    try {
      const res = await api<{ token: string; expire_time?: string }>(
        "POST",
        `users/${u.id}:impersonate`,
        { ttl_seconds: 900 },
      );
      setMintedSecret({
        title: `Impersonation token for ${u.display_name}`,
        detail: `Short-lived (15 min) audited bearer token acting strictly as ${u.path}.`,
        token: res.token,
      });
    } catch (err: any) {
      toast.error(err?.message || "Could not impersonate user");
    }
  };

  const handleCreateInvite = async (e: FormEvent) => {
    e.preventDefault();
    setInviteBusy(true);
    try {
      const res = await api<{ token: string; expire_time: string }>("POST", "auth:createInvite", {
        email: inviteEmail.trim() || undefined,
      });
      setInviteEmail("");
      setMintedSecret({
        title: "One-time registration invite token",
        detail: `Pass as invite_token to POST /v1/auth:signUp (expires ${res.expire_time}).`,
        token: res.token,
      });
    } catch (err: any) {
      toast.error(err?.message || "Could not create invite token");
    } finally {
      setInviteBusy(false);
    }
  };

  const handleSaveSettings = async (patch: Partial<AuthSettings>) => {
    if (!settings) return;
    setSavingSettings(true);
    try {
      const updated = await api<AuthSettings>("PATCH", "auth/settings", patch);
      setSettings(updated);
      toast.success("Auth settings updated");
    } catch (err: any) {
      toast.error(err?.message || "Could not update auth settings");
    } finally {
      setSavingSettings(false);
    }
  };

  const handleCreateSuperuser = async (e: FormEvent) => {
    e.preventDefault();
    setSuBusy(true);
    try {
      await api("POST", "superusers", {
        email: suEmail.trim(),
        password: suPassword,
        display_name: suName.trim() || undefined,
      });
      toast.success("Superuser created");
      setSuEmail("");
      setSuName("");
      setSuPassword("");
      await loadAll();
    } catch (err: any) {
      toast.error(err?.message || "Could not create superuser");
    } finally {
      setSuBusy(false);
    }
  };

  const handleDeleteSuperuser = async (su: SuperuserRecord) => {
    try {
      await api("DELETE", `superusers/${su.id}`);
      toast.success(`Removed superuser ${su.email}`);
      await loadAll();
    } catch (err: any) {
      toast.error(err?.message || "Could not remove superuser");
    }
  };

  const handleSaveOAuthProvider = async (e: FormEvent) => {
    e.preventDefault();
    setOpBusy(true);
    try {
      await api("POST", "auth/oauth/providers", {
        id: opId.trim(),
        kind: opKind,
        client_id: opClientId.trim(),
        client_secret: opClientSecret || undefined,
        auth_url: opKind === "oidc" ? opAuthUrl.trim() : undefined,
        token_url: opKind === "oidc" ? opTokenUrl.trim() : undefined,
        userinfo_url: opKind === "oidc" ? opUserinfoUrl.trim() : undefined,
        enabled: true,
      });
      toast.success(`Saved OAuth provider ${opId.trim()}`);
      setOpClientId("");
      setOpClientSecret("");
      await loadAll();
    } catch (err: any) {
      toast.error(err?.message || "Could not save OAuth provider");
    } finally {
      setOpBusy(false);
    }
  };

  const handleDeleteOAuthProvider = async (id: string) => {
    try {
      await api("DELETE", `auth/oauth/providers/${encodeURIComponent(id)}`);
      toast.success(`Removed OAuth provider ${id}`);
      await loadAll();
    } catch (err: any) {
      toast.error(err?.message || "Could not remove OAuth provider");
    }
  };

  return (
    <div className="space-y-6">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h1 className="text-2xl font-semibold tracking-tight">Users & Auth</h1>
          <p className="text-sm text-muted-foreground">
            Manage application end-users, registration policy, and isolated operator superusers.
          </p>
        </div>
        <div className="flex items-center gap-2">
          <Button variant="outline" size="sm" onClick={loadAll} disabled={loading}>
            <RefreshCw className="mr-1.5 size-3.5" />
            Refresh
          </Button>
          {isSuperuser && (
            <Button size="sm" onClick={() => setCreateUserOpen(true)}>
              <UserPlus className="mr-1.5 size-3.5" />
              New user
            </Button>
          )}
        </div>
      </div>

      {error && (
        <Alert variant="destructive">
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {!isSuperuser && (
        <Alert>
          <AlertDescription>
            Sign in with a superuser account to manage auth settings, user passwords, or operator accounts.
          </AlertDescription>
        </Alert>
      )}

      <Tabs defaultValue="users" className="space-y-4">
        <TabsList>
          <TabsTrigger value="users" className="gap-1.5">
            <Users className="size-3.5" />
            Users ({users.length})
          </TabsTrigger>
          {isSuperuser && (
            <>
              <TabsTrigger value="settings" className="gap-1.5">
                <KeyRound className="size-3.5" />
                Auth Settings
              </TabsTrigger>
              <TabsTrigger value="superusers" className="gap-1.5">
                <ShieldCheck className="size-3.5" />
                Superusers ({superusers.length})
              </TabsTrigger>
            </>
          )}
        </TabsList>

        <TabsContent value="users" className="space-y-3">
          {users.length === 0 ? (
            <Card>
              <CardContent className="py-10 text-center text-sm text-muted-foreground">
                No users yet. Users can register via <code className="font-mono">POST /v1/auth:signUp</code> or be created by a superuser.
              </CardContent>
            </Card>
          ) : (
            <div className="space-y-2">
              {users.map((u) => (
                <Card key={u.id}>
                  <CardContent className="flex flex-wrap items-center justify-between gap-3 py-4">
                    <div className="min-w-0 space-y-0.5">
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="font-medium">{u.display_name}</span>
                        <code className="rounded bg-muted px-1.5 py-0.5 text-xs text-muted-foreground">
                          {u.path}
                        </code>
                        {u.disabled && <Badge variant="destructive">Disabled</Badge>}
                        {u.email_verified && <Badge variant="secondary">Email verified</Badge>}
                      </div>
                      <div className="text-xs text-muted-foreground">
                        {u.email || "No email set"}
                      </div>
                    </div>
                    {isSuperuser && (
                      <div className="flex flex-wrap items-center gap-1.5">
                        <Button
                          variant="outline"
                          size="sm"
                          onClick={() => {
                            setPwTarget(u);
                            setPwValue("");
                          }}
                        >
                          <KeyRound className="mr-1 size-3.5" />
                          Set password
                        </Button>
                        <Button variant="outline" size="sm" onClick={() => handleResetToken(u)}>
                          Reset token
                        </Button>
                        <Button
                          variant="outline"
                          size="sm"
                          disabled={Boolean(u.disabled)}
                          onClick={() => handleImpersonate(u)}
                        >
                          <UserCheck className="mr-1 size-3.5" />
                          Impersonate
                        </Button>
                        <Button variant="outline" size="sm" onClick={() => handleRevokeSessions(u)}>
                          <LogOut className="mr-1 size-3.5" />
                          Revoke sessions
                        </Button>
                        <Button
                          variant={u.disabled ? "secondary" : "ghost"}
                          size="sm"
                          onClick={() => handleToggleDisabled(u)}
                        >
                          <Ban className="mr-1 size-3.5" />
                          {u.disabled ? "Enable" : "Disable"}
                        </Button>
                      </div>
                    )}
                  </CardContent>
                </Card>
              ))}
            </div>
          )}
        </TabsContent>

        {isSuperuser && settings && (
          <TabsContent value="settings" className="space-y-4">
            <Card>
              <CardHeader>
                <CardTitle>Registration & Password Policy</CardTitle>
                <CardDescription>
                  Controls who can call <code className="font-mono">POST /v1/auth:signUp</code> and password requirements.
                </CardDescription>
              </CardHeader>
              <CardContent className="space-y-5">
                <div className="grid gap-2 max-w-sm">
                  <Label>Sign-up mode</Label>
                  <Select
                    value={settings.signup_mode}
                    disabled={savingSettings}
                    onValueChange={(v) =>
                      handleSaveSettings({ signup_mode: v as AuthSettings["signup_mode"] })
                    }
                  >
                    <SelectTrigger>
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value="open">Open — anyone can sign up</SelectItem>
                      <SelectItem value="invite_only">Invite only — requires one-time invite token</SelectItem>
                      <SelectItem value="closed">Closed — superusers create users only</SelectItem>
                    </SelectContent>
                  </Select>
                </div>

                <div className="grid gap-2 max-w-xs">
                  <Label htmlFor="min-pw">Minimum password length</Label>
                  <div className="flex items-center gap-2">
                    <Input
                      id="min-pw"
                      type="number"
                      min={6}
                      max={128}
                      value={settings.password_min_length}
                      onChange={(e) =>
                        setSettings({
                          ...settings,
                          password_min_length: Math.max(6, Math.min(128, Number(e.target.value) || 8)),
                        })
                      }
                    />
                    <Button
                      size="sm"
                      variant="outline"
                      disabled={savingSettings}
                      onClick={() =>
                        handleSaveSettings({ password_min_length: settings.password_min_length })
                      }
                    >
                      Save
                    </Button>
                  </div>
                </div>

                <div className="flex items-center justify-between rounded-lg border p-3 max-w-md">
                  <div>
                    <div className="text-sm font-medium">Allow WebAuthn Passkeys</div>
                    <div className="text-xs text-muted-foreground">
                      Permit Face ID / Touch ID / security key login alongside passwords.
                    </div>
                  </div>
                  <Switch
                    checked={settings.allow_passkeys}
                    disabled={savingSettings}
                    onCheckedChange={(checked) => handleSaveSettings({ allow_passkeys: checked })}
                  />
                </div>
              </CardContent>
            </Card>

            <Card>
              <CardHeader>
                <CardTitle>Mint Invite Token</CardTitle>
                <CardDescription>
                  Create a one-time registration token for <code className="font-mono">invite_only</code> sign-up.
                </CardDescription>
              </CardHeader>
              <CardContent>
                <form onSubmit={handleCreateInvite} className="flex flex-wrap items-end gap-3">
                  <div className="grid gap-1.5 flex-1 min-w-[220px] max-w-sm">
                    <Label htmlFor="invite-email">Restrict to email (optional)</Label>
                    <Input
                      id="invite-email"
                      type="email"
                      placeholder="user@example.com"
                      value={inviteEmail}
                      onChange={(e) => setInviteEmail(e.target.value)}
                    />
                  </div>
                  <Button type="submit" disabled={inviteBusy}>
                    <Plus className="mr-1.5 size-3.5" />
                    Mint invite token
                  </Button>
                </form>
              </CardContent>
            </Card>

            <Card>
              <CardHeader>
                <CardTitle>External OAuth2 / OIDC Providers (End-Users Only)</CardTitle>
                <CardDescription>
                  Configure Google, GitHub, or generic OIDC login for <code className="font-mono">users</code>. Callback URL:{" "}
                  <code className="font-mono">{window.location.origin}/v1/auth/oauth/&#123;id&#125;/callback</code>.
                </CardDescription>
              </CardHeader>
              <CardContent className="space-y-4">
                {oauthProviders.length > 0 && (
                  <div className="space-y-2">
                    {oauthProviders.map((p) => (
                      <div
                        key={p.id}
                        className="flex flex-wrap items-center justify-between gap-2 rounded-lg border px-3.5 py-2.5"
                      >
                        <div className="space-y-0.5">
                          <div className="flex items-center gap-2 text-sm font-medium">
                            <span>{p.display_name}</span>
                            <Badge variant="secondary">{p.kind}</Badge>
                            <code className="rounded bg-muted px-1.5 py-0.5 text-xs text-muted-foreground">
                              {p.id}
                            </code>
                          </div>
                          <div className="text-xs text-muted-foreground">
                            Client ID: <code className="font-mono">{p.client_id}</code>
                            {p.has_client_secret ? " • secret saved" : " • public PKCE client"}
                          </div>
                        </div>
                        <Button
                          variant="ghost"
                          size="sm"
                          onClick={() => handleDeleteOAuthProvider(p.id)}
                        >
                          <Trash2 className="mr-1 size-3.5" />
                          Remove
                        </Button>
                      </div>
                    ))}
                  </div>
                )}

                <form onSubmit={handleSaveOAuthProvider} className="grid gap-3 border-t pt-4 sm:grid-cols-2">
                  <div className="space-y-1">
                    <Label>Provider type</Label>
                    <Select
                      value={opKind}
                      onValueChange={(v) => {
                        const next = v as "google" | "github" | "oidc";
                        setOpKind(next);
                        if (next !== "oidc") setOpId(next);
                      }}
                    >
                      <SelectTrigger>
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        <SelectItem value="google">Google</SelectItem>
                        <SelectItem value="github">GitHub</SelectItem>
                        <SelectItem value="oidc">Custom OIDC / OAuth2</SelectItem>
                      </SelectContent>
                    </Select>
                  </div>
                  <div className="space-y-1">
                    <Label htmlFor="op-id">Provider ID</Label>
                    <Input
                      id="op-id"
                      required
                      value={opId}
                      onChange={(e) => setOpId(e.target.value)}
                      placeholder="google"
                    />
                  </div>
                  <div className="space-y-1">
                    <Label htmlFor="op-cid">Client ID</Label>
                    <Input
                      id="op-cid"
                      required
                      value={opClientId}
                      onChange={(e) => setOpClientId(e.target.value)}
                    />
                  </div>
                  <div className="space-y-1">
                    <Label htmlFor="op-secret">Client Secret</Label>
                    <Input
                      id="op-secret"
                      type="password"
                      value={opClientSecret}
                      onChange={(e) => setOpClientSecret(e.target.value)}
                      placeholder="Optional for public PKCE"
                    />
                  </div>
                  {opKind === "oidc" && (
                    <>
                      <div className="space-y-1 sm:col-span-2">
                        <Label htmlFor="op-auth">Authorization URL</Label>
                        <Input
                          id="op-auth"
                          required
                          placeholder="https://idp.example.com/oauth2/authorize"
                          value={opAuthUrl}
                          onChange={(e) => setOpAuthUrl(e.target.value)}
                        />
                      </div>
                      <div className="space-y-1">
                        <Label htmlFor="op-tok">Token URL</Label>
                        <Input
                          id="op-tok"
                          required
                          placeholder="https://idp.example.com/oauth2/token"
                          value={opTokenUrl}
                          onChange={(e) => setOpTokenUrl(e.target.value)}
                        />
                      </div>
                      <div className="space-y-1">
                        <Label htmlFor="op-ui">Userinfo URL</Label>
                        <Input
                          id="op-ui"
                          required
                          placeholder="https://idp.example.com/oauth2/userinfo"
                          value={opUserinfoUrl}
                          onChange={(e) => setOpUserinfoUrl(e.target.value)}
                        />
                      </div>
                    </>
                  )}
                  <div className="sm:col-span-2">
                    <Button type="submit" size="sm" disabled={opBusy}>
                      <Plus className="mr-1.5 size-3.5" />
                      Save OAuth provider
                    </Button>
                  </div>
                </form>
              </CardContent>
            </Card>
          </TabsContent>
        )}

        {isSuperuser && (
          <TabsContent value="superusers" className="space-y-4">
            <Card>
              <CardHeader>
                <CardTitle>Isolated Operator Superusers</CardTitle>
                <CardDescription>
                  Superusers manage schemas, backups, auth settings, and users. They are strictly isolated from the <code className="font-mono">users</code> collection.
                </CardDescription>
              </CardHeader>
              <CardContent className="space-y-4">
                <div className="space-y-2">
                  {superusers.map((su) => (
                    <div
                      key={su.id}
                      className="flex flex-wrap items-center justify-between gap-2 rounded-lg border px-3.5 py-2.5"
                    >
                      <div>
                        <div className="flex items-center gap-2 text-sm font-medium">
                          <span>{su.display_name || su.email}</span>
                          <code className="rounded bg-muted px-1.5 py-0.5 text-xs text-muted-foreground">
                            {su.path}
                          </code>
                        </div>
                        <div className="text-xs text-muted-foreground">{su.email}</div>
                      </div>
                      <Button
                        variant="ghost"
                        size="sm"
                        disabled={superusers.length <= 1}
                        onClick={() => handleDeleteSuperuser(su)}
                      >
                        <Trash2 className="mr-1 size-3.5" />
                        Remove
                      </Button>
                    </div>
                  ))}
                </div>

                <form onSubmit={handleCreateSuperuser} className="grid gap-3 border-t pt-4 sm:grid-cols-3">
                  <div className="space-y-1">
                    <Label htmlFor="su-email">Email</Label>
                    <Input
                      id="su-email"
                      type="email"
                      required
                      placeholder="ops@example.com"
                      value={suEmail}
                      onChange={(e) => setSuEmail(e.target.value)}
                    />
                  </div>
                  <div className="space-y-1">
                    <Label htmlFor="su-name">Display name</Label>
                    <Input
                      id="su-name"
                      placeholder="Operator"
                      value={suName}
                      onChange={(e) => setSuName(e.target.value)}
                    />
                  </div>
                  <div className="space-y-1">
                    <Label htmlFor="su-pw">Password</Label>
                    <Input
                      id="su-pw"
                      type="password"
                      required
                      minLength={6}
                      placeholder="••••••••"
                      value={suPassword}
                      onChange={(e) => setSuPassword(e.target.value)}
                    />
                  </div>
                  <div className="sm:col-span-3">
                    <Button type="submit" size="sm" disabled={suBusy}>
                      <Plus className="mr-1.5 size-3.5" />
                      Add superuser
                    </Button>
                  </div>
                </form>
              </CardContent>
            </Card>

            <Card>
              <CardHeader className="flex flex-row items-center justify-between gap-2">
                <div>
                  <CardTitle className="flex items-center gap-2 text-base">
                    <Fingerprint className="size-4 text-primary" />
                    Your Passkeys
                  </CardTitle>
                  <CardDescription>
                    Optional Face ID, Touch ID, or hardware security keys for {me?.principal}.
                  </CardDescription>
                </div>
                {passkeysOk && (
                  <Button
                    size="sm"
                    variant="outline"
                    disabled={addingPasskey}
                    onClick={handleAddPasskey}
                  >
                    <Plus className="mr-1.5 size-3.5" />
                    {addingPasskey ? "Saving…" : "Add passkey"}
                  </Button>
                )}
              </CardHeader>
              <CardContent>
                {myPasskeys.length === 0 ? (
                  <p className="text-sm text-muted-foreground">
                    No passkeys registered for this account yet.
                  </p>
                ) : (
                  <div className="space-y-2">
                    {myPasskeys.map((pk) => (
                      <div
                        key={pk.id}
                        className="flex items-center justify-between gap-2 rounded-lg border px-3 py-2 text-sm"
                      >
                        <div>
                          <div className="font-medium">{pk.display_name || "Passkey"}</div>
                          <div className="text-xs text-muted-foreground">
                            {pk.last_used_time
                              ? `Last used ${pk.last_used_time}`
                              : pk.create_time
                                ? `Added ${pk.create_time}`
                                : pk.id}
                          </div>
                        </div>
                        <Button
                          variant="ghost"
                          size="sm"
                          onClick={() => handleDeletePasskey(pk.id)}
                        >
                          <Trash2 className="mr-1 size-3.5" />
                          Remove
                        </Button>
                      </div>
                    ))}
                  </div>
                )}
              </CardContent>
            </Card>
          </TabsContent>
        )}
      </Tabs>

      {/* Create User Dialog */}
      <Dialog open={createUserOpen} onOpenChange={setCreateUserOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Create user</DialogTitle>
            <DialogDescription>
              Creates a record in <code className="font-mono">users</code> with an optional Argon2id password.
            </DialogDescription>
          </DialogHeader>
          <form onSubmit={handleCreateUser} className="space-y-3">
            <div className="space-y-1">
              <Label htmlFor="nu-email">Email</Label>
              <Input
                id="nu-email"
                type="email"
                placeholder="alice@example.com"
                value={newUserEmail}
                onChange={(e) => setNewUserEmail(e.target.value)}
              />
            </div>
            <div className="space-y-1">
              <Label htmlFor="nu-name">Display name</Label>
              <Input
                id="nu-name"
                required
                placeholder="Alice"
                value={newUserName}
                onChange={(e) => setNewUserName(e.target.value)}
              />
            </div>
            <div className="space-y-1">
              <Label htmlFor="nu-pw">Initial password (optional)</Label>
              <Input
                id="nu-pw"
                type="password"
                placeholder="Leave blank for passwordless/passkey user"
                value={newUserPassword}
                onChange={(e) => setNewUserPassword(e.target.value)}
              />
            </div>
            <DialogFooter>
              <Button type="button" variant="outline" onClick={() => setCreateUserOpen(false)}>
                Cancel
              </Button>
              <Button type="submit" disabled={creatingUser}>
                Create user
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>

      {/* Set Password Dialog */}
      <Dialog open={Boolean(pwTarget)} onOpenChange={(open) => !open && setPwTarget(null)}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Set password for {pwTarget?.display_name}</DialogTitle>
            <DialogDescription>
              Replaces the user&apos;s password and revokes all existing sessions.
            </DialogDescription>
          </DialogHeader>
          <form onSubmit={handleSetPassword} className="space-y-3">
            <div className="space-y-1">
              <Label htmlFor="sp-pw">New password</Label>
              <Input
                id="sp-pw"
                type="password"
                required
                minLength={settings?.password_min_length || 8}
                value={pwValue}
                onChange={(e) => setPwValue(e.target.value)}
              />
            </div>
            <DialogFooter>
              <Button type="button" variant="outline" onClick={() => setPwTarget(null)}>
                Cancel
              </Button>
              <Button type="submit" disabled={pwBusy}>
                Save password
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>

      {/* Minted Token Dialog */}
      <Dialog open={Boolean(mintedSecret)} onOpenChange={(open) => !open && setMintedSecret(null)}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>{mintedSecret?.title}</DialogTitle>
            <DialogDescription>{mintedSecret?.detail}</DialogDescription>
          </DialogHeader>
          <div className="flex items-center gap-2 rounded-md border bg-muted/40 p-2.5">
            <code className="flex-1 break-all font-mono text-xs">{mintedSecret?.token}</code>
            <Button
              size="icon"
              variant="ghost"
              onClick={() => mintedSecret && copyToken(mintedSecret.token)}
            >
              {copied ? <Check className="size-4 text-emerald-600" /> : <Copy className="size-4" />}
            </Button>
          </div>
          <DialogFooter>
            <Button onClick={() => setMintedSecret(null)}>Done</Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </div>
  );
}
