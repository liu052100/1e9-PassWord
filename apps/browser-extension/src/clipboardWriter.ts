// 离屏文档里的剪贴板写入与 30 秒清除逻辑（与 DOM 解耦，便于单元测试）。
//
// 扩展拿不到剪贴板读权限（不申请 clipboardRead），所以清除时无法核对剪贴板是否已被用户换成
// 别的内容：只在“最后一次由本扩展写入”之后满 30 秒才清，期间本扩展又复制了新内容则以新的为准。
// 浏览器 API 也无法把内容标记为不进系统剪贴板历史，这一点弹窗提示里如实说明。

export const CLEAR_AFTER_MS = 30_000;

export interface ClipboardWriterDeps {
  write(text: string): boolean;
  setTimeout(fn: () => void, ms: number): unknown;
}

export function createClipboardWriter(deps: ClipboardWriterDeps) {
  let generation = 0;
  return {
    copy(text: string): boolean {
      if (!deps.write(text)) return false;
      const mine = ++generation;
      deps.setTimeout(() => {
        if (mine === generation) deps.write("");
      }, CLEAR_AFTER_MS);
      return true;
    }
  };
}
