import { defineConfig } from "vite";
import { svelte } from "@sveltejs/vite-plugin-svelte";

export default defineConfig(({ command, mode }) => ({
  // 假 agent 与假数据只进开发服务器和 `--mode mock` 测试构建，正式构建（Tauri 打包用）不带
  define: {
    __PW_DESKTOP_MOCK__: JSON.stringify(command === "serve" || mode === "mock")
  },
  plugins: [svelte()],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true
  },
  build: {
    outDir: "dist",
    emptyOutDir: true,
    target: "es2022",
    // 主窗口和快速搜索小窗各一个页面
    rollupOptions: { input: ["index.html", "quick.html"].map((f) => new URL(f, import.meta.url).pathname.replace(/^\/([A-Z]:)/i, "$1")) }
  }
}));
