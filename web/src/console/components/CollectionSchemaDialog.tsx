import { useEffect, useMemo, useState } from "react";
import { ChevronDown, ChevronRight, Plus, ShieldCheck, Trash2 } from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { collectionDepth, collectionLeafSegment, encodePathSegments } from "@/lib/format";
import { useHomestead, type CollectionType } from "../context/HomesteadContext";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";

type SimpleKind = "string" | "number" | "integer" | "bool" | "timestamp" | "money" | "enum" | "reference";

const PRESERVED_FIELD_KEYS = [
  "searchable",
  "default",
  "default_now",
  "immutable",
  "min_length",
  "max_length",
  "pattern",
  "minimum",
  "maximum",
  "exclusive_minimum",
  "exclusive_maximum",
  "multiple_of",
] as const;

interface DraftField {
  name: string;
  kind: SimpleKind;
  required: boolean;
  extra: string;
  description: string;
  /** Original kind + extra schema attributes (defaults, constraints, immutable) preserved across edits. */
  originalKind?: SimpleKind;
  preservedAttrs?: Record<string, unknown>;
  /** Preserves complex array/object raw field JSON untouched during edit. */
  rawComplex?: Record<string, unknown>;
}

function parseInitialFields(coll?: CollectionType | null): DraftField[] {
  if (!coll || !coll.fields) {
    return [{ name: "title", kind: "string", required: true, extra: "", description: "" }];
  }
  const rawList: any[] = Array.isArray(coll.fields)
    ? coll.fields
    : Object.entries(coll.fields).map(([name, def]) => ({ name, ...(def as any) }));
  if (rawList.length === 0) {
    return [{ name: "title", kind: "string", required: true, extra: "", description: "" }];
  }
  return rawList.map((f: any) => {
    const k = String(f.kind || "string");
    if (k === "array" || k === "object") {
      return {
        name: String(f.name || ""),
        kind: "string",
        required: Boolean(f.required),
        extra: "",
        description: String(f.description || ""),
        rawComplex: f,
      };
    }
    const kind = (
      ["string", "number", "integer", "bool", "timestamp", "money", "enum", "reference"].includes(k)
        ? k
        : "string"
    ) as SimpleKind;
    let extra = "";
    if (kind === "enum" && Array.isArray(f.values)) {
      extra = f.values.join(", ");
    } else if (kind === "reference") {
      extra = String(f.collection || "users");
    }
    const preservedAttrs: Record<string, unknown> = {};
    for (const key of PRESERVED_FIELD_KEYS) {
      if (f[key] !== undefined) preservedAttrs[key] = f[key];
    }
    return {
      name: String(f.name || ""),
      kind,
      required: Boolean(f.required),
      extra,
      description: String(f.description || ""),
      originalKind: kind,
      preservedAttrs: Object.keys(preservedAttrs).length > 0 ? preservedAttrs : undefined,
    };
  });
}

interface FieldPolicyDraft {
  field: string;
  read: string;
  write: string;
  require_proposal: string;
}

interface PolicyDraft {
  defaultPosture: "" | "owner_and_grants" | "admin_only" | "authenticated_read" | "custom";
  readAllow: string;
  readDeny: string;
  createAllow: string;
  createDeny: string;
  createRequireProposal: string;
  updateAllow: string;
  updateDeny: string;
  updateRequireProposal: string;
  deleteAllow: string;
  deleteDeny: string;
  deleteRequireProposal: string;
  fields: FieldPolicyDraft[];
}

const EMPTY_POLICY: PolicyDraft = {
  defaultPosture: "",
  readAllow: "",
  readDeny: "",
  createAllow: "",
  createDeny: "",
  createRequireProposal: "",
  updateAllow: "",
  updateDeny: "",
  updateRequireProposal: "",
  deleteAllow: "",
  deleteDeny: "",
  deleteRequireProposal: "",
  fields: [],
};

function parseInitialPolicy(coll?: CollectionType | null): PolicyDraft {
  const p = coll?.policy;
  if (!p || typeof p !== "object") return { ...EMPTY_POLICY, fields: [] };
  const fieldRows: FieldPolicyDraft[] = p.fields && typeof p.fields === "object"
    ? Object.entries(p.fields).map(([field, fp]: [string, any]) => ({
        field,
        read: String(fp?.read || ""),
        write: String(fp?.write || ""),
        require_proposal: String(fp?.require_proposal || ""),
      }))
    : [];
  return {
    defaultPosture: (p.default_posture || "") as PolicyDraft["defaultPosture"],
    readAllow: String(p.read?.allow || ""),
    readDeny: String(p.read?.deny || ""),
    createAllow: String(p.create?.allow || ""),
    createDeny: String(p.create?.deny || ""),
    createRequireProposal: String(p.create?.require_proposal || ""),
    updateAllow: String(p.update?.allow || ""),
    updateDeny: String(p.update?.deny || ""),
    updateRequireProposal: String(p.update?.require_proposal || ""),
    deleteAllow: String(p.delete?.allow || ""),
    deleteDeny: String(p.delete?.deny || ""),
    deleteRequireProposal: String(p.delete?.require_proposal || ""),
    fields: fieldRows,
  };
}

function buildPolicyPayload(draft: PolicyDraft): Record<string, unknown> | null {
  const out: Record<string, unknown> = {};
  if (draft.defaultPosture) {
    out.default_posture = draft.defaultPosture;
  }
  const readObj: Record<string, string> = {};
  if (draft.readAllow.trim()) readObj.allow = draft.readAllow.trim();
  if (draft.readDeny.trim()) readObj.deny = draft.readDeny.trim();
  if (Object.keys(readObj).length > 0) out.read = readObj;

  const addVerb = (verb: "create" | "update" | "delete", allow: string, deny: string, reqProp: string) => {
    const v: Record<string, string> = {};
    if (allow.trim()) v.allow = allow.trim();
    if (deny.trim()) v.deny = deny.trim();
    if (reqProp.trim()) v.require_proposal = reqProp.trim();
    if (Object.keys(v).length > 0) out[verb] = v;
  };
  addVerb("create", draft.createAllow, draft.createDeny, draft.createRequireProposal);
  addVerb("update", draft.updateAllow, draft.updateDeny, draft.updateRequireProposal);
  addVerb("delete", draft.deleteAllow, draft.deleteDeny, draft.deleteRequireProposal);

  const fieldsOut: Record<string, Record<string, string>> = {};
  for (const fp of draft.fields) {
    const fname = fp.field.trim();
    if (!fname) continue;
    const entry: Record<string, string> = {};
    if (fp.read.trim()) entry.read = fp.read.trim();
    if (fp.write.trim()) entry.write = fp.write.trim();
    if (fp.require_proposal.trim()) entry.require_proposal = fp.require_proposal.trim();
    if (Object.keys(entry).length > 0) fieldsOut[fname] = entry;
  }
  if (Object.keys(fieldsOut).length > 0) {
    out.fields = fieldsOut;
  }
  return Object.keys(out).length > 0 ? out : null;
}

function hasAnyPolicy(draft: PolicyDraft): boolean {
  return buildPolicyPayload(draft) !== null;
}

interface CollectionSchemaDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** When set, edits an existing collection via `PATCH /v1/types/{name}`. */
  initial?: CollectionType | null;
  /** Optional default parent collection when creating a new nested subcollection. */
  defaultParent?: string;
  onSaved: (name: string) => Promise<void> | void;
}

export function CollectionSchemaDialog({
  open,
  onOpenChange,
  initial,
  defaultParent,
  onSaved,
}: CollectionSchemaDialogProps) {
  const { types } = useHomestead();
  const isEdit = Boolean(initial);
  const [saving, setSaving] = useState(false);
  const [name, setName] = useState("");
  const [parent, setParent] = useState("");
  const [typeName, setTypeName] = useState("");
  const [description, setDescription] = useState("");
  const [fields, setFields] = useState<DraftField[]>(() => parseInitialFields(initial));
  const [policy, setPolicy] = useState<PolicyDraft>(() => parseInitialPolicy(initial));
  const [policyOpen, setPolicyOpen] = useState(false);

  const parentCandidates = useMemo(() => {
    const set = new Set<string>(["users"]);
    for (const t of types) {
      if (collectionDepth(t.name) < 5) {
        set.add(t.name);
      }
    }
    return [...set].sort((a, b) => a.localeCompare(b));
  }, [types]);

  useEffect(() => {
    if (!open) return;
    if (initial) {
      setName(initial.name || "");
      setParent(initial.parent || "");
      setTypeName(String(initial.type_name || ""));
      setDescription(initial.description || "");
      setFields(parseInitialFields(initial));
      const parsedPolicy = parseInitialPolicy(initial);
      setPolicy(parsedPolicy);
      setPolicyOpen(hasAnyPolicy(parsedPolicy));
    } else {
      setName("");
      setParent(defaultParent || "");
      setTypeName("");
      setDescription("");
      setFields([{ name: "title", kind: "string", required: true, extra: "", description: "" }]);
      setPolicy({ ...EMPTY_POLICY });
      setPolicyOpen(false);
    }
  }, [open, initial, defaultParent]);

  const handleSave = async () => {
    const rawName = name.trim().toLowerCase();
    const cleanParent = parent.trim().toLowerCase();
    if (!rawName) {
      toast.error("Collection name is required (e.g. recipes or work-items)");
      return;
    }
    const cleanName = isEdit
      ? rawName
      : cleanParent && !rawName.startsWith(`${cleanParent}/`) && !rawName.includes("/")
        ? `${cleanParent}/${rawName}`
        : rawName;
    const payloadFields = fields
      .filter((f) => f.rawComplex || f.name.trim())
      .map((f) => {
        if (f.rawComplex) return f.rawComplex;
        const out: Record<string, unknown> = {
          ...(f.preservedAttrs && f.originalKind === f.kind ? f.preservedAttrs : {}),
          name: f.name.trim().toLowerCase(),
          kind: f.kind,
          required: f.required,
        };
        if (f.description.trim()) out.description = f.description.trim();
        if (f.kind === "enum") {
          out.values = f.extra
            .split(",")
            .map((v) => v.trim())
            .filter(Boolean);
        } else if (f.kind === "reference") {
          out.collection = f.extra.trim() || "users";
        }
        return out;
      });
    if (payloadFields.length === 0) {
      toast.error("Add at least one field");
      return;
    }
    setSaving(true);
    try {
      const leaf = collectionLeafSegment(cleanName);
      const singular =
        typeName.trim().toLowerCase() ||
        (leaf.endsWith("s") && leaf.length > 2 ? leaf.slice(0, -1) : leaf);
      const policyPayload = buildPolicyPayload(policy);
      if (isEdit) {
        await api("PATCH", `types/${encodePathSegments(cleanName)}`, {
          type_name: singular,
          description: description.trim(),
          fields: payloadFields,
          policy: policyPayload,
        });
        toast.success(`Updated collection "${cleanName}"`);
      } else {
        const body: Record<string, unknown> = {
          name: cleanName,
          type_name: singular,
          description: description.trim(),
          fields: payloadFields,
        };
        if (cleanParent) body.parent = cleanParent;
        if (policyPayload) body.policy = policyPayload;
        await api("POST", "types", body);
        toast.success(`Created collection "${cleanName}"`);
      }
      await onSaved(cleanName);
      onOpenChange(false);
    } catch (err: any) {
      toast.error(err?.message || "Could not save collection");
    } finally {
      setSaving(false);
    }
  };

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-h-[85vh] max-w-lg overflow-y-auto">
        <DialogHeader>
          <DialogTitle>{isEdit ? `Edit "${name}" schema` : "New AEP Collection"}</DialogTitle>
          <DialogDescription>
            {isEdit
              ? "Changes immediately update the AEP REST API, OpenAPI 3.1 spec, TypeScript definitions, and MCP schemas."
              : "Collections are immediately available over the AEP REST API, live OpenAPI 3.1, Client SDK, and MCP."}
          </DialogDescription>
        </DialogHeader>
        <div className="space-y-4 py-1">
          {isEdit ? (
            parent ? (
              <div className="rounded-md border border-border bg-muted/30 px-3 py-2 text-xs text-muted-foreground">
                Parent collection: <code className="font-mono font-medium text-foreground">{parent}</code>{" "}
                <span>(immutable after creation)</span>
              </div>
            ) : null
          ) : (
            <div className="flex flex-col gap-1.5">
              <Label htmlFor="coll-parent">Parent collection (optional)</Label>
              <Select
                value={parent || "__root__"}
                onValueChange={(val) => setParent(val === "__root__" ? "" : val)}
              >
                <SelectTrigger id="coll-parent" className="w-full font-mono text-xs">
                  <SelectValue placeholder="None (top-level collection)" />
                </SelectTrigger>
                <SelectContent>
                  <SelectGroup>
                    <SelectItem value="__root__" className="font-sans text-xs">
                      None (top-level collection)
                    </SelectItem>
                    {parentCandidates.map((p) => (
                      <SelectItem key={p} value={p} className="font-mono text-xs">
                        {p}
                      </SelectItem>
                    ))}
                  </SelectGroup>
                </SelectContent>
              </Select>
              {parent && (
                <p className="text-[11px] text-muted-foreground">
                  Canonical key will be{" "}
                  <code className="font-mono text-foreground">
                    {parent}/{collectionLeafSegment(name.trim().toLowerCase()) || "subcollection"}
                  </code>
                </p>
              )}
            </div>
          )}
          <div className="grid gap-3 sm:grid-cols-2">
            <div className="space-y-1.5">
              <Label htmlFor="coll-name">{parent && !isEdit ? "Subcollection segment" : "Collection name"}</Label>
              <Input
                id="coll-name"
                placeholder={parent ? "work-items" : "recipes, work-items"}
                value={name}
                disabled={isEdit}
                onChange={(e) => setName(e.target.value)}
              />
            </div>
            <div className="space-y-1.5">
              <Label htmlFor="coll-singular">Singular type name</Label>
              <Input
                id="coll-singular"
                placeholder={parent ? "work-item" : "recipe"}
                value={typeName}
                onChange={(e) => setTypeName(e.target.value)}
              />
            </div>
          </div>
          <div className="space-y-1.5">
            <Label htmlFor="coll-desc">Description</Label>
            <Input
              id="coll-desc"
              placeholder="What records live in this collection"
              value={description}
              onChange={(e) => setDescription(e.target.value)}
            />
          </div>
          <div className="space-y-2">
            <div className="flex items-center justify-between">
              <Label>Fields</Label>
              <Button
                type="button"
                variant="ghost"
                size="sm"
                onClick={() =>
                  setFields((prev) => [
                    ...prev,
                    { name: "", kind: "string", required: false, extra: "", description: "" },
                  ])
                }
              >
                <Plus className="mr-1 size-3.5" />
                Add field
              </Button>
            </div>
            <div className="max-h-64 space-y-2 overflow-y-auto pr-1">
              {fields.map((f, idx) =>
                f.rawComplex ? (
                  <div
                    key={idx}
                    className="flex items-center justify-between rounded-lg border border-border bg-muted/40 px-2.5 py-2 text-xs"
                  >
                    <div>
                      <span className="font-mono font-medium">{f.name}</span>{" "}
                      <span className="text-muted-foreground">({String(f.rawComplex.kind)})</span>
                    </div>
                    <Button
                      type="button"
                      variant="ghost"
                      size="icon"
                      className="size-7 shrink-0"
                      onClick={() => setFields((prev) => prev.filter((_, i) => i !== idx))}
                    >
                      <Trash2 className="size-3.5 text-muted-foreground" />
                    </Button>
                  </div>
                ) : (
                  <div key={idx} className="space-y-1.5 rounded-lg border border-border p-2.5">
                    <div className="flex items-center gap-2">
                      <Input
                        placeholder="field_name"
                        value={f.name}
                        onChange={(e) =>
                          setFields((prev) =>
                            prev.map((row, i) => (i === idx ? { ...row, name: e.target.value } : row)),
                          )
                        }
                        className="h-8 text-xs"
                      />
                      <Select
                        value={f.kind}
                        onValueChange={(val) =>
                          setFields((prev) =>
                            prev.map((row, i) =>
                              i === idx ? { ...row, kind: val as SimpleKind } : row,
                            ),
                          )
                        }
                      >
                        <SelectTrigger size="sm" className="w-28 font-mono text-xs">
                          <SelectValue />
                        </SelectTrigger>
                        <SelectContent>
                          <SelectGroup>
                            <SelectItem value="string">string</SelectItem>
                            <SelectItem value="number">number</SelectItem>
                            <SelectItem value="integer">integer</SelectItem>
                            <SelectItem value="bool">bool</SelectItem>
                            <SelectItem value="timestamp">timestamp</SelectItem>
                            <SelectItem value="money">money</SelectItem>
                            <SelectItem value="enum">enum</SelectItem>
                            <SelectItem value="reference">reference</SelectItem>
                          </SelectGroup>
                        </SelectContent>
                      </Select>
                      <div className="flex shrink-0 items-center gap-1.5">
                        <Checkbox
                          id={`field-req-${idx}`}
                          checked={f.required}
                          onCheckedChange={(checked) =>
                            setFields((prev) =>
                              prev.map((row, i) =>
                                i === idx ? { ...row, required: Boolean(checked) } : row,
                              ),
                            )
                          }
                        />
                        <Label htmlFor={`field-req-${idx}`} className="cursor-pointer text-xs font-normal text-muted-foreground">
                          Req
                        </Label>
                      </div>
                      {fields.length > 1 && (
                        <Button
                          type="button"
                          variant="ghost"
                          size="icon"
                          className="size-7 shrink-0"
                          onClick={() => setFields((prev) => prev.filter((_, i) => i !== idx))}
                        >
                          <Trash2 className="size-3.5 text-muted-foreground" />
                        </Button>
                      )}
                    </div>
                    {(f.kind === "enum" || f.kind === "reference") && (
                      <Input
                        placeholder={
                          f.kind === "enum"
                            ? "Comma-separated values: draft, published"
                            : "Target collection: users or blobs"
                        }
                        value={f.extra}
                        onChange={(e) =>
                          setFields((prev) =>
                            prev.map((row, i) => (i === idx ? { ...row, extra: e.target.value } : row)),
                          )
                        }
                        className="h-8 text-xs"
                      />
                    )}
                  </div>
                ),
              )}
            </div>
          </div>

          <Collapsible open={policyOpen} onOpenChange={setPolicyOpen} className="rounded-lg border border-border">
            <CollapsibleTrigger asChild>
              <Button
                type="button"
                variant="ghost"
                className="h-auto w-full justify-between rounded-lg px-3 py-2 text-left text-xs font-medium text-foreground hover:bg-muted/40"
              >
                <span className="flex items-center gap-1.5">
                  {policyOpen ? <ChevronDown className="size-3.5" /> : <ChevronRight className="size-3.5" />}
                  <ShieldCheck className="size-3.5 text-primary" />
                  Access &amp; Proposal Policy (CEL)
                </span>
                <span className="text-[11px] font-normal text-muted-foreground">
                  {hasAnyPolicy(policy) ? "Custom rules active" : "Default"}
                </span>
              </Button>
            </CollapsibleTrigger>
            <CollapsibleContent>
              <div className="space-y-3 border-t border-border p-3 text-xs">
                <div className="flex flex-wrap gap-1.5">
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    className="h-7 text-[11px]"
                    onClick={() =>
                      setPolicy((prev) => ({
                        ...prev,
                        deleteRequireProposal: "actor.is_agent",
                      }))
                    }
                  >
                    Agent-safe deletes
                  </Button>
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    className="h-7 text-[11px]"
                    onClick={() =>
                      setPolicy((prev) => ({
                        ...prev,
                        createRequireProposal: "actor.is_agent",
                        updateRequireProposal: "actor.is_agent",
                        deleteRequireProposal: "actor.is_agent",
                      }))
                    }
                  >
                    Agents propose all writes
                  </Button>
                  <Button
                    type="button"
                    variant="ghost"
                    size="sm"
                    className="h-7 text-[11px]"
                    onClick={() => setPolicy({ ...EMPTY_POLICY })}
                  >
                    Clear policy
                  </Button>
                </div>

                <p className="text-[11px] leading-relaxed text-muted-foreground">
                  Helpers: <code className="font-mono">is_owner(actor, record)</code>,{" "}
                  <code className="font-mono">in_group(actor, &quot;groups/admins&quot;)</code>,{" "}
                  <code className="font-mono">has_grant(actor, record, &quot;read&quot;)</code>,{" "}
                  <code className="font-mono">actor.is_agent</code>, <code className="font-mono">next.*</code>,{" "}
                  <code className="font-mono">changed_fields</code>.
                </p>

                <div className="flex flex-col gap-1">
                  <Label htmlFor="pol-posture" className="text-[11px]">
                    Default posture
                  </Label>
                  <Select
                    value={policy.defaultPosture || "__default__"}
                    onValueChange={(val) =>
                      setPolicy((p) => ({
                        ...p,
                        defaultPosture: (val === "__default__" ? "" : val) as PolicyDraft["defaultPosture"],
                      }))
                    }
                  >
                    <SelectTrigger id="pol-posture" size="sm" className="w-full text-xs">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectGroup>
                        <SelectItem value="__default__">Default (baseline policy)</SelectItem>
                        <SelectItem value="owner_and_grants">owner_and_grants (owner + grants only)</SelectItem>
                        <SelectItem value="admin_only">admin_only (admins + grants only)</SelectItem>
                        <SelectItem value="authenticated_read">authenticated_read (anyone reads, owner writes)</SelectItem>
                        <SelectItem value="custom">custom (explicit allow + grants only)</SelectItem>
                      </SelectGroup>
                    </SelectContent>
                  </Select>
                </div>

                <div className="grid gap-2 sm:grid-cols-2">
                  <div className="space-y-1">
                    <Label htmlFor="pol-read-allow" className="text-[11px]">
                      read.allow
                    </Label>
                    <Input
                      id="pol-read-allow"
                      placeholder='e.g. is_owner(actor, record) || is_owner(actor, record.project)'
                      value={policy.readAllow}
                      onChange={(e) => setPolicy((p) => ({ ...p, readAllow: e.target.value }))}
                      className="h-8 font-mono text-[11px]"
                    />
                  </div>
                  <div className="space-y-1">
                    <Label htmlFor="pol-read-deny" className="text-[11px]">
                      read.deny (explicit forbid)
                    </Label>
                    <Input
                      id="pol-read-deny"
                      placeholder="e.g. actor.is_agent && record.confidential == true"
                      value={policy.readDeny}
                      onChange={(e) => setPolicy((p) => ({ ...p, readDeny: e.target.value }))}
                      className="h-8 font-mono text-[11px]"
                    />
                  </div>
                </div>

                <div className="grid gap-2 sm:grid-cols-3">
                  <div className="space-y-1">
                    <Label htmlFor="pol-create-allow" className="text-[11px]">
                      create.allow
                    </Label>
                    <Input
                      id="pol-create-allow"
                      placeholder="optional CEL"
                      value={policy.createAllow}
                      onChange={(e) => setPolicy((p) => ({ ...p, createAllow: e.target.value }))}
                      className="h-8 font-mono text-[11px]"
                    />
                  </div>
                  <div className="space-y-1">
                    <Label htmlFor="pol-create-deny" className="text-[11px]">
                      create.deny
                    </Label>
                    <Input
                      id="pol-create-deny"
                      placeholder="optional forbid"
                      value={policy.createDeny}
                      onChange={(e) => setPolicy((p) => ({ ...p, createDeny: e.target.value }))}
                      className="h-8 font-mono text-[11px]"
                    />
                  </div>
                  <div className="space-y-1">
                    <Label htmlFor="pol-create-prop" className="text-[11px]">
                      create.require_proposal
                    </Label>
                    <Input
                      id="pol-create-prop"
                      placeholder="e.g. actor.is_agent"
                      value={policy.createRequireProposal}
                      onChange={(e) => setPolicy((p) => ({ ...p, createRequireProposal: e.target.value }))}
                      className="h-8 font-mono text-[11px]"
                    />
                  </div>
                </div>

                <div className="grid gap-2 sm:grid-cols-3">
                  <div className="space-y-1">
                    <Label htmlFor="pol-update-allow" className="text-[11px]">
                      update.allow
                    </Label>
                    <Input
                      id="pol-update-allow"
                      placeholder="e.g. next.owner == record.owner"
                      value={policy.updateAllow}
                      onChange={(e) => setPolicy((p) => ({ ...p, updateAllow: e.target.value }))}
                      className="h-8 font-mono text-[11px]"
                    />
                  </div>
                  <div className="space-y-1">
                    <Label htmlFor="pol-update-deny" className="text-[11px]">
                      update.deny
                    </Label>
                    <Input
                      id="pol-update-deny"
                      placeholder="optional forbid"
                      value={policy.updateDeny}
                      onChange={(e) => setPolicy((p) => ({ ...p, updateDeny: e.target.value }))}
                      className="h-8 font-mono text-[11px]"
                    />
                  </div>
                  <div className="space-y-1">
                    <Label htmlFor="pol-update-prop" className="text-[11px]">
                      update.require_proposal
                    </Label>
                    <Input
                      id="pol-update-prop"
                      placeholder='e.g. actor.is_agent && changed_fields.contains("status")'
                      value={policy.updateRequireProposal}
                      onChange={(e) => setPolicy((p) => ({ ...p, updateRequireProposal: e.target.value }))}
                      className="h-8 font-mono text-[11px]"
                    />
                  </div>
                </div>

                <div className="grid gap-2 sm:grid-cols-3">
                  <div className="space-y-1">
                    <Label htmlFor="pol-delete-allow" className="text-[11px]">
                      delete.allow
                    </Label>
                    <Input
                      id="pol-delete-allow"
                      placeholder="optional CEL"
                      value={policy.deleteAllow}
                      onChange={(e) => setPolicy((p) => ({ ...p, deleteAllow: e.target.value }))}
                      className="h-8 font-mono text-[11px]"
                    />
                  </div>
                  <div className="space-y-1">
                    <Label htmlFor="pol-delete-deny" className="text-[11px]">
                      delete.deny
                    </Label>
                    <Input
                      id="pol-delete-deny"
                      placeholder="optional forbid"
                      value={policy.deleteDeny}
                      onChange={(e) => setPolicy((p) => ({ ...p, deleteDeny: e.target.value }))}
                      className="h-8 font-mono text-[11px]"
                    />
                  </div>
                  <div className="space-y-1">
                    <Label htmlFor="pol-delete-prop" className="text-[11px]">
                      delete.require_proposal
                    </Label>
                    <Input
                      id="pol-delete-prop"
                      placeholder="e.g. actor.is_agent"
                      value={policy.deleteRequireProposal}
                      onChange={(e) => setPolicy((p) => ({ ...p, deleteRequireProposal: e.target.value }))}
                      className="h-8 font-mono text-[11px]"
                    />
                  </div>
                </div>

                <div className="space-y-2 border-t border-border pt-2.5">
                  <div className="flex items-center justify-between">
                    <span className="font-medium text-foreground">Field-level Policies</span>
                    <Button
                      type="button"
                      variant="ghost"
                      size="sm"
                      className="h-7 px-2 text-[11px]"
                      onClick={() =>
                        setPolicy((p) => ({
                          ...p,
                          fields: [...p.fields, { field: fields[0]?.name || "", read: "", write: "", require_proposal: "" }],
                        }))
                      }
                    >
                      <Plus className="mr-1 size-3" />
                      Add field rule
                    </Button>
                  </div>
                  {policy.fields.map((fp, idx) => (
                    <div key={idx} className="space-y-1.5 rounded-md border border-border bg-muted/20 p-2">
                      <div className="flex items-center gap-2">
                        <Input
                          placeholder="field name (e.g. secret_pin)"
                          value={fp.field}
                          onChange={(e) =>
                            setPolicy((p) => ({
                              ...p,
                              fields: p.fields.map((row, i) => (i === idx ? { ...row, field: e.target.value } : row)),
                            }))
                          }
                          className="h-7 font-mono text-[11px]"
                        />
                        <Button
                          type="button"
                          variant="ghost"
                          size="icon"
                          className="size-7 shrink-0"
                          onClick={() =>
                            setPolicy((p) => ({ ...p, fields: p.fields.filter((_, i) => i !== idx) }))
                          }
                        >
                          <Trash2 className="size-3 text-muted-foreground" />
                        </Button>
                      </div>
                      <div className="grid gap-1.5 sm:grid-cols-3">
                        <Input
                          placeholder="read CEL (redacts if false)"
                          value={fp.read}
                          onChange={(e) =>
                            setPolicy((p) => ({
                              ...p,
                              fields: p.fields.map((row, i) => (i === idx ? { ...row, read: e.target.value } : row)),
                            }))
                          }
                          className="h-7 font-mono text-[11px]"
                        />
                        <Input
                          placeholder="write CEL"
                          value={fp.write}
                          onChange={(e) =>
                            setPolicy((p) => ({
                              ...p,
                              fields: p.fields.map((row, i) => (i === idx ? { ...row, write: e.target.value } : row)),
                            }))
                          }
                          className="h-7 font-mono text-[11px]"
                        />
                        <Input
                          placeholder="require_proposal CEL"
                          value={fp.require_proposal}
                          onChange={(e) =>
                            setPolicy((p) => ({
                              ...p,
                              fields: p.fields.map((row, i) =>
                                i === idx ? { ...row, require_proposal: e.target.value } : row,
                              ),
                            }))
                          }
                          className="h-7 font-mono text-[11px]"
                        />
                      </div>
                    </div>
                  ))}
                </div>
              </div>
            </CollapsibleContent>
          </Collapsible>
        </div>
        <DialogFooter>
          <Button type="button" variant="outline" onClick={() => onOpenChange(false)}>
            Cancel
          </Button>
          <Button type="button" disabled={saving} onClick={handleSave}>
            {saving ? "Saving…" : isEdit ? "Save changes" : "Create collection"}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
