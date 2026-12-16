import type { DesktopBridge } from "./transport";
import {
  AUTO_CHECK_INITIAL_DELAY_MS,
  AUTO_CHECK_INTERVAL_MS,
  appendUpdateWarning,
  createUpdateScheduler,
  isVersionChangedError,
  normalizeInstallError,
  readAutoCheck,
  readLastCheckedAt,
  safeLocalStorage,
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

export interface InstallOutcome {
  ok: boolean;
  versionChanged: boolean;
  message?: string;
}

/**
 * 桌面端自动更新状态（由 App 持有，切换页面不丢检查结果、安装进度和错误）。
 */
export class UpdateState {
  currentVersion = $state<string | null>(null);
  info = $state<UpdateInfo | null>(null);
  checking = $state(false);
  checkError = $state<string | null>(null);
  lastCheckedAt = $state<string | null>(null);
  autoCheck = $state(true);

  installing = $state(false);
  installStage = $state<UpdateStage | "done" | null>(null);
  progress = $state<UpdateProgress | null>(null);
  installError = $state<string | null>(null);
  installWarnings = $state<string[]>([]);

  private readonly storage: StorageLike | null;
  private readonly scheduler: UpdateScheduler;
  private checkSeq = 0;

  constructor(
    private readonly bridge: Pick<DesktopBridge, "appVersion" | "updateCheck" | "updateInstall">,
    storage: StorageLike | null = safeLocalStorage(),
    private readonly mirror: () => string | null = () => null
  ) {
    this.storage = storage;
    this.autoCheck = readAutoCheck(storage);
    this.lastCheckedAt = readLastCheckedAt(storage);
    void this.bridge
      .appVersion()
      .then((ver) => {
        if (ver && !this.currentVersion) this.currentVersion = ver;
      })
      .catch(() => {
        // 忽略读取版本号失败，首次检查更新后会由 UpdateInfo.current 补齐
      });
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

  /** 安装进行中或已启动安装器期间挡住所有会产生未保存编辑的操作。 */
  get editingBlocked(): boolean {
    return this.installing || this.installStage === "done";
  }

  /** 切换自动检查；返回 false 表示写入 localStorage 失败（仅本次会话有效）。 */
  setAutoCheck(enabled: boolean): boolean {
    this.autoCheck = enabled;
    const saved = writeAutoCheck(this.storage, enabled);
    this.scheduler.setEnabled(enabled);
    return saved;
  }

  async check(silent = false): Promise<UpdateInfo | null> {
    if (this.checking || this.installing) return this.info;
    const mine = ++this.checkSeq;
    this.checking = true;
    // 重新检查时清掉旧的安装错误和警告，避免过期提示误导
    this.installError = null;
    this.installWarnings = [];
    if (this.installStage !== "done") {
      this.installStage = null;
      this.progress = null;
    }
    if (!silent) this.checkError = null;
    try {
      const res = await this.bridge.updateCheck(this.mirror());
      if (mine !== this.checkSeq || this.installing) return this.info;
      this.info = res;
      if (res.current) this.currentVersion = res.current;
      if (res.checked_at) {
        this.lastCheckedAt = res.checked_at;
        writeLastCheckedAt(this.storage, res.checked_at);
      }
      this.checkError = res.error ?? null;
      this.installError = null;
      return res;
    } catch (e: unknown) {
      if (mine !== this.checkSeq) return this.info;
      this.info = null;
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

  async install(expectedVersion: string): Promise<InstallOutcome> {
    if (this.checking || this.editingBlocked || !expectedVersion || expectedVersion !== this.availableVersion) {
      return { ok: false, versionChanged: false };
    }
    this.installing = true;
    this.installError = null;
    this.installWarnings = [];
    this.installStage = "download";
    this.progress = { stage: "download", downloaded: 0, total: null };
    try {
      await this.bridge.updateInstall(
        expectedVersion,
        this.mirror(),
        (p) => {
          this.progress = p;
          this.installStage = p.stage;
        },
        (warn) => {
          this.installWarnings = appendUpdateWarning(this.installWarnings, warn);
        }
      );
      this.installStage = "done";
      this.installing = false;
      return { ok: true, versionChanged: false };
    } catch (e: unknown) {
      this.installing = false;
      this.installStage = null;
      if (isVersionChangedError(e)) {
        this.progress = null;
        const info = await this.check(false);
        let message: string;
        if (!info || info.error) {
          message = `检查更新失败：${this.checkError || "请稍后重试"}`;
        } else if (this.availableVersion) {
          message = "发现的新版本已变化，已刷新更新说明，请重新确认后再更新";
        } else {
          message = `当前已是最新版本 v${info.current}`;
        }
        return { ok: false, versionChanged: true, message };
      }
      const msg = normalizeInstallError(e);
      this.installError = msg;
      return { ok: false, versionChanged: false, message: msg };
    }
  }

  destroy(): void {
    this.scheduler.destroy();
  }
}
