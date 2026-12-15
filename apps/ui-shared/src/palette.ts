// 网页里的保存横幅（content script，Shadow DOM 内）拿不到 tokens.css 的 CSS 变量，
// 这里放它要用的深色 / 浅色两套值。值必须和 docs/design/tokens.css 一致，
// 由 __tests__/palette.test.ts 校验，改 tokens.css 时测试会提醒同步。

export type PaletteTheme = "dark" | "light";

export interface BannerPalette {
  surface0: string;
  surfaceChrome: string;
  surfaceOverlay: string;
  surface2: string;
  surface3: string;
  surface4: string;
  lineSubtle: string;
  lineStrong: string;
  lineHover: string;
  ink1: string;
  ink2: string;
  primary: string;
  primaryHover: string;
  primaryActive: string;
  primaryInk: string;
  shadowOverlay: string;
}

/** 深色主题：与 docs/design/tokens.css 深色块解析后的值一致 */
export const PALETTE_DARK: BannerPalette = {
  surface0: "#18191b",
  surfaceChrome: "#101012",
  surfaceOverlay: "#222326",
  surface2: "rgb(255 255 255 / 0.045)",
  surface3: "rgb(205 208 213 / 0.045)",
  surface4: "rgb(205 208 213 / 0.08)",
  lineSubtle: "rgb(205 208 213 / 0.08)",
  lineStrong: "rgb(205 208 213 / 0.16)",
  lineHover: "rgb(205 208 213 / 0.3)",
  ink1: "rgb(205 208 213)",
  ink2: "rgb(205 208 213 / 0.77)",
  primary: "rgb(251 146 60)",
  primaryHover: "#ed8b3a",
  primaryActive: "#e08338",
  primaryInk: "#1a0f0a",
  shadowOverlay: "0 0 0 1px rgb(205 208 213 / 0.08), 0 4px 64px rgb(0 0 0 / 0.18)"
};

/** 浅色主题：与 docs/design/tokens.css 浅色块解析后的值一致 */
export const PALETTE_LIGHT: BannerPalette = {
  surface0: "#fbfbfb",
  surfaceChrome: "#f3f3f3",
  surfaceOverlay: "#ffffff",
  surface2: "rgb(255 255 255 / 0.8)",
  surface3: "rgb(27 27 27 / 0.045)",
  surface4: "rgb(27 27 27 / 0.08)",
  lineSubtle: "rgb(27 27 27 / 0.1)",
  lineStrong: "rgb(27 27 27 / 0.22)",
  lineHover: "rgb(27 27 27 / 0.3)",
  ink1: "rgb(27 27 27)",
  ink2: "rgb(27 27 27 / 0.78)",
  primary: "rgb(194 65 12)",
  primaryHover: "#c44816",
  primaryActive: "#c7501f",
  primaryInk: "#ffffff",
  shadowOverlay: "0 0 0 1px rgb(27 27 27 / 0.1), 0 4px 64px rgb(20 20 20 / 0.06)"
};

/** 保留原有导出名兼容（默认深色） */
export const PALETTE = PALETTE_DARK;

/** 对应 tokens.css 里的变量名，供测试核对 */
export const PALETTE_TOKEN_NAMES: Record<keyof BannerPalette, string> = {
  surface0: "--pw-surface-0",
  surfaceChrome: "--pw-surface-chrome",
  surfaceOverlay: "--pw-surface-overlay",
  surface2: "--pw-surface-2",
  surface3: "--pw-surface-3",
  surface4: "--pw-surface-4",
  lineSubtle: "--pw-line-subtle",
  lineStrong: "--pw-line-strong",
  lineHover: "--pw-line-hover",
  ink1: "--pw-ink-1",
  ink2: "--pw-ink-2",
  primary: "--pw-primary",
  primaryHover: "--pw-primary-hover",
  primaryActive: "--pw-primary-active",
  primaryInk: "--pw-primary-ink",
  shadowOverlay: "--pw-shadow-overlay"
};

export function resolvePaletteTheme(prefersLight: boolean): PaletteTheme {
  return prefersLight ? "light" : "dark";
}

export function getPalette(theme: PaletteTheme): BannerPalette {
  return theme === "light" ? PALETTE_LIGHT : PALETTE_DARK;
}

/** 和 tokens.css 的 --pw-font-mono 一致 */
export const FONT_MONO =
  '"Maple Mono Normal NF CN", "Maple Mono NF CN", "Maple Mono CN", "Maple Mono", ' +
  '"Sarasa Mono SC", "Sarasa Term SC", "JetBrains Mono", "Cascadia Mono", "Consolas", ' +
  '"Microsoft YaHei UI", "Microsoft YaHei", "Noto Sans Mono CJK SC", "Noto Sans CJK SC", monospace';
