/** chrome.storage.local 中记录已触发重载的目标 agent 版本号，防止版本一直对不上时反复重载。 */
export const RELOADED_FOR_KEY = "reloadedFor";

export interface VersionReloadDeps {
  manifestVersion: string;
  getReloadedFor(): Promise<string | undefined>;
  setReloadedFor(version: string): Promise<void>;
  reload(): void;
}

/** 仅判断是否需要为该 agent_version 触发重载，不做任何写入或重载动作。 */
export function shouldReloadForAgentVersion(
  agentVersion: string | null | undefined,
  manifestVersion: string | null | undefined,
  reloadedFor: string | undefined
): string | null {
  const remote = typeof agentVersion === "string" ? agentVersion.trim() : "";
  const local = typeof manifestVersion === "string" ? manifestVersion.trim() : "";
  if (!remote || !local || remote === local) return null;
  if (reloadedFor === remote) return null;
  return remote;
}

/**
 * 对比握手拿到的 agent_version 与扩展自身的 manifest 版本：
 * - 版本相同：不重载
 * - 版本不同且 reloadedFor !== agent_version：先写入 reloadedFor，再调用 reload()
 * - 版本不同但 reloadedFor === agent_version：不再重载
 */
export async function maybeReloadForAgentVersion(
  agentVersion: string | null | undefined,
  deps: VersionReloadDeps
): Promise<boolean> {
  const seen = await deps.getReloadedFor();
  const target = shouldReloadForAgentVersion(agentVersion, deps.manifestVersion, seen);
  if (!target) return false;

  await deps.setReloadedFor(target);
  deps.reload();
  return true;
}
