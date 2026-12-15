// 插图位置：解锁页、空列表、后台离线页、首次设置欢迎页。
// 图片由美术素材放在 src/assets/art/（文件名见那里的 README.md）；目录为空或缺图时返回 null，
// 界面退回显示线条图标，所以先接好位置、后放图都不会让构建失败。
export type ArtSlot = "unlock" | "empty" | "offline" | "welcome";

const files = import.meta.glob("../assets/art/*.{png,webp,svg,jpg,jpeg,avif}", {
  eager: true,
  query: "?url",
  import: "default"
}) as Record<string, string>;

/** 每个位置认的文件名（不含扩展名），按顺序取第一个存在的 */
const SLOT_NAMES: Record<ArtSlot, string[]> = {
  unlock: ["unlock", "locked", "lock"],
  empty: ["empty", "empty-list", "empty-state"],
  offline: ["offline", "agent-offline"],
  welcome: ["welcome", "setup", "setup-welcome"]
};

const byBaseName = new Map<string, string>();
for (const [path, url] of Object.entries(files)) {
  const base = path.split("/").pop()!.replace(/\.[^.]+$/, "").toLowerCase();
  if (!byBaseName.has(base)) byBaseName.set(base, url);
}

export function artUrl(slot: ArtSlot): string | null {
  for (const name of SLOT_NAMES[slot]) {
    const url = byBaseName.get(name);
    if (url) return url;
  }
  return null;
}
