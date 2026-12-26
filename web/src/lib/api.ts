import { passkeyStepUp } from "./webauthn";

export interface ProblemDetails {
  title?: string;
  detail?: string;
  status?: number;
  type?: string;
  [key: string]: unknown;
}

export class ApiError extends Error {
  status: number;
  body: ProblemDetails | null;

  constructor(status: number, body: ProblemDetails | null) {
    super((body && (body.detail || body.title)) || `Request failed (${status})`);
    this.name = "ApiError";
    this.status = status;
    this.body = body;
  }
}

export async function api<T = any>(
  method: string,
  path: string,
  body?: unknown,
  headers: Record<string, string> = {},
  _retriedStepUp = false,
): Promise<T> {
  const reqHeaders: Record<string, string> = {
    "X-Homestead-Request": "1",
    "X-Homestead-Console": "1",
    ...headers,
  };
  const opts: RequestInit = {
    method,
    credentials: "same-origin",
    headers: reqHeaders,
  };
  if (body !== undefined) {
    reqHeaders["content-type"] = "application/json";
    opts.body = JSON.stringify(body);
  }
  const res = await fetch(`/v1/${path}`, opts);
  const text = await res.text();
  let data: any = null;
  if (text) {
    try {
      data = JSON.parse(text);
    } catch {
      data = { detail: text };
    }
  }
  if (!res.ok) {
    const detail = (data && (data.detail || data.title)) || "";
    if (
      res.status === 403 &&
      !_retriedStepUp &&
      String(detail).includes("step_up_required") &&
      path !== "sessions:startStepUp" &&
      path !== "sessions:finishStepUp" &&
      typeof window !== "undefined" &&
      "PublicKeyCredential" in window
    ) {
      await passkeyStepUp();
      return api<T>(method, path, body, headers, true);
    }
    throw new ApiError(res.status, data);
  }
  if (res.headers.get("etag") && data && typeof data === "object") {
    data.__etag = res.headers.get("etag");
  }
  return data as T;
}
