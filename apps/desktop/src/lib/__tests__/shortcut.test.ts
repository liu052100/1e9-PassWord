import { describe, expect, it } from "vitest";
import { shortcutFromEvent, shortcutLabel } from "../shortcut";

const press = (code: string, mods = "") =>
  shortcutFromEvent({
    code,
    ctrlKey: mods.includes("c"),
    altKey: mods.includes("a"),
    shiftKey: mods.includes("s"),
    metaKey: mods.includes("m")
  });

describe("全局快捷键录入", () => {
  it("按物理键位生成固定写法", () => {
    expect(press("KeyP", "as")).toEqual({ kind: "ok", shortcut: "Alt+Shift+P" });
    expect(press("Digit1", "sc")).toEqual({ kind: "ok", shortcut: "Ctrl+Shift+1" });
    expect(press("F12", "ca")).toEqual({ kind: "ok", shortcut: "Ctrl+Alt+F12" });
    expect(press("Space", "cm")).toEqual({ kind: "ok", shortcut: "Ctrl+Super+Space" });
  });

  it("只按着修饰键时继续等", () => {
    expect(press("ShiftLeft", "as")).toEqual({ kind: "partial", text: "Alt + Shift" });
  });

  it("会抢走常用按键的组合和不支持的键不收", () => {
    expect(press("KeyC", "c").kind).toBe("bad");
    expect(press("KeyP", "s").kind).toBe("bad");
    expect(press("KeyP").kind).toBe("bad");
    expect(press("Delete", "ca").kind).toBe("bad");
    expect(press("Tab", "ca").kind).toBe("bad");
  });

  it("显示给人看的名字", () => {
    expect(shortcutLabel("Ctrl+Super+Space")).toBe("Ctrl + Win + 空格");
    expect(shortcutLabel("Ctrl+Alt+Backquote")).toBe("Ctrl + Alt + `");
  });
});
