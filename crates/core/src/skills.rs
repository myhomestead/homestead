//! Canonical Agent Skills and workspace files provisioned into the user's
//! Homestead directory (default `~/homestead`).
//!
//! Skills are authored once under `integrations/claude-code/skills/` and
//! embedded here so every Homestead installation automatically provides
//! up-to-date `README.md`, `AGENTS.md`, `CLAUDE.md`, `.gitignore`,
//! `.agents/skills/`, and `.claude/skills/` right inside the workspace folder.

pub struct SkillFile {
    pub id: &'static str,
    pub content: &'static str,
}

/// The canonical set of Homestead Agent Skills.
pub const SKILLS: &[SkillFile] = &[
    SkillFile {
        id: "homestead-build-app",
        content: include_str!(
            "../../../integrations/claude-code/skills/homestead-build-app/SKILL.md"
        ),
    },
    SkillFile {
        id: "homestead-edit-app",
        content: include_str!(
            "../../../integrations/claude-code/skills/homestead-edit-app/SKILL.md"
        ),
    },
    SkillFile {
        id: "homestead-handlers-and-ai",
        content: include_str!(
            "../../../integrations/claude-code/skills/homestead-handlers-and-ai/SKILL.md"
        ),
    },
];

/// Human-friendly `README.md` written into the root of `~/homestead` (created if missing).
pub const WORKSPACE_README_MD: &str = r#"# Your Homestead

This folder is your personal Homestead workspace.

## Layout

- `apps/` — Live source code for every installed app. Edit `.tsx`, `.ts`, `.js`, `.css`, `.html`, or `handlers/*.js` and refresh your browser — Homestead compiles TypeScript in Rust automatically with zero build step.
- `data/` — Your private SQLite database (`homestead.db`), uploaded files, local sign-in key, and default encrypted backups. **Gitignored by default** so you can `git init` this folder to version-control your apps without committing personal data.
- `.homestead/` — Live generated `schema.json`, `AGENTS.md` (managed by Homestead), and TypeScript definitions (`homestead.d.ts`, `modules.d.ts`) for all registered household collections.
- `.mcp.json` & `.cursor/mcp.json` — Auto-generated MCP server config (merges the `homestead` entry without clobbering other servers) so Claude Code and Cursor connect automatically when you open this folder.
- `AGENTS.md` / `CLAUDE.md` & `.agents/skills/` — Your household notes (`AGENTS.md`, never overwritten by Homestead) plus managed skills for AI coding assistants working in this folder.

## Common commands

```sh
homestead up --open            # start your Homestead and open the console
homestead status               # inspect apps, collections, remote access & backups
homestead invite Sam           # mint an invite link + terminal QR code
homestead apps install recipes # install a starter app from the registry
homestead dev apps/my-app      # iterate safely in a throwaway sandbox
homestead deploy apps/my-app   # install or upgrade an app
homestead backup               # create an encrypted deduplicated backup
```
"#;

/// `.gitignore` written into the root of `~/homestead` (created if missing).
pub const WORKSPACE_GITIGNORE: &str = r#"# Private household vault (SQLite DB, blobs, local sign-in key, default backups)
data/

# Generated workspace & IDE metadata
.homestead/
apps/*/.homestead/
.homestead-dev.json
.mcp.json
.cursor/mcp.json

# OS & editor noise
.DS_Store
node_modules/
*.log
"#;

/// Hub-managed workspace instructions written to `.homestead/AGENTS.md` on
/// every startup/sync so agents always get up-to-date Homestead rules without
/// overwriting user edits in the root `AGENTS.md`.
pub const WORKSPACE_MANAGED_AGENTS_MD: &str = r#"# Your Homestead Workspace

This folder holds your Homestead's live apps (`apps/`), private SQLite vault (`data/`, gitignored), live schemas (`.homestead/schema.json` and `.homestead/homestead.d.ts`), and MCP config (`.mcp.json` / `.cursor/mcp.json`).

## How this folder works

- **Read `.homestead/schema.json` first:** It lists every live SQLite collection, its fields, and which apps touch it.
- **Code edits in `apps/<id>/` are live immediately:** Changes to `.tsx`, `.ts`, `.jsx`, `.js`, `.css`, `.html`, and `handlers/*.js` take effect right away — just refresh the browser or trigger the handler again. Homestead compiles `.tsx`/`.ts`/`.jsx` in Rust automatically (no `npm install` or build step).
- **Manifest changes need explicit sync:** Edits to `apps/<id>/manifest.json` (permissions, collections, handlers, surfaces, AI settings) are never activated silently. Ask the user to click **Sync from disk** on `#/apps/<id>` or run `homestead validate apps/<id>` and `homestead deploy apps/<id>`.
- **Creating a brand-new app:** Put a new folder under `apps/<new-id>/` with `manifest.json` and `index.html` (or run `homestead new <new-id>` from this folder). Homestead auto-detects it in **Apps & Registry** for 1-click **Preview & Install**, or test it safely in a throwaway sandbox first with `homestead dev apps/<new-id>`.
- **Never commit or edit `data/` directly:** All record writes must go through the Homestead API / SDK so they land in the `changes` log and FTS5 index.

## Agent Skills

Detailed Homestead workflows live in `.agents/skills/` (mirrored in `.claude/skills/`):

- `homestead-build-app` — creating or remixing an app (zero-build React/TSX + `@homestead/ui`, offline-first Web SDK, strict CSP, minimal scopes)
- `homestead-edit-app` — editing and debugging an installed app in `apps/<id>/` and syncing manifest updates
- `homestead-handlers-and-ai` — QuickJS handlers, schedules, triggers, typed links, guest surfaces, and local-first `homestead.ai`
"#;

/// User-owned root `AGENTS.md` created once if missing. Includes the managed
/// `.homestead/AGENTS.md` and leaves space for household-specific preferences
/// that Homestead will never overwrite.
pub const WORKSPACE_AGENTS_MD: &str = r#"@.homestead/AGENTS.md

## Household Notes

Add your household's preferences, naming conventions, currency, or design notes below.
Homestead never overwrites this file (managed Homestead instructions stay updated in `.homestead/AGENTS.md`).
"#;

pub const WORKSPACE_CLAUDE_MD: &str = "@AGENTS.md\n";

/// Minimal `tsconfig.json` written into each app folder so editors and agents
/// get full TypeScript intelligence with zero `node_modules`.
pub const APP_TSCONFIG_JSON: &str = r#"{
  "compilerOptions": {
    "target": "ES2022",
    "module": "ESNext",
    "moduleResolution": "bundler",
    "jsx": "react-jsx",
    "strict": false,
    "noEmit": true,
    "allowImportingTsExtensions": true,
    "types": []
  },
  "include": ["./**/*.ts", "./**/*.tsx", ".homestead/**/*.d.ts", "../../.homestead/**/*.d.ts"],
  "exclude": ["handlers/**", "node_modules"]
}
"#;

/// Ambient module declarations for Homestead's zero-build browser runtime
/// modules (`react`, `@homestead/ui`, `@homestead/sdk`, `lucide-react`).
pub const APP_MODULES_DTS: &str = r#"// Generated by Homestead so editors and agents resolve zero-build runtime imports.
declare module "@homestead/sdk" {
  export * from "./homestead";
}

declare module "@homestead/ui" {
  import type * as React from "react";
  export function cn(...inputs: any[]): string;
  export function applyTheme(theme: "light" | "dark" | "system"): void;
  export const toast: {
    (message: string, opts?: any): any;
    success(message: string, opts?: any): any;
    error(message: string, opts?: any): any;
    info(message: string, opts?: any): any;
    warning(message: string, opts?: any): any;
    loading(message: string, opts?: any): any;
    dismiss(id?: any): void;
  };
  export const Toaster: React.ComponentType<any>;
  export const Button: React.ComponentType<any>;
  export function buttonVariants(opts?: any): string;
  export const Card: React.ComponentType<any>;
  export const CardHeader: React.ComponentType<any>;
  export const CardFooter: React.ComponentType<any>;
  export const CardTitle: React.ComponentType<any>;
  export const CardAction: React.ComponentType<any>;
  export const CardDescription: React.ComponentType<any>;
  export const CardContent: React.ComponentType<any>;
  export const Badge: React.ComponentType<any>;
  export function badgeVariants(opts?: any): string;
  export const Input: React.ComponentType<any>;
  export const Textarea: React.ComponentType<any>;
  export const Label: React.ComponentType<any>;
  export const Select: React.ComponentType<any>;
  export const SelectContent: React.ComponentType<any>;
  export const SelectGroup: React.ComponentType<any>;
  export const SelectItem: React.ComponentType<any>;
  export const SelectLabel: React.ComponentType<any>;
  export const SelectScrollDownButton: React.ComponentType<any>;
  export const SelectScrollUpButton: React.ComponentType<any>;
  export const SelectSeparator: React.ComponentType<any>;
  export const SelectTrigger: React.ComponentType<any>;
  export const SelectValue: React.ComponentType<any>;
  export const Checkbox: React.ComponentType<any>;
  export const Switch: React.ComponentType<any>;
  export const Dialog: React.ComponentType<any>;
  export const DialogClose: React.ComponentType<any>;
  export const DialogContent: React.ComponentType<any>;
  export const DialogDescription: React.ComponentType<any>;
  export const DialogFooter: React.ComponentType<any>;
  export const DialogHeader: React.ComponentType<any>;
  export const DialogOverlay: React.ComponentType<any>;
  export const DialogPortal: React.ComponentType<any>;
  export const DialogTitle: React.ComponentType<any>;
  export const DialogTrigger: React.ComponentType<any>;
  export const Sheet: React.ComponentType<any>;
  export const SheetTrigger: React.ComponentType<any>;
  export const SheetClose: React.ComponentType<any>;
  export const SheetContent: React.ComponentType<any>;
  export const SheetHeader: React.ComponentType<any>;
  export const SheetFooter: React.ComponentType<any>;
  export const SheetTitle: React.ComponentType<any>;
  export const SheetDescription: React.ComponentType<any>;
  export const Tabs: React.ComponentType<any>;
  export const TabsList: React.ComponentType<any>;
  export const TabsTrigger: React.ComponentType<any>;
  export const TabsContent: React.ComponentType<any>;
  export const Separator: React.ComponentType<any>;
  export const Skeleton: React.ComponentType<any>;
  export const Avatar: React.ComponentType<any>;
  export const AvatarImage: React.ComponentType<any>;
  export const AvatarFallback: React.ComponentType<any>;
  export const Alert: React.ComponentType<any>;
  export const AlertTitle: React.ComponentType<any>;
  export const AlertDescription: React.ComponentType<any>;
  export const DropdownMenu: React.ComponentType<any>;
  export const DropdownMenuPortal: React.ComponentType<any>;
  export const DropdownMenuTrigger: React.ComponentType<any>;
  export const DropdownMenuContent: React.ComponentType<any>;
  export const DropdownMenuGroup: React.ComponentType<any>;
  export const DropdownMenuLabel: React.ComponentType<any>;
  export const DropdownMenuItem: React.ComponentType<any>;
  export const DropdownMenuCheckboxItem: React.ComponentType<any>;
  export const DropdownMenuRadioGroup: React.ComponentType<any>;
  export const DropdownMenuRadioItem: React.ComponentType<any>;
  export const DropdownMenuSeparator: React.ComponentType<any>;
  export const DropdownMenuShortcut: React.ComponentType<any>;
  export const DropdownMenuSub: React.ComponentType<any>;
  export const DropdownMenuSubTrigger: React.ComponentType<any>;
  export const DropdownMenuSubContent: React.ComponentType<any>;
  export const Command: React.ComponentType<any>;
  export const CommandDialog: React.ComponentType<any>;
  export const CommandInput: React.ComponentType<any>;
  export const CommandList: React.ComponentType<any>;
  export const CommandEmpty: React.ComponentType<any>;
  export const CommandGroup: React.ComponentType<any>;
  export const CommandItem: React.ComponentType<any>;
  export const CommandShortcut: React.ComponentType<any>;
  export const CommandSeparator: React.ComponentType<any>;
  export const Tooltip: React.ComponentType<any>;
  export const TooltipTrigger: React.ComponentType<any>;
  export const TooltipContent: React.ComponentType<any>;
  export const TooltipProvider: React.ComponentType<any>;
  export const Progress: React.ComponentType<any>;
  export const ScrollArea: React.ComponentType<any>;
  export const ScrollBar: React.ComponentType<any>;
  export const Collapsible: React.ComponentType<any>;
  export const CollapsibleTrigger: React.ComponentType<any>;
  export const CollapsibleContent: React.ComponentType<any>;
  export const Table: React.ComponentType<any>;
  export const TableHeader: React.ComponentType<any>;
  export const TableBody: React.ComponentType<any>;
  export const TableFooter: React.ComponentType<any>;
  export const TableHead: React.ComponentType<any>;
  export const TableRow: React.ComponentType<any>;
  export const TableCell: React.ComponentType<any>;
  export const TableCaption: React.ComponentType<any>;
  export const RadioGroup: React.ComponentType<any>;
  export const RadioGroupItem: React.ComponentType<any>;
  export const EmptyState: React.ComponentType<any>;
  export const PageHeader: React.ComponentType<any>;
  export const QrCode: React.ComponentType<any>;
}

declare module "sonner" {
  export { toast, Toaster } from "@homestead/ui";
}

declare module "lucide-react" {
  import type * as React from "react";
  const icon: React.ComponentType<any>;
  export const ArrowDown: typeof icon;
  export const ArrowUp: typeof icon;
  export const ArrowLeft: typeof icon;
  export const ArrowRight: typeof icon;
  export const Plus: typeof icon;
  export const Minus: typeof icon;
  export const Trash2: typeof icon;
  export const Check: typeof icon;
  export const X: typeof icon;
  export const Search: typeof icon;
  export const Edit: typeof icon;
  export const Pencil: typeof icon;
  export const Loader2: typeof icon;
  export const RefreshCw: typeof icon;
  export const Sparkles: typeof icon;
  export const Upload: typeof icon;
  export const Download: typeof icon;
  export const ExternalLink: typeof icon;
  export const ChevronDown: typeof icon;
  export const ChevronUp: typeof icon;
  export const ChevronRight: typeof icon;
  export const ChevronLeft: typeof icon;
  export const MoreHorizontal: typeof icon;
  export const MoreVertical: typeof icon;
  export const Calendar: typeof icon;
  export const Clock: typeof icon;
  export const Users: typeof icon;
  export const User: typeof icon;
  export const Settings: typeof icon;
  export const Filter: typeof icon;
  export const Tag: typeof icon;
  export const FileText: typeof icon;
  export const Image: typeof icon;
  export const Camera: typeof icon;
  export const Share2: typeof icon;
  export const Copy: typeof icon;
  export const Heart: typeof icon;
  export const Star: typeof icon;
  export const Store: typeof icon;
  export const AlertCircle: typeof icon;
  export const Info: typeof icon;
  export const CheckCircle2: typeof icon;
  export const ShoppingCart: typeof icon;
  export const Receipt: typeof icon;
  export const Utensils: typeof icon;
  export const Home: typeof icon;
  export const FolderOpen: typeof icon;
}

declare module "react" {
  export type ReactNode = any;
  export type FC<P = {}> = (props: P) => any;
  export type ComponentType<P = {}> = (props: P) => any;
  export type FormEvent<T = any> = any;
  export type ChangeEvent<T = any> = any;
  export type MouseEvent<T = any> = any;
  export type KeyboardEvent<T = any> = any;
  export function useState<T>(initial: T | (() => T)): [T, (next: T | ((prev: T) => T)) => void];
  export function useReducer<S, A>(reducer: (state: S, action: A) => S, initial: S): [S, (action: A) => void];
  export function useEffect(effect: () => void | (() => void), deps?: readonly any[]): void;
  export function useMemo<T>(factory: () => T, deps?: readonly any[]): T;
  export function useCallback<T extends (...args: any[]) => any>(cb: T, deps?: readonly any[]): T;
  export function useRef<T>(initial: T): { current: T };
  export function useId(): string;
  export function useTransition(): [boolean, (fn: () => void) => void];
  export function createContext<T>(defaultValue: T): any;
  export function useContext<T>(context: any): T;
  export const Fragment: ComponentType<any>;
  export const StrictMode: ComponentType<any>;
  export const Suspense: ComponentType<any>;
  const React: any;
  export default React;
}

declare module "react-dom/client" {
  export function createRoot(container: Element): { render(node: any): void; unmount(): void };
}
"#;
