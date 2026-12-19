import path from "node:path";
import fs from "node:fs";
import { defineConfig, type Plugin } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

const CONSOLE_INDEX_HTML = `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <meta name="theme-color" content="#2f6f4e">
  <meta name="apple-mobile-web-app-capable" content="yes">
  <meta name="apple-mobile-web-app-status-bar-style" content="default">
  <title>Your Homestead</title>
  <link rel="manifest" href="/manifest.webmanifest">
  <link rel="icon" href="/icon.svg" type="image/svg+xml">
  <link rel="apple-touch-icon" href="/apple-touch-icon.png">
  <link rel="stylesheet" href="/console/style.css">
</head>
<body>
  <div id="root"></div>
  <script type="module" src="/console/app.js"></script>
</body>
</html>
`;

function emitConsoleHtml(): Plugin {
  return {
    name: "homestead-emit-console-html",
    closeBundle() {
      const outDir = path.resolve(__dirname, "../crates/homebase-server/console");
      fs.writeFileSync(path.join(outDir, "index.html"), CONSOLE_INDEX_HTML, "utf8");
    },
  };
}

export default defineConfig({
  root: path.resolve(__dirname, "src/console"),
  plugins: [react(), tailwindcss(), emitConsoleHtml()],
  resolve: {
    alias: {
      "@": path.resolve(__dirname, "src"),
    },
  },
  define: {
    "process.env.NODE_ENV": JSON.stringify("production"),
  },
  build: {
    outDir: path.resolve(__dirname, "../crates/homebase-server/console"),
    emptyOutDir: false,
    cssCodeSplit: false,
    sourcemap: false,
    rollupOptions: {
      input: path.resolve(__dirname, "src/console/main.tsx"),
      output: {
        format: "es",
        inlineDynamicImports: true,
        entryFileNames: "app.js",
        assetFileNames: (assetInfo) => {
          if (assetInfo.names?.some((n) => n.endsWith(".css")) || assetInfo.name?.endsWith(".css")) {
            return "style.css";
          }
          return "assets/[name][extname]";
        },
      },
    },
  },
  server: {
    port: 5173,
    proxy: {
      "/v1": "http://127.0.0.1:8787",
      "/console/art": "http://127.0.0.1:8787",
      "/manifest.webmanifest": "http://127.0.0.1:8787",
      "/icon.svg": "http://127.0.0.1:8787",
      "/apple-touch-icon.png": "http://127.0.0.1:8787",
    },
  },
});
