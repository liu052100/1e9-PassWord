import { defineConfig } from "vitest/config";
import { resolve } from "node:path";

export default defineConfig({
  resolve: {
    alias: [
      { find: /^@1e9pw\/ui-shared\/palette$/, replacement: resolve(__dirname, "apps/ui-shared/src/palette.ts") },
      { find: /^@1e9pw\/ui-shared\/icons$/, replacement: resolve(__dirname, "apps/ui-shared/src/icons.ts") },
      { find: /^@1e9pw\/ui-shared$/, replacement: resolve(__dirname, "apps/ui-shared/src/index.ts") }
    ]
  },
  test: {
    environment: "jsdom",
    include: ["apps/**/__tests__/**/*.test.ts", "scripts/*.test.ts"]
  }
});
