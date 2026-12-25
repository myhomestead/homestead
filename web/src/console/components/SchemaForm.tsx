import { useEffect, useMemo, useState, type FormEvent } from "react";
import { Plus, X } from "lucide-react";
import { api } from "@/lib/api";
import { toDatetimeLocal, wildcardListPath, words } from "@/lib/format";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Field,
  FieldDescription,
  FieldError,
  FieldGroup,
  FieldLabel,
} from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { Switch } from "@/components/ui/switch";
import { Textarea } from "@/components/ui/textarea";

interface SchemaFieldDef {
  name: string;
  kind: string;
  required: boolean;
  description: string;
  default?: unknown;
  default_now?: boolean;
  immutable?: boolean;
  values?: string[];
  collection?: string;
  of?: any;
  fields?: SchemaFieldDef[];
}

function normalizeSchemaFields(raw: any): SchemaFieldDef[] {
  if (!raw) return [];
  const list: any[] = Array.isArray(raw)
    ? raw
    : Object.entries(raw).map(([name, def]) => ({ name, ...(def as any) }));
  return list
    .filter((f) => f && f.name)
    .map((f) => ({
      name: String(f.name),
      kind: String(f.kind || "string"),
      required: Boolean(f.required),
      description: String(f.description || ""),
      default: f.default,
      default_now: Boolean(f.default_now),
      immutable: Boolean(f.immutable),
      values: Array.isArray(f.values) ? f.values.map(String) : undefined,
      collection: f.collection || f.target ? String(f.collection || f.target) : undefined,
      of: f.of || f.item,
      fields: Array.isArray(f.fields) ? normalizeSchemaFields(f.fields) : undefined,
    }));
}

function formatTypeBadge(field: SchemaFieldDef): string {
  if (field.kind === "array") {
    const inner = field.of?.kind ? String(field.of.kind) : "any";
    return `array<${inner}>`;
  }
  if (field.kind === "reference" && field.collection) {
    return `ref → ${field.collection}`;
  }
  return field.kind;
}

function referenceExample(collection: string): string {
  return collection
    .split("/")
    .filter(Boolean)
    .map((seg) => `${seg}/<id>`)
    .join("/");
}

function matchesReferencePattern(value: string, collection: string): boolean {
  const expectedColls = collection.split("/").filter(Boolean);
  const segs = value.trim().split("/").filter(Boolean);
  if (segs.length !== expectedColls.length * 2) return false;
  for (let i = 0; i < expectedColls.length; i++) {
    if (segs[i * 2] !== expectedColls[i]) return false;
    const idSeg = segs[i * 2 + 1];
    if (!idSeg || !/^[a-z0-9][a-z0-9-]*$/.test(idSeg)) return false;
  }
  return true;
}

function initValuesForFields(
  fields: SchemaFieldDef[],
  initialData: Record<string, any>,
): Record<string, any> {
  const init: Record<string, any> = {};
  for (const field of fields) {
    const v = initialData?.[field.name];
    if (field.kind === "bool") {
      init[field.name] = Boolean(v);
    } else if (field.kind === "money") {
      const amountVal =
        v && typeof v.amount === "number"
          ? String(v.amount)
          : v && typeof v.amount_minor === "number"
            ? (v.amount_minor / 100).toFixed(2)
            : "";
      const codeVal = (v && (v.currency_code || v.currency)) || "USD";
      init[field.name] = { amount: amountVal, currency_code: String(codeVal).toUpperCase() };
    } else if (field.kind === "timestamp") {
      init[field.name] = toDatetimeLocal(v);
    } else if (field.kind === "array") {
      const innerKind = field.of?.kind;
      if (
        innerKind === "string" ||
        innerKind === "enum" ||
        innerKind === "number" ||
        innerKind === "integer" ||
        innerKind === "reference"
      ) {
        init[field.name] = Array.isArray(v) ? v.map((x) => String(x)) : [];
      } else {
        init[field.name] = v !== undefined && v !== null ? JSON.stringify(v, null, 2) : "";
      }
    } else if (field.kind === "object") {
      if (field.fields && field.fields.length > 0) {
        init[field.name] = initValuesForFields(
          field.fields,
          v && typeof v === "object" && !Array.isArray(v) ? v : {},
        );
      } else {
        init[field.name] = v !== undefined && v !== null ? JSON.stringify(v, null, 2) : "";
      }
    } else {
      init[field.name] = v !== undefined && v !== null ? String(v) : "";
    }
  }
  return init;
}

function validateAndBuildPayload(
  fields: SchemaFieldDef[],
  values: Record<string, any>,
  prefix = "",
): { payload: Record<string, any>; errors: Record<string, string> } {
  const payload: Record<string, any> = {};
  const errors: Record<string, string> = {};

  for (const field of fields) {
    const errKey = prefix ? `${prefix}.${field.name}` : field.name;
    const raw = values[field.name];
    const hasDefault = field.default !== undefined || Boolean(field.default_now);

    if (field.kind === "bool") {
      payload[field.name] = Boolean(raw);
      continue;
    }

    if (field.kind === "string") {
      const str = typeof raw === "string" ? raw : "";
      if (!str.trim()) {
        if (field.required && !hasDefault) errors[errKey] = `${words(field.name)} is required.`;
        continue;
      }
      payload[field.name] = str;
      continue;
    }

    if (field.kind === "enum") {
      const str = typeof raw === "string" ? raw : "";
      if (!str) {
        if (field.required && !hasDefault) errors[errKey] = `Select a value for ${words(field.name)}.`;
        continue;
      }
      if (field.values && field.values.length > 0 && !field.values.includes(str)) {
        errors[errKey] = `Must be one of: ${field.values.join(", ")}.`;
        continue;
      }
      payload[field.name] = str;
      continue;
    }

    if (field.kind === "number" || field.kind === "integer") {
      const str = raw === null || raw === undefined ? "" : String(raw).trim();
      if (!str) {
        if (field.required && !hasDefault) errors[errKey] = `${words(field.name)} is required.`;
        continue;
      }
      const n = Number(str);
      if (!Number.isFinite(n)) {
        errors[errKey] = field.kind === "integer" ? "Enter a valid integer." : "Enter a valid number.";
        continue;
      }
      if (field.kind === "integer" && !Number.isInteger(n)) {
        errors[errKey] = "Must be a whole number.";
        continue;
      }
      payload[field.name] = n;
      continue;
    }

    if (field.kind === "timestamp") {
      const str = typeof raw === "string" ? raw.trim() : "";
      if (!str) {
        if (field.required && !hasDefault) errors[errKey] = `${words(field.name)} is required.`;
        continue;
      }
      const d = new Date(str);
      if (Number.isNaN(d.getTime())) {
        errors[errKey] = "Enter a valid date and time.";
        continue;
      }
      payload[field.name] = d.toISOString();
      continue;
    }

    if (field.kind === "money") {
      const amountStr = String(raw?.amount ?? "").trim();
      const codeStr = String(raw?.currency_code ?? "USD").trim().toUpperCase();
      if (!amountStr) {
        if (field.required && !hasDefault) errors[errKey] = `${words(field.name)} amount is required.`;
        continue;
      }
      const n = Number(amountStr);
      if (!Number.isFinite(n)) {
        errors[errKey] = "Amount must be a valid number.";
        continue;
      }
      if (!/^[A-Z]{3}$/.test(codeStr)) {
        errors[errKey] = "Currency code must be 3 uppercase letters (e.g. USD).";
        continue;
      }
      payload[field.name] = { amount: n, currency_code: codeStr };
      continue;
    }

    if (field.kind === "reference") {
      const str = typeof raw === "string" ? raw.trim() : "";
      if (!str) {
        if (field.required && !hasDefault) errors[errKey] = `${words(field.name)} is required.`;
        continue;
      }
      if (field.collection && !matchesReferencePattern(str, field.collection)) {
        errors[errKey] = `Must match "${referenceExample(field.collection)}".`;
        continue;
      }
      payload[field.name] = str;
      continue;
    }

    if (field.kind === "array") {
      const innerKind = field.of?.kind;
      if (
        innerKind === "string" ||
        innerKind === "enum" ||
        innerKind === "number" ||
        innerKind === "integer" ||
        innerKind === "reference"
      ) {
        const list: string[] = Array.isArray(raw) ? raw : [];
        if (list.length === 0) {
          if (field.required && !hasDefault) errors[errKey] = `Add at least one item to ${words(field.name)}.`;
          continue;
        }
        if (innerKind === "number" || innerKind === "integer") {
          const parsedNums: number[] = [];
          let bad = false;
          for (const item of list) {
            const n = Number(item);
            if (!Number.isFinite(n) || (innerKind === "integer" && !Number.isInteger(n))) {
              errors[errKey] =
                innerKind === "integer"
                  ? `"${item}" is not a valid integer.`
                  : `"${item}" is not a valid number.`;
              bad = true;
              break;
            }
            parsedNums.push(n);
          }
          if (!bad) payload[field.name] = parsedNums;
        } else if (innerKind === "reference" && field.of?.collection) {
          const badItem = list.find((item) => !matchesReferencePattern(item, field.of.collection));
          if (badItem) {
            errors[errKey] = `"${badItem}" must match "${referenceExample(field.of.collection)}".`;
          } else {
            payload[field.name] = list;
          }
        } else {
          payload[field.name] = list;
        }
      } else {
        const str = typeof raw === "string" ? raw.trim() : "";
        if (!str) {
          if (field.required && !hasDefault) errors[errKey] = `${words(field.name)} is required.`;
          continue;
        }
        try {
          const parsed = JSON.parse(str);
          if (!Array.isArray(parsed)) {
            errors[errKey] = "Must be a valid JSON array (e.g. [...]).";
            continue;
          }
          payload[field.name] = parsed;
        } catch {
          errors[errKey] = "Invalid JSON syntax.";
        }
      }
      continue;
    }

    if (field.kind === "object") {
      if (field.fields && field.fields.length > 0) {
        const nested = validateAndBuildPayload(field.fields, raw || {}, errKey);
        const hasAnyNested = Object.keys(nested.payload).length > 0;
        if (field.required || hasAnyNested) {
          Object.assign(errors, nested.errors);
          if (Object.keys(nested.errors).length === 0 && (hasAnyNested || field.required)) {
            payload[field.name] = nested.payload;
          }
        }
      } else {
        const str = typeof raw === "string" ? raw.trim() : "";
        if (!str) {
          if (field.required) errors[errKey] = `${words(field.name)} is required.`;
          continue;
        }
        try {
          const parsed = JSON.parse(str);
          if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
            errors[errKey] = "Must be a valid JSON object (e.g. {...}).";
            continue;
          }
          payload[field.name] = parsed;
        } catch {
          errors[errKey] = "Invalid JSON syntax.";
        }
      }
      continue;
    }
  }

  return { payload, errors };
}

interface SchemaFormProps {
  type: any;
  initialData?: Record<string, any>;
  submitLabel?: string;
  onSubmit: (data: Record<string, any>) => Promise<void>;
  onCancel?: () => void;
}

export function SchemaForm({
  type,
  initialData = {},
  submitLabel = "Save",
  onSubmit,
  onCancel,
}: SchemaFormProps) {
  const fields = useMemo(() => normalizeSchemaFields(type?.fields), [type?.fields]);

  const [values, setValues] = useState<Record<string, any>>(() =>
    initValuesForFields(fields, initialData),
  );
  const [fieldErrors, setFieldErrors] = useState<Record<string, string>>({});
  const [arrayDrafts, setArrayDrafts] = useState<Record<string, string>>({});
  const [refOptions, setRefOptions] = useState<Record<string, Array<{ path: string; label: string }>>>({});
  const [busy, setBusy] = useState(false);
  const [submitError, setSubmitError] = useState("");

  // Re-initialize form when collection schema changes
  useEffect(() => {
    setValues(initValuesForFields(fields, initialData));
    setFieldErrors({});
    setSubmitError("");
    setArrayDrafts({});
  }, [type?.name]);

  // Preload target records for any `reference` fields (including nested object fields)
  useEffect(() => {
    const targets = new Set<string>();
    const collect = (list: SchemaFieldDef[]) => {
      for (const f of list) {
        if (f.kind === "reference" && f.collection) targets.add(f.collection);
        if (f.kind === "array" && f.of?.kind === "reference" && f.of?.collection) {
          targets.add(String(f.of.collection));
        }
        if (f.kind === "object" && f.fields) collect(f.fields);
      }
    };
    collect(fields);
    if (targets.size === 0) return;

    let active = true;
    Promise.all(
      [...targets].map(async (coll) => {
        const res = await api<{ results?: any[] }>(
          "GET",
          `${wildcardListPath(coll)}?max_page_size=50`,
        ).catch(() => ({ results: [] }));
        const opts = (res.results || [])
          .filter((r) => r?.path)
          .map((r) => ({
            path: String(r.path),
            label: String(r.title || r.name || r.display_name || r.email || r.id || r.path),
          }));
        return [coll, opts] as const;
      }),
    ).then((entries) => {
      if (active) setRefOptions(Object.fromEntries(entries));
    });
    return () => {
      active = false;
    };
  }, [fields]);

  const clearError = (errKey: string) => {
    setFieldErrors((prev) => {
      if (!prev[errKey]) return prev;
      const next = { ...prev };
      delete next[errKey];
      return next;
    });
  };

  const handleSubmit = async (e: FormEvent) => {
    e.preventDefault();
    setSubmitError("");
    const { payload, errors } = validateAndBuildPayload(fields, values);
    setFieldErrors(errors);
    if (Object.keys(errors).length > 0) {
      const firstKey = Object.keys(errors)[0];
      const firstEl = document.getElementById(`schema-field-${firstKey}`);
      firstEl?.focus();
      return;
    }

    setBusy(true);
    try {
      await onSubmit(payload);
    } catch (err: any) {
      setSubmitError(err?.message || String(err));
    } finally {
      setBusy(false);
    }
  };

  const renderField = (
    field: SchemaFieldDef,
    currentVal: any,
    setVal: (next: any) => void,
    errKey: string,
  ) => {
    const id = `schema-field-${errKey}`;
    const descId = `${id}-desc`;
    const errId = `${id}-err`;
    const err = fieldErrors[errKey];
    const hasError = Boolean(err);
    const describedBy = [field.description ? descId : null, hasError ? errId : null]
      .filter(Boolean)
      .join(" ") || undefined;

    const labelRow = (
      <div className="flex items-center justify-between gap-2">
        <FieldLabel htmlFor={id} className="text-xs font-medium capitalize">
          <span>{words(field.name)}</span>
          {field.required && <span className="text-destructive" aria-hidden="true">*</span>}
        </FieldLabel>
        <Badge variant="outline" className="h-5 px-1.5 font-mono text-[10px] font-normal text-muted-foreground">
          {formatTypeBadge(field)}
        </Badge>
      </div>
    );

    if (field.kind === "bool") {
      return (
        <Field
          key={errKey}
          orientation="horizontal"
          data-invalid={hasError || undefined}
          className="justify-between rounded-md border border-border px-3 py-2.5"
        >
          <div className="flex flex-col gap-0.5">
            <FieldLabel htmlFor={id} className="text-xs font-medium capitalize">
              {words(field.name)}
            </FieldLabel>
            {field.description && (
              <FieldDescription id={descId} className="text-xs">
                {field.description}
              </FieldDescription>
            )}
          </div>
          <Switch
            id={id}
            checked={Boolean(currentVal)}
            onCheckedChange={(checked) => {
              setVal(Boolean(checked));
              clearError(errKey);
            }}
          />
        </Field>
      );
    }

    if (field.kind === "enum" && field.values && field.values.length > 0) {
      const sentinel = "__none__";
      const val = currentVal ? String(currentVal) : sentinel;
      return (
        <Field key={errKey} data-invalid={hasError || undefined} className="gap-1.5">
          {labelRow}
          <Select
            value={val}
            onValueChange={(next) => {
              setVal(next === sentinel ? "" : next);
              clearError(errKey);
            }}
          >
            <SelectTrigger id={id} className="w-full" aria-invalid={hasError || undefined} aria-describedby={describedBy}>
              <SelectValue placeholder={`Select ${words(field.name)}…`} />
            </SelectTrigger>
            <SelectContent>
              <SelectGroup>
                {!field.required && <SelectItem value={sentinel}>None</SelectItem>}
                {field.values.map((opt) => (
                  <SelectItem key={opt} value={opt}>
                    {opt}
                  </SelectItem>
                ))}
              </SelectGroup>
            </SelectContent>
          </Select>
          {field.description && (
            <FieldDescription id={descId} className="text-xs">
              {field.description}
            </FieldDescription>
          )}
          {hasError && <FieldError id={errId} className="text-xs">{err}</FieldError>}
        </Field>
      );
    }

    if (field.kind === "money") {
      const moneyObj = currentVal || { amount: "", currency_code: "USD" };
      return (
        <Field key={errKey} data-invalid={hasError || undefined} className="gap-1.5">
          {labelRow}
          <div className="flex gap-2">
            <Input
              id={id}
              type="number"
              step="0.01"
              inputMode="decimal"
              placeholder="0.00"
              aria-invalid={hasError || undefined}
              aria-describedby={describedBy}
              value={moneyObj.amount ?? ""}
              onChange={(e) => {
                setVal({ ...moneyObj, amount: e.target.value });
                clearError(errKey);
              }}
              className="flex-1 font-mono"
            />
            <Input
              aria-label={`${words(field.name)} currency code`}
              maxLength={3}
              placeholder="USD"
              value={moneyObj.currency_code ?? "USD"}
              onChange={(e) => {
                setVal({ ...moneyObj, currency_code: e.target.value.toUpperCase() });
                clearError(errKey);
              }}
              className="w-24 font-mono uppercase"
            />
          </div>
          {field.description && (
            <FieldDescription id={descId} className="text-xs">
              {field.description}
            </FieldDescription>
          )}
          {hasError && <FieldError id={errId} className="text-xs">{err}</FieldError>}
        </Field>
      );
    }

    if (field.kind === "timestamp") {
      return (
        <Field key={errKey} data-invalid={hasError || undefined} className="gap-1.5">
          {labelRow}
          <div className="flex gap-2">
            <Input
              id={id}
              type="datetime-local"
              aria-invalid={hasError || undefined}
              aria-describedby={describedBy}
              value={currentVal ?? ""}
              onChange={(e) => {
                setVal(e.target.value);
                clearError(errKey);
              }}
              className="flex-1 font-mono text-xs"
            />
            <Button
              type="button"
              variant="outline"
              size="sm"
              className="h-9 shrink-0 text-xs"
              onClick={() => {
                setVal(toDatetimeLocal(new Date().toISOString()));
                clearError(errKey);
              }}
            >
              Now
            </Button>
          </div>
          {field.description && (
            <FieldDescription id={descId} className="text-xs">
              {field.description}
            </FieldDescription>
          )}
          {hasError && <FieldError id={errId} className="text-xs">{err}</FieldError>}
        </Field>
      );
    }

    if (field.kind === "reference") {
      const target = field.collection || "";
      const options = target ? refOptions[target] || [] : [];
      const sentinel = "__none__";
      const val = typeof currentVal === "string" ? currentVal : "";
      const inOptions = options.some((o) => o.path === val);

      return (
        <Field key={errKey} data-invalid={hasError || undefined} className="gap-1.5">
          {labelRow}
          {options.length > 0 && (inOptions || !val) ? (
            <Select
              value={val || sentinel}
              onValueChange={(next) => {
                setVal(next === sentinel ? "" : next);
                clearError(errKey);
              }}
            >
              <SelectTrigger id={id} className="w-full font-mono text-xs" aria-invalid={hasError || undefined} aria-describedby={describedBy}>
                <SelectValue placeholder={target ? `Select ${target}…` : "Select reference…"} />
              </SelectTrigger>
              <SelectContent>
                <SelectGroup>
                  {!field.required && (
                    <SelectItem value={sentinel} className="font-sans text-xs">
                      None
                    </SelectItem>
                  )}
                  {options.map((opt) => (
                    <SelectItem key={opt.path} value={opt.path} className="font-mono text-xs">
                      {opt.path}
                      {opt.label && opt.label !== opt.path ? ` (${opt.label})` : ""}
                    </SelectItem>
                  ))}
                </SelectGroup>
              </SelectContent>
            </Select>
          ) : (
            <Input
              id={id}
              value={val}
              placeholder={target ? referenceExample(target) : "collection/<id>"}
              autoCorrect="off"
              autoCapitalize="none"
              spellCheck={false}
              aria-invalid={hasError || undefined}
              aria-describedby={describedBy}
              onChange={(e) => {
                setVal(e.target.value);
                clearError(errKey);
              }}
              className="font-mono text-xs"
            />
          )}
          {field.description && (
            <FieldDescription id={descId} className="text-xs">
              {field.description}
            </FieldDescription>
          )}
          {hasError && <FieldError id={errId} className="text-xs">{err}</FieldError>}
        </Field>
      );
    }

    if (field.kind === "array") {
      const innerKind = field.of?.kind;
      if (
        innerKind === "string" ||
        innerKind === "enum" ||
        innerKind === "number" ||
        innerKind === "integer" ||
        innerKind === "reference"
      ) {
        const items: string[] = Array.isArray(currentVal) ? currentVal : [];
        const draft = arrayDrafts[errKey] || "";
        const addItem = (itemVal?: string) => {
          const nextItem = (itemVal ?? draft).trim();
          if (!nextItem) return;
          setVal([...items, nextItem]);
          setArrayDrafts((prev) => ({ ...prev, [errKey]: "" }));
          clearError(errKey);
        };

        return (
          <Field key={errKey} data-invalid={hasError || undefined} className="gap-1.5">
            {labelRow}
            <div className="flex flex-col gap-2 rounded-md border border-border p-2.5">
              {items.length > 0 && (
                <div className="flex flex-wrap gap-1.5">
                  {items.map((item, idx) => (
                    <Badge
                      key={`${item}-${idx}`}
                      variant="secondary"
                      className="gap-1 py-0.5 pr-1 pl-2 font-mono text-xs font-normal"
                    >
                      <span>{item}</span>
                      <button
                        type="button"
                        aria-label={`Remove ${item}`}
                        onClick={() => {
                          setVal(items.filter((_, i) => i !== idx));
                          clearError(errKey);
                        }}
                        className="rounded p-0.5 text-muted-foreground hover:bg-background hover:text-foreground"
                      >
                        <X className="size-3" />
                      </button>
                    </Badge>
                  ))}
                </div>
              )}

              {innerKind === "enum" && Array.isArray(field.of?.values) ? (
                <Select value="" onValueChange={(v) => addItem(v)}>
                  <SelectTrigger id={id} size="sm" className="w-full text-xs">
                    <SelectValue placeholder="Add value…" />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectGroup>
                      {field.of.values.map((opt: string) => (
                        <SelectItem key={opt} value={opt}>
                          {opt}
                        </SelectItem>
                      ))}
                    </SelectGroup>
                  </SelectContent>
                </Select>
              ) : (
                <div className="flex gap-1.5">
                  <Input
                    id={id}
                    type={innerKind === "number" || innerKind === "integer" ? "number" : "text"}
                    step={innerKind === "integer" ? "1" : innerKind === "number" ? "any" : undefined}
                    value={draft}
                    placeholder={
                      innerKind === "reference" && field.of?.collection
                        ? referenceExample(String(field.of.collection))
                        : `Add ${innerKind} item…`
                    }
                    aria-invalid={hasError || undefined}
                    aria-describedby={describedBy}
                    onChange={(e) => setArrayDrafts((prev) => ({ ...prev, [errKey]: e.target.value }))}
                    onKeyDown={(e) => {
                      if (e.key === "Enter" && !e.nativeEvent.isComposing) {
                        e.preventDefault();
                        addItem();
                      }
                    }}
                    className="h-8 flex-1 text-xs"
                  />
                  <Button type="button" variant="outline" size="sm" className="h-8" onClick={() => addItem()}>
                    <Plus className="size-3.5" />
                    Add
                  </Button>
                </div>
              )}
            </div>
            {field.description && (
              <FieldDescription id={descId} className="text-xs">
                {field.description}
              </FieldDescription>
            )}
            {hasError && <FieldError id={errId} className="text-xs">{err}</FieldError>}
          </Field>
        );
      }

      return (
        <Field key={errKey} data-invalid={hasError || undefined} className="gap-1.5">
          {labelRow}
          <Textarea
            id={id}
            rows={4}
            value={currentVal ?? ""}
            placeholder='["item"]'
            aria-invalid={hasError || undefined}
            aria-describedby={describedBy}
            onChange={(e) => {
              setVal(e.target.value);
              clearError(errKey);
            }}
            className="font-mono text-xs"
          />
          {field.description && (
            <FieldDescription id={descId} className="text-xs">
              {field.description}
            </FieldDescription>
          )}
          {hasError && <FieldError id={errId} className="text-xs">{err}</FieldError>}
        </Field>
      );
    }

    if (field.kind === "object") {
      if (field.fields && field.fields.length > 0) {
        const objVal = currentVal && typeof currentVal === "object" ? currentVal : {};
        return (
          <Field key={errKey} data-invalid={hasError || undefined} className="gap-2">
            {labelRow}
            {field.description && (
              <FieldDescription id={descId} className="text-xs">
                {field.description}
              </FieldDescription>
            )}
            <div className="flex flex-col gap-3 rounded-md border border-border bg-muted/20 p-3">
              {field.fields.map((sub) =>
                renderField(
                  sub,
                  objVal[sub.name],
                  (nextSub) => setVal({ ...objVal, [sub.name]: nextSub }),
                  `${errKey}.${sub.name}`,
                ),
              )}
            </div>
            {hasError && <FieldError id={errId} className="text-xs">{err}</FieldError>}
          </Field>
        );
      }

      return (
        <Field key={errKey} data-invalid={hasError || undefined} className="gap-1.5">
          {labelRow}
          <Textarea
            id={id}
            rows={4}
            value={currentVal ?? ""}
            placeholder='{"key": "value"}'
            aria-invalid={hasError || undefined}
            aria-describedby={describedBy}
            onChange={(e) => {
              setVal(e.target.value);
              clearError(errKey);
            }}
            className="font-mono text-xs"
          />
          {field.description && (
            <FieldDescription id={descId} className="text-xs">
              {field.description}
            </FieldDescription>
          )}
          {hasError && <FieldError id={errId} className="text-xs">{err}</FieldError>}
        </Field>
      );
    }

    const isMultilineString =
      field.kind === "string" &&
      /(?:^|_)(?:body|content|description|notes|summary|bio|markdown|details)$/.test(field.name);

    return (
      <Field key={errKey} data-invalid={hasError || undefined} className="gap-1.5">
        {labelRow}
        {isMultilineString ? (
          <Textarea
            id={id}
            rows={3}
            value={currentVal ?? ""}
            aria-invalid={hasError || undefined}
            aria-describedby={describedBy}
            onChange={(e) => {
              setVal(e.target.value);
              clearError(errKey);
            }}
          />
        ) : (
          <Input
            id={id}
            type={field.kind === "number" || field.kind === "integer" ? "number" : "text"}
            step={field.kind === "integer" ? "1" : field.kind === "number" ? "any" : undefined}
            inputMode={
              field.kind === "integer" ? "numeric" : field.kind === "number" ? "decimal" : undefined
            }
            value={currentVal ?? ""}
            aria-invalid={hasError || undefined}
            aria-describedby={describedBy}
            onChange={(e) => {
              setVal(e.target.value);
              clearError(errKey);
            }}
          />
        )}
        {field.description && (
          <FieldDescription id={descId} className="text-xs">
            {field.description}
          </FieldDescription>
        )}
        {hasError && <FieldError id={errId} className="text-xs">{err}</FieldError>}
      </Field>
    );
  };

  if (fields.length === 0) {
    return (
      <p className="text-sm text-muted-foreground">
        This collection has no declared fields yet.
      </p>
    );
  }

  return (
    <form onSubmit={handleSubmit} noValidate className="flex flex-col gap-5">
      <FieldGroup className="gap-4">
        {fields.map((field) =>
          renderField(
            field,
            values[field.name],
            (nextVal) => setValues((prev) => ({ ...prev, [field.name]: nextVal })),
            field.name,
          ),
        )}
      </FieldGroup>

      {submitError && (
        <Alert variant="destructive">
          <AlertDescription>{submitError}</AlertDescription>
        </Alert>
      )}

      <div className="flex items-center justify-end gap-2 border-t border-border pt-4">
        {onCancel && (
          <Button type="button" variant="outline" onClick={onCancel}>
            Cancel
          </Button>
        )}
        <Button type="submit" disabled={busy}>
          {busy ? "Saving…" : submitLabel}
        </Button>
      </div>
    </form>
  );
}
