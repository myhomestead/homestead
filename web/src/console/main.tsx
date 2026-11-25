import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "@/styles/homestead.css";
import { App } from "./App";

if ("serviceWorker" in navigator) {
  navigator.serviceWorker.register("/sw.js").catch(() => {});
}

const rootEl = document.getElementById("root");
if (rootEl) {
  createRoot(rootEl).render(
    <StrictMode>
      <App />
    </StrictMode>,
  );
}
