import { describe, expect, it } from "vitest";
import { STEADY_MS, createVisibilityGuard } from "../visibilityGuard";

const seen = { isIntersecting: true, intersectionRatio: 1, isVisible: true };

describe("列表只在稳定可见时接受点击", () => {
  function setup() {
    let t = 0;
    const g = createVisibilityGuard(() => t);
    return { g, pass: (ms: number) => (t += ms) };
  }

  it("要连续可见一小段时间；中途被挡或挪动就重新计时", () => {
    const { g, pass } = setup();
    expect(g.allows()).toBe(false);
    g.update(seen);
    pass(STEADY_MS - 1);
    expect(g.allows()).toBe(false);
    pass(1);
    expect(g.allows()).toBe(true);
    g.restart();
    expect(g.allows()).toBe(false);
    pass(STEADY_MS);
    expect(g.allows()).toBe(true);
    g.update({ ...seen, isVisible: false });
    pass(10_000);
    expect(g.allows()).toBe(false);
    g.restart();
    pass(10_000);
    expect(g.allows()).toBe(false);
  });

  it("只露出一部分、或浏览器不支持遮挡检测时不接受", () => {
    const { g, pass } = setup();
    for (const e of [{ ...seen, intersectionRatio: 0.5 }, { isIntersecting: true, intersectionRatio: 1 }]) {
      g.update(e);
      pass(10_000);
      expect(g.allows()).toBe(false);
    }
  });
});
