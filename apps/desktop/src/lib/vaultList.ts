export const columns = [
  ["title", "名称"], ["group_name", "分组"], ["template", "类型"], ["updated_at", "修改时间"]
] as const;
type Column = typeof columns[number][0];
type Sort = { column: Column; descending: boolean };
type Section = "groups" | "templates" | "sidebar";

function read(key: string) {
  try { return localStorage.getItem(key); } catch { return null; }
}

function save(key: string, value: string) {
  try { localStorage.setItem(key, value); } catch { /* 存储不可用时仍可在本次会话中操作 */ }
}

export function collapsed(section: Section) {
  return read("pw.collapsed." + section) === "true";
}

export function toggleCollapsed(section: Section, current: boolean) {
  save("pw.collapsed." + section, String(!current));
  return !current;
}

export function loadSort(): Sort {
  const value = read("pw.sort");
  for (const [column] of columns) {
    if (value === column || value === "-" + column) return { column, descending: value !== column };
  }
  return { column: "updated_at", descending: true };
}

export function toggleSort(current: Sort, column: Column): Sort {
  const descending = current.column === column ? !current.descending : column === "updated_at";
  save("pw.sort", (descending ? "-" : "") + column);
  return { column, descending };
}

const collator = new Intl.Collator("zh-CN", { numeric: true });
export function compareValues(a: string, b: string, sort: Sort) {
  const order = sort.column === "updated_at" ? Date.parse(a) - Date.parse(b) : collator.compare(a, b);
  return sort.descending ? -order : order;
}

export function rowIndex(key: string, index: number, length: number) {
  switch (key) {
    case "ArrowDown": return Math.min(length - 1, index + 1);
    case "ArrowUp": return Math.max(0, index - 1);
    case "Home": return 0;
    case "End": return length - 1;
    case " ": return index;
  }
}

export function menuKey(key: string, shift: boolean, index = 0, length = 0) {
  if (key === "ContextMenu" || (shift && key === "F10")) return "open";
  if (!length) return;
  switch (key) {
    case "ArrowUp": return (index + length - 1) % length;
    case "ArrowDown": return (index + 1) % length;
    case "Enter": return "execute";
    case "Escape": return "close";
  }
}

export function menuPosition(x: number, y: number, width: number, height: number, vw: number, vh: number) {
  return {
    x: Math.max(0, x + width > vw ? x - width : x),
    y: Math.max(0, y + height > vh ? y - height : y)
  };
}
