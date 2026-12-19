import { useEffect, useState } from "react";
import { Plus, Trash2 } from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import type { CollectionType } from "../context/HomesteadContext";
import { Button } from "@/components/ui/button";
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

type SimpleKind = "string" | "number" | "bool" | "timestamp" | "money" | "enum" | "reference";

interface DraftField {
  name: string;
  kind: SimpleKind;
  required: boolean;
  extra: string;
  description: string;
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
      ["string", "number", "bool", "timestamp", "money", "enum", "reference"].includes(k) ? k : "string"
    ) as SimpleKind;
    let extra = "";
    if (kind === "enum" && Array.isArray(f.values)) {
      extra = f.values.join(", ");
    } else if (kind === "reference") {
      extra = String(f.collection || "people");
    }
    return {
      name: String(f.name || ""),
      kind,
      required: Boolean(f.required),
      extra,
      description: String(f.description || ""),
    };
  });
}

interface CollectionSchemaDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** When set, edits an existing collection via `PATCH /v1/types/{name}`. */
  initial?: CollectionType | null;
  onSaved: (name: string) => Promise<void> | void;
}

export function CollectionSchemaDialog({
  open,
  onOpenChange,
  initial,
  onSaved,
}: CollectionSchemaDialogProps) {
  const isEdit = Boolean(initial);
  const [saving, setSaving] = useState(false);
  const [name, setName] = useState("");
  const [typeName, setTypeName] = useState("");
  const [description, setDescription] = useState("");
  const [fields, setFields] = useState<DraftField[]>(() => parseInitialFields(initial));

  useEffect(() => {
    if (!open) return;
    if (initial) {
      setName(initial.name || "");
      setTypeName(String(initial.type_name || ""));
      setDescription(initial.description || "");
      setFields(parseInitialFields(initial));
    } else {
      setName("");
      setTypeName("");
      setDescription("");
      setFields([{ name: "title", kind: "string", required: true, extra: "", description: "" }]);
    }
  }, [open, initial]);

  const handleSave = async () => {
    const cleanName = name.trim().toLowerCase();
    if (!cleanName) {
      toast.error("Collection name is required (e.g. recipes)");
      return;
    }
    const payloadFields = fields
      .filter((f) => f.rawComplex || f.name.trim())
      .map((f) => {
        if (f.rawComplex) return f.rawComplex;
        const out: Record<string, unknown> = {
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
          out.collection = f.extra.trim() || "people";
        }
        return out;
      });
    if (payloadFields.length === 0) {
      toast.error("Add at least one field");
      return;
    }
    setSaving(true);
    try {
      const singular =
        typeName.trim().toLowerCase() ||
        (cleanName.endsWith("s") && cleanName.length > 2 ? cleanName.slice(0, -1) : cleanName);
      if (isEdit) {
        await api("PATCH", `types/${encodeURIComponent(cleanName)}`, {
          type_name: singular,
          description: description.trim(),
          fields: payloadFields,
        });
        toast.success(`Updated collection "${cleanName}"`);
      } else {
        await api("POST", "types", {
          name: cleanName,
          type_name: singular,
          description: description.trim(),
          fields: payloadFields,
        });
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
      <DialogContent className="max-w-lg">
        <DialogHeader>
          <DialogTitle>{isEdit ? `Edit "${name}" schema` : "New AEP Collection"}</DialogTitle>
          <DialogDescription>
            {isEdit
              ? "Changes immediately update the AEP REST API, OpenAPI 3.1 spec, TypeScript definitions, and MCP schemas."
              : "Collections are immediately available over the AEP REST API, live OpenAPI 3.1, Client SDK, and MCP."}
          </DialogDescription>
        </DialogHeader>
        <div className="space-y-4 py-1">
          <div className="grid gap-3 sm:grid-cols-2">
            <div className="space-y-1.5">
              <Label htmlFor="coll-name">Collection name</Label>
              <Input
                id="coll-name"
                placeholder="recipes"
                value={name}
                disabled={isEdit}
                onChange={(e) => setName(e.target.value)}
              />
            </div>
            <div className="space-y-1.5">
              <Label htmlFor="coll-singular">Singular type name</Label>
              <Input
                id="coll-singular"
                placeholder="recipe"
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
                      <select
                        value={f.kind}
                        onChange={(e) =>
                          setFields((prev) =>
                            prev.map((row, i) =>
                              i === idx ? { ...row, kind: e.target.value as SimpleKind } : row,
                            ),
                          )
                        }
                        className="h-8 rounded-md border border-input bg-background px-2 text-xs"
                      >
                        <option value="string">string</option>
                        <option value="number">number</option>
                        <option value="bool">bool</option>
                        <option value="timestamp">timestamp</option>
                        <option value="money">money</option>
                        <option value="enum">enum</option>
                        <option value="reference">reference</option>
                      </select>
                      <label className="flex shrink-0 items-center gap-1 text-xs text-muted-foreground">
                        <input
                          type="checkbox"
                          checked={f.required}
                          onChange={(e) =>
                            setFields((prev) =>
                              prev.map((row, i) => (i === idx ? { ...row, required: e.target.checked } : row)),
                            )
                          }
                        />
                        Req
                      </label>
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
                            : "Target collection: people or blobs"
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
