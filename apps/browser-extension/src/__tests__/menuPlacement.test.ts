import { describe, expect, it } from "vitest";
import { placeMenu, type Box } from "../menuPlacement";

const view = { width: 1280, height: 800 };
const field = (left: number, top: number, width = 300): Box => ({ left, top, width, height: 40 });
/** 浏览器自带的密码提示：从输入框下沿往下，可能比输入框宽 */
const clearOfNative = (f: Box, m: Box) => m.top + m.height <= f.top + f.height || m.left + m.width <= f.left;

describe("账号列表的位置", () => {
  it("右侧放得下就放右侧，底边和输入框对齐", () => {
    const f = field(490, 400);
    const m = placeMenu(f, 260, view);
    expect(m).toEqual({ left: 806, top: 180, width: 300, height: 260 });
    expect(clearOfNative(f, m)).toBe(true);
  });

  it("登录框靠右时放左侧", () => {
    const f = field(900, 400);
    const m = placeMenu(f, 260, view);
    expect(m).toEqual({ left: 584, top: 180, width: 300, height: 260 });
  });

  it("两边都窄时放上方；上方放不下但比下方宽裕也放上方，列表自己滚动", () => {
    const narrow = { width: 420, height: 800 };
    expect(placeMenu(field(60, 400), 260, narrow)).toEqual({ left: 60, top: 136, width: 300, height: 260 });
    const m = placeMenu(field(60, 200), 260, { width: 420, height: 300 });
    expect(m).toEqual({ left: 60, top: 8, width: 300, height: 188 });
  });

  it("只有下方放得下才放下方", () => {
    expect(placeMenu(field(60, 50), 260, { width: 420, height: 800 }).top).toBe(94);
  });

  it("靠近窗口顶部时往下挪到能完整显示；窗口再矮也不出界", () => {
    expect(placeMenu(field(490, 50), 260, view).top).toBe(8);
    const m = placeMenu(field(490, 50), 260, { width: 1280, height: 130 });
    expect(m).toMatchObject({ top: 8, height: 114 });
  });

  it("右侧不够理想宽度时缩窄一点，不挪走", () => {
    const m = placeMenu(field(400, 400, 360), 260, { width: 1060, height: 800 });
    expect(m).toMatchObject({ left: 776, width: 276 });
  });
});
