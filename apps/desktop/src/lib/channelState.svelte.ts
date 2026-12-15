import type { ChannelSettings, Request, Response } from "@1e9pw/ui-shared";

/** 切换结果：applied = agent 回了新状态；rechecked = 回包丢了，复查确认已生效；
 *  not_applied = 复查确认没生效；rejected = agent 明确拒绝；unknown = 复查也失败；busy = 已有写入在途 */
export type ChannelToggleResult =
  | { kind: "applied" | "rechecked" }
  | { kind: "not_applied"; reason: string }
  | { kind: "rejected"; message: string }
  | { kind: "unknown"; reason: string }
  | { kind: "busy" };

/**
 * 本机接入（命令行 / MCP）开关状态。放在 App 里跨页面保留：
 * 设置页重建时，写入中的开关仍然禁用；写入开始后，之前发出的查询一律作废，
 * 旧回包不能覆盖新值；界面只显示 agent 确认过的值，查不到就标“状态未知”。
 */
export class ChannelState {
  settings = $state<ChannelSettings | null>(null);
  unknown = $state(false);
  busy = $state(false);
  // 每次查询、每次写入都加一；查询回来时序号不是最新的就丢掉
  private seq = 0;

  constructor(private readonly request: (req: Request) => Promise<Response>) {}

  private async query(): Promise<ChannelSettings | null> {
    const res = await this.request({ type: "channel_config" });
    return res.type === "channel_settings" ? { cli: res.cli, mcp: res.mcp } : null;
  }

  /** 读一次当前状态；写入在途时不读（写完会给出最新值） */
  async refresh(): Promise<void> {
    if (this.busy) return;
    const mine = ++this.seq;
    let next: ChannelSettings | null = null;
    try {
      next = await this.query();
    } catch {
      next = null;
    }
    if (mine !== this.seq || this.busy) return; // 期间有更新的查询或写入，这次结果作废
    if (next) {
      this.settings = next;
      this.unknown = false;
    } else {
      this.unknown = true;
    }
  }

  async toggle(which: "cli" | "mcp", on: boolean): Promise<ChannelToggleResult> {
    if (this.busy) return { kind: "busy" };
    this.busy = true;
    this.seq++; // 作废之前发出的查询
    try {
      let res: Response | null = null;
      let lost = "";
      try {
        res = await this.request({ type: "channel_config", [which]: on });
      } catch (e: unknown) {
        lost = e instanceof Error ? e.message : String(e);
      }
      if (res && res.type === "channel_settings") {
        this.settings = { cli: res.cli, mcp: res.mcp };
        this.unknown = false;
        return { kind: "applied" };
      }
      // 没拿到确定结果：按复查结果说话
      let checked: ChannelSettings | null = null;
      let checkError = "";
      try {
        checked = await this.query();
      } catch (e: unknown) {
        checkError = e instanceof Error ? e.message : String(e);
      }
      if (!checked) {
        this.unknown = true;
        return { kind: "unknown", reason: lost || checkError || "没能读到当前状态" };
      }
      this.settings = checked;
      this.unknown = false;
      if (res && (res.type === "error" || res.type === "denied")) {
        return { kind: "rejected", message: res.message };
      }
      if (checked[which] === on) return { kind: "rechecked" };
      return { kind: "not_applied", reason: lost || "agent 没有确认" };
    } finally {
      this.seq++;
      this.busy = false;
    }
  }
}
