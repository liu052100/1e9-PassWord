import { getVersion as getAppVersion } from "@tauri-apps/api/app";
import { invoke as invokeTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import {
  createMockAgent,
  defaultEndpointLabel,
  detectDesktopOs,
  translateDeniedMessage,
  translateErrorMessage,
  type FieldTarget,
  type HighSensitivityPromptInfo,
  type MockShareScenario,
  type Mode,
  type PasswordPolicy,
  type Request,
  type Response
} from "@1e9pw/ui-shared";
import { MOCK_APP_VERSION, createMockUpdateDriver, parseMockUpdateScene } from "./mockUpdate";
import { REPO_URL, type UpdateInfo, type UpdateProgress, type UpdateStage } from "./update";

export type { UpdateInfo, UpdateProgress, UpdateStage };

/** 只有测试 / 开发构建（vite --mode mock 或 vite dev）才带假 agent 和假数据；正式构建里是 false，相关代码整个被摇掉。 */
declare const __PW_DESKTOP_MOCK__: boolean;

function normalizeResponseError(res: Response): Response {
  if (res.type === "error") {
    return {
      ...res,
      message: translateErrorMessage(res.code, res.message)
    };
  }
  if (res.type === "denied") {
    return {
      ...res,
      message: translateDeniedMessage(res.reason, res.message)
    };
  }
  return res;
}

export interface DesktopInfo {
  platform: string;
  material: "mica" | "none";
  pipe_path: string;
  mock_mode: boolean;
}

export interface PwCliInfo {
  path: string | null;
  version: string | null;
  on_path: boolean;
}

export type McpClientId = "claude_code" | "codex" | "cursor" | "vscode" | "windsurf";
export type McpClientState = "not_configured" | "stdio" | "http" | "other" | "unreadable";

export interface McpClientInfo {
  id: McpClientId;
  name: string;
  config_path: string;
  installed: boolean;
  state: McpClientState;
  writable: boolean;
  note: string | null;
}

export interface McpClientInstallResult {
  config_path: string;
  backup_path: string | null;
  method: "cli" | "file";
}

export type SecretCopySource =
  | { source: "field"; item_id: string; field_id: string; version?: number }
  | { source: "totp"; target: FieldTarget }
  | { source: "generated_password"; policy?: PasswordPolicy };

export class AgentOfflineError extends Error {
  readonly endpoint: string;
  readonly detail: string;
  constructor(endpoint: string, detail: string) {
    super(`后台程序未运行（${endpoint}）：${detail}`);
    this.name = "AgentOfflineError";
    this.endpoint = endpoint;
    this.detail = detail;
  }
}

export interface QuickSearchState {
  /** 开着时关闭主窗口后程序留在托盘 */
  enabled: boolean;
  shortcut: string;
  /** 快捷键是否真的生效 */
  active: boolean;
  /** 没生效的原因（如被别的程序占用） */
  error: string | null;
  /** Wayland 会话：要用户在系统设置里绑定 `command` */
  wayland: boolean;
  command: string;
  /** 登录系统后自动在后台启动 */
  autostart: boolean;
}

/** 快速搜索小窗和桌面程序之间的消息 */
export interface QuickWindow {
  /** 页面能用了，可以显示 */
  ready(): Promise<void>;
  hide(): Promise<void>;
  focus(): Promise<void>;
  /** 开始 / 结束等本机确认：等的时候不置顶，免得盖住系统的确认框 */
  confirming(on: boolean): Promise<void>;
  /** 收起小窗、打开主窗口；带编号就跳到那个条目 */
  openMain(itemId?: string): Promise<void>;
  onOpen(cb: () => void): () => void;
  /** 小窗被快捷键、托盘或设置收起了 */
  onClose(cb: () => void): () => void;
  onBlur(cb: () => void): () => void;
}

export interface DesktopBridge {
  isTauri: boolean;
  getDesktopInfo(): Promise<DesktopInfo>;
  request(req: Request): Promise<Response>;
  startAgent(): Promise<void>;
  copySecret(src: SecretCopySource): Promise<number>;
  /** 复制前端已经持有的机密文本（如初始化刚拿到的额外密钥）：同样排除剪贴板历史并 30 秒后清除。 */
  copySecretText(text: string): Promise<number>;
  copyPlain(text: string): Promise<void>;
  pickOpenFile(title: string, extensions: string[]): Promise<string | null>;
  pickSaveFile(title: string, defaultName: string): Promise<string | null>;
  pickFolder(title: string): Promise<string | null>;
  pwCliInfo(): Promise<PwCliInfo>;
  mcpClients(): Promise<McpClientInfo[]>;
  mcpClientInstall(id: McpClientId): Promise<McpClientInstallResult>;
  appVersion(): Promise<string | null>;
  quickSearchState(): Promise<QuickSearchState>;
  /** 快捷键注册不上时抛出原因，原来的设置不变 */
  quickSearchSet(enabled: boolean, shortcut: string): Promise<QuickSearchState>;
  autostartSet(on: boolean): Promise<QuickSearchState>;
  /** 小窗里选了“打开条目”（主窗口用） */
  onOpenItem(cb: (itemId: string) => void): () => void;
  quick: QuickWindow;
  /** 用系统浏览器打开项目 GitHub 仓库（地址固定，见 update.ts 的 REPO_URL） */
  openRepo(): Promise<void>;
  updateCheck(mirror: string | null): Promise<UpdateInfo>;
  updateInstall(
    expectedVersion: string,
    mirror: string | null,
    onProgress?: (progress: UpdateProgress) => void,
    onWarning?: (message: string) => void
  ): Promise<void>;
}

export function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

/** 订阅事件，返回取消函数；还没订阅成功就取消也不会漏掉。 */
/** 只听发给 `label` 这个窗口的事件：不指定的话，别的窗口的事件（例如失焦）也会收到。 */
function subscribe<T>(
  label: "main" | "quick",
  event: string,
  cb: (payload: T) => void,
  registering?: Promise<unknown>[]
): () => void {
  const pending = listen<T>(event, (e) => cb(e.payload), { target: { kind: "WebviewWindow", label } });
  registering?.push(pending);
  return () => void pending.then((stop) => stop());
}

export function createDesktopBridge(
  onConfirmHighSensitivity?: (info: HighSensitivityPromptInfo) => Promise<boolean>
): DesktopBridge {
  if (isTauriRuntime()) {
    const quickEvents: Promise<unknown>[] = [];
    return {
      isTauri: true,
      getDesktopInfo: () => invokeTauri<DesktopInfo>("desktop_info"),
      async request(req: Request): Promise<Response> {
        try {
          const res = await invokeTauri<Response>("agent_request", { request: req });
          return normalizeResponseError(res);
        } catch (err: unknown) {
          if (err && typeof err === "object" && "kind" in err) {
            const te = err as { kind: string; endpoint?: string; detail?: string; message?: string };
            if (te.kind === "agent_offline") {
              throw new AgentOfflineError(te.endpoint ?? defaultEndpointLabel(), te.detail ?? "未连接");
            }
            throw new Error(te.message ?? te.detail ?? "本机通道通讯失败");
          }
          throw err instanceof Error ? err : new Error(String(err));
        }
      },
      async startAgent(): Promise<void> {
        await invokeTauri("start_agent");
      },
      async copySecret(src: SecretCopySource): Promise<number> {
        const ack = await invokeTauri<{ clear_after_secs: number }>("copy_secret", { source: src });
        return ack.clear_after_secs;
      },
      async copySecretText(text: string): Promise<number> {
        const ack = await invokeTauri<{ clear_after_secs: number }>("copy_secret_text", { text });
        return ack.clear_after_secs;
      },
      async copyPlain(text: string): Promise<void> {
        await invokeTauri("copy_plain", { text });
      },
      pickOpenFile: (title, extensions) =>
        invokeTauri<string | null>("pick_open_file", { title, extensions }),
      pickSaveFile: (title, defaultName) =>
        invokeTauri<string | null>("pick_save_file", { title, defaultName }),
      pickFolder: (title) => invokeTauri<string | null>("pick_folder", { title }),
      pwCliInfo: () => invokeTauri<PwCliInfo>("pw_cli_info"),
      mcpClients: () => invokeTauri<McpClientInfo[]>("mcp_clients"),
      mcpClientInstall: (id) => invokeTauri<McpClientInstallResult>("mcp_client_install", { id }),
      appVersion: () => getAppVersion().catch(() => null),
      quickSearchState: () => invokeTauri<QuickSearchState>("quick_search_state"),
      quickSearchSet: (enabled, shortcut) =>
        invokeTauri<QuickSearchState>("quick_search_set", { enabled, shortcut }),
      autostartSet: (on) => invokeTauri<QuickSearchState>("desktop_autostart_set", { on }),
      onOpenItem: (cb) => subscribe<string>("main", "open-item", cb),
      quick: {
        async ready() {
          // 登记事件也要走一趟后台；没登记完就显示，会漏掉第一次弹出的通知
          await Promise.all(quickEvents);
          await invokeTauri<void>("quick_ready");
        },
        hide: () => invokeTauri<void>("quick_hide"),
        focus: () => invokeTauri<void>("quick_focus"),
        confirming: (on) => invokeTauri<void>("quick_confirming", { on }),
        openMain: (itemId) => invokeTauri<void>("quick_open_main", { itemId: itemId ?? null }),
        onOpen: (cb) => subscribe<null>("quick", "quick-open", cb, quickEvents),
        onClose: (cb) => subscribe<null>("quick", "quick-close", cb, quickEvents),
        onBlur: (cb) => subscribe<null>("quick", "tauri://blur", cb, quickEvents)
      },
      openRepo: () => invokeTauri<void>("open_repo"),
      updateCheck: (mirror) => invokeTauri<UpdateInfo>("update_check", { mirror }),
      async updateInstall(
        expectedVersion: string,
        mirror: string | null,
        onProgress?: (progress: UpdateProgress) => void,
        onWarning?: (message: string) => void
      ): Promise<void> {
        let unlistenProgress: (() => void) | null = null;
        let unlistenWarning: (() => void) | null = null;
        try {
          if (onProgress) {
            unlistenProgress = await listen<UpdateProgress>("update-progress", (event) => {
              onProgress(event.payload);
            });
          }
          if (onWarning) {
            unlistenWarning = await listen<string>("update-warning", (event) => {
              const msg = typeof event.payload === "string" ? event.payload.trim() : "";
              if (msg) onWarning(msg);
            });
          }
          await invokeTauri<void>("update_install", { expectedVersion, mirror });
        } catch (err: unknown) {
          throw err instanceof Error ? err : new Error(String(err));
        } finally {
          unlistenProgress?.();
          unlistenWarning?.();
        }
      }
    };
  }

  if (__PW_DESKTOP_MOCK__) {
    return createMockBridge(onConfirmHighSensitivity);
  }
  return createUnavailableBridge();
}

/** 正式构建在普通浏览器里打开时：没有本机通道，也不提供任何假数据。 */
function createUnavailableBridge(): DesktopBridge {
  const fail = async (): Promise<never> => {
    throw new AgentOfflineError(defaultEndpointLabel(), "请在 1e9-PassWord 桌面程序中打开");
  };
  const updateUnavailable = async (): Promise<never> => {
    throw new Error("自动更新仅在 1e9-PassWord 桌面程序中可用");
  };
  return {
    isTauri: false,
    async getDesktopInfo(): Promise<DesktopInfo> {
      return { platform: detectDesktopOs(), material: "none", pipe_path: defaultEndpointLabel(), mock_mode: false };
    },
    request: fail,
    startAgent: fail,
    copySecret: fail,
    copySecretText: fail,
    copyPlain: fail,
    pickOpenFile: async () => null,
    pickSaveFile: async () => null,
    pickFolder: async () => null,
    pwCliInfo: fail,
    mcpClients: fail,
    mcpClientInstall: fail,
    appVersion: async () => null,
    quickSearchState: fail,
    quickSearchSet: fail,
    autostartSet: fail,
    onOpenItem: () => () => {},
    quick: {
      ready: async () => {},
      hide: async () => {},
      focus: async () => {},
      confirming: async () => {},
      openMain: async () => {},
      onOpen: () => () => {},
      onClose: () => () => {},
      onBlur: () => () => {}
    },
    async openRepo(): Promise<void> {
      window.open(REPO_URL, "_blank", "noopener,noreferrer");
    },
    updateCheck: updateUnavailable,
    updateInstall: updateUnavailable
  };
}

function createMockBridge(
  onConfirmHighSensitivity?: (info: HighSensitivityPromptInfo) => Promise<boolean>
): DesktopBridge {
  // 浏览器 / Playwright 预览与测试模式：使用共享假 agent，支持 URL 场景参数驱动
  const params = new URLSearchParams(typeof window !== "undefined" ? window.location.search : "");
  const scene = params.get("scene");
  const urlMode = (params.get("mode") === "sync" ? "sync" : "local") as Mode;
  let simulatedOffline = scene === "offline";
  const simulateMissingPw = params.get("pw_missing") === "1";
  // 测试用：fail_channel=set 让“切换本机接入”的请求抛异常一次（之后的查询正常）；
  // fail_channel=all 让所有 channel_config 请求都抛异常（模拟查不到状态）
  const failChannel = params.get("fail_channel");
  let channelFailArmed = failChannel === "set";
  const parsedStepMs = Number(params.get("update_step_ms"));
  const updateDriver = createMockUpdateDriver({
    scene: parseMockUpdateScene(params.get("update")),
    stepDelayMs: params.has("update_step_ms") && Number.isFinite(parsedStepMs) && parsedStepMs >= 0 ? parsedStepMs : 80
  });

  const shareSceneParam = params.get("share_scene") as MockShareScenario | null;
  const mock = createMockAgent({
    initialized: scene === "setup" ? false : true,
    locked: scene === "unlock" ? true : false,
    mode: urlMode,
    channel: "desktop",
    // 不设时任意主密码都能解锁
    masterPassword: params.get("master") ?? undefined,
    shareScenario: shareSceneParam ?? undefined,
    // 默认与桌面版本一致；agent_version=0.1.3 这类参数用来模拟更新没装完
    agentVersion: params.get("agent_version") ?? MOCK_APP_VERSION,
    onConfirmHighSensitivity
  });

  let clearTimer: ReturnType<typeof setTimeout> | null = null;

  // 快速搜索：?quick=wayland 模拟 Wayland，?quick=busy 模拟默认快捷键被占；Ctrl+Alt+K 总是被占
  const quickParam = params.get("quick");
  const quickState: QuickSearchState = {
    enabled: true,
    shortcut: "Alt+Shift+P",
    active: quickParam === null,
    error: quickParam === "busy" ? "Alt+Shift+P 已被别的程序占用，请换一个快捷键" : null,
    wayland: quickParam === "wayland",
    command: '"/usr/bin/1e9-password-desktop" --quick',
    autostart: false
  };
  const quickEvents = new EventTarget();
  const onQuick = (name: string, cb: (detail: string) => void) => {
    const listener = (e: Event) => cb((e as CustomEvent<string>).detail);
    quickEvents.addEventListener(name, listener);
    return () => quickEvents.removeEventListener(name, listener);
  };

  const mockMcpClients: McpClientInfo[] = [
    {
      id: "claude_code",
      name: "Claude Code",
      config_path: "~/.claude.json",
      installed: true,
      state: "not_configured",
      writable: true,
      note: "已检测到 claude 命令，可一键写入用户级配置"
    },
    {
      id: "codex",
      name: "Codex",
      config_path: "~/.codex/config.toml",
      installed: true,
      state: "stdio",
      writable: true,
      note: "已配置为本地 stdio（pw mcp）"
    },
    {
      id: "cursor",
      name: "Cursor",
      config_path: "~/.cursor/mcp.json",
      installed: true,
      state: "not_configured",
      writable: true,
      note: "尚未配置 pw，写入前会备份原文件"
    },
    {
      id: "vscode",
      name: "VS Code",
      config_path: "~/.config/Code/User/mcp.json",
      installed: true,
      state: "unreadable",
      writable: false,
      note: "配置文件包含注释或非标准 JSON，无法自动改写，请手动复制配置"
    },
    {
      id: "windsurf",
      name: "Windsurf",
      config_path: "~/.codeium/windsurf/mcp_config.json",
      installed: false,
      state: "not_configured",
      writable: true,
      note: "配置文件尚不存在，写入时将自动新建"
    }
  ];

  // 测试控制台（只在假 agent 构建里存在）：让某类请求挂起、乱序或失败，并记下发出的请求。
  // 请求分类：type；channel_config 再分 ":get" / ":set"。
  // phase "before" = 请求还没到 agent 就挂起/失败；"after" = agent 已执行，回包挂起/丢失。
  type Phase = "before" | "after";
  interface Hold { id: string; key: string; phase: Phase; arrived: boolean; release?: (fail: boolean) => void; }
  const holds: Hold[] = [];
  const failing = new Map<string, Phase>();
  const requestLog: { key: string; req: unknown }[] = [];
  let holdSeq = 0;
  const keyOf = (req: Request): string =>
    req.type === "channel_config"
      ? `channel_config:${req.cli !== undefined || req.mcp !== undefined ? "set" : "get"}`
      : req.type;
  const lostReply = () => new Error("模拟与 pw agent 的连接中断");
  function armHold(key: string, phase: Phase, id = `h${++holdSeq}`): string {
    holds.push({ id, key, phase, arrived: false });
    return id;
  }
  for (const spec of params.getAll("hold")) {
    // ?hold=list_groups 在页面一打开就挂起第一次该类请求，id 为 "url-<key>"
    armHold(spec, "before", `url-${spec}`);
  }
  const ctl = {
    hold: (key: string, phase: Phase = "before") => armHold(key, phase),
    arrived: (id: string) => holds.find((h) => h.id === id)?.arrived ?? false,
    release: (id: string, fail = false) => {
      const h = holds.find((x) => x.id === id);
      if (!h?.release) return false;
      holds.splice(holds.indexOf(h), 1);
      h.release(fail);
      return true;
    },
    failWhile: (key: string, phase: Phase = "before") => void failing.set(key, phase),
    stopFailing: (key: string) => void failing.delete(key),
    requests: (key?: string) =>
      JSON.parse(JSON.stringify(key ? requestLog.filter((r) => r.key === key) : requestLog)),
    /** 绕过界面直接问 agent（改假数据或核对 agent 状态用） */
    peek: async (req: Request) => mock.request(req, "desktop"),
    /** 发桌面程序的事件：quick-open / quick-close / quick-blur（小窗）、open-item（主窗口） */
    emit: (name: string, detail = "") => void quickEvents.dispatchEvent(new CustomEvent(name, { detail })),
    setUpdateScene: (next: string) => updateDriver.setScene(parseMockUpdateScene(next))
  };
  if (typeof window !== "undefined") {
    (window as unknown as { __pwMockCtl: typeof ctl }).__pwMockCtl = ctl;
  }

  async function runWithControls(req: Request): Promise<Response> {
    const key = keyOf(req);
    requestLog.push({ key, req: JSON.parse(JSON.stringify(req)) });
    const hold = holds.find((h) => h.key === key && !h.arrived);
    const failPhase = failing.get(key);
    if (failPhase === "before") throw lostReply();
    const wait = (h: Hold) =>
      new Promise<void>((resolve, reject) => {
        h.arrived = true;
        h.release = (fail) => (fail ? reject(lostReply()) : resolve());
      });
    if (hold?.phase === "before") await wait(hold);
    const res = await mock.request(req, "desktop");
    if (hold?.phase === "after") await wait(hold);
    if (failPhase === "after") throw lostReply();
    return res;
  }

  return {
    isTauri: false,
    async getDesktopInfo(): Promise<DesktopInfo> {
      return {
        platform: "linux",
        material: "none",
        pipe_path: defaultEndpointLabel(),
        mock_mode: true
      };
    },
    async request(req: Request): Promise<Response> {
      if (simulatedOffline) {
        throw new AgentOfflineError(defaultEndpointLabel(), "模拟后台代理未启动");
      }
      if (req.type === "channel_config") {
        const isSet = req.cli !== undefined || req.mcp !== undefined;
        if (failChannel === "all" && isSet) {
          // 之后的所有查询也失败
          channelFailArmed = true;
        }
        if (channelFailArmed && (isSet || failChannel === "all")) {
          if (failChannel === "set") channelFailArmed = false;
          throw new Error("模拟与 pw agent 的连接中断");
        }
      }
      return normalizeResponseError(await runWithControls(req));
    },
    async startAgent(): Promise<void> {
      if (simulateMissingPw) {
        throw new Error(
          "未找到 `pw` 可执行文件。请先构建/安装 `pw-cli`，将 `pw` 加入系统 PATH 或放到桌面程序同目录。"
        );
      }
      simulatedOffline = false;
    },
    async copySecret(src: SecretCopySource): Promise<number> {
      let req: Request;
      if (src.source === "field") {
        req = {
          type: "reveal",
          item_id: src.item_id,
          field_ids: [src.field_id],
          version: src.version,
          purpose: "copy"
        };
      } else if (src.source === "totp") {
        req = { type: "totp", target: src.target };
      } else {
        req = { type: "generate_password", ...(src.policy ?? {}) };
      }
      const res = await runWithControls(req);
      let value = "";
      if (res.type === "revealed") value = res.fields[0]?.value ?? "";
      else if (res.type === "totp") value = res.code;
      else if (res.type === "password") value = res.value;
      else if (res.type === "denied") throw new Error(res.message || "已拒绝高敏感读取");
      else if (res.type === "error") throw new Error(res.message);

      return this.copySecretText(value);
    },
    async copySecretText(value: string): Promise<number> {
      try {
        await navigator.clipboard?.writeText(value);
      } catch {
        // 无剪贴板权限的无头浏览器环境下忽略底层写入失败
      }
      if (clearTimer) clearTimeout(clearTimer);
      clearTimer = setTimeout(() => {
        try {
          void navigator.clipboard?.writeText("");
        } catch {
          // ignore
        }
      }, 30_000);
      return 30;
    },
    async copyPlain(text: string): Promise<void> {
      try {
        await navigator.clipboard?.writeText(text);
      } catch {
        // ignore in headless test
      }
    },
    async pickOpenFile(): Promise<string | null> {
      return null;
    },
    async pickSaveFile(_title: string, defaultName: string): Promise<string | null> {
      return defaultName;
    },
    async pickFolder(): Promise<string | null> {
      return null;
    },
    async pwCliInfo(): Promise<PwCliInfo> {
      if (simulateMissingPw) {
        return { path: null, version: null, on_path: false };
      }
      return { path: "/usr/bin/pw", version: "pw 0.1.0-mock", on_path: true };
    },
    async mcpClients(): Promise<McpClientInfo[]> {
      if (simulateMissingPw) {
        return mockMcpClients.map((c) => ({
          ...c,
          writable: false,
          note: "未找到 pw 可执行文件，无法一键写入"
        }));
      }
      return mockMcpClients.map((c) => ({ ...c }));
    },
    async mcpClientInstall(id: McpClientId): Promise<McpClientInstallResult> {
      if (simulateMissingPw) {
        throw new Error("未找到 pw 可执行文件，无法一键写入");
      }
      const target = mockMcpClients.find((c) => c.id === id);
      if (!target) {
        throw new Error(`未知客户端：${id}`);
      }
      if (!target.writable) {
        throw new Error(target.note || "该客户端配置文件无法自动写入，请手动复制配置");
      }
      const hadFile = target.installed && target.id !== "claude_code";
      target.installed = true;
      target.state = "stdio";
      target.note = "已配置为本地 stdio（pw mcp）";
      return {
        config_path: target.config_path,
        backup_path: hadFile ? `${target.config_path}.pw-backup-20261215080000` : null,
        method: target.id === "claude_code" ? "cli" : "file"
      };
    },
    async appVersion(): Promise<string | null> {
      return MOCK_APP_VERSION;
    },
    async quickSearchState(): Promise<QuickSearchState> {
      return { ...quickState };
    },
    async quickSearchSet(enabled: boolean, shortcut: string): Promise<QuickSearchState> {
      requestLog.push({ key: "quick_search_set", req: { enabled, shortcut } });
      if (shortcut === "Ctrl+Alt+K") throw new Error("Ctrl+Alt+K 已被别的程序占用，请换一个快捷键");
      Object.assign(quickState, { enabled, shortcut, active: enabled, error: null });
      return { ...quickState };
    },
    async autostartSet(on: boolean): Promise<QuickSearchState> {
      quickState.autostart = on;
      return { ...quickState };
    },
    onOpenItem: (cb) => onQuick("open-item", cb),
    quick: {
      async ready() {
        quickEvents.dispatchEvent(new CustomEvent("quick-open"));
      },
      async hide() {
        requestLog.push({ key: "quick_hide", req: {} });
      },
      async focus() {
        requestLog.push({ key: "quick_focus", req: {} });
      },
      async confirming(on) {
        requestLog.push({ key: "quick_confirming", req: { on } });
      },
      async openMain(itemId) {
        requestLog.push({ key: "quick_open_main", req: { itemId: itemId ?? null } });
      },
      onOpen: (cb) => onQuick("quick-open", cb),
      onClose: (cb) => onQuick("quick-close", cb),
      onBlur: (cb) => onQuick("quick-blur", cb)
    },
    async openRepo(): Promise<void> {
      // 测试里只记录调用，不真的打开网页
      requestLog.push({ key: "open_repo", req: {} });
    },
    async updateCheck(mirror: string | null): Promise<UpdateInfo> {
      requestLog.push({ key: "update_check", req: { mirror } });
      const hold = holds.find((h) => h.key === "update_check" && !h.arrived);
      if (hold?.phase === "before") {
        await new Promise<void>((resolve, reject) => {
          hold.arrived = true;
          hold.release = (fail) => (fail ? reject(lostReply()) : resolve());
        });
      }
      return updateDriver.updateCheck(mirror);
    },
    async updateInstall(
      expectedVersion: string,
      mirror: string | null,
      onProgress?: (progress: UpdateProgress) => void,
      onWarning?: (message: string) => void
    ): Promise<void> {
      requestLog.push({ key: "update_install", req: { expectedVersion, mirror } });
      const hold = holds.find((h) => h.key === "update_install" && !h.arrived);
      if (hold?.phase === "before") {
        await new Promise<void>((resolve, reject) => {
          hold.arrived = true;
          hold.release = (fail) => (fail ? reject(lostReply()) : resolve());
        });
      }
      await updateDriver.updateInstall(expectedVersion, mirror, onProgress, onWarning);
      if (hold?.phase === "after") {
        await new Promise<void>((resolve, reject) => {
          hold.arrived = true;
          hold.release = (fail) => (fail ? reject(lostReply()) : resolve());
        });
      }
    }
  };
}
