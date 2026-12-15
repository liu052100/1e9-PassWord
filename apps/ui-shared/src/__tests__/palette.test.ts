import { describe, expect, it } from "vitest";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { themeVariables } from "../../../../scripts/check-contrast.mjs";
import {
  FONT_MONO,
  PALETTE,
  PALETTE_DARK,
  PALETTE_LIGHT,
  PALETTE_TOKEN_NAMES,
  getPalette,
  resolvePaletteTheme,
  type BannerPalette
} from "../palette";

const css = readFileSync(resolve(__dirname, "../../../../docs/design/tokens.css"), "utf8");

const THEMES = { dark: PALETTE_DARK, light: PALETTE_LIGHT } as const;

for (const [theme, palette] of Object.entries(THEMES) as [keyof typeof THEMES, BannerPalette][]) {
  describe(`保存横幅用的调色板（${theme === "dark" ? "深色" : "浅色"}）和 tokens.css 一致`, () => {
    const tokenValue = themeVariables(css, theme);
    for (const key of Object.keys(palette) as (keyof BannerPalette)[]) {
      it(`${key} = ${PALETTE_TOKEN_NAMES[key]}`, () => {
        expect(palette[key].toLowerCase()).toBe(tokenValue(PALETTE_TOKEN_NAMES[key]).toLowerCase());
      });
    }
  });
}

describe("调色板导出", () => {
  it("兼容导出 PALETTE 指向 PALETTE_DARK", () => {
    expect(PALETTE).toBe(PALETTE_DARK);
  });

  it("字体栈 = --pw-font-mono", () => {
    expect(FONT_MONO).toBe(themeVariables(css, "dark")("--pw-font-mono"));
  });

  it("按主题选取对应调色板", () => {
    expect(resolvePaletteTheme(true)).toBe("light");
    expect(resolvePaletteTheme(false)).toBe("dark");
    expect(getPalette("light")).toBe(PALETTE_LIGHT);
    expect(getPalette("dark")).toBe(PALETTE_DARK);
  });
});

describe("弹窗遵循系统主题与 Arke 样式边界", () => {
  const popupSrc = readFileSync(
    resolve(__dirname, "../../../browser-extension/src/PopupApp.svelte"),
    "utf8"
  );

  it("PopupApp.svelte 不主动写死 data-theme，也不包含硬编码颜色或 filter: invert", () => {
    expect(popupSrc).not.toMatch(/setAttribute\s*\(\s*["']data-theme["']/);
    expect(popupSrc).not.toMatch(/filter\s*:\s*[^;]*invert/i);
    expect(popupSrc).not.toMatch(/#[0-9a-fA-F]{3,8}\b/);
  });

  it("tokens.css 第 9 节（.pw-mv3-*）不含硬编码颜色、filter: invert 或大字距", () => {
    const sec9 = css.match(/\/\*\s*-+\s*9\.[\s\S]*?(?=\/\*\s*-+\s*10\.)/)?.[0] ?? "";
    expect(sec9.length).toBeGreaterThan(100);
    expect(sec9).not.toMatch(/#[0-9a-fA-F]{3,8}\b/);
    expect(sec9).not.toMatch(/filter\s*:\s*[^;]*invert/i);
    expect(sec9).not.toMatch(/letter-spacing\s*:\s*0\.0[4-9]em/i);
  });
});
