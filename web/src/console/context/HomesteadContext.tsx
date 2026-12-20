import { createContext, useCallback, useContext, useEffect, useRef, useState, type ReactNode } from "react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { applyTheme, type HomesteadSummary } from "@/lib/theme";
import { words } from "@/lib/format";

export interface CollectionType {
  name: string;
  description?: string;
  fields?: Record<string, any>;
  managed_by?: string;
  [key: string]: any;
}

export interface CurrentSession {
  principal: string;
  person_id?: string;
  display_name?: string;
  role: "admin" | "member" | "guest" | string;
  [key: string]: any;
}

export interface ActivityItem {
  collection: string;
  id: string;
  kind: "updated" | "removed";
  label?: string;
  actor?: string;
  time: string;
}

export interface ServerCapabilities {
  edition: "homebase" | "homestead" | string;
  features: {
    apps: boolean;
    registry: boolean;
    surfaces: boolean;
    sandboxes: boolean;
    openapi: boolean;
    mcp: boolean;
    ai: boolean;
    remote_control: boolean;
  };
}

const DEFAULT_CAPABILITIES: ServerCapabilities = {
  edition: "homestead",
  features: {
    apps: true,
    registry: true,
    surfaces: true,
    sandboxes: true,
    openapi: true,
    mcp: true,
    ai: true,
    remote_control: true,
  },
};

interface HomesteadContextValue {
  homestead: HomesteadSummary | null;
  capabilities: ServerCapabilities;
  me: CurrentSession | null;
  types: CollectionType[];
  badges: { proposals: number; approvals: number };
  online: boolean;
  livePulse: number;
  recentActivity: ActivityItem[];
  hash: string;
  navigate: (to: string) => void;
  refreshHomestead: () => Promise<HomesteadSummary | null>;
  refreshSession: () => Promise<CurrentSession | null>;
  refreshTypes: () => Promise<void>;
  refreshBadges: () => Promise<void>;
  signOut: () => Promise<void>;
  setHomestead: (hs: HomesteadSummary | null) => void;
  setMe: (me: CurrentSession | null) => void;
}

const HomesteadContext = createContext<HomesteadContextValue | null>(null);

export function useHomestead() {
  const ctx = useContext(HomesteadContext);
  if (!ctx) throw new Error("useHomestead must be used inside HomesteadProvider");
  return ctx;
}

export function HomesteadProvider({ children }: { children: ReactNode }) {
  const [homestead, setHomesteadState] = useState<HomesteadSummary | null>(null);
  const [capabilities, setCapabilities] = useState<ServerCapabilities>(DEFAULT_CAPABILITIES);
  const [me, setMe] = useState<CurrentSession | null>(null);
  const [types, setTypes] = useState<CollectionType[]>([]);
  const [badges, setBadges] = useState({ proposals: 0, approvals: 0 });
  const [online, setOnline] = useState(true);
  const [livePulse, setLivePulse] = useState(0);
  const [recentActivity, setRecentActivity] = useState<ActivityItem[]>([]);
  const [hash, setHash] = useState(() => window.location.hash || "#/");

  const setHomestead = useCallback((hs: HomesteadSummary | null) => {
    setHomesteadState(hs);
    if (hs) {
      applyTheme(hs);
      document.title = (hs.display_name as string) || "Your Homestead";
    }
  }, []);

  const navigate = useCallback((to: string) => {
    const normalized = to.startsWith("#") ? to : `#${to.startsWith("/") ? to : `/${to}`}`;
    window.location.hash = normalized;
    setHash(normalized);
  }, []);

  useEffect(() => {
    const onHash = () => setHash(window.location.hash || "#/");
    window.addEventListener("hashchange", onHash);
    return () => window.removeEventListener("hashchange", onHash);
  }, []);

  // Listen to system color scheme changes
  useEffect(() => {
    const mq = window.matchMedia?.("(prefers-color-scheme: dark)");
    if (!mq) return;
    const handler = () => applyTheme(homestead);
    mq.addEventListener?.("change", handler);
    return () => mq.removeEventListener?.("change", handler);
  }, [homestead]);

  const refreshHomestead = useCallback(async () => {
    const [hs, caps] = await Promise.all([
      api<HomesteadSummary>("GET", "homestead"),
      api<ServerCapabilities>("GET", "capabilities").catch(() => null),
    ]);
    if (caps && caps.features) {
      setCapabilities(caps);
    }
    setHomestead(hs);
    return hs;
  }, [setHomestead]);

  const refreshSession = useCallback(async () => {
    try {
      const s = await api<CurrentSession>("GET", "sessions/current");
      setMe(s);
      return s;
    } catch {
      setMe(null);
      return null;
    }
  }, []);

  const refreshTypes = useCallback(async () => {
    try {
      const res = await api<{ results?: CollectionType[] }>("GET", "types");
      setTypes(res.results || []);
    } catch {
      // Keep existing types if refresh fails
    }
  }, []);

  const refreshBadges = useCallback(async () => {
    try {
      const s = await api<{ open_proposals?: number; pending_app_approvals?: number }>(
        "GET",
        "homestead/stats",
      );
      setBadges({
        proposals: s.open_proposals || 0,
        approvals: s.pending_app_approvals || 0,
      });
      setOnline(true);
    } catch (e: any) {
      if (e && (e.status === 401 || e.status === 403)) {
        setOnline(true);
        return;
      }
      setOnline(false);
    }
  }, []);

  const signOut = useCallback(async () => {
    try {
      await api("POST", "sessions:signOut", {});
    } catch {
      // ignore
    }
    window.location.reload();
  }, []);

  // Periodic badge refresh for admins
  useEffect(() => {
    if (!me || me.role !== "admin") return;
    refreshTypes();
    refreshBadges();
    const timer = setInterval(refreshBadges, 30000);
    return () => clearInterval(timer);
  }, [me, refreshTypes, refreshBadges]);

  // Live sync long-poll for admins
  const liveAbortRef = useRef<AbortController | null>(null);
  useEffect(() => {
    if (!me || me.role !== "admin") return;
    const ctrl = new AbortController();
    liveAbortRef.current = ctrl;

    (async () => {
      let cursor: string | null = null;
      try {
        const init = await fetch("/v1/changes", {
          credentials: "same-origin",
          headers: { "X-Homestead-Request": "1" },
          signal: ctrl.signal,
        });
        if (init.ok) {
          const d = await init.json();
          cursor = d?.next_cursor || null;
        }
      } catch {
        return;
      }

      while (!ctrl.signal.aborted && cursor !== null) {
        if (document.hidden) {
          await new Promise((r) => setTimeout(r, 3000));
          continue;
        }
        try {
          const res = await fetch(`/v1/changes?since=${encodeURIComponent(cursor)}&wait=25`, {
            credentials: "same-origin",
            headers: { "X-Homestead-Request": "1" },
            signal: ctrl.signal,
          });
          if (!res.ok) {
            await new Promise((r) => setTimeout(r, 5000));
            continue;
          }
          const page = await res.json();
          if (page?.next_cursor) cursor = page.next_cursor;
          const changes = page?.results || [];
          if (changes.length > 0) {
            setLivePulse((n) => n + 1);
            const now = new Date().toISOString();
            const extractLabel = (rec: any): string | undefined => {
              if (!rec || typeof rec !== "object") return undefined;
              for (const k of ["title", "item", "name", "display_name", "merchant", "subject", "label"]) {
                if (typeof rec[k] === "string" && rec[k].trim()) return rec[k].trim();
              }
              return undefined;
            };
            const parsed: ActivityItem[] = changes.map((ch: any) => {
              const pathStr = typeof ch.path === "string" ? ch.path : "";
              const [pathColl, pathId] = pathStr.includes("/") ? pathStr.split("/", 2) : ["", ""];
              const collection = ch.collection || pathColl || "";
              const id = ch.id || pathId || "";
              const isRemoved = ch.op === "remove" || Boolean(ch.remove);
              const rec = ch.record;
              const rawActor = rec?.updated_by || rec?.created_by || "";
              const actor =
                typeof rawActor === "string" && rawActor
                  ? rawActor.replace(/^(?:users|superusers|apps)\//, "")
                  : undefined;
              return {
                collection,
                id,
                kind: isRemoved ? "removed" : "updated",
                label: extractLabel(rec),
                actor,
                time: ch.time || now,
              };
            });
            setRecentActivity((prev) => [...parsed.reverse(), ...prev].slice(0, 12));
            refreshBadges();
            const last = parsed[parsed.length - 1];
            const collLabel = last?.collection ? words(last.collection) : "data";
            toast(
              parsed.length === 1
                ? last?.label
                  ? `${last.kind === "removed" ? "Removed" : "Updated"} "${last.label}" in ${collLabel}`
                  : `${last?.kind === "removed" ? "Removed item in" : "Updated"} ${collLabel}`
                : `${parsed.length} household updates received`,
            );
          }
        } catch {
          if (ctrl.signal.aborted) break;
          await new Promise((r) => setTimeout(r, 5000));
        }
      }
    })();

    return () => {
      ctrl.abort();
      liveAbortRef.current = null;
    };
  }, [me, refreshBadges]);

  return (
    <HomesteadContext.Provider
      value={{
        homestead,
        capabilities,
        me,
        types,
        badges,
        online,
        livePulse,
        recentActivity,
        hash,
        navigate,
        refreshHomestead,
        refreshSession,
        refreshTypes,
        refreshBadges,
        signOut,
        setHomestead,
        setMe,
      }}
    >
      {children}
    </HomesteadContext.Provider>
  );
}
