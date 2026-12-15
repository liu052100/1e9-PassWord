import { describe, expect, it } from "vitest";
import { BUILTIN_TEMPLATE_IDS, ICONS, resolveIconName, templateIcon } from "../icons";

describe("模板图标映射", () => {
  it("6 个内置模板各有自己的图标", () => {
    for (const id of BUILTIN_TEMPLATE_IDS) {
      expect(templateIcon(id)).toBe(id);
      expect(Object.hasOwn(ICONS, id)).toBe(true);
    }
    expect(templateIcon("login", true)).toBe("login_high");
  });

  it("自定义模板 ID 和图标表里的其他名字撞上时仍回退到通用图标", () => {
    // trash / lock 等是界面图标，不能被自定义模板借用
    expect(templateIcon("trash")).toBe("template");
    expect(templateIcon("lock")).toBe("template");
    expect(templateIcon("tpl_custom_01")).toBe("template");
    expect(templateIcon("trash", true)).toBe("template");
  });

  it("原型链上的名字不会被当成图标", () => {
    expect(templateIcon("constructor")).toBe("template");
    expect(templateIcon("__proto__")).toBe("template");
    expect(resolveIconName("constructor")).toBe("template");
    expect(resolveIconName("toString")).toBe("template");
    expect(resolveIconName("hasOwnProperty")).toBe("template");
  });
});
