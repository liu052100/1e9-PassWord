import { describe, expect, it } from "vitest";
import type { ItemSummary, LogEntry } from "@1e9pw/ui-shared";
import { recentItems } from "../recent";

const item = (id: string) => ({ id, title: id }) as ItemSummary;
const log = (item_id: string | null, over: Partial<LogEntry> = {}) =>
  ({ action: "read", outcome: "allowed", detail: "copy", item_id, ...over }) as LogEntry;

describe("最近使用", () => {
  const items = ["a", "b", "c", "d"].map(item);
  it("按日志先后，每个条目一次，只算成功的复制和填充", () => {
    const entries = [
      log("b", { outcome: "denied" }),
      log("c", { detail: "display" }),
      log(null, { detail: "密码体检" }),
      log("a", { outcome: "confirmed", detail: "fill" }),
      log("d"),
      log("a"),
      log("已删除"),
      log("b")
    ];
    expect(recentItems(entries, items, 9).map((i) => i.id)).toEqual(["a", "d", "b"]);
    expect(recentItems(entries, items, 2).map((i) => i.id)).toEqual(["a", "d"]);
  });
});
