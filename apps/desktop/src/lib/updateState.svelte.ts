import type { DesktopBridge } from "./transport";
import {
  AUTO_CHECK_INITIAL_DELAY_MS,
  AUTO_CHECK_INTERVAL_MS,
  createUpdateScheduler,
  normalizeInstallError,
  readAutoCheck,
  readLastCheckedAt,
  writeAutoCheck,
  writeLastCheckedAt,
  type StorageLike,
  type UpdateInfo,
  type UpdateProgress,
  type UpdateScheduler,
  type UpdateStage
} from "./update";

declare const __PW_DESKTOP_MOCK__: boolean;

function resolveInitialDelayMs(): number {
  if (__PW_DESKTOP_MOCK__ && typeof window !== "undefined") {
    const raw = new URLSearchParams(window.location.search).get("update_delay");
    if (raw !== null) {
      const parsed = Number(raw);
      if (Number.isFinite(parsed) && parsed >= 0) return parsed;
    }
  }
  return AUTO_CHECK_INITIAL_DELAY_MS;
}

/**
 * 桌面端自动更新状态（由 App 持有，切换页面不丢检查结果、安装进度和错误）。
 */
export class UpdateState {
  info = $state<UpdateInfo | null>(null);
  checking = $state(false);
  checkError = $state<string | null>(null);
  lastCheckedAt = $state<string | null>(null);
  autoCheck = $state(true);

  installing = $state(false);
  installStage = $state<UpdateStage | "done" | null>(null);
  progress = $state<UpdateProgress | null>(null);
  installError = $state<string | null>(null);

  private readonly storage: StorageLike | null;
  private readonly scheduler: UpdateScheduler;
  private checkSeq = 0;

  constructor(
    private readonly bridge: Pick<DesktopBridge, "updateCheck" | "updateInstall">,
    storage: StorageLike | null = typeof localStorage !== "undefined" ? localStorage : null
  ) {
    this.storage = storage;
    this.autoCheck = readAutoCheck(storage);
    this.lastCheckedAt = readLastCheckedAt(storage);
    this.scheduler = createUpdateScheduler({
      enabled: this.autoCheck,
      initialDelayMs: resolveInitialDelayMs(),
      intervalMs: AUTO_CHECK_INTERVAL_MS,
      onCheck: () => {
        void this.check(true);
      }
    });
  }

  get availableVersion(): string | null {
    return this.info?.available && this.info.latest ? this.info.latest : null;
  }

  setAutoCheck(enabled: boolean): void {
    this.autoCheck = enabled;
    writeAutoCheck(this.storage, enabled);
    this.scheduler.setEnabled(enabled);
  }

  async check(silent = false): Promise<UpdateInfo | null> {
    if (this.checking || this.installing) return this.info;
    const mine = ++this.checkSeq;
    this.checking = true;
    if (!silent) this.checkError = null;
    try {
      const res = await this.bridge.updateCheck();
      if (mine !== this.checkSeq) return this.info;
      this.info = res;
      if (res.checked_at) {
        this.lastCheckedAt = res.checked_at;
        writeLastCheckedAt(this.storage, res.checked_at);
      }
      this.checkError = res.error ?? null;
      return res;
    } catch (e: unknown) {
      if (mine !== this.checkSeq) return this.info;
      const msg = e instanceof Error ? e.message : String(e);
      if (!silent) {
        this.checkError = msg || "检查更新失败，请稍后重试";
      }
      return null;
    } finally {
      if (mine === this.checkSeq) {
        this.checking = false;
      }
    }
  }

  async install(): Promise<boolean> {
    if (this.installing) return false;
    this.installing = true;
    this.installError = null;
    this.installStage = "download";
    this.progress = { stage: "download", downloaded: 0, total: null };
    try {
      await this.bridge.updateInstall((p) => {
        this.progress = p;
        this.installStage = p.stage;
      });
      this.installStage = "done";
      return true;
    } catch (e: unknown) {
      this.installError = normalizeInstallError(e);
      this.installStage = null;
      return false;
    } finally {
      this.installing = false;
    }
  }

  destroy(): void {
    this.scheduler.destroy();
  }
}
