import { build } from "vite";
import { svelte } from "@sveltejs/vite-plugin-svelte";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = dirname(fileURLToPath(import.meta.url));
const isMock = process.argv.includes("--mock");
// 测试构建（带假 agent 和假数据）单独输出到 dist-mock/，dist/ 永远是正式构建
const outDir = isMock ? "dist-mock" : "dist";
const defineConsts = {
  __PW_EXT_MOCK__: JSON.stringify(isMock)
};

// 1. 构建 popup.html、menu.html（网页里的账号列表）、save.html（网页里的保存提示）和 offscreen.html（同时把 public/ 下的 manifest.json 与图标复制到 dist/）
await build({
  configFile: false,
  root: __dirname,
  base: "./",
  plugins: [svelte()],
  define: defineConsts,
  publicDir: "public",
  build: {
    outDir,
    emptyOutDir: true,
    target: "es2022",
    rollupOptions: {
      input: {
        popup: resolve(__dirname, "popup.html"),
        menu: resolve(__dirname, "menu.html"),
        save: resolve(__dirname, "save.html"),
        offscreen: resolve(__dirname, "offscreen.html")
      }
    }
  }
});

// 2. 构建独立单文件 background.js（MV3 Service Worker）
await build({
  configFile: false,
  root: __dirname,
  define: defineConsts,
  publicDir: false,
  build: {
    outDir,
    emptyOutDir: false,
    target: "es2022",
    lib: {
      entry: resolve(__dirname, "src/background.ts"),
      name: "PWBackground",
      formats: ["iife"],
      fileName: () => "background.js"
    }
  }
});

// 3. 构建独立单文件 content.js（MV3 Content Script，禁止外部 chunk import）
await build({
  configFile: false,
  root: __dirname,
  define: defineConsts,
  publicDir: false,
  build: {
    outDir,
    emptyOutDir: false,
    target: "es2022",
    lib: {
      entry: resolve(__dirname, "src/content.ts"),
      name: "PWContent",
      formats: ["iife"],
      fileName: () => "content.js"
    }
  }
});
