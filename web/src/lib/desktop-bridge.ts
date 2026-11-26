/**
 * Optional bridge exposed when the unified Web Setup Wizard is hosted inside
 * the native macOS desktop app's WKWebView (`desktop-macos`).
 *
 * In a normal browser, `isDesktopWrapper()` returns `false` and all helpers
 * gracefully no-op or fall back to standard web APIs.
 */

export interface DesktopInitialState {
  platform: "macos";
  launchAtLogin: boolean;
  defaultAdminName?: string;
  pendingRestoreName?: string;
  initialStep?: "welcome" | "apps" | "assistant" | "phone" | "backups";
}

interface PendingRequest {
  resolve: (value: any) => void;
  reject: (err: Error) => void;
}

declare global {
  interface Window {
    __homesteadDesktopInfo?: DesktopInitialState;
    __homesteadDesktopResolve?: (id: string, value: any, error?: string | null) => void;
    webkit?: {
      messageHandlers?: {
        homesteadDesktop?: {
          postMessage: (msg: { id: string; action: string; payload?: Record<string, any> }) => void;
        };
      };
    };
  }
}

const pending = new Map<string, PendingRequest>();
let nextId = 1;

function ensureResolverInstalled() {
  if (typeof window === "undefined") return;
  if (!window.__homesteadDesktopResolve) {
    window.__homesteadDesktopResolve = (id: string, value: any, error?: string | null) => {
      const entry = pending.get(id);
      if (!entry) return;
      pending.delete(id);
      if (error) {
        entry.reject(new Error(error));
      } else {
        entry.resolve(value);
      }
    };
  }
}

export function isDesktopWrapper(): boolean {
  return Boolean(
    typeof window !== "undefined" &&
      window.webkit?.messageHandlers?.homesteadDesktop,
  );
}

export function getDesktopInitialState(): DesktopInitialState | null {
  if (typeof window === "undefined") return null;
  return window.__homesteadDesktopInfo || null;
}

function invokeDesktop<T = any>(action: string, payload?: Record<string, any>): Promise<T> {
  ensureResolverInstalled();
  const handler = window.webkit?.messageHandlers?.homesteadDesktop;
  if (!handler) {
    return Promise.reject(new Error("Desktop bridge unavailable"));
  }
  const id = `req_${nextId++}`;
  return new Promise<T>((resolve, reject) => {
    pending.set(id, { resolve, reject });
    try {
      handler.postMessage({ id, action, payload: payload || {} });
    } catch (err: any) {
      pending.delete(id);
      reject(err instanceof Error ? err : new Error(String(err)));
    }
  });
}

export const desktopBridge = {
  isDesktop: isDesktopWrapper,
  initialState: getDesktopInitialState,

  async chooseBackupFolder(): Promise<string | null> {
    if (!isDesktopWrapper()) return null;
    const res = await invokeDesktop<{ path?: string | null }>("chooseBackupFolder");
    return res?.path || null;
  },

  async setLaunchAtLogin(enabled: boolean): Promise<boolean> {
    if (!isDesktopWrapper()) return false;
    const res = await invokeDesktop<{ enabled?: boolean }>("setLaunchAtLogin", { enabled });
    return Boolean(res?.enabled);
  },

  async shareUrl(url: string): Promise<boolean> {
    if (!isDesktopWrapper()) return false;
    await invokeDesktop("shareUrl", { url });
    return true;
  },

  async saveRecoveryPdf(key: string): Promise<boolean> {
    if (!isDesktopWrapper()) return false;
    await invokeDesktop("saveRecoveryPdf", { key });
    return true;
  },

  async printRecoveryKey(key: string): Promise<boolean> {
    if (!isDesktopWrapper()) return false;
    await invokeDesktop("printRecoveryKey", { key });
    return true;
  },

  async finishSetup(openConsole = true): Promise<void> {
    if (!isDesktopWrapper()) return;
    await invokeDesktop("finishSetup", { openConsole });
  },

  async closeSetupWindow(): Promise<void> {
    if (!isDesktopWrapper()) return;
    await invokeDesktop("closeSetupWindow");
  },

  async restorePendingBackup(setupCode: string, recoveryKey: string): Promise<void> {
    if (!isDesktopWrapper()) {
      throw new Error("Desktop bridge unavailable");
    }
    await invokeDesktop("restorePendingBackup", { setupCode, recoveryKey });
  },

  async openExternal(url: string): Promise<void> {
    if (!isDesktopWrapper()) {
      window.open(url, "_blank", "noopener,noreferrer");
      return;
    }
    await invokeDesktop("openExternal", { url });
  },

  async notifyStateChanged(): Promise<void> {
    if (!isDesktopWrapper()) return;
    await invokeDesktop("notifyStateChanged").catch(() => {});
  },
};
