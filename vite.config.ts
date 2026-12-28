import { createHash } from "node:crypto";
import { existsSync, readFileSync } from "node:fs";
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";
import { fileURLToPath } from "node:url";

const releaseConfig = new URL("./desktop/tauri.conf.json", import.meta.url);
const releaseRepository: unknown = existsSync(releaseConfig)
  ? JSON.parse(readFileSync(releaseConfig, "utf8"))?.plugins?.release?.repository
  : undefined;
const feedbackUrl = typeof releaseRepository === "string" &&
  /^[A-Za-z0-9-]+\/[A-Za-z0-9_.-]+$/.exec(releaseRepository)?.[0] === releaseRepository &&
  ![".", ".."].includes(releaseRepository.split("/")[1]!)
  ? `https://github.com/${releaseRepository}/issues/new`
  : "";

export default defineConfig({
  define: { __CLIENT_UPDATE_FEEDBACK_URL__: JSON.stringify(feedbackUrl) },
  plugins: [react(), tailwindcss(), {
    name: "client-build",
    apply: "build",
    enforce: "post",
    generateBundle: {
      order: "post",
      handler(_, bundle) {
        const index = bundle["index.html"];
        if (index?.type !== "asset") this.error("Missing index.html");
        const hash = createHash("sha256");
        for (const path of Object.keys(bundle).filter(path => /\.(?:js|css)$/.test(path)).sort()) {
          const file = bundle[path]!;
          for (const bytes of [Buffer.from(path), Buffer.from(file.type === "chunk" ? file.code : file.source)]) {
            const length = Buffer.alloc(8);
            length.writeBigUInt64BE(BigInt(bytes.length));
            hash.update(length).update(bytes);
          }
        }
        const { version } = JSON.parse(readFileSync(new URL("./package.json", import.meta.url), "utf8"));
        if (!/^[a-zA-Z0-9.+-]+$/.test(version)) this.error("Invalid package version");
        const meta = `<meta name="client-version" content="${version}">\n    <meta name="client-build" content="${hash.digest("hex")}">`;
        index.source = Buffer.from(index.source).toString().replace("</head>", meta + "\n  </head>");
      },
    },
  }],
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
