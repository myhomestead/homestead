export type AccessGoalId = "home" | "tailscale" | "front_door";
export type FrontDoorProviderId = "shared" | "digitalocean" | "cloudflare";
export type LanHttpsMode = "self_signed" | "cloudflare" | "dns_helper";
export type DiagramVariant =
  | "home_local"
  | "lan_https"
  | "tailscale"
  | "shared"
  | "digitalocean"
  | "cloudflare";

export type PrivacyLevel = "local" | "e2e" | "edge";

export interface OptionSummary {
  id: DiagramVariant;
  title: string;
  subtitle: string;
  badge?: string;
  privacyLevel: PrivacyLevel;
  privacyLabel: string;
  privacyDetail: string;
  whoCanConnect: string;
  cost: string;
  requirements: string[];
  howItWorks: string[];
  goodToKnow: string[];
}

export const REGIONS = [
  { id: "sfo3", label: "San Francisco", area: "US West" },
  { id: "nyc1", label: "New York", area: "US East" },
  { id: "ams3", label: "Amsterdam", area: "Europe West" },
  { id: "fra1", label: "Frankfurt", area: "Europe Central" },
  { id: "sgp1", label: "Singapore", area: "Asia Pacific" },
] as const;

export const GOAL_CARDS: Array<{
  id: AccessGoalId;
  eyebrow: string;
  title: string;
  tagline: string;
  who: string;
  cost: string;
  privacyLabel: string;
  privacyLevel: PrivacyLevel;
  highlights: string[];
  recommendedFor: string;
}> = [
  {
    id: "home",
    eyebrow: "Local network",
    title: "At home on Wi-Fi",
    tagline: "Keep everything inside your house. Upgrade to local HTTPS for Face ID passkeys and installable apps.",
    who: "Phones & laptops on home Wi-Fi",
    cost: "Free",
    privacyLabel: "100% stays at home",
    privacyLevel: "local",
    highlights: ["Zero cloud servers or relays", "Face ID passkeys & home-screen apps", "No router changes needed"],
    recommendedFor: "Households who only use apps at home",
  },
  {
    id: "tailscale",
    eyebrow: "Private VPN mesh",
    title: "Private for family",
    tagline: "Reach your Homestead from anywhere on your family's own devices—without opening a public web address.",
    who: "Family devices with Tailscale",
    cost: "Free",
    privacyLabel: "End-to-end encrypted",
    privacyLevel: "e2e",
    highlights: ["No domain name or monthly server", "One-click setup if Tailscale is running", "Invisible to the public internet"],
    recommendedFor: "Family away from home (no public guest links)",
  },
  {
    id: "front_door",
    eyebrow: "Public HTTPS address",
    title: "Anywhere, with a front door",
    tagline: "Open your Homestead from any phone or send invite links to guests—no extra apps to install.",
    who: "Family & invited guests anywhere",
    cost: "Free – $4/mo",
    privacyLabel: "Private relay or Cloudflare",
    privacyLevel: "e2e",
    highlights: ["Works for guests with any browser", "Each app gets its own isolated address", "3 hosting choices: friend's link, your server, or Cloudflare"],
    recommendedFor: "Full access anywhere + sharing with guests",
  },
];

export const FRONT_DOOR_PROVIDERS: Array<{
  id: FrontDoorProviderId;
  title: string;
  shortTitle: string;
  tagline: string;
  badge?: string;
  badgeVariant?: "default" | "secondary" | "warning";
  cost: string;
  needs: string;
  privacyLevel: PrivacyLevel;
  privacyShort: string;
}> = [
  {
    id: "shared",
    title: "Use a friend's link",
    shortTitle: "Friend's link",
    tagline: "Paste one homestead-relay:// link from someone who already runs a front door.",
    badge: "Easiest",
    badgeVariant: "secondary",
    cost: "Free",
    needs: "An invite link from a friend",
    privacyLevel: "e2e",
    privacyShort: "End-to-end encrypted",
  },
  {
    id: "digitalocean",
    title: "Your own server",
    shortTitle: "Your own server",
    tagline: "Homestead creates a tiny private relay on DigitalOcean that only forwards encrypted bytes.",
    badge: "Most private",
    badgeVariant: "default",
    cost: "~$4/mo",
    needs: "Domain name + DigitalOcean",
    privacyLevel: "e2e",
    privacyShort: "End-to-end encrypted",
  },
  {
    id: "cloudflare",
    title: "Cloudflare Tunnel",
    shortTitle: "Cloudflare Tunnel",
    tagline: "Free tunnel through Cloudflare with no server to pay for or maintain.",
    badge: "Privacy trade-off",
    badgeVariant: "warning",
    cost: "Free",
    needs: "Domain on Cloudflare",
    privacyLevel: "edge",
    privacyShort: "Cloudflare sees traffic",
  },
];

export const LAN_HTTPS_MODES: Array<{
  id: LanHttpsMode;
  title: string;
  badge?: string;
  summary: string;
  needs: string;
}> = [
  {
    id: "self_signed",
    title: "Instant offline certificate",
    badge: "No account needed",
    summary: "Creates a private local certificate on this computer right away. Install the certificate once on each phone.",
    needs: "Nothing external",
  },
  {
    id: "cloudflare",
    title: "Automatic via Cloudflare DNS",
    badge: "Zero phone cert install",
    summary: "Points your domain to your private Wi-Fi IP (DNS-only, zero relay) and gets a real Let's Encrypt certificate automatically.",
    needs: "Domain on Cloudflare",
  },
  {
    id: "dns_helper",
    title: "LAN DNS helper",
    summary: "Uses a lightweight wildcard DNS helper (Plex-style) while keeping your private certificate key strictly on this computer.",
    needs: "Helper URL",
  },
];

export const OPTION_DETAILS: Record<DiagramVariant, OptionSummary> = {
  home_local: {
    id: "home_local",
    title: "Home Wi-Fi (basic)",
    subtitle: "Already active on your local network with zero setup.",
    privacyLevel: "local",
    privacyLabel: "Stays on home Wi-Fi",
    privacyDetail: "Nothing leaves your house or touches the internet.",
    whoCanConnect: "Devices on your home Wi-Fi",
    cost: "Free",
    requirements: ["Same Wi-Fi network"],
    howItWorks: [
      "Phones and laptops on your Wi-Fi connect straight to this computer.",
      "Sign in on phones using a quick 6-digit approval code.",
      "Upgrade to Home Wi-Fi HTTPS below whenever you want Face ID passkeys or home-screen apps.",
    ],
    goodToKnow: [
      "Browsers block Face ID passkeys and installable PWAs on plain HTTP addresses.",
    ],
  },
  lan_https: {
    id: "lan_https",
    title: "Home Wi-Fi HTTPS",
    subtitle: "Encrypted local HTTPS that unlocks Face ID passkeys and installable apps—while keeping 100% of traffic inside your house.",
    privacyLevel: "local",
    privacyLabel: "100% stays at home",
    privacyDetail: "Encrypted on your home Wi-Fi. Zero cloud relay traffic ever leaves your house.",
    whoCanConnect: "Devices on your home Wi-Fi",
    cost: "Free",
    requirements: ["Home Wi-Fi", "Local cert or DNS-only domain"],
    howItWorks: [
      "Your Homestead starts a local HTTPS listener right on your home network.",
      "Phones connect directly over your home Wi-Fi router—zero bytes go to the internet.",
      "Unlocks Face ID / Touch ID passkeys, offline caching, and Add-to-Home-Screen apps.",
    ],
    goodToKnow: [
      "Devices won't be able to reach your Homestead once they leave home Wi-Fi.",
      "With Instant offline mode, you download and trust one local certificate file per phone.",
    ],
  },
  tailscale: {
    id: "tailscale",
    title: "Tailscale private network",
    subtitle: "A private, encrypted bridge between your family's devices and your Homestead—invisible to everyone else.",
    privacyLevel: "e2e",
    privacyLabel: "End-to-end encrypted",
    privacyDetail: "Direct WireGuard encryption between your family's devices and this computer.",
    whoCanConnect: "Family members signed in to your Tailscale network",
    cost: "Free",
    requirements: ["Tailscale app on this computer", "Tailscale app on family phones"],
    howItWorks: [
      "Your Homestead activates Tailscale's built-in private HTTPS address (no domain to buy).",
      "Family phones connect securely from cellular or travel Wi-Fi through your private tailnet.",
      "No router ports are opened and your Homestead has no public address on the internet.",
    ],
    goodToKnow: [
      "Great for the console, passkeys, and native phone apps anywhere.",
      "Invited guests without Tailscale can't open links; for guests or isolated web apps away from home, use a front door instead.",
    ],
  },
  shared: {
    id: "shared",
    title: "Shared front door",
    subtitle: "Piggyback on a friend or family member's front door relay using a single encrypted connection link.",
    privacyLevel: "e2e",
    privacyLabel: "End-to-end encrypted",
    privacyDetail: "The relay only sees scrambled bytes—even the person running it can't read your data or photos.",
    whoCanConnect: "Family & invited guests from any browser",
    cost: "Free",
    requirements: ["A homestead-relay:// link from a friend"],
    howItWorks: [
      "Your Homestead dials out to the shared relay—so you never open a port on your home router.",
      "When someone opens your address, the relay passes the encrypted connection straight to your computer.",
      "Your computer holds the TLS certificate and keys, so end-to-end encryption never breaks.",
    ],
    goodToKnow: [
      "You get a clean public address like https://yourname.front.example immediately.",
      "Supports front-door security policies (keeping admin settings home-only) and optional device certificates (mTLS).",
    ],
  },
  digitalocean: {
    id: "digitalocean",
    title: "Your own front door server",
    subtitle: "Automatic, private relay server in your own DigitalOcean account—maximum privacy with public convenience.",
    privacyLevel: "e2e",
    privacyLabel: "End-to-end encrypted",
    privacyDetail: "Your home computer terminates encryption and locks DNS (CAA). Neither DigitalOcean nor anyone in between can read traffic.",
    whoCanConnect: "Family & invited guests from any browser",
    cost: "~$4/month (500 GB included)",
    requirements: ["A domain name you own", "DigitalOcean account + API token"],
    howItWorks: [
      "Homestead automatically launches a locked-down $4/mo server (SSH off, only relay ports open) in your chosen region.",
      "Your Homestead dials out to your server—no router port forwarding at home.",
      "Your computer handles TLS certificates directly, so the cloud server only forwards unreadable encrypted traffic.",
    ],
    goodToKnow: [
      "Takes about 1–2 minutes to provision automatically; you can tear down the server and DNS records in one click anytime.",
      "Supports optional device certificates (mTLS) so only enrolled family devices can even connect.",
    ],
  },
  cloudflare: {
    id: "cloudflare",
    title: "Cloudflare Tunnel",
    subtitle: "Free public HTTPS through Cloudflare with zero servers to rent or manage.",
    privacyLevel: "edge",
    privacyLabel: "Cloudflare can see traffic",
    privacyDetail: "Cloudflare decrypts requests at its edge to route them, then re-encrypts them into your tunnel—so Cloudflare can read everything passing through, including photos.",
    whoCanConnect: "Family & invited guests from any browser",
    cost: "Free",
    requirements: ["A domain in your Cloudflare account", "Cloudflare API token"],
    howItWorks: [
      "Homestead creates a Cloudflare Tunnel and runs an outbound connection—no router ports opened.",
      "Cloudflare automatically routes your Homestead and each installed app over free HTTPS.",
      "Because Cloudflare terminates TLS at its edge, Cloudflare handles certificates instead of your home computer.",
    ],
    goodToKnow: [
      "Privacy trade-off: Cloudflare can inspect traffic passing through the front door (unlike a relay server).",
      "Device certificates (mTLS) aren't available with Cloudflare Tunnel because Cloudflare terminates TLS.",
    ],
  },
};
