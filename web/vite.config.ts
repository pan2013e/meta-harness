import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

export default defineConfig({
  plugins: [react(), tailwindcss()],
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
