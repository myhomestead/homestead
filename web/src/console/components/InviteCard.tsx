import { Copy, ExternalLink } from "lucide-react";
import { toast } from "sonner";
import { homesteadTitle } from "@/lib/theme";
import { useHomestead } from "../context/HomesteadContext";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Button } from "@/components/ui/button";
import { QrCode } from "@/components/shared/qr-code";

export function bestPhoneInvite(inv: any) {
  if (!inv) return { url: "", svg: "", mode: "local" };
  if (inv.front_door_invite_link) {
    return { url: inv.front_door_invite_link, svg: inv.front_door_qr_svg || inv.qr_svg, mode: "front_door" };
  }
  if (inv.tailscale_invite_link) {
    return { url: inv.tailscale_invite_link, svg: inv.tailscale_qr_svg || inv.qr_svg, mode: "tailscale" };
  }
  if (inv.lan_ip_invite_link) {
    return { url: inv.lan_ip_invite_link, svg: inv.lan_ip_qr_svg || inv.qr_svg, mode: "lan_ip" };
  }
  if (inv.lan_invite_link) {
    return { url: inv.lan_invite_link, svg: inv.lan_qr_svg || inv.qr_svg, mode: "lan" };
  }
  return { url: inv.invite_link || "", svg: inv.qr_svg || "", mode: "local" };
}

async function copyText(text: string, label = "Copied to clipboard") {
  try {
    await navigator.clipboard.writeText(text);
    toast.success(label);
  } catch {
    window.prompt("Copy this:", text);
  }
}

export function InviteCard({ invite, recipientName = "" }: { invite: any; recipientName?: string }) {
  const { homestead } = useHomestead();
  const picked = bestPhoneInvite(invite);
  const shownSvg = picked.svg || invite.qr_svg;
  const shownLink = picked.url || invite.invite_link;
  const useLan = picked.mode === "lan_ip" || picked.mode === "lan";
  const homeLabel = homesteadTitle(homestead, "your Homestead");
  const greeting = recipientName ? `Hi ${recipientName}! ` : "";
  const friendlyText = `${greeting}You're invited to ${homeLabel}. Tap this invite link on your phone to open it — no password needed:\n${shownLink}`;

  return (
    <Card>
      <CardHeader className="pb-3">
        <CardTitle className="text-base">{homeLabel} — Invite</CardTitle>
      </CardHeader>
      <CardContent>
        <div className="flex flex-col gap-5 sm:flex-row sm:items-start">
          {shownSvg && <QrCode svg={shownSvg} className="shrink-0" />}
          <div className="min-w-0 flex-1 space-y-3">
            <p className="text-sm text-foreground">
              Point a phone camera at the code, or copy this link into a text or email. It works on up to{" "}
              <span className="font-medium">{invite.max_devices}</span> devices.
            </p>
            {useLan ? (
              <p className="text-xs text-muted-foreground">
                Works on your home Wi-Fi right now. To let phones connect away from home too,{" "}
                <a href="#/front-door" className="font-medium text-primary underline underline-offset-4">
                  open a front door or Tailscale
                </a>
                .
              </p>
            ) : !invite.phones_can_reach ? (
              <p className="text-xs text-muted-foreground">
                Phones outside this computer need home Wi-Fi or a front door before they can follow this link.{" "}
                <a href="#/front-door" className="font-medium text-primary underline underline-offset-4">
                  Open the front door
                </a>
              </p>
            ) : null}

            <a
              href={shownLink}
              target="_blank"
              rel="noopener noreferrer"
              className="flex items-center gap-1.5 break-all rounded-lg border border-border bg-muted/60 px-3 py-2 font-mono text-xs text-foreground hover:bg-muted"
            >
              <span className="min-w-0 flex-1">{shownLink}</span>
              <ExternalLink className="size-3.5 shrink-0 text-muted-foreground" />
            </a>

            <div className="flex flex-wrap gap-2">
              <Button size="sm" onClick={() => copyText(friendlyText, "Friendly invite message copied")}>
                <Copy className="mr-1.5 size-3.5" />
                Copy friendly text message
              </Button>
              <Button size="sm" variant="outline" onClick={() => copyText(shownLink, "Invite link copied")}>
                <Copy className="mr-1.5 size-3.5" />
                Copy link
              </Button>
            </div>
          </div>
        </div>
      </CardContent>
    </Card>
  );
}
