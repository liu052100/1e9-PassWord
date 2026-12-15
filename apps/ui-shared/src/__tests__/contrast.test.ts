import { describe, expect, it } from "vitest";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { verifyDesignTokensContrast } from "../../../../scripts/check-contrast.mjs";

const css = readFileSync(resolve(__dirname, "../../../../docs/design/tokens.css"), "utf8");

describe("WCAG 对比度", () => {
  it.each(["light", "dark"])("%s 文字至少 4.5，图形至少 3", theme => {
    const checks = verifyDesignTokensContrast(css).checks.filter(c => c.theme === theme);
    expect(checks.filter(c => c.minimum === 3)).toHaveLength(8);
    expect(checks.filter(c => c.minimum === 4.5).length).toBeGreaterThanOrEqual(9);
    for (const c of checks) expect(c.worstRatio, c.name).toBeGreaterThanOrEqual(c.minimum);
  });

  it("降低半透明文字的不透明度会触发失败", () => {
    const faint = css.replace(/--pw-muted:[^;]+;/g, "--pw-muted: rgb(var(--pw-ink-rgb) / 0.1);");
    expect(verifyDesignTokensContrast(faint).passed).toBe(false);
  });

  it("插件跟随浅色和显式浅色使用同一套值", () => {
    const block = (selector: string) => css.split(selector + " {")[1]?.split("}")[0].replace(/\s+/g, " ");
    expect(block(':root[data-theme="light"]')).toBeTruthy();
    expect(block(":root:not([data-theme])")).toBe(block(':root[data-theme="light"]'));
  });
});
