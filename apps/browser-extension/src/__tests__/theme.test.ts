import { describe, expect, it } from "vitest";
import { PALETTE_DARK, PALETTE_LIGHT } from "@1e9pw/ui-shared/palette";
import {
  LIGHT_SCHEME_QUERY,
  buildSaveBannerCss,
  detectBannerTheme,
  subscribeBannerTheme,
  type MatchMediaLike
} from "../bannerTheme";

function createFakeMatchMedia(initialLight: boolean) {
  let matches = initialLight;
  const listeners = new Set<(ev: { matches: boolean }) => void>();
  const mql = {
    get matches() {
      return matches;
    },
    media: LIGHT_SCHEME_QUERY,
    addEventListener(type: string, cb: (ev: { matches: boolean }) => void) {
      if (type === "change") listeners.add(cb);
    },
    removeEventListener(type: string, cb: (ev: { matches: boolean }) => void) {
      if (type === "change") listeners.delete(cb);
    }
  };
  const matchMedia: MatchMediaLike = (query: string) => {
    expect(query).toBe(LIGHT_SCHEME_QUERY);
    return mql;
  };
  return {
    matchMedia,
    listenerCount: () => listeners.size,
    setLight(next: boolean) {
      matches = next;
      for (const cb of [...listeners]) cb({ matches: next });
    }
  };
}

describe("网页保存横幅主题选择与跟随系统切换", () => {
  it("按 prefers-color-scheme: light 初始选择浅色或深色", () => {
    expect(detectBannerTheme(createFakeMatchMedia(true).matchMedia)).toBe("light");
    expect(detectBannerTheme(createFakeMatchMedia(false).matchMedia)).toBe("dark");
    expect(detectBannerTheme(undefined)).toBe("dark");
  });

  it("系统浅深色切换时通知更新，取消订阅后释放监听", () => {
    const fake = createFakeMatchMedia(false);
    const seen: string[] = [];
    const unsubscribe = subscribeBannerTheme(fake.matchMedia, (theme) => seen.push(theme));

    expect(fake.listenerCount()).toBe(1);
    fake.setLight(true);
    fake.setLight(false);
    expect(seen).toEqual(["light", "dark"]);

    unsubscribe();
    expect(fake.listenerCount()).toBe(0);
    fake.setLight(true);
    expect(seen).toEqual(["light", "dark"]);
  });

  it("浅色与深色横幅 CSS 使用各自调色板并保留 Shadow DOM 隔离和 Arke 规格", () => {
    const lightCss = buildSaveBannerCss(PALETTE_LIGHT);
    const darkCss = buildSaveBannerCss(PALETTE_DARK);

    for (const [css, p] of [
      [lightCss, PALETTE_LIGHT],
      [darkCss, PALETTE_DARK]
    ] as const) {
      expect(css).toContain(":host { all: initial;");
      expect(css).toContain("min(316px, calc(100vw - 32px))");
      expect(css).toContain("border-radius: 12px;");
      expect(css).toContain(`background: ${p.surfaceOverlay};`);
      expect(css).toContain(`border: 1px solid ${p.lineSubtle};`);
      expect(css).toContain(`inset 0 2px 0 ${p.primary}`);
      expect(css).toContain(`color: ${p.ink1};`);
      expect(css).toContain(`color: ${p.ink2};`);
      expect(css).toContain("border-radius: 8px;");
      expect(css).toContain(`inset 0 0 0 2px ${p.ink1}`);
      expect(css).toContain("letter-spacing: 0;");
    }
    expect(lightCss).not.toBe(darkCss);
  });
});
