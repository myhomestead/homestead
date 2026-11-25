import { useEffect, useState } from "react";
import { Wifi } from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { useHomestead } from "../context/HomesteadContext";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";

interface PairingReq {
  id: string;
  device_name?: string;
}

export function DevicePairingBar() {
  const { me } = useHomestead();
  const [pending, setPending] = useState<PairingReq[]>([]);
  const [people, setPeople] = useState<any[]>([]);
  const [drafts, setDrafts] = useState<Record<string, string>>({});
  const [selectedPerson, setSelectedPerson] = useState<Record<string, string>>({});
  const [errors, setErrors] = useState<Record<string, string>>({});

  useEffect(() => {
    if (!me || me.role !== "admin") return;
    let active = true;
    const load = async () => {
      if (document.hidden) return;
      try {
        const res = await api<{ results?: PairingReq[] }>("GET", "device-pairings");
        if (!active) return;
        const list = res.results || [];
        setPending(list);
        if (list.length > 0 && people.length === 0) {
          const p = await api<{ results?: any[] }>("GET", "people").catch(() => ({ results: [] }));
          if (active) setPeople(p.results || []);
        }
      } catch {
        // ignore transient poll failures
      }
    };
    load();
    const timer = setInterval(load, 4000);
    return () => {
      active = false;
      clearInterval(timer);
    };
  }, [me, people.length]);

  if (!pending.length) return null;

  const myPrincipal = me?.principal || "";
  const peopleList = people.length
    ? people
    : [{ path: myPrincipal, display_name: me?.display_name || "Me" }];

  return (
    <div
      role="region"
      aria-label="Device sign-in requests"
      className="border-b border-primary/25 bg-accent/60 px-4 py-3"
    >
      <div className="mx-auto flex max-w-5xl flex-col gap-2.5">
        {pending.map((req) => {
          const personVal = selectedPerson[req.id] || myPrincipal || peopleList[0]?.path || "";
          return (
            <div key={req.id} className="flex flex-wrap items-center justify-between gap-3">
              <div className="flex items-center gap-2 text-sm">
                <Wifi className="size-4 text-primary shrink-0" />
                <span className="font-medium text-foreground">Device on Home Wi-Fi wants to sign in:</span>
                <span className="text-muted-foreground">
                  {req.device_name || "Browser"} — enter the 6-digit code shown on its screen
                </span>
              </div>
              <div className="flex flex-wrap items-center gap-2">
                <Input
                  type="text"
                  inputMode="numeric"
                  autoComplete="off"
                  placeholder="6-digit code"
                  aria-label="Enter the 6-digit code shown on the device"
                  value={drafts[req.id] || ""}
                  onChange={(e) => setDrafts((d) => ({ ...d, [req.id]: e.target.value }))}
                  className="h-8 w-32 bg-card font-mono text-sm"
                />
                <select
                  aria-label={`Approve ${req.device_name || "device"} as`}
                  value={personVal}
                  onChange={(e) => setSelectedPerson((p) => ({ ...p, [req.id]: e.target.value }))}
                  className="h-8 rounded-md border border-input bg-card px-2 text-sm text-foreground"
                >
                  {peopleList.map((p) => {
                    const pPath = p.path || `people/${p.id}`;
                    return (
                      <option key={pPath} value={pPath}>
                        {p.display_name || pPath}
                      </option>
                    );
                  })}
                </select>
                <Button
                  size="sm"
                  onClick={async () => {
                    setErrors((prev) => ({ ...prev, [req.id]: "" }));
                    try {
                      await api("POST", `device-pairings/${req.id}:approve`, {
                        code: (drafts[req.id] || "").trim(),
                        person: personVal,
                      });
                      toast.success("Device approved");
                      setPending((prev) => prev.filter((x) => x.id !== req.id));
                    } catch (e: any) {
                      setErrors((prev) => ({ ...prev, [req.id]: e?.message || String(e) }));
                    }
                  }}
                >
                  Approve
                </Button>
                <Button
                  size="sm"
                  variant="destructive"
                  onClick={async () => {
                    await api("POST", `device-pairings/${req.id}:deny`, {});
                    setPending((prev) => prev.filter((x) => x.id !== req.id));
                  }}
                >
                  Deny
                </Button>
                {errors[req.id] && (
                  <span className="text-xs font-medium text-destructive">{errors[req.id]}</span>
                )}
              </div>
            </div>
          );
        })}
      </div>
    </div>
  );
}
