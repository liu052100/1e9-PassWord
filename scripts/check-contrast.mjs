// 按实际图层叠色。云母背后的桌面不可预测，检查以不透明框架和纸为基准。
import { readFileSync } from "node:fs";
import { resolve, dirname } from "node:path";
import { fileURLToPath } from "node:url";

function parseColor(raw) {
  const s = raw.trim();
  if (s.startsWith("#")) {
    const hex = s.slice(1);
    const full = hex.length === 3 ? [...hex].map((c) => c + c).join("") : hex;
    return {
      r: parseInt(full.slice(0, 2), 16),
      g: parseInt(full.slice(2, 4), 16),
      b: parseInt(full.slice(4, 6), 16),
      a: 1
    };
  }
  const m = s.match(/^rgb\((\d+)\s+(\d+)\s+(\d+)(?:\s*\/\s*([\d.]+))?\)$/);
  if (!m) throw new Error(`无法解析颜色: ${s}`);
  return {
    r: Number(m[1]),
    g: Number(m[2]),
    b: Number(m[3]),
    a: m[4] === undefined ? 1 : Number(m[4])
  };
}

function composite(fg, bg) {
  const a = fg.a + bg.a * (1 - fg.a);
  return {
    r: (fg.r * fg.a + bg.r * bg.a * (1 - fg.a)) / a,
    g: (fg.g * fg.a + bg.g * bg.a * (1 - fg.a)) / a,
    b: (fg.b * fg.a + bg.b * bg.a * (1 - fg.a)) / a,
    a
  };
}

function luminance({ r, g, b }) {
  const chan = (v) => {
    const c = v / 255;
    return c <= 0.04045 ? c / 12.92 : Math.pow((c + 0.055) / 1.055, 2.4);
  };
  return 0.2126 * chan(r) + 0.7152 * chan(g) + 0.0722 * chan(b);
}

export function contrastRatio(c1, c2) {
  const l1 = luminance(c1);
  const l2 = luminance(c2);
  const hi = Math.max(l1, l2);
  const lo = Math.min(l1, l2);
  return (hi + 0.05) / (lo + 0.05);
}

function extractVars(block) {
  const vars = {};
  const re = /(--pw-[a-z0-9-]+)\s*:\s*([^;]+);/gi;
  let m;
  while ((m = re.exec(block)) !== null) {
    vars[m[1]] = m[2].replace(/\/\*[\s\S]*?\*\//g, "").trim();
  }
  return vars;
}

// 只取基础变量和显式主题，避免把云母或减少动效的覆盖算进去。
export function themeVariables(cssText, theme) {
  const css = cssText.replace(/\/\*[\s\S]*?\*\//g, "");
  const block = selector => css.split(selector + " {")[1]?.split("}")[0] ?? "";
  const vars = { ...extractVars(block(":root")), ...extractVars(block(`:root[data-theme="${theme}"]`)) };
  function value(key) {
    if (!vars[key]) throw new Error(`tokens.css 缺少变量 ${key}`);
    return vars[key].replace(/var\((--pw-[\w-]+)\)/g, (_, name) => value(name)).replace(/\s+/g, " ");
  }
  return value;
}

export function verifyDesignTokensContrast(cssText) {
  const checks = [];
  for (const theme of ["dark", "light"]) {
    const value = themeVariables(cssText, theme);
    const color = key => parseColor(value("--pw-" + key));
    const on = (key, bg) => composite(color(key), bg);
    const paper = color("paper");
    const frame = color("frame");
    const overlay = color("overlay");
    const card = on("card", paper);
    const surfaces = [
      paper, frame, card, overlay, color("surface-input"), color("here-fill"),
      on("wash", paper), on("wash-strong", paper), on("selection", frame),
      on("signal-wash", paper), on("signal-wash", card)
    ];
    const check = (key, backgrounds, minimum = 4.5) => {
      const ratios = backgrounds.map(bg => contrastRatio(on(key, bg), bg));
      checks.push({
        theme, name: "--pw-" + key, minimum,
        worstRatio: Math.min(...ratios), bestRatio: Math.max(...ratios)
      });
    };
    for (const key of ["ink-1", "ink-2", "ink-3"]) check(key, surfaces);
    check("subtle-raised", [overlay]);
    for (const role of ["primary", "amber", "ai", "danger"]) {
      const backgrounds = [...surfaces, on(role + "-soft", card)];
      if (role === "amber") backgrounds.push(on("amber-soft-hover", card));
      if (role === "danger") backgrounds.push(color("danger-surface"));
      check(role + "-text", backgrounds);
    }
    check("primary-ink", ["primary", "primary-hover", "primary-active"].map(color));
    check("danger-ink", ["danger", "danger-hover"].map(color));
    for (const hue of ["blue", "green", "purple", "pink", "yellow", "teal", "orange", "gray"]) {
      check("icon-" + hue, surfaces, 3);
    }
  }
  const minRatio = Math.min(...checks.map(c => c.worstRatio));
  return { checks, minRatio, passed: checks.every(c => c.worstRatio >= c.minimum) };
}

const isMain = process.argv[1] && resolve(process.argv[1]) === resolve(fileURLToPath(import.meta.url));
if (isMain) {
  const rootDir = resolve(dirname(fileURLToPath(import.meta.url)), "..");
  const cssText = readFileSync(resolve(rootDir, "docs/design/tokens.css"), "utf8");
  const report = verifyDesignTokensContrast(cssText);
  for (const c of report.checks) {
    const tag = c.worstRatio >= 7 ? "AAA" : c.worstRatio >= c.minimum ? "AA " : "FAIL";
    console.log(
      `[${tag}] [${c.theme.padEnd(5)}] ${c.name}: ${c.worstRatio.toFixed(2)}:1 ~ ${c.bestRatio.toFixed(2)}:1`
    );
  }
  console.log(`\n最低实测对比度: ${report.minRatio.toFixed(2)}:1（文字 ≥ 4.5:1，图形 ≥ 3:1）`);
  if (!report.passed) {
    process.exit(1);
  }
}
