import { useEffect, useState } from "react";
import {
  Bot,
  Activity,
  LayoutDashboard,
  Database,
  FileText,
  Inbox,
  KeyRound,
  Moon,
  Settings,
  Shield,
  Sun,
  Users,
  Workflow,
} from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { collectionIcon, title } from "@/lib/format";
import { isDarkActive, setColorScheme } from "@/lib/theme";
import { useHomestead } from "../context/HomesteadContext";
import {
  CommandDialog,
  CommandEmpty,
  CommandGroup,
  CommandInput,
  CommandItem,
  CommandList,
  CommandSeparator,
} from "@/components/ui/command";

interface CommandPaletteProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
}

export function CommandPalette({ open, onOpenChange }: CommandPaletteProps) {
  const { homestead, types, navigate } = useHomestead();
  const [cmdQuery, setCmdQuery] = useState("");
  const [searchHits, setSearchHits] = useState<any[]>([]);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        onOpenChange(!open);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, onOpenChange]);

  useEffect(() => {
    if (!open) {
      setCmdQuery("");
      setSearchHits([]);
      return;
    }
    const q = cmdQuery.trim();
    if (q.length < 2) {
      setSearchHits([]);
      return;
    }
    let cancelled = false;
    const timer = window.setTimeout(() => {
      api<{ results?: any[] }>("GET", `search?q=${encodeURIComponent(q)}&max_page_size=8`)
        .then((res) => {
          if (!cancelled) setSearchHits(res.results || []);
        })
        .catch(() => {
          if (!cancelled) setSearchHits([]);
        });
    }, 150);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [open, cmdQuery]);

  const dataCollections = types.filter((t) => t.name !== "users");

  return (
    <CommandDialog open={open} onOpenChange={onOpenChange}>
      <CommandInput
        value={cmdQuery}
        onValueChange={setCmdQuery}
        placeholder="Search records, collections, or jump to a section…"
      />
      <CommandList>
        <CommandEmpty>No matching records or sections.</CommandEmpty>
        {searchHits.length > 0 && (
          <>
            <CommandGroup heading="Matching records">
              {searchHits.map((hit) => (
                <CommandItem
                  key={hit.path}
                  value={`${hit.title} ${hit.collection} ${hit.snippet || ""}`}
                  onSelect={() => {
                    onOpenChange(false);
                    navigate(`#/r/${hit.collection}/${hit.id}`);
                  }}
                >
                  <FileText className="mr-2 size-4 shrink-0 text-primary" />
                  <div className="min-w-0 flex-1">
                    <div className="truncate text-sm font-medium">{hit.title}</div>
                    <div className="truncate text-xs text-muted-foreground">
                      {title(hit.collection)}
                      {hit.snippet ? ` · ${hit.snippet}` : ""}
                    </div>
                  </div>
                </CommandItem>
              ))}
            </CommandGroup>
            <CommandSeparator />
          </>
        )}

        <CommandGroup heading="Navigate">
          {[
            { href: "#/", label: "Overview", icon: LayoutDashboard },
            { href: "#/review", label: "Review", icon: Inbox },
            { href: "#/data", label: "Data", icon: Database },
            { href: "#/agents", label: "Agents", icon: Bot },
            { href: "#/activity", label: "Activity", icon: Activity },
            { href: "#/build", label: "Build", icon: Workflow },
            { href: "#/access", label: "Access & Policy", icon: Shield },
            { href: "#/tokens", label: "API Tokens", icon: KeyRound },
            { href: "#/users", label: "Users & Auth", icon: Users },
            { href: "#/settings", label: "Settings", icon: Settings },
          ].map(({ href, label, icon: Icon }) => (
            <CommandItem
              key={href}
              onSelect={() => {
                onOpenChange(false);
                navigate(href);
              }}
            >
              <Icon className="mr-2 size-4" />
              {label}
            </CommandItem>
          ))}
        </CommandGroup>

        {dataCollections.length > 0 && (
          <>
            <CommandSeparator />
            <CommandGroup heading="Collections">
              {dataCollections.map((t) => (
                <CommandItem
                  key={t.name}
                  onSelect={() => {
                    onOpenChange(false);
                    navigate(`#/c/${t.name}`);
                  }}
                >
                  <span className="mr-2">{collectionIcon(t.name)}</span>
                  {title(t.name)}
                </CommandItem>
              ))}
            </CommandGroup>
          </>
        )}

        <CommandSeparator />
        <CommandGroup heading="Preferences">
          <CommandItem
            onSelect={() => {
              onOpenChange(false);
              const next = isDarkActive() ? "light" : "dark";
              setColorScheme(next, homestead);
              toast(next === "dark" ? "Dark mode enabled" : "Light mode enabled");
            }}
          >
            {isDarkActive() ? <Sun className="mr-2 size-4" /> : <Moon className="mr-2 size-4" />}
            {isDarkActive() ? "Switch to Light Mode" : "Switch to Dark Mode"}
          </CommandItem>
        </CommandGroup>
      </CommandList>
    </CommandDialog>
  );
}
