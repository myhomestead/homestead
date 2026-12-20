import { api } from "./api";

const b64 = {
  decode(s: string): Uint8Array<ArrayBuffer> {
    const pad = "=".repeat((4 - (s.length % 4)) % 4);
    const bin = atob(s.replace(/-/g, "+").replace(/_/g, "/") + pad);
    const buf = new ArrayBuffer(bin.length);
    const out = new Uint8Array(buf);
    for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
    return out;
  },
  encode(buf: ArrayBuffer | ArrayBufferView): string {
    const bytes = buf instanceof ArrayBuffer ? new Uint8Array(buf) : new Uint8Array(buf.buffer, buf.byteOffset, buf.byteLength);
    let bin = "";
    for (let i = 0; i < bytes.length; i++) bin += String.fromCharCode(bytes[i]);
    return btoa(bin).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
  },
};

export function deviceName(): string {
  const ua = navigator.userAgent;
  const os = /Mac/.test(ua)
    ? "Mac"
    : /Windows/.test(ua)
      ? "Windows"
      : /iPhone|iPad/.test(ua)
        ? "iPhone or iPad"
        : /Android/.test(ua)
          ? "Android"
          : "Linux";
  const browser = /Edg\//.test(ua)
    ? "Edge"
    : /Chrome\//.test(ua)
      ? "Chrome"
      : /Firefox\//.test(ua)
        ? "Firefox"
        : /Safari\//.test(ua)
          ? "Safari"
          : "Browser";
  return `${browser} on ${os}`;
}

export async function registerPasskey(principal?: string) {
  if (!window.PublicKeyCredential) throw new Error("This browser can't make passkeys.");
  const startBody = principal ? { principal } : {};
  const start = await api<any>("POST", "auth/passkeys:startRegistration", startBody);
  const pk = start.options.publicKey;
  pk.challenge = b64.decode(pk.challenge);
  pk.user.id = b64.decode(pk.user.id);
  for (const c of pk.excludeCredentials || []) c.id = b64.decode(c.id);
  const cred = (await navigator.credentials.create({ publicKey: pk })) as PublicKeyCredential | null;
  if (!cred) throw new Error("Passkey creation was cancelled.");
  const resp = cred.response as AuthenticatorAttestationResponse;
  return api<any>("POST", "auth/passkeys:finishRegistration", {
    ...(principal ? { principal } : {}),
    ceremony_id: start.ceremony_id,
    display_name: deviceName(),
    credential: {
      id: cred.id,
      rawId: b64.encode(cred.rawId),
      type: cred.type,
      extensions: {},
      response: {
        attestationObject: b64.encode(resp.attestationObject),
        clientDataJSON: b64.encode(resp.clientDataJSON),
      },
    },
  });
}

export async function passkeySignIn(principal?: string) {
  if (!window.PublicKeyCredential) throw new Error("This browser can't use passkeys.");
  const normalized = principal?.trim()
    ? principal.includes("/")
      ? principal.trim()
      : `users/${principal.trim()}`
    : undefined;
  const startBody = normalized ? { principal: normalized } : {};
  const start = await api<any>("POST", "sessions:startPasskeySignIn", startBody);
  const pk = start.options.publicKey;
  pk.challenge = b64.decode(pk.challenge);
  for (const c of pk.allowCredentials || []) c.id = b64.decode(c.id);
  const cred = (await navigator.credentials.get({ publicKey: pk })) as PublicKeyCredential | null;
  if (!cred) throw new Error("Passkey sign-in was cancelled.");
  const resp = cred.response as AuthenticatorAssertionResponse;
  return api<any>("POST", "sessions:finishPasskeySignIn", {
    ceremony_id: start.ceremony_id,
    device_name: deviceName(),
    set_cookie: true,
    credential: {
      id: cred.id,
      rawId: b64.encode(cred.rawId),
      type: cred.type,
      extensions: {},
      response: {
        authenticatorData: b64.encode(resp.authenticatorData),
        clientDataJSON: b64.encode(resp.clientDataJSON),
        signature: b64.encode(resp.signature),
        userHandle: resp.userHandle ? b64.encode(resp.userHandle) : null,
      },
    },
  });
}

export async function passkeyStepUp() {
  if (!window.PublicKeyCredential) throw new Error("This browser can't use passkeys.");
  const start = await api<any>("POST", "sessions:startStepUp", {});
  const pk = start.options.publicKey;
  pk.challenge = b64.decode(pk.challenge);
  for (const c of pk.allowCredentials || []) c.id = b64.decode(c.id);
  const cred = (await navigator.credentials.get({ publicKey: pk })) as PublicKeyCredential | null;
  if (!cred) throw new Error("Passkey verification was cancelled.");
  const resp = cred.response as AuthenticatorAssertionResponse;
  return api<any>("POST", "sessions:finishStepUp", {
    ceremony_id: start.ceremony_id,
    credential: {
      id: cred.id,
      rawId: b64.encode(cred.rawId),
      type: cred.type,
      extensions: {},
      response: {
        authenticatorData: b64.encode(resp.authenticatorData),
        clientDataJSON: b64.encode(resp.clientDataJSON),
        signature: b64.encode(resp.signature),
        userHandle: resp.userHandle ? b64.encode(resp.userHandle) : null,
      },
    },
  });
}
