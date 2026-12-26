import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "@/styles/homestead.css";
import { App } from "./App";

if ("serviceWorker" in navigator) {
  const swPath = window.location.pathname.startsWith("/_/") ? "/_/sw.js" : "/sw.js";
  navigator.serviceWorker.register(swPath).catch(() => {});
}

const rootEl = document.getElementById("root");
if (rootEl) {
  createRoot(rootEl).render(
    <StrictMode>
      <App />
    </StrictMode>,
  );
}
