import { useCallback, useEffect, useRef, useState } from "react";
import {
  Check,
  CheckCircle2,
  ChevronDown,
  Copy,
  ExternalLink,
  Loader2,
  Sparkles,
  Terminal,
} from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { cn } from "@/lib/utils";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible";
import { Switch } from "@/components/ui/switch";

export interface AgentHarnessInfo {
  id: string;
  display_name?: string;
  runnable?: boolean;
  installed?: boolean;
  enabled?: boolean;
  connected?: boolean;
  sharing_enabled?: boolean;
  email?: string | null;
  version?: string;
  binary_path?: string;
  configured_path?: string;
  protocol?: string;
  mode?: string;
  note?: string;
  install_hint?: string;
  mcp_cli_command?: string;
}

export interface AgentHarnessesResponse {
  via_front_door?: boolean;
  mcp_url?: string;
  default_agent?: string | null;
  configured_default_agent?: string | null;
  connected_mcp_count?: number;
  chatgpt_signin?: {
    connected?: boolean;
    sharing_enabled?: boolean;
    active_profile?: {
      client_id?: string;
      email?: string;
    } | null;
    profiles?: Array<{
      client_id: string;
      email?: string;
      active?: boolean;
    }>;
    manage_usage_url?: string;
  };
  harnesses?: AgentHarnessInfo[];
}

export function agentDisplayName(id?: string | null): string {
  const map: Record<string, string> = {
    chatgpt: "ChatGPT",
    codex: "OpenAI Codex",
    gemini: "Google Gemini CLI",
    claude: "Claude",
  };
  if (!id) return "AI assistant";
  return map[id] || id;
}

async function copyText(text: string, label = "Copied to clipboard") {
  try {
    await navigator.clipboard.writeText(text);
    toast.success(label);
  } catch {
    window.prompt("Copy this:", text);
  }
}

interface AgentConnectPanelProps {
  /** Preloaded data if parent already fetched `homestead/agent-harnesses`. */
  harnessInfo?: AgentHarnessesResponse | null;
  /** Called whenever connection or default agent changes so parent can refresh. */
  onChange?: (updated: AgentHarnessesResponse) => void;
  /** Visual density: `"wizard"` (focused setup step), `"inline"` (Studio empty state), `"settings"` (management). */
  variant?: "wizard" | "inline" | "settings";
}

export function AgentConnectPanel({
  harnessInfo: externalInfo,
  onChange,
  variant = "wizard",
}: AgentConnectPanelProps) {
  const [info, setInfo] = useState<AgentHarnessesResponse | null>(externalInfo ?? null);
  const [loading, setLoading] = useState(!externalInfo);
  const [savingDefault, setSavingDefault] = useState<string | null>(null);
  const [togglingLocal, setTogglingLocal] = useState<string | null>(null);
  const [signingOut, setSigningOut] = useState(false);
  const [mcpOpen, setMcpOpen] = useState(false);
  const [siwcStatus, setSiwcStatus] = useState<{
    state: "idle" | "starting" | "waiting" | "error";
    url?: string;
    message?: string;
  }>({ state: "idle" });
  const pollRef = useRef<ReturnType<typeof setInterval> | null>(null);

  const stopPoll = useCallback(() => {
    if (pollRef.current) {
      clearInterval(pollRef.current);
      pollRef.current = null;
    }
  }, []);

  useEffect(() => () => stopPoll(), [stopPoll]);

  useEffect(() => {
    if (externalInfo) {
      setInfo(externalInfo);
      setLoading(false);
    }
  }, [externalInfo]);

  const reload = useCallback(async () => {
    try {
      const res = await api<AgentHarnessesResponse>("GET", "homestead/agent-harnesses");
      setInfo(res);
      onChange?.(res);
      return res;
    } catch {
      return null;
    } finally {
      setLoading(false);
    }
  }, [onChange]);

  useEffect(() => {
    if (!externalInfo) {
      reload();
    }
  }, [externalInfo, reload]);

  const startChatGptOAuth = async (opts: Record<string, unknown> = {}) => {
    stopPoll();
    setSiwcStatus({ state: "starting", message: "Opening ChatGPT sign-in…" });
    try {
      const started = await api<{ attempt_id: string; authorize_url: string }>(
        "POST",
        "homestead/ai-settings/openai-signin:start",
        opts,
      );
      window.open(started.authorize_url, "_blank", "noopener,noreferrer");
      setSiwcStatus({ state: "waiting", url: started.authorize_url });
      pollRef.current = setInterval(async () => {
        try {
          const st = await api<any>("GET", "homestead/ai-settings/openai-signin");
          if (st.attempt && st.attempt.attempt_id === started.attempt_id) {
            if (st.attempt.state === "completed") {
              stopPoll();
              setSiwcStatus({ state: "idle" });
              toast.success("ChatGPT connected");
              await reload();
            } else if (st.attempt.state === "failed") {
              stopPoll();
              setSiwcStatus({
                state: "error",
                message: st.attempt.error || "Sign in with ChatGPT did not complete.",
              });
            }
          }
        } catch {
          stopPoll();
        }
      }, 1500);
    } catch (e: any) {
      setSiwcStatus({ state: "error", message: e?.message || String(e) });
    }
  };

  const selectDefault = async (agentId: string) => {
    setSavingDefault(agentId);
    try {
      const updated = await api<AgentHarnessesResponse>("PATCH", "homestead/agent-harnesses", {
        default_agent: agentId,
      });
      setInfo(updated);
      onChange?.(updated);
      toast.success(`${agentDisplayName(agentId)} set as your default assistant`);
    } catch (e: any) {
      toast.error(e?.message || "Could not update default assistant");
    } finally {
      setSavingDefault(null);
    }
  };

  const handleChatGptSignOut = async () => {
    setSigningOut(true);
    try {
      await api("POST", "homestead/ai-settings/openai-signin:signOut", {});
      toast.success("Signed out of ChatGPT");
      await reload();
    } catch (e: any) {
      toast.error(e?.message || "Could not sign out");
    } finally {
      setSigningOut(false);
    }
  };

  const toggleLocalEnabled = async (hr: AgentHarnessInfo, enabled: boolean) => {
    const field = hr.id === "codex" ? "codex_enabled" : hr.id === "gemini" ? "gemini_enabled" : null;
    if (!field) return;
    setTogglingLocal(hr.id);
    try {
      const updated = await api<AgentHarnessesResponse>("PATCH", "homestead/agent-harnesses", {
        [field]: enabled,
      });
      setInfo(updated);
      onChange?.(updated);
      toast.success(`${hr.display_name || agentDisplayName(hr.id)} local runner ${enabled ? "enabled" : "disabled"}`);
    } catch (e: any) {
      toast.error(e?.message || "Could not update local runner setting");
    } finally {
      setTogglingLocal(null);
    }
  };

  if (loading) {
    return (
      <div className="flex items-center gap-2 py-4 text-sm text-muted-foreground">
        <Loader2 className="size-4 animate-spin" />
        Checking connected assistants…
      </div>
    );
  }

  const harnesses = info?.harnesses || [];
  const chatgptH = harnesses.find((h) => h.id === "chatgpt");
  const viaFrontDoor = Boolean(info?.via_front_door);
  const localDetected = harnesses.filter(
    (h) => (h.id === "codex" || h.id === "gemini") && h.installed && !viaFrontDoor && (variant === "settings" || h.runnable),
  );
  const localRunnableCount = harnesses.filter(
    (h) => (h.id === "codex" || h.id === "gemini") && h.runnable,
  ).length;
  const siwc = info?.chatgpt_signin;
  const chatgptConnected = Boolean(siwc?.connected ?? chatgptH?.connected);
  const chatgptSharing = Boolean(siwc?.sharing_enabled ?? chatgptH?.sharing_enabled);
  const chatgptEmail = siwc?.active_profile?.email || chatgptH?.email || "";
  const defaultAgent = info?.default_agent || null;
  const mcpUrl = info?.mcp_url || `${window.location.origin}/mcp`;
  const connectedMcpCount = info?.connected_mcp_count || 0;
  const hasMultipleRunnable =
    (chatgptSharing && !viaFrontDoor ? 1 : 0) + localRunnableCount > 1;

  return (
    <div className="space-y-4">
      {/* Primary 1-Click OAuth: ChatGPT */}
      <div
        className={cn(
          "rounded-xl border p-4 transition-colors",
          chatgptSharing
            ? "border-primary/35 bg-accent/40"
            : "border-border bg-card",
        )}
      >
        <div className="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
          <div className="space-y-1">
            <div className="flex flex-wrap items-center gap-2">
              <Sparkles className="size-4 text-primary" />
              <span className="font-medium text-foreground">ChatGPT</span>
              {chatgptSharing ? (
                <Badge variant={defaultAgent === "chatgpt" ? "default" : "secondary"}>
                  {defaultAgent === "chatgpt" ? "Active assistant" : "Connected"}
                </Badge>
              ) : chatgptConnected ? (
                <Badge variant="secondary">Plan usage off</Badge>
              ) : (
                <Badge variant="outline">1-click OAuth</Badge>
              )}
            </div>
            <p className="text-xs text-muted-foreground">
              {chatgptSharing
                ? chatgptEmail
                  ? `Signed in as ${chatgptEmail}. Powers App Studio and smart app features automatically.`
                  : "Connected with your ChatGPT plan. Powers App Studio and smart app features automatically."
                : chatgptConnected
                  ? "Signed in, but 'Use your ChatGPT plan' is off. Enable it to build apps in one click."
                  : "Sign in with your ChatGPT Plus or Pro account — no API keys or terminal setup."}
            </p>
          </div>

          <div className="flex shrink-0 flex-wrap items-center gap-2">
            {!chatgptConnected ? (
              <Button
                type="button"
                disabled={viaFrontDoor || siwcStatus.state === "starting"}
                onClick={() => startChatGptOAuth({})}
              >
                {siwcStatus.state === "starting" && (
                  <Loader2 className="mr-1.5 size-4 animate-spin" />
                )}
                Continue with ChatGPT
              </Button>
            ) : !chatgptSharing ? (
              <Button
                type="button"
                disabled={viaFrontDoor || siwcStatus.state === "starting"}
                onClick={() =>
                  startChatGptOAuth({
                    profile_id: siwc?.active_profile?.client_id,
                    force_consent: true,
                  })
                }
              >
                Enable plan usage
              </Button>
            ) : (
              <>
                {hasMultipleRunnable && defaultAgent !== "chatgpt" && (
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    disabled={savingDefault !== null}
                    onClick={() => selectDefault("chatgpt")}
                  >
                    {savingDefault === "chatgpt" ? (
                      <Loader2 className="mr-1.5 size-3.5 animate-spin" />
                    ) : (
                      <Check className="mr-1.5 size-3.5" />
                    )}
                    Use as default
                  </Button>
                )}
                {variant === "settings" && (
                  <>
                    <Button size="sm" variant="outline" asChild>
                      <a
                        href={siwc?.manage_usage_url || "https://chatgpt.com/#settings/Usage"}
                        target="_blank"
                        rel="noopener noreferrer"
                      >
                        Usage
                        <ExternalLink className="ml-1.5 size-3.5" />
                      </a>
                    </Button>
                    <Button
                      type="button"
                      size="sm"
                      variant="ghost"
                      disabled={signingOut}
                      onClick={handleChatGptSignOut}
                    >
                      {signingOut ? "Signing out…" : "Sign out"}
                    </Button>
                  </>
                )}
              </>
            )}
          </div>
        </div>

        {viaFrontDoor && !chatgptSharing && (
          <p className="mt-2.5 text-xs text-muted-foreground">
            Open your Homestead on your home computer to sign in with ChatGPT.
          </p>
        )}

        {siwcStatus.state === "waiting" && (
          <Alert className="mt-3" role="status" aria-live="polite">
            <Loader2 className="size-4 animate-spin text-primary" />
            <AlertTitle>Finish signing in in the ChatGPT tab</AlertTitle>
            <AlertDescription className="space-y-1">
              <p>
                Approve &ldquo;Use your ChatGPT plan&rdquo; when prompted — this page updates
                automatically as soon as you finish.
              </p>
              {siwcStatus.url && (
                <a
                  href={siwcStatus.url}
                  target="_blank"
                  rel="noopener noreferrer"
                  className="inline-block font-medium text-primary underline underline-offset-4"
                >
                  Open ChatGPT sign-in tab again
                </a>
              )}
            </AlertDescription>
          </Alert>
        )}

        {siwcStatus.state === "error" && siwcStatus.message && (
          <Alert variant="destructive" className="mt-3" role="alert">
            <AlertDescription>{siwcStatus.message}</AlertDescription>
          </Alert>
        )}
      </div>

      {/* Auto-detected local assistants (Codex / Gemini CLI) — shown only when installed & ready */}
      {localDetected.length > 0 && (
        <div className="space-y-2">
          <p className="text-xs font-medium text-muted-foreground">
            Detected on this computer
          </p>
          <div className="grid gap-2">
            {localDetected.map((hr) => {
              const isEnabled = hr.enabled !== false;
              const isActive = defaultAgent === hr.id && isEnabled;
              return (
                <div
                  key={hr.id}
                  className={cn(
                    "flex flex-wrap items-center justify-between gap-3 rounded-xl border px-4 py-3",
                    isActive ? "border-primary/35 bg-accent/40" : "border-border bg-card",
                  )}
                >
                  <div className="flex items-center gap-2.5">
                    <Terminal className="size-4 text-muted-foreground" />
                    <div>
                      <div className="flex flex-wrap items-center gap-2 text-sm font-medium text-foreground">
                        <span>{hr.display_name || agentDisplayName(hr.id)}</span>
                        {isActive && <Badge variant="default">Active assistant</Badge>}
                        {!isEnabled && <Badge variant="secondary">Disabled</Badge>}
                      </div>
                      <p className="text-xs text-muted-foreground">
                        {[
                          hr.version,
                          "Uses this CLI's own sign-in on this computer",
                        ]
                          .filter(Boolean)
                          .join(" · ")}
                      </p>
                    </div>
                  </div>
                  <div className="flex items-center gap-2.5">
                    {isActive ? (
                      <span className="inline-flex items-center gap-1 text-xs font-medium text-primary">
                        <CheckCircle2 className="size-4" />
                        Ready
                      </span>
                    ) : isEnabled ? (
                      <Button
                        type="button"
                        size="sm"
                        variant="outline"
                        disabled={savingDefault !== null}
                        onClick={() => selectDefault(hr.id)}
                      >
                        {savingDefault === hr.id && (
                          <Loader2 className="mr-1.5 size-3.5 animate-spin" />
                        )}
                        Use as default
                      </Button>
                    ) : null}
                    {variant === "settings" && (
                      <Switch
                        checked={isEnabled}
                        disabled={togglingLocal === hr.id}
                        aria-label={`Enable ${hr.display_name || agentDisplayName(hr.id)} local runner`}
                        onCheckedChange={(checked) => toggleLocalEnabled(hr, checked)}
                      />
                    )}
                  </div>
                </div>
              );
            })}
          </div>
        </div>
      )}

      {/* Claude & other MCP assistants (compact, clean 1-click copy) */}
      <Collapsible open={mcpOpen} onOpenChange={setMcpOpen}>
        <CollapsibleTrigger asChild>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            className="gap-1.5 px-2 text-xs text-muted-foreground hover:text-foreground"
          >
            <ChevronDown
              className={cn("size-3.5 transition-transform", mcpOpen && "rotate-180")}
            />
            <span>
              {connectedMcpCount > 0
                ? `Claude / MCP connected (${connectedMcpCount}) — show MCP address`
                : "Prefer Claude, Cursor, or another MCP assistant?"}
            </span>
          </Button>
        </CollapsibleTrigger>
        <CollapsibleContent className="mt-2 space-y-2.5 rounded-xl border border-border bg-muted/30 p-3.5 text-sm">
          <p className="text-xs text-muted-foreground">
            Add your Homestead MCP address in <strong>Claude</strong> (Settings → Connectors),{" "}
            <strong>Cursor</strong>, or <strong>Claude Code</strong> — it connects via OAuth with no
            API key.
          </p>
          <div className="flex flex-wrap items-center gap-2">
            <code className="rounded-md border border-border bg-card px-2.5 py-1.5 text-xs font-mono">
              {mcpUrl}
            </code>
            <Button
              type="button"
              size="sm"
              variant="outline"
              onClick={() => copyText(mcpUrl, "Homestead MCP address copied")}
            >
              <Copy className="mr-1.5 size-3.5" />
              Copy address
            </Button>
          </div>
        </CollapsibleContent>
      </Collapsible>
    </div>
  );
}
