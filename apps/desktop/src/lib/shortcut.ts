// 全局快捷键的录入与显示。写法和规则与 src-tauri/src/quick_search.rs 的 normalize_shortcut 一致。

const NAMED: Record<string, string> = {
  Space: "空格",
  Backquote: "`",
  Minus: "-",
  Equal: "=",
  BracketLeft: "[",
  BracketRight: "]",
  Backslash: "\\",
  Semicolon: ";",
  Quote: "'",
  Comma: ",",
  Period: ".",
  Slash: "/",
  Insert: "Insert",
  Home: "Home",
  End: "End",
  PageUp: "PageUp",
  PageDown: "PageDown"
};

export type ShortcutPress =
  /** 只按着修饰键，还没按主键 */
  | { kind: "partial"; text: string }
  | { kind: "ok"; shortcut: string }
  | { kind: "bad"; reason: string };

type KeyPress = Pick<KeyboardEvent, "code" | "ctrlKey" | "altKey" | "shiftKey" | "metaKey">;

/** 用物理键位（code）而不是字符，输入法开着或换了键盘布局也不会变。 */
export function shortcutFromEvent(e: KeyPress): ShortcutPress {
  const mods = [e.ctrlKey && "Ctrl", e.altKey && "Alt", e.shiftKey && "Shift", e.metaKey && "Super"].filter(
    (m): m is string => Boolean(m)
  );
  if (/^(Control|Alt|Shift|Meta)(Left|Right)$/.test(e.code)) {
    return { kind: "partial", text: shortcutLabel(mods.join("+")) };
  }
  const key =
    /^(?:Key([A-Z])|Digit(\d))$/.exec(e.code)?.slice(1).find(Boolean) ??
    (/^F([1-9]|1\d|2[0-4])$/.test(e.code) || Object.hasOwn(NAMED, e.code) ? e.code : null);
  if (!key) return { kind: "bad", reason: "这个键不能用作快捷键" };
  if (mods.length < 2) {
    return { kind: "bad", reason: "请至少用两个修饰键（Ctrl、Alt、Shift、Win）再加一个键" };
  }
  return { kind: "ok", shortcut: [...mods, key].join("+") };
}

/** 给人看的写法：`Ctrl+Super+Space` → `Ctrl + Win + 空格` */
export function shortcutLabel(shortcut: string): string {
  return shortcut
    .split("+")
    .filter(Boolean)
    .map((p) => (p === "Super" ? "Win" : (NAMED[p] ?? p)))
    .join(" + ");
}
