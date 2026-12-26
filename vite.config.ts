import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
  },
  build: {
    target: ["es2022", "safari15"],
    minify: "esbuild",
    sourcemap: false,
    rollupOptions: {
      output: {
        // Keep the shared dynamic-import helper out of the lazy editor bundle.
        onlyExplicitManualChunks: true,
        manualChunks(id) {
          if (id.includes("node_modules/monaco-editor")) {
            return "monaco-core";
          }
          if (id.includes("node_modules/react") || id.includes("node_modules/lucide-react")) {
            return "vendor-react";
          }
          return undefined;
        },
      },
    },
  },
});
