import { useState, type FormEvent } from "react";
import { formatKind, toDatetimeLocal, words } from "@/lib/format";
import { Input } from "@/components/ui/input";
import { Textarea } from "@/components/ui/textarea";
import { Label } from "@/components/ui/label";
import { Checkbox } from "@/components/ui/checkbox";
import { Button } from "@/components/ui/button";
import { Alert, AlertDescription } from "@/components/ui/alert";
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";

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
  const fields: Record<string, any> = type?.fields || {};
  const fieldNames = Object.keys(fields);

  const [values, setValues] = useState<Record<string, any>>(() => {
    const init: Record<string, any> = {};
    for (const key of fieldNames) {
      const spec = fields[key] || {};
      const v = initialData[key];
      if (spec.kind === "bool") {
        init[key] = Boolean(v);
      } else if (spec.kind === "money") {
        init[key] = {
          amount: v && typeof v.amount_minor === "number" ? (v.amount_minor / 100).toFixed(2) : "",
          currency: (v && v.currency) || "USD",
        };
      } else if (spec.kind === "timestamp") {
        init[key] = toDatetimeLocal(v);
      } else if (spec.kind === "array" || spec.kind === "object") {
        init[key] = v !== undefined && v !== null ? JSON.stringify(v, null, 2) : "";
      } else {
        init[key] = v !== undefined && v !== null ? String(v) : "";
      }
    }
    return init;
  });

  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  const handleSubmit = async (e: FormEvent) => {
    e.preventDefault();
    setError("");
    const payload: Record<string, any> = {};

    try {
      for (const key of fieldNames) {
        const spec = fields[key] || {};
        const raw = values[key];
        if (spec.kind === "bool") {
          payload[key] = Boolean(raw);
        } else if (spec.kind === "number") {
          if (raw === "" || raw === null || raw === undefined) continue;
          const n = Number(raw);
          if (Number.isNaN(n)) throw new Error(`${words(key)} must be a number.`);
          payload[key] = n;
        } else if (spec.kind === "money") {
          if (!raw?.amount) continue;
          const n = Number(raw.amount);
          if (Number.isNaN(n)) throw new Error(`${words(key)} amount must be a number.`);
          payload[key] = {
            amount_minor: Math.round(n * 100),
            currency: (raw.currency || "USD").toUpperCase(),
          };
        } else if (spec.kind === "timestamp") {
          if (!raw) continue;
          const d = new Date(raw);
          if (Number.isNaN(d.getTime())) throw new Error(`${words(key)} must be a valid date/time.`);
          payload[key] = d.toISOString();
        } else if (spec.kind === "array" || spec.kind === "object") {
          if (!raw || !String(raw).trim()) continue;
          payload[key] = JSON.parse(String(raw));
        } else {
          if (raw === "" || raw === null || raw === undefined) continue;
          payload[key] = String(raw);
        }
      }
      setBusy(true);
      await onSubmit(payload);
    } catch (err: any) {
      setError(err?.message || String(err));
    } finally {
      setBusy(false);
    }
  };

  if (fieldNames.length === 0) {
    return (
      <p className="text-sm text-muted-foreground">
        This collection has no declared fields yet.
      </p>
    );
  }

  return (
    <form onSubmit={handleSubmit} className="space-y-4">
      {fieldNames.map((key) => {
        const spec = fields[key] || {};
        const req = Boolean(spec.required);
        const id = `schema-field-${key}`;

        if (spec.kind === "bool") {
          return (
            <div key={key} className="flex items-center gap-2.5 pt-1">
              <Checkbox
                id={id}
                checked={Boolean(values[key])}
                onCheckedChange={(checked) => setValues((v) => ({ ...v, [key]: Boolean(checked) }))}
              />
              <Label htmlFor={id} className="capitalize">
                {words(key)}
              </Label>
            </div>
          );
        }

        if (spec.kind === "enum" && Array.isArray(spec.values)) {
          const sentinel = "__none__";
          const currentVal = values[key] ? String(values[key]) : sentinel;
          return (
            <div key={key} className="flex flex-col gap-1.5">
              <Label htmlFor={id} className="capitalize">
                {words(key)}
                {req && <span className="ml-0.5 text-destructive">*</span>}
              </Label>
              <Select
                value={currentVal}
                onValueChange={(next) =>
                  setValues((v) => ({ ...v, [key]: next === sentinel ? "" : next }))
                }
              >
                <SelectTrigger id={id} className="w-full">
                  <SelectValue placeholder="Select value…" />
                </SelectTrigger>
                <SelectContent>
                  <SelectGroup>
                    {!req && <SelectItem value={sentinel}>—</SelectItem>}
                    {spec.values.map((opt: string) => (
                      <SelectItem key={opt} value={opt}>
                        {opt}
                      </SelectItem>
                    ))}
                  </SelectGroup>
                </SelectContent>
              </Select>
            </div>
          );
        }

        if (spec.kind === "money") {
          return (
            <div key={key} className="space-y-1.5">
              <Label htmlFor={id} className="capitalize">
                {words(key)}
                {req && <span className="ml-0.5 text-destructive">*</span>}
              </Label>
              <div className="flex gap-2">
                <Input
                  id={id}
                  type="number"
                  step="0.01"
                  placeholder="0.00"
                  required={req}
                  value={values[key]?.amount ?? ""}
                  onChange={(e) =>
                    setValues((v) => ({
                      ...v,
                      [key]: { ...(v[key] || { currency: "USD" }), amount: e.target.value },
                    }))
                  }
                  className="flex-1"
                />
                <Input
                  aria-label={`${words(key)} currency`}
                  value={values[key]?.currency ?? "USD"}
                  onChange={(e) =>
                    setValues((v) => ({
                      ...v,
                      [key]: { ...(v[key] || { amount: "" }), currency: e.target.value },
                    }))
                  }
                  className="w-24 uppercase font-mono"
                />
              </div>
            </div>
          );
        }

        if (spec.kind === "array" || spec.kind === "object") {
          return (
            <div key={key} className="space-y-1.5">
              <Label htmlFor={id} className="capitalize">
                {words(key)}
                <span className="ml-2 font-mono text-xs font-normal text-muted-foreground">
                  {formatKind(spec)}
                </span>
              </Label>
              <Textarea
                id={id}
                rows={4}
                required={req}
                value={values[key] ?? ""}
                onChange={(e) => setValues((v) => ({ ...v, [key]: e.target.value }))}
                placeholder={spec.kind === "array" ? '["item"]' : '{"key": "value"}'}
                className="font-mono text-xs"
              />
            </div>
          );
        }

        return (
          <div key={key} className="space-y-1.5">
            <Label htmlFor={id} className="capitalize">
              {words(key)}
              {req && <span className="ml-0.5 text-destructive">*</span>}
              {spec.kind === "reference" && spec.target && (
                <span className="ml-2 font-mono text-xs font-normal text-muted-foreground">
                  → {spec.target}
                </span>
              )}
            </Label>
            <Input
              id={id}
              type={spec.kind === "number" ? "number" : spec.kind === "timestamp" ? "datetime-local" : "text"}
              step={spec.kind === "number" ? "any" : undefined}
              required={req}
              value={values[key] ?? ""}
              onChange={(e) => setValues((v) => ({ ...v, [key]: e.target.value }))}
            />
          </div>
        );
      })}

      {error && (
        <Alert variant="destructive">
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      <div className="flex items-center gap-2 pt-2">
        <Button type="submit" disabled={busy}>
          {busy ? "Saving…" : submitLabel}
        </Button>
        {onCancel && (
          <Button type="button" variant="outline" onClick={onCancel}>
            Cancel
          </Button>
        )}
      </div>
    </form>
  );
}
