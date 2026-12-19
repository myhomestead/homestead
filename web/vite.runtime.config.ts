import path from "node:path";
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

const TARGET = process.env.RUNTIME_TARGET || "ui";
const OUT_DIR = path.resolve(__dirname, "../crates/homebase-server/runtime");

const REACT_EXTERNALS = [
  "react",
  "react/jsx-runtime",
  "react/jsx-dev-runtime",
  "react-dom",
  "react-dom/client",
];

function mapReactExternal(id: string): string | null {
  if (REACT_EXTERNALS.includes(id)) return "/_homestead/react.js";
  return null;
}

export default defineConfig({
  plugins: [
    react(),
    tailwindcss(),
    {
      name: "homestead-runtime-externals",
      enforce: "pre",
      resolveId(source) {
        if (TARGET === "react") return null;
        const mapped = mapReactExternal(source);
        if (mapped) return { id: mapped, external: true };
        return null;
      },
    },
  ],
  resolve: {
    alias: {
      "@": path.resolve(__dirname, "src"),
    },
  },
  define: {
    "process.env.NODE_ENV": JSON.stringify("production"),
  },
  build: {
    outDir: OUT_DIR,
    emptyOutDir: false,
    cssCodeSplit: false,
    sourcemap: false,
    rollupOptions: {
      input: path.resolve(__dirname, `src/runtime/${TARGET}.ts`),
      preserveEntrySignatures: "exports-only",
      output: {
        format: "es",
        inlineDynamicImports: true,
        entryFileNames: `${TARGET}.js`,
        assetFileNames: (assetInfo) => {
          if (assetInfo.names?.some((n) => n.endsWith(".css")) || assetInfo.name?.endsWith(".css")) {
            return "ui-runtime.css";
          }
          return "assets/[name][extname]";
        },
      },
    },
  },
});
