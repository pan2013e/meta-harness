import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";
import { gzipSync } from "node:zlib";
import { readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";

export default defineConfig({
  html: { cspNonce: "MH_DOCUMENT_NONCE" },
  plugins: [react(), tailwindcss(), {
    name: "precompress-web-assets",
    apply: "build",
    async writeBundle({ dir }, bundle) {
      if (!dir) return;
      // Vite finishes rewriting dynamic-import preload maps and CSS in generateBundle.
      for (const name of Object.keys(bundle)) {
        if (!/\.(js|css)$/.test(name)) continue;
        const file = join(dir, name);
        const source = await readFile(file);
        if (source.length >= 4096) await writeFile(file + ".gz", gzipSync(source));
      }
    },
  }],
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
    globals: true
  }
});
