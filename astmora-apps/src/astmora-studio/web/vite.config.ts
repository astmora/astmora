import path from "node:path";
import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

export default defineConfig({
  base: "./",
  plugins: [react(), tailwindcss()],
  resolve: {
    alias: {
      "@": path.resolve(__dirname, "src"),
    },
  },
  build: {
    outDir: "dist",
    emptyOutDir: true,
    rollupOptions: {
      output: {
        manualChunks(id) {
          if (!id.includes("node_modules")) return undefined;
          if (
            id.includes("/react/") ||
            id.includes("/react-dom/") ||
            id.includes("/scheduler/")
          ) {
            return "vendor-react";
          }
          if (id.includes("lucide-react")) {
            return "vendor-icons";
          }
          if (id.includes("/recharts/") || id.includes("victory-vendor")) {
            return "vendor-recharts";
          }
          if (id.includes("@xyflow/")) {
            return "vendor-xyflow";
          }
          if (id.includes("@dnd-kit/")) {
            return "vendor-dnd";
          }
          if (id.includes("@tanstack/react-table")) {
            return "vendor-table";
          }
          return undefined;
        },
      },
    },
  },
  server: {
    port: 3741,
    proxy: {
      "/api": "http://127.0.0.1:3740",
      "/.well-known": "http://127.0.0.1:3740",
      "/ws": {
        target: "ws://127.0.0.1:3740",
        ws: true,
      },
    },
  },
});
