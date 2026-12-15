import {
  FONT_MONO,
  resolvePaletteTheme,
  type BannerPalette,
  type PaletteTheme
} from "@1e9pw/ui-shared/palette";

export const LIGHT_SCHEME_QUERY = "(prefers-color-scheme: light)";

export interface MediaQueryListLike {
  readonly matches: boolean;
  addEventListener?: (type: "change", listener: (ev: { matches: boolean }) => void) => void;
  removeEventListener?: (type: "change", listener: (ev: { matches: boolean }) => void) => void;
  addListener?: (listener: (ev: { matches: boolean }) => void) => void;
  removeListener?: (listener: (ev: { matches: boolean }) => void) => void;
}

export type MatchMediaLike = (query: string) => MediaQueryListLike;

export function detectBannerTheme(matchMediaFn: MatchMediaLike | undefined): PaletteTheme {
  if (typeof matchMediaFn !== "function") return "dark";
  try {
    return resolvePaletteTheme(Boolean(matchMediaFn(LIGHT_SCHEME_QUERY)?.matches));
  } catch {
    return "dark";
  }
}

export function subscribeBannerTheme(
  matchMediaFn: MatchMediaLike | undefined,
  onChange: (theme: PaletteTheme) => void
): () => void {
  if (typeof matchMediaFn !== "function") return () => {};
  let mql: MediaQueryListLike;
  try {
    mql = matchMediaFn(LIGHT_SCHEME_QUERY);
  } catch {
    return () => {};
  }
  const handler = (ev: { matches: boolean }) => {
    onChange(resolvePaletteTheme(Boolean(ev.matches)));
  };
  if (typeof mql.addEventListener === "function") {
    mql.addEventListener("change", handler);
    return () => mql.removeEventListener?.("change", handler);
  }
  if (typeof mql.addListener === "function") {
    mql.addListener(handler);
    return () => mql.removeListener?.(handler);
  }
  return () => {};
}

export function buildSaveBannerCss(P: BannerPalette): string {
  // Arke 风格：圆角 12 浮层卡片、细线描边 + 柔和阴影、顶部 2px 强调线、等宽字体。
  // :host 用 all:initial 切断网页继承来的 line-height / text-transform / text-align 等。
  return `
    :host { all: initial; display: block; }
    .card {
      box-sizing: border-box;
      width: min(316px, calc(100vw - 32px));
      padding: 14px;
      border-radius: 12px;
      background: ${P.surfaceOverlay};
      border: 1px solid ${P.lineSubtle};
      box-shadow: inset 0 2px 0 ${P.primary}, ${P.shadowOverlay};
      color: ${P.ink1};
      font-family: ${FONT_MONO};
      font-size: 14px;
      font-weight: 400;
      font-style: normal;
      line-height: 1.5;
      letter-spacing: 0;
      text-transform: none;
      text-align: left;
      text-indent: 0;
      word-spacing: normal;
      white-space: normal;
      direction: ltr;
    }
    .title {
      font-weight: 600;
      font-size: 14px;
      line-height: 1.4;
      letter-spacing: 0;
      margin: 0 0 4px;
      color: ${P.ink1};
    }
    .sub {
      color: ${P.ink2};
      font-size: 12px;
      font-weight: 400;
      line-height: 1.5;
      letter-spacing: 0;
      margin: 0 0 12px;
      overflow-wrap: anywhere;
    }
    .actions {
      display: flex;
      justify-content: flex-end;
      flex-wrap: wrap;
      gap: 8px;
    }
    button {
      box-sizing: border-box;
      margin: 0;
      height: 26px;
      padding: 0 10px;
      border-radius: 8px;
      display: inline-flex;
      align-items: center;
      justify-content: center;
      font: inherit;
      font-size: 12px;
      font-weight: 600;
      line-height: 1;
      letter-spacing: 0;
      text-transform: none;
      white-space: nowrap;
      cursor: pointer;
      border: 1px solid transparent;
      transition: none;
    }
    button:focus-visible {
      outline: none;
      box-shadow: inset 0 0 0 2px ${P.ink1};
    }
    button:disabled {
      opacity: 0.5;
      cursor: not-allowed;
    }
    .btn-ghost {
      background: transparent;
      border-color: ${P.lineStrong};
      color: ${P.ink1};
    }
    .btn-ghost:hover:not(:disabled) {
      background: ${P.surface3};
      border-color: ${P.lineHover};
    }
    .btn-ghost:active:not(:disabled) {
      background: ${P.surface4};
    }
    .btn-primary {
      background: ${P.primary};
      color: ${P.primaryInk};
    }
    .btn-primary:hover:not(:disabled) {
      background: ${P.primaryHover};
    }
    .btn-primary:active:not(:disabled) {
      background: ${P.primaryActive};
    }
  `;
}
