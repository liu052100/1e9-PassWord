/**
 * 核对后台程序（pw agent）和桌面程序的版本。
 *
 * 两者由同一个安装包装上，版本应当一致。不一致通常是更新没装完（安装程序换不掉正在运行的 pw.exe），
 * 或者旧的后台程序还在运行：这时新界面发出的新请求会被旧后台直接断开，只看到“通道已关闭”之类的报错。
 * 这里只负责比较和给出提示文字，不做任何修复动作。
 */

function normalize(version: string | null | undefined): string {
  if (!version) return "";
  return version.trim().replace(/^v/i, "").split("+")[0];
}

/** 版本不同返回给用户看的提示；相同或任一边拿不到版本时返回 null（宁可不提示也不误报）。 */
export function agentVersionMismatchText(
  agentVersion: string | null | undefined,
  appVersion: string | null | undefined
): string | null {
  const agent = normalize(agentVersion);
  const app = normalize(appVersion);
  if (!agent || !app || agent === app) return null;
  return (
    `后台程序版本 ${agent} 和桌面程序版本 ${app} 不一致，可能是上次更新没装完或旧的后台程序还在运行，部分功能会出错。` +
    "请关闭桌面程序后重新运行安装程序；仍提示就重启电脑后再打开。"
  );
}
