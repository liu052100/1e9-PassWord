import type { DesktopInfo } from "./transport";

export const themes = { light: "浅色", dark: "深色", system: "跟随系统" } as const;
export type Theme = keyof typeof themes;
const chinese = '"Microsoft YaHei UI", "Microsoft YaHei", "Noto Sans CJK SC"';
export const fonts = {
  maple: { label: "默认（Maple Mono）", stack: "var(--pw-font-mono)" },
  system: { label: "系统界面字体", stack: `"Segoe UI Variable Text", "Segoe UI", ${chinese}, system-ui, sans-serif` },
  sarasa: { label: "更纱黑体等宽", stack: `"Sarasa Mono SC", "Sarasa Term SC", ${chinese}, monospace` },
  jetbrains: { label: "JetBrains Mono", stack: `"JetBrains Mono", "Sarasa Mono SC", ${chinese}, monospace` },
  cascadia: { label: "Cascadia Mono", stack: `"Cascadia Mono", "Sarasa Mono SC", ${chinese}, monospace` },
  yahei: { label: "微软雅黑", stack: '"Microsoft YaHei", "Microsoft YaHei UI", "Noto Sans CJK SC", sans-serif' }
};
export type FontId = keyof typeof fonts;

export function createAppearance(
  root: HTMLElement,
  storage: Pick<Storage, "getItem" | "setItem">,
  matchMedia: (query: string) => EventTarget & { matches: boolean },
  nativeWindow?: { setTheme(theme: "light" | "dark"): Promise<void> }
) {
  function read<T extends string>(key: string, options: Record<T, unknown>, fallback: T): T {
    try {
      const id = storage.getItem(key);
      if (id && Object.hasOwn(options, id)) return id as T;
    } catch { /* 禁用存储时使用默认值 */ }
    return fallback;
  }

  function save(key: string, value: string) {
    try {
      storage.setItem(key, value);
    } catch { /* 本次会话内仍可切换 */ }
  }

  const light = matchMedia("(prefers-color-scheme: light)");
  let theme = read<Theme>("pw.theme", themes, "system");
  let font = read<FontId>("pw.font", fonts, "maple");
  let material: DesktopInfo["material"] = "none";
  let themeReady = false;
  let pending: Promise<void> | undefined;

  function updateMaterial() {
    root.dataset.material = themeReady ? material : "none";
  }

  function applyTheme() {
    const resolved = theme === "system" ? (light.matches ? "light" : "dark") : theme;
    root.dataset.theme = resolved;
    if (!nativeWindow) return;
    // 窗口主题与 desktop_info 可能以任意顺序返回，两者都成功才显示云母。
    const request = nativeWindow.setTheme(resolved);
    pending = request;
    function done(ready: boolean) {
      if (pending !== request) return;
      themeReady = ready;
      updateMaterial();
    }
    void request.then(() => done(true), () => done(false));
  }
  function systemChanged() {
    if (theme === "system") applyTheme();
  }
  function applyFont() {
    root.style.setProperty("--pw-font-ui", fonts[font].stack);
  }

  applyTheme();
  applyFont();
  light.addEventListener("change", systemChanged);
  return {
    get theme() { return theme; },
    get font() { return font; },
    setMaterial(next: DesktopInfo["material"]) {
      material = next;
      updateMaterial();
    },
    setTheme(next: Theme) {
      theme = next;
      applyTheme();
      save("pw.theme", theme);
    },
    setFont(next: FontId) {
      font = next;
      applyFont();
      save("pw.font", font);
    },
    destroy() { light.removeEventListener("change", systemChanged); }
  };
}
