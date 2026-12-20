import { useCallback, useEffect, useState } from "react";
import { api } from "@/lib/api";
import { HomesteadProvider, useHomestead } from "./context/HomesteadContext";
import { ConsoleShell } from "./components/ConsoleShell";
import { SetupView } from "./views/SetupView";
import { SignInView, safeSignInNext } from "./views/SignInView";
import { HomeView } from "./views/HomeView";
import { DataExplorerView } from "./views/DataExplorerView";
import { CollectionView } from "./views/CollectionView";
import { RecordView } from "./views/RecordView";
import { PeopleView } from "./views/PeopleView";
import { PersonView } from "./views/PersonView";
import { AppsView } from "./views/AppsView";
import { AppDetailView } from "./views/AppDetailView";
import { AuthorizeView } from "./views/AuthorizeView";
import { DeviceApproveView } from "./views/DeviceApproveView";
import { GuestView, HomeScreenView } from "./views/HomeScreenView";
import { SettingsView } from "./views/SettingsView";
import { FrontDoorView } from "./views/FrontDoorView";
import { AiAgentsView } from "./views/AiAgentsView";
import { TokensView } from "./views/TokensView";
import { InboxView } from "./views/InboxView";
import { AccessView } from "./views/AccessView";
import { UsersAuthView } from "./views/UsersAuthView";
import { AutomationView } from "./views/AutomationView";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { Toaster } from "@/components/ui/sonner";
import { TooltipProvider } from "@/components/ui/tooltip";

function takeFragment() {
  const raw = window.location.hash.slice(1);
  // Ignore route hashes like #/welcome?step=phone (they start with "/")
  if (raw.startsWith("/")) {
    return { setup: null, local: null, step: null, restore: false, route: null };
  }
  const params = new URLSearchParams(raw);
  const out = {
    setup: params.get("setup"),
    local: params.get("local"),
    step: params.get("step"),
    restore: params.get("restore") === "1",
    route: params.get("route"),
  };
  if (out.setup || out.local || out.step || out.restore || out.route) {
    const dest = out.route && out.route.startsWith("/") ? `#${out.route}` : "#/";
    window.history.replaceState(null, "", window.location.pathname + dest);
  }
  return out;
}

function ConsoleRouter() {
  const { homestead, capabilities, me, hash, navigate, refreshHomestead, refreshSession, signOut } = useHomestead();
  const [booting, setBooting] = useState(true);
  const [bootError, setBootError] = useState("");
  const [frag, setFrag] = useState<{
    setup: string | null;
    local: string | null;
    step: string | null;
    restore: boolean;
    route: string | null;
  }>({ setup: null, local: null, step: null, restore: false, route: null });

  const boot = useCallback(async () => {
    setBooting(true);
    setBootError("");
    const f = takeFragment();
    setFrag(f);
    if (f.route && f.route.startsWith("/")) {
      navigate(`#${f.route}`);
    } else if (f.setup || f.local || f.restore || f.step) {
      navigate("#/admin");
    }
    try {
      const hs = await refreshHomestead();
      if (!hs?.setup_complete) {
        setBooting(false);
        return;
      }
      if (f.local) {
        await api("POST", "sessions:localSignIn", { key: f.local }).catch(() => {});
      }
      await refreshSession();
    } catch (e: any) {
      setBootError(e?.message || String(e));
    } finally {
      setBooting(false);
    }
  }, [navigate, refreshHomestead, refreshSession]);

  useEffect(() => {
    boot();
  }, [boot]);

  useEffect(() => {
    if (!me) return;
    const next = safeSignInNext(hash);
    if (next) {
      window.location.replace(next);
    }
  }, [me, hash]);

  if (booting) {
    return (
      <div className="flex min-h-screen items-center justify-center bg-background p-6">
        <div className="w-full max-w-sm space-y-3">
          <Skeleton className="h-8 w-48 mx-auto" />
          <Skeleton className="h-4 w-64 mx-auto" />
          <Skeleton className="h-32 w-full rounded-xl" />
        </div>
      </div>
    );
  }

  if (bootError) {
    return (
      <div className="flex min-h-screen items-center justify-center bg-background p-6">
        <div className="w-full max-w-md space-y-4">
          <h1 className="text-xl font-semibold">Your Homestead isn't answering</h1>
          <Alert variant="destructive">
            <AlertTitle>Connection error</AlertTitle>
            <AlertDescription>{bootError}</AlertDescription>
          </Alert>
          <Button onClick={boot}>Try again</Button>
        </div>
      </div>
    );
  }

  if (!homestead?.setup_complete) {
    return (
      <SetupView
        setupCode={frag.setup}
        localKey={frag.local}
        initialRestore={frag.restore}
        onComplete={async () => {
          await refreshHomestead();
          await refreshSession();
        }}
      />
    );
  }

  if (!me) {
    return <SignInView />;
  }

  const rawPath = hash.startsWith("#") ? hash.slice(1) : hash;
  const path = rawPath || "/";

  const authMatch = path.match(/^\/authorize\/([a-z0-9]+)$/);
  if (authMatch) {
    return (
      <div className="min-h-screen bg-background px-4 py-10">
        <div className="mx-auto max-w-xl">
          <AuthorizeView id={authMatch[1]} />
        </div>
      </div>
    );
  }

  if (path === "/device" || path.startsWith("/device?")) {
    const qIndex = path.indexOf("?");
    const params = new URLSearchParams(qIndex >= 0 ? path.slice(qIndex + 1) : "");
    const initialCode = params.get("user_code") || "";
    return (
      <div className="min-h-screen bg-background px-4 py-10">
        <div className="mx-auto max-w-xl">
          <DeviceApproveView initialCode={initialCode} />
        </div>
      </div>
    );
  }

  if (me.role === "member") return <HomeScreenView />;
  if (me.role === "guest") return <GuestView />;

  if (me.role !== "admin") {
    return (
      <div className="flex min-h-dvh flex-col items-center justify-center bg-background px-4 text-center">
        <h1 className="text-2xl font-semibold">This is for admins</h1>
        <p className="mt-2 max-w-md text-sm text-muted-foreground">
          The admins of your Homestead run it from here. Your apps work as usual.
        </p>
        <Button className="mt-4" onClick={signOut}>
          Sign out
        </Button>
      </div>
    );
  }

  const hasApps = capabilities.features.apps;

  // In Homestead edition, everyone lands on the User Home Screen at #/.
  // In standalone Homebase edition, admins land directly in Data Explorer.
  if (path === "/") {
    return hasApps ? <HomeScreenView /> : <ConsoleShell><DataExplorerView /></ConsoleShell>;
  }

  let content = (
    <div className="space-y-2 py-8">
      <h1 className="text-2xl font-semibold">Not found</h1>
      <p className="flex flex-wrap gap-4 text-sm text-muted-foreground">
        <a href={hasApps ? "#/" : "#/data"} className="text-primary underline underline-offset-4">
          {hasApps ? "Go to Home Screen" : "Go to Data Explorer"}
        </a>
        {hasApps && (
          <a href="#/admin" className="text-primary underline underline-offset-4">
            Go to Admin Home
          </a>
        )}
      </p>
    </div>
  );

  let m: RegExpMatchArray | null;
  if (path === "/admin" || path === "/welcome" || path.startsWith("/welcome?")) {
    content = hasApps ? <HomeView /> : <DataExplorerView />;
  } else if (path === "/data") {
    content = <DataExplorerView />;
  } else if ((m = path.match(/^\/c\/([a-z_-]+)$/))) {
    content = <CollectionView name={m[1]} />;
  } else if ((m = path.match(/^\/r\/([a-z_-]+)\/([a-z0-9-]+)$/))) {
    content = <RecordView name={m[1]} id={m[2]} />;
  } else if (path === "/people") {
    content = <PeopleView />;
  } else if (path === "/users") {
    content = <UsersAuthView />;
  } else if ((m = path.match(/^\/people\/([a-z0-9-]+)$/))) {
    content = <PersonView id={m[1]} />;
  } else if (path === "/apps") {
    content = <AppsView />;
  } else if (path === "/tokens") {
    content = <TokensView />;
  } else if (path === "/inbox") {
    content = <InboxView />;
  } else if (path === "/access") {
    content = <AccessView />;
  } else if (path === "/automation") {
    content = <AutomationView />;
  } else if ((m = path.match(/^\/apps\/([a-z0-9-]+)$/))) {
    content = <AppDetailView id={m[1]} />;
  } else if ((m = path.match(/^\/(?:ai|studio)(?:\?(.*))?$/))) {
    content = <AiAgentsView query={m[1]} />;
  } else if ((m = path.match(/^\/settings(?:\?(.*))?$/))) {
    content = <SettingsView query={m[1]} />;
  } else if ((m = path.match(/^\/front-door(?:\?(.*))?$/))) {
    content = <FrontDoorView query={m[1]} />;
  }

  return <ConsoleShell>{content}</ConsoleShell>;
}

export function App() {
  return (
    <TooltipProvider>
      <HomesteadProvider>
        <ConsoleRouter />
        <Toaster richColors position="bottom-right" />
      </HomesteadProvider>
    </TooltipProvider>
  );
}
