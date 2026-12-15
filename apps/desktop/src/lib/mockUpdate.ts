import { APP_VERSION, type UpdateInfo, type UpdateProgress } from "./update";

export type MockUpdateScene = "latest" | "available" | "check_fail" | "verify_fail";

export function parseMockUpdateScene(raw: string | null | undefined): MockUpdateScene {
  switch (raw) {
    case "available":
      return "available";
    case "check_fail":
      return "check_fail";
    case "verify_fail":
    case "install_fail":
      return "verify_fail";
    default:
      return "latest";
  }
}

export interface MockUpdateDriverOptions {
  scene?: MockUpdateScene;
  currentVersion?: string;
  now?: () => string;
  stepDelayMs?: number;
  sleep?: (ms: number) => Promise<void>;
}

const MOCK_RELEASE_VERSION = "0.2.0";
const MOCK_RELEASE_DATE = "2026-12-20T08:00:00Z";
const MOCK_CURRENT_DATE = "2026-12-15T08:00:00Z";
const MOCK_PACKAGE_BYTES = 12 * 1024 * 1024;
const MOCK_RELEASE_NOTES =
  "本次更新带来自动更新与多项体验改进：\n\n" +
  "1. 支持在桌面程序与命令行中检查更新，下载后自动通过内置公钥验证签名并安装。\n" +
  "2. 安装完成后自动重启后台代理（pw agent），SSH 代理与浏览器插件无需手动重连。\n" +
  "3. 优化设置页导航与底部状态行提示，统一浅色与深色主题观感。";

const defaultSleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

/** 仅供开发 / 测试构建使用的可控假更新驱动；正式构建里会被 Vite 完整摇掉。 */
export function createMockUpdateDriver(options: MockUpdateDriverOptions = {}) {
  let scene: MockUpdateScene = options.scene ?? "latest";
  const currentVersion = options.currentVersion ?? APP_VERSION;
  const now = options.now ?? (() => new Date().toISOString());
  const stepDelayMs = options.stepDelayMs ?? 80;
  const sleep = options.sleep ?? defaultSleep;
  let checks = 0;

  async function waitStep() {
    if (stepDelayMs > 0) await sleep(stepDelayMs);
  }

  return {
    setScene(next: MockUpdateScene) {
      scene = next;
    },
    checkCount() {
      return checks;
    },
    async updateCheck(): Promise<UpdateInfo> {
      checks += 1;
      const checked_at = now();
      if (scene === "check_fail") {
        return {
          current: currentVersion,
          latest: null,
          available: false,
          notes: null,
          pub_date: null,
          checked_at,
          error: "无法连接 GitHub 检查更新（网络已断开），请检查网络连接后重试"
        };
      }
      if (scene === "available" || scene === "verify_fail") {
        return {
          current: currentVersion,
          latest: MOCK_RELEASE_VERSION,
          available: true,
          notes: MOCK_RELEASE_NOTES,
          pub_date: MOCK_RELEASE_DATE,
          checked_at,
          error: null
        };
      }
      return {
        current: currentVersion,
        latest: currentVersion,
        available: false,
        notes: null,
        pub_date: MOCK_CURRENT_DATE,
        checked_at,
        error: null
      };
    },
    async updateInstall(onProgress?: (progress: UpdateProgress) => void): Promise<void> {
      if (scene !== "available" && scene !== "verify_fail") {
        throw new Error("当前没有可安装的新版本");
      }
      const total = MOCK_PACKAGE_BYTES;
      const checkpoints = [0, 0.35, 0.72, 1];
      for (const ratio of checkpoints) {
        onProgress?.({
          stage: "download",
          downloaded: Math.round(total * ratio),
          total
        });
        await waitStep();
      }
      onProgress?.({ stage: "verify", downloaded: total, total });
      await waitStep();
      if (scene === "verify_fail") {
        throw new Error("签名验证失败，已停止安装");
      }
      onProgress?.({ stage: "install", downloaded: total, total });
      await waitStep();
    }
  };
}
