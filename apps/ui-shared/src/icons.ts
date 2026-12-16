// Arke 风格彩色线条图标：24×24 画布、统一线宽、圆头圆角，只用 path（方便在 Svelte 的 SVG 里渲染）。
// 每个图标有一个默认分类色（CSS 变量），界面操作类图标默认跟随文字色。

const circle = (cx: number, cy: number, r: number) =>
  `M${cx - r} ${cy}a${r} ${r} 0 1 0 ${2 * r} 0a${r} ${r} 0 1 0 ${-2 * r} 0`;

const rect = (x: number, y: number, w: number, h: number, r = 0) =>
  r === 0
    ? `M${x} ${y}h${w}v${h}h${-w}z`
    : `M${x + r} ${y}h${w - 2 * r}a${r} ${r} 0 0 1 ${r} ${r}v${h - 2 * r}a${r} ${r} 0 0 1 ${-r} ${r}h${-(w - 2 * r)}a${r} ${r} 0 0 1 ${-r} ${-r}v${-(h - 2 * r)}a${r} ${r} 0 0 1 ${r} ${-r}z`;

export type IconTone = "blue" | "green" | "purple" | "pink" | "yellow" | "teal" | "orange" | "gray" | "current";

interface IconDef {
  paths: string[];
  tone: IconTone;
}

const FOLDER = "M3 7.5V18a1.5 1.5 0 0 0 1.5 1.5h15A1.5 1.5 0 0 0 21 18V9a1.5 1.5 0 0 0-1.5-1.5h-7.2L10.4 5.2A1.5 1.5 0 0 0 9.3 4.5H4.5A1.5 1.5 0 0 0 3 6z";

export const ICONS: Record<string, IconDef> = {
  // —— 条目模板 ——
  login: { tone: "blue", paths: [circle(12, 8.5, 3.5), "M5 19.5c1.4-3.2 4-4.8 7-4.8s5.6 1.6 7 4.8"] },
  login_high: { tone: "yellow", paths: ["M12 21s7.5-3.6 7.5-9.4V5.6L12 3 4.5 5.6v6C4.5 17.4 12 21 12 21z", "M9 12l2.2 2.2L15.5 10"] },
  api_key: { tone: "yellow", paths: [circle(8, 15, 4), "M10.9 12.1 19 4", "M16 7l2.5 2.5", "M14 9l2 2"] },
  database: {
    tone: "purple",
    paths: [
      "M5 6c0-1.7 3.1-3 7-3s7 1.3 7 3-3.1 3-7 3-7-1.3-7-3z",
      "M5 6v12c0 1.7 3.1 3 7 3s7-1.3 7-3V6",
      "M5 12c0 1.7 3.1 3 7 3s7-1.3 7-3"
    ]
  },
  server: {
    tone: "teal",
    paths: [rect(3.5, 4, 17, 6.5, 1.5), rect(3.5, 13.5, 17, 6.5, 1.5), "M7 7.25h.01", "M7 16.75h.01", "M11 7.25h6", "M11 16.75h6"]
  },
  ssh_key: { tone: "green", paths: [rect(3, 4.5, 18, 15, 2), "M7 10l3 2.5L7 15", "M12.5 15H17"] },
  secure_note: { tone: "pink", paths: ["M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z", "M14 3v5h5", "M8.5 13h7", "M8.5 16.5h5"] },
  template: { tone: "teal", paths: [rect(4, 4, 7, 7, 1.5), rect(13, 4, 7, 7, 1.5), rect(4, 13, 7, 7, 1.5), rect(13, 13, 7, 7, 1.5)] },

  // —— 侧栏导航 ——
  all: { tone: "orange", paths: ["M12 3 3 8l9 5 9-5z", "M3 12.5l9 5 9-5", "M3 16.5l9 5 9-5"] },
  folder: { tone: "yellow", paths: [FOLDER] },
  folder_high: { tone: "yellow", paths: [FOLDER, rect(9.5, 12.5, 5, 4, 0.8), "M10.5 12.5v-1a1.5 1.5 0 0 1 3 0v1"] },
  folder_shared: { tone: "teal", paths: [FOLDER, circle(10.5, 13, 1.5), "M8 17c.5-1.4 1.5-2 2.5-2s2 .6 2.5 2", circle(15, 13.5, 1.2), "M13.8 17c.4-1 1-1.5 1.7-1.5.7 0 1.2.5 1.5 1.5"] },
  share: { tone: "teal", paths: [circle(18, 5.5, 2.5), circle(6, 12, 2.5), circle(18, 18.5, 2.5), "M8.3 10.7l7.4-3.9", "M8.3 13.3l7.4 3.9"] },
  users: { tone: "teal", paths: [circle(9, 8.5, 3), "M3.5 19.5c.8-3 3-4.5 5.5-4.5s4.7 1.5 5.5 4.5", circle(16.5, 9.5, 2.2), "M15.8 15.2c2.1.4 3.8 1.8 4.4 4.3"] },
  leave: { tone: "current", paths: ["M10 4.5H6A1.5 1.5 0 0 0 4.5 6v12A1.5 1.5 0 0 0 6 19.5h4", "M14.5 8.5L19 12l-4.5 3.5", "M9.5 12H19"] },
  trash: { tone: "gray", paths: ["M4 7h16", "M9 7V4.5h6V7", "M6 7l1 13h10l1-13", "M10 11v5.5", "M14 11v5.5"] },
  device: { tone: "blue", paths: [rect(3, 4, 18, 12.5, 1.5), "M8.5 20.5h7", "M12 16.5v4"] },
  log: { tone: "purple", paths: [rect(4.5, 3, 15, 18, 2), "M8.5 8h7", "M8.5 12h7", "M8.5 16h4"] },
  settings: { tone: "gray", paths: ["M4 6h9", "M17 6h3", "M4 12h3", "M11 12h9", "M4 18h11", "M19 18h1", circle(15, 6, 2), circle(9, 12, 2), circle(17, 18, 2)] },
  group: { tone: "yellow", paths: [FOLDER, "M12 11v5", "M9.5 13.5h5"] },
  backup: { tone: "green", paths: [rect(3.5, 4, 17, 5, 1.2), "M5 9v9.5A1.5 1.5 0 0 0 6.5 20h11a1.5 1.5 0 0 0 1.5-1.5V9", "M12 12v5", "M9.5 14.5 12 17l2.5-2.5"] },
  sync: { tone: "blue", paths: ["M20 11a8 8 0 0 0-14.3-4.9L4 8", "M4 4v4h4", "M4 13a8 8 0 0 0 14.3 4.9L20 16", "M20 20v-4h-4"] },
  cloud: { tone: "blue", paths: ["M7 19h10.5a4 4 0 0 0 .6-7.95A6 6 0 0 0 6.5 10 4.5 4.5 0 0 0 7 19z"] },
  plug: { tone: "teal", paths: ["M9 3v5", "M15 3v5", "M6.5 8h11v3a5.5 5.5 0 0 1-11 0z", "M12 16.5V21"] },
  import: { tone: "blue", paths: ["M12 3v11", "M8 10l4 4 4-4", "M4 15v3.5A1.5 1.5 0 0 0 5.5 20h13a1.5 1.5 0 0 0 1.5-1.5V15"] },
  print: { tone: "yellow", paths: ["M7 9V3.5h10V9", rect(3.5, 9, 17, 7.5, 1.5), "M7 14h10v6.5H7z"] },
  shield: { tone: "yellow", paths: ["M12 21s7.5-3.6 7.5-9.4V5.6L12 3 4.5 5.6v6C4.5 17.4 12 21 12 21z"] },
  ai: { tone: "green", paths: ["M12 3l1.8 5.2L19 10l-5.2 1.8L12 17l-1.8-5.2L5 10l5.2-1.8z", "M18.5 15.5l.8 2.2 2.2.8-2.2.8-.8 2.2-.8-2.2-2.2-.8 2.2-.8z"] },
  globe: { tone: "blue", paths: [circle(12, 12, 8.5), "M3.5 12h17", "M12 3.5c2.4 2.4 3.5 5.2 3.5 8.5s-1.1 6.1-3.5 8.5c-2.4-2.4-3.5-5.2-3.5-8.5s1.1-6.1 3.5-8.5z"] },
  history: { tone: "purple", paths: ["M4 12a8 8 0 1 0 2.4-5.7L4 8.5", "M4 4v4.5h4.5", "M12 8v4.5l3 2"] },
  link: { tone: "teal", paths: ["M10 14a4 4 0 0 0 5.7 0l3-3a4 4 0 0 0-5.7-5.7L11.5 6.8", "M14 10a4 4 0 0 0-5.7 0l-3 3a4 4 0 0 0 5.7 5.7l1.5-1.5"] },
  attachment: { tone: "gray", paths: ["M20 11.5l-7.8 7.8a5 5 0 0 1-7.1-7.1l8.2-8.2a3.3 3.3 0 0 1 4.7 4.7l-8.2 8.2a1.7 1.7 0 0 1-2.4-2.4l7.4-7.4"] },
  totp: { tone: "teal", paths: [circle(12, 13, 7.5), "M12 9.5V13l2.5 1.5", "M10 3h4"] },

  // —— 操作类（默认跟随文字色） ——
  lock: { tone: "current", paths: [rect(5, 10.5, 14, 10, 2), "M8 10.5V7.5a4 4 0 0 1 8 0v3", "M12 14.5v2.5"] },
  unlock: { tone: "current", paths: [rect(5, 10.5, 14, 10, 2), "M8 10.5V7.5a4 4 0 0 1 7.7-1.5", "M12 14.5v2.5"] },
  search: { tone: "current", paths: [circle(11, 11, 6.5), "M20 20l-4.2-4.2"] },
  alert: { tone: "yellow", paths: ["M10.3 4 2.6 17.5A2 2 0 0 0 4.3 20.5h15.4a2 2 0 0 0 1.7-3L13.7 4a2 2 0 0 0-3.4 0z", "M12 9.5v4", "M12 17h.01"] },
  plus: { tone: "current", paths: ["M12 5v14", "M5 12h14"] },
  minus: { tone: "current", paths: ["M5 12h14"] },
  close: { tone: "current", paths: ["M6 6l12 12", "M18 6 6 18"] },
  check: { tone: "current", paths: ["M5 12.5l4.5 4.5L19 7.5"] },
  chevron_right: { tone: "current", paths: ["M9.5 6l6 6-6 6"] },
  chevron_down: { tone: "current", paths: ["M6 9.5l6 6 6-6"] },
  arrow_left: { tone: "current", paths: ["M19 12H5", "M11 6l-6 6 6 6"] },
  arrow_up: { tone: "current", paths: ["M12 19V5", "M6 11l6-6 6 6"] },
  copy: { tone: "current", paths: [rect(8.5, 8.5, 11.5, 11.5, 1.5), "M15.5 8.5V5.5A1.5 1.5 0 0 0 14 4H5.5A1.5 1.5 0 0 0 4 5.5V14a1.5 1.5 0 0 0 1.5 1.5h3"] },
  eye: { tone: "current", paths: ["M2.5 12S6 5.5 12 5.5 21.5 12 21.5 12 18 18.5 12 18.5 2.5 12 2.5 12z", circle(12, 12, 3)] },
  eye_off: { tone: "current", paths: ["M4 4l16 16", "M10.6 6.1A9.6 9.6 0 0 1 12 6c6 0 9.5 6 9.5 6a17 17 0 0 1-2.6 3.4", "M6.6 7.6C4 9.4 2.5 12 2.5 12s3.5 6.5 9.5 6.5a9 9 0 0 0 4.3-1.1", "M9.9 9.9a3 3 0 0 0 4.2 4.2"] },
  edit: { tone: "current", paths: ["M4 20h4L19 9a2.8 2.8 0 0 0-4-4L4 16z", "M13.5 6.5l4 4"] },
  sidebar: { tone: "current", paths: [rect(3, 4, 18, 16, 2), "M9 4v16"] },
  inspector: { tone: "current", paths: [rect(3, 4, 18, 16, 2), "M15 4v16"] },
  user: { tone: "current", paths: [circle(12, 8, 4), "M4 21a8 7 0 0 1 16 0"] },
  details: { tone: "current", paths: ["M13 4h7v7M20 4l-9 9M9 5H5a1 1 0 0 0-1 1v13a1 1 0 0 0 1 1h13a1 1 0 0 0 1-1v-4"] },
  grid_view: { tone: "current", paths: [rect(4, 4, 7, 7, 1), rect(13, 4, 7, 7, 1), rect(4, 13, 7, 7, 1), rect(13, 13, 7, 7, 1)] },
  list_view: { tone: "current", paths: ["M9 6h11", "M9 12h11", "M9 18h11", "M4.5 6h.01", "M4.5 12h.01", "M4.5 18h.01"] },
  power: { tone: "current", paths: ["M12 3v8", "M6.6 6.6a8 8 0 1 0 10.8 0"] },
  refresh: { tone: "current", paths: ["M20 11a8 8 0 1 0-2.3 5.7", "M20 4v7h-7"] },
  dice: { tone: "current", paths: [rect(4, 4, 16, 16, 3), "M8.5 8.5h.01", "M15.5 8.5h.01", "M12 12h.01", "M8.5 15.5h.01", "M15.5 15.5h.01"] },
  download: { tone: "current", paths: ["M12 4v11", "M7.5 10.5 12 15l4.5-4.5", "M5 20h14"] },
  upload: { tone: "current", paths: ["M12 15V4", "M7.5 8.5 12 4l4.5 4.5", "M5 20h14"] },
  info: { tone: "blue", paths: [circle(12, 12, 8.5), "M12 16v-4", "M12 8h.01"] },
  logo: { tone: "orange", paths: [rect(4.5, 10, 15, 11, 2), "M8 10V7a4 4 0 0 1 8 0v3", "M12 14v3"] }
};

/** 六个内置模板；只有它们有专属图标，其他（自定义模板）一律用通用模板图标 */
export const BUILTIN_TEMPLATE_IDS = ["login", "api_key", "database", "server", "ssh_key", "secure_note"] as const;

/** 图标名 → 实际存在的图标；未知名称（包括 constructor 这类继承属性名）回退到通用模板图标 */
export function resolveIconName(name: string): string {
  return Object.hasOwn(ICONS, name) ? name : "template";
}

/** 模板 id → 图标名；自定义模板即使叫 trash、folder 也不会借用别的图标 */
export function templateIcon(templateId: string, highSensitive = false): string {
  if (!(BUILTIN_TEMPLATE_IDS as readonly string[]).includes(templateId)) return "template";
  if (templateId === "login" && highSensitive) return "login_high";
  return templateId;
}

export function iconToneVar(tone: IconTone): string {
  return tone === "current" ? "currentColor" : `var(--pw-icon-${tone})`;
}
