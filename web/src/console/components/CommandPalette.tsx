import { useEffect, useState } from "react";
import {
  Database,
  DoorOpen,
  Home,
  Inbox,
  LayoutDashboard,
  LayoutGrid,
  Moon,
  Settings,
  Sparkles,
  Sun,
  Users,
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
  const { homestead, me, types, navigate } = useHomestead();
  const [cmdApps, setCmdApps] = useState<any[]>([]);
  const isAdmin = me?.role === "admin";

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
    if (!open) return;
    api<{ results?: any[] }>("GET", "apps")
      .then((res) => setCmdApps((res.results || []).filter((a) => a.has_pages && a.url)))
      .catch(() => setCmdApps([]));
  }, [open]);

  const dataCollections = types.filter((t) => t.name !== "people");

  return (
    <CommandDialog open={open} onOpenChange={onOpenChange}>
      <CommandInput
        placeholder={
          isAdmin
            ? "Jump to an app, data collection, or setting…"
            : "Jump to an app or preference…"
        }
      />
      <CommandList>
        <CommandEmpty>No matching apps, data, or actions.</CommandEmpty>
        {cmdApps.length > 0 && (
          <>
            <CommandGroup heading="Apps">
              {cmdApps.map((a) => (
                <CommandItem
                  key={a.id}
                  onSelect={() => {
                    onOpenChange(false);
                    window.location.assign(a.url);
                  }}
                >
                  <LayoutGrid className="mr-2 size-4" />
                  <span>{a.display_name || a.id}</span>
                </CommandItem>
              ))}
            </CommandGroup>
            <CommandSeparator />
          </>
        )}

        <CommandGroup heading="Navigate">
          <CommandItem
            onSelect={() => {
              onOpenChange(false);
              navigate("#/");
            }}
          >
            <Home className="mr-2 size-4" />
            Home Screen (Apps)
          </CommandItem>
          {isAdmin && (
            <>
              <CommandItem
                onSelect={() => {
                  onOpenChange(false);
                  navigate("#/admin");
                }}
              >
                <LayoutDashboard className="mr-2 size-4" />
                Admin Overview
              </CommandItem>
              <CommandItem
                onSelect={() => {
                  onOpenChange(false);
                  navigate("#/data");
                }}
              >
                <Database className="mr-2 size-4" />
                Data Explorer
              </CommandItem>
              <CommandItem
                onSelect={() => {
                  onOpenChange(false);
                  navigate("#/apps");
                }}
              >
                <LayoutGrid className="mr-2 size-4" />
                Apps &amp; Catalog
              </CommandItem>
              <CommandItem
                onSelect={() => {
                  onOpenChange(false);
                  navigate("#/studio");
                }}
              >
                <Sparkles className="mr-2 size-4" />
                App Studio
              </CommandItem>
              <CommandItem
                onSelect={() => {
                  onOpenChange(false);
                  navigate("#/people");
                }}
              >
                <Users className="mr-2 size-4" />
                People and sharing
              </CommandItem>
              <CommandItem
                onSelect={() => {
                  onOpenChange(false);
                  navigate("#/proposals");
                }}
              >
                <Inbox className="mr-2 size-4" />
                Proposals
              </CommandItem>
              <CommandItem
                onSelect={() => {
                  onOpenChange(false);
                  navigate("#/front-door");
                }}
              >
                <DoorOpen className="mr-2 size-4" />
                Front door &amp; remote access
              </CommandItem>
              <CommandItem
                onSelect={() => {
                  onOpenChange(false);
                  navigate("#/settings");
                }}
              >
                <Settings className="mr-2 size-4" />
                Settings
              </CommandItem>
            </>
          )}
        </CommandGroup>

        {isAdmin && dataCollections.length > 0 && (
          <>
            <CommandSeparator />
            <CommandGroup heading="Your data">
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
