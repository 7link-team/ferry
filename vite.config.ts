import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";
import { fileURLToPath } from "node:url";

export default defineConfig({
  plugins: [react(), tailwindcss()],
  resolve: { alias: {
    "@": fileURLToPath(new URL("./src", import.meta.url)),
    // pdf.js requires its Node canvas only outside browsers; keep the native binary out of the bundle.
    "@napi-rs/canvas": fileURLToPath(new URL("./src/features/files/node-canvas-stub.ts", import.meta.url)),
  } },
  // Discovering the YAML worker after the editor opens triggers a dependency
  // optimization reload, losing the active editor and pending diagnostics.
  optimizeDeps: { entries: ["index.html"], include: ["monaco-yaml/yaml.worker.js", "@monaco-editor/react", "monaco-editor", "monaco-yaml", "@wangeditor-next/editor", "react-markdown", "remark-gfm"] },
  server: { proxy: { "/api": {
    target: process.env.FERRY_DEV_API_TARGET || "http://127.0.0.1:4290",
    ws: true,
    configure(proxy) {
      proxy.on("proxyReq", (proxyReq, request) => {
        if (request.headers.host) proxyReq.setHeader("host", request.headers.host);
      });
    },
  } } },
  build: {
    outDir: "dist",
    emptyOutDir: true,
    rollupOptions: {
      output: {
        manualChunks(id) {
          if (id.includes("/node_modules/@xterm/")) return "xterm";
          if (/\/node_modules\/(react|react-dom|scheduler)\//.test(id)) return "react";
          if (id.includes("/node_modules/@radix-ui/") || id.includes("/node_modules/radix-ui/")) return "radix";
        },
      },
    },
  },
  test: { environment: "jsdom", include: ["src/**/*.test.{ts,tsx}"] },
});
