import { beforeEach, expect, test } from "vitest";
import { compareValues, loadSort, toggleSort, collapsed, toggleCollapsed, rowIndex, menuKey, menuPosition } from "../vaultList";

beforeEach(() => localStorage.clear());

test("排序按名称中的数字和时间戳比较，切换方向后重读偏好", () => {
  const sort = toggleSort(loadSort(), "title");
  expect(compareValues("账号2", "账号10", sort)).toBeLessThan(0);
  const reversed = toggleSort(sort, "title");
  expect(loadSort()).toEqual(reversed);
  expect(compareValues("账号2", "账号10", reversed)).toBeGreaterThan(0);
  const time = toggleSort(reversed, "updated_at");
  expect(compareValues("2026-01-01T03:00:00+08:00", "2026-01-01T00:00:00Z", time)).toBeGreaterThan(0);
  localStorage.setItem("pw.sort", "bad");
  expect(loadSort().column).toBe("updated_at");
});

test("侧栏和分区独立记忆", () => {
  expect(toggleCollapsed("groups", false)).toBe(true);
  expect(collapsed("groups")).toBe(true);
  expect(collapsed("templates")).toBe(false);
  toggleCollapsed("sidebar", false);
  toggleCollapsed("groups", true);
  expect(collapsed("sidebar")).toBe(true);
  expect(collapsed("groups")).toBe(false);
});

test("方向键不越过首尾，Home / End 和空格定位，其他按键交由页面处理", () => {
  expect(rowIndex("ArrowDown", 0, 3)).toBe(1);
  expect(rowIndex("ArrowDown", 2, 3)).toBe(2);
  expect(rowIndex("ArrowUp", 0, 3)).toBe(0);
  expect(rowIndex("Home", 1, 3)).toBe(0);
  expect(rowIndex("End", 1, 3)).toBe(2);
  expect(rowIndex(" ", 1, 3)).toBe(1);
  expect(rowIndex("Tab", 0, 3)).toBeUndefined();
});

test("菜单键和 Shift+F10 打开菜单，跳过不可用项循环移动，Enter 执行，Esc 关闭", () => {
  expect(menuKey("ContextMenu", false)).toBe("open");
  expect(menuKey("F10", true)).toBe("open");
  expect(menuKey("F10", false)).toBeUndefined();
  expect(menuKey("ArrowUp", false, 0, 4)).toBe(3);
  expect(menuKey("ArrowDown", false, 3, 4)).toBe(0);
  expect(menuKey("Enter", false, 2, 4)).toBe("execute");
  expect(menuKey("Escape", false, 2, 4)).toBe("close");
  expect(menuPosition(910, 690, 240, 220, 920, 700)).toEqual({ x: 670, y: 470 });
});
