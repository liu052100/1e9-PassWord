// 防点击劫持：列表嵌在网页里，恶意网页可以把它变透明、盖住、挪位置，骗用户点中账号。
// 浏览器的 IntersectionObserver（trackVisibility）会如实告诉我们“这块内容此刻是否完整、不透明、没被挡住”，
// 网页改不了这个结论。只有连续看得见一小段时间后的点击和回车才算数。

/** 连续可见这么久才接受操作：挡住网页在点击前一瞬间才把列表挪到鼠标下面。 */
export const STEADY_MS = 250;
/** 持续看不见这么久，就在列表里说明原因。 */
export const BLOCKED_NOTICE_MS = 800;

export interface VisibilityEntry {
  isIntersecting: boolean;
  intersectionRatio: number;
  isVisible?: boolean;
}

export function createVisibilityGuard(now: () => number) {
  let visibleSince: number | null = null;
  return {
    update(entry: VisibilityEntry) {
      // 浏览器不支持 isVisible 时按看不见处理
      const ok = entry.isIntersecting && entry.intersectionRatio >= 0.95 && entry.isVisible === true;
      if (!ok) visibleSince = null;
      else visibleSince ??= now();
      return ok;
    },
    /** 列表换了内容或挪了位置，重新计时。 */
    restart() {
      if (visibleSince !== null) visibleSince = now();
    },
    allows(): boolean {
      return visibleSince !== null && now() - visibleSince >= STEADY_MS;
    }
  };
}

export function observeVisibility(target: Element, onEntry: (e: VisibilityEntry) => void): () => void {
  const io = new IntersectionObserver((entries) => entries.forEach((e) => onEntry(e as VisibilityEntry)), {
    threshold: [0, 0.5, 0.95, 1],
    trackVisibility: true,
    delay: 100
  } as IntersectionObserverInit);
  io.observe(target);
  return () => io.disconnect();
}
