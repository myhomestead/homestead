export function when(t?: string | null): string {
  if (!t) return "";
  const d = new Date(t);
  if (Number.isNaN(d.getTime())) return String(t);
  return d.toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });
}

export function idFromName(name: string): string {
  const id = name
    .toLowerCase()
    .normalize("NFKD")
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "");
  return /^[a-z]/.test(id) ? id.slice(0, 40) : `p-${id}`.slice(0, 40);
}

export function words(s: string): string {
  return String(s || "").replace(/[_-]+/g, " ");
}

export function title(s: string): string {
  return words(s).replace(/^./, (c) => c.toUpperCase());
}

export function personInitials(name?: string | null): string {
  const parts = String(name || "?").trim().split(/\s+/).filter(Boolean);
  if (parts.length === 0) return "?";
  if (parts.length === 1) return parts[0].slice(0, 2).toUpperCase();
  return (parts[0][0] + parts[parts.length - 1][0]).toUpperCase();
}

export function timeOfDayGreeting(): string {
  const hr = new Date().getHours();
  if (hr < 12) return "Good morning";
  if (hr < 17) return "Good afternoon";
  return "Good evening";
}

export function collectionIcon(name: string): string {
  const n = String(name || "").toLowerCase();
  if (/recipe|meal|cook|food|kitchen/.test(n)) return "🍳";
  if (/grocer|shop|pantry|cart|market/.test(n)) return "🛒";
  if (/receipt|expense|budget|transact|bill|money|finance/.test(n)) return "🧾";
  if (/doc|file|note|pdf|paper/.test(n)) return "📄";
  if (/chore|task|todo|habit/.test(n)) return "✅";
  if (/event|cal|sched|trip|travel/.test(n)) return "📅";
  if (/photo|image|media|album/.test(n)) return "🖼️";
  if (/book|read|movie|music/.test(n)) return "📚";
  if (/health|med|doctor|rx/.test(n)) return "🩺";
  if (/home|house|maint|garden|plant/.test(n)) return "🏡";
  return "🗂️";
}

export function isPlainObject(v: unknown): v is Record<string, unknown> {
  return v !== null && typeof v === "object" && !Array.isArray(v);
}

export function prettyValue(v: unknown, depth = 0): string {
  if (v === null || v === undefined) return "";
  if (typeof v === "boolean") return v ? "Yes" : "No";
  if (typeof v === "number") return String(v);
  if (typeof v === "string") {
    if (/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}/.test(v)) return when(v);
    return v;
  }
  if (Array.isArray(v)) {
    if (v.length === 0) return "";
    if (depth >= 2) return `[${v.length} items]`;
    return v.map((x) => prettyValue(x, depth + 1)).filter(Boolean).join(", ");
  }
  if (isPlainObject(v)) {
    if (typeof v.amount_minor === "number" && typeof v.currency === "string") {
      try {
        return new Intl.NumberFormat(undefined, {
          style: "currency",
          currency: v.currency,
        }).format(v.amount_minor / 100);
      } catch {
        return `${(v.amount_minor / 100).toFixed(2)} ${v.currency}`;
      }
    }
    const entries = Object.entries(v).filter(([, val]) => val !== null && val !== undefined && val !== "");
    if (entries.length === 0) return "";
    if (depth >= 2) return `{${entries.length} fields}`;
    return entries.map(([k, val]) => `${words(k)}: ${prettyValue(val, depth + 1)}`).join(" · ");
  }
  return String(v);
}

export function formatKind(spec: { kind?: string; values?: string[]; target?: string; item?: { kind?: string } } | null | undefined): string {
  if (!spec || !spec.kind) return "string";
  if (spec.kind === "enum" && Array.isArray(spec.values)) {
    return `enum (${spec.values.join(", ")})`;
  }
  if (spec.kind === "reference" && spec.target) {
    return `reference → ${spec.target}`;
  }
  if (spec.kind === "array" && spec.item?.kind) {
    return `array<${spec.item.kind}>`;
  }
  return spec.kind;
}

export function toDatetimeLocal(iso?: string | null): string {
  if (!iso) return "";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return "";
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

export function downloadText(filename: string, text: string) {
  const blob = new Blob([text], { type: "text/plain;charset=utf-8" });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

export function formatMoney(m?: { amount_minor?: number; currency?: string } | null): string {
  if (!m || typeof m.amount_minor !== "number") return "";
  const cur = m.currency || "USD";
  try {
    return new Intl.NumberFormat(undefined, { style: "currency", currency: cur }).format(m.amount_minor / 100);
  } catch {
    return `${(m.amount_minor / 100).toFixed(2)} ${cur}`;
  }
}

export function encodePathSegments(path: string): string {
  return String(path || "")
    .split("/")
    .filter(Boolean)
    .map((seg) => encodeURIComponent(seg))
    .join("/");
}

/** Converts a parent-qualified collection key (`projects/tasks`) into an AEP-159 wildcard list path (`projects/-/tasks`). */
export function wildcardListPath(collectionKey: string): string {
  const segs = String(collectionKey || "")
    .split("/")
    .filter(Boolean);
  if (segs.length <= 1) return segs[0] || "";
  return segs.join("/-/");
}

export function collectionLeafSegment(collectionKey: string): string {
  const segs = String(collectionKey || "")
    .split("/")
    .filter(Boolean);
  return segs[segs.length - 1] || "";
}

export function collectionDepth(collectionKey: string): number {
  return String(collectionKey || "")
    .split("/")
    .filter(Boolean).length;
}

/** Extracts the parent-qualified collection key from a canonical record path (`projects/pr1/tasks/t1` -> `projects/tasks`). */
export function collectionKeyFromRecordPath(recordPath: string): string {
  const segs = String(recordPath || "")
    .split("/")
    .filter(Boolean);
  const colls: string[] = [];
  for (let i = 0; i < segs.length; i += 2) {
    colls.push(segs[i]);
  }
  return colls.join("/");
}

export function recordIdFromPath(recordPath: string): string {
  const segs = String(recordPath || "")
    .split("/")
    .filter(Boolean);
  return segs[segs.length - 1] || "";
}

export function parentPathFromRecordPath(recordPath: string): string | null {
  const segs = String(recordPath || "")
    .split("/")
    .filter(Boolean);
  if (segs.length <= 2) return null;
  return segs.slice(0, -2).join("/");
}

export function recordAncestors(
  recordPath: string,
): Array<{ collection: string; segment: string; id: string; path: string }> {
  const segs = String(recordPath || "")
    .split("/")
    .filter(Boolean);
  const out: Array<{ collection: string; segment: string; id: string; path: string }> = [];
  const collParts: string[] = [];
  for (let i = 0; i + 2 < segs.length; i += 2) {
    collParts.push(segs[i]);
    out.push({
      collection: collParts.join("/"),
      segment: segs[i],
      id: segs[i + 1],
      path: segs.slice(0, i + 2).join("/"),
    });
  }
  return out;
}

