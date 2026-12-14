import { defineConfig } from "vite";
import { configDefaults } from "vitest/config";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";
import { gzipSync } from "node:zlib";
import { readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";

const mermaidBundle = /^assets\/(mermaid\.core|elk|cynefin)-/;

export default defineConfig({
  html: { cspNonce: "MH_DOCUMENT_NONCE" },
  plugins: [react(), tailwindcss(), {
    name: "precompress-web-assets",
    apply: "build",
    async writeBundle({ dir }, bundle) {
      if (!dir) return;
      const startup = new Set<string>();
      const scanStartup = (name: string) => {
        const chunk = bundle[name];
        if (chunk?.type !== "chunk" || startup.has(name)) return;
        startup.add(name);
        for (const dependency of chunk.imports) scanStartup(dependency);
      };
      for (const output of Object.values(bundle)) {
        if (output.type === "chunk" && output.isEntry) scanStartup(output.fileName);
      }
      // Vite finishes rewriting dynamic-import preload maps and CSS in generateBundle.
      for (const name of Object.keys(bundle)) {
        if (!/\.(js|css)$/.test(name)) continue;
        const file = join(dir, name);
        const source = await readFile(file);
        const output = bundle[name];
        if (output.type === "chunk" && source.length > 500_000
          && (startup.has(name) || !mermaidBundle.test(name))) {
          this.warn(`${name} exceeds the 500 kB JavaScript chunk budget.`);
        }
        if (source.length >= 4096) await writeFile(file + ".gz", gzipSync(source));
      }
    },
  }],
  build: {
    // Allow Mermaid's prebuilt lazy bundles while enforcing the normal limit on other chunks.
    chunkSizeWarningLimit: 1600,
    rollupOptions: {
      output: {
        onlyExplicitManualChunks: true,
        manualChunks(id) {
          if (id.endsWith("/src/components/common/HarnessLogo.tsx")) return "harness-logos";
          if (id.endsWith("/src/api/client.ts")) return "workspace-api";
          if (id.endsWith("/src/store/useAppStore.ts")) return "workspace-state";
          if (/\/node_modules\/(react|react-dom|scheduler)\//.test(id)) return "react";
          if (/\/node_modules\/lucide-react\//.test(id)) return "icons";
          // Keep the deferred editor bundles aligned with Monaco's module layers.
          const monacoPath = id.split("/node_modules/monaco-editor/esm/vs/")[1];
          if (!monacoPath || monacoPath.includes("?")) return;
          const [area, section, feature] = monacoPath.split("/");
          if (area === "base") {
            if (section !== "browser") return "monaco-base";
            if (feature === "ui" && !monacoPath.endsWith("/iconLabels.js")) return "monaco-ui";
            return "monaco-dom";
          }
          if (area === "platform") return "monaco-platform";
          if (area !== "editor") return;
          if (section === "contrib") return `monaco-${feature}`;
          if (section === "common") {
            if (["model", "tokens", "commands", "services", "languages", "cursorCommon.js"].includes(feature)) return "monaco-model";
            if (["cursor", "viewModel", "viewLayout"].includes(feature)) return "monaco-layout";
            return "monaco-editor-core";
          }
          if (section === "browser") {
            if (feature === "widget") return "monaco-widget";
            const viewSupport = /\/(domFontInfo|dynamicViewOverlay|renderingContext|viewLayer|viewPart)\.js$/;
            if (["viewParts", "gpu"].includes(feature) || viewSupport.test(monacoPath)) {
              return "monaco-view-parts";
            }
            return "monaco-view";
          }
        },
      },
    },
  },
  server: {
    port: 5173,
    proxy: {
      "/preview/": "http://127.0.0.1:4410",
      "/api": {
        target: "http://127.0.0.1:4410",
        ws: true
      }
    }
  },
  test: {
    environment: "jsdom",
    exclude: [...configDefaults.exclude, "e2e/**"],
    globals: true
  }
});
