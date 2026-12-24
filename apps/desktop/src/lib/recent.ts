import type { ItemSummary, LogEntry } from "@1e9pw/ui-shared";

/** 从访问日志（新的在前）里挑最近填充或复制过的条目，每个条目一次。 */
export function recentItems(log: LogEntry[], items: ItemSummary[], limit: number): ItemSummary[] {
  const byId = new Map(items.map((i) => [i.id, i]));
  const out: ItemSummary[] = [];
  for (const e of log) {
    if (out.length >= limit) break;
    const used =
      e.action === "read" &&
      (e.outcome === "allowed" || e.outcome === "confirmed") &&
      (e.detail === "copy" || e.detail === "fill");
    const item = used && e.item_id ? byId.get(e.item_id) : undefined;
    if (!item) continue;
    byId.delete(item.id);
    out.push(item);
  }
  return out;
}
