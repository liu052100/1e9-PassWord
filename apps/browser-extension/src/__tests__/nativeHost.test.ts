import { afterEach, describe, expect, it, vi } from "vitest";
import type { ClientMessage, Response } from "@1e9pw/ui-shared";
import { createNativeHostClient, type NativePortLike } from "../nativeHost";

class FakeNativePort implements NativePortLike {
  readonly sent: ClientMessage[] = [];
  disconnected = false;
  private msgListeners: ((msg: unknown) => void)[] = [];
  private discListeners: (() => void)[] = [];

  onMessage = {
    addListener: (cb: (msg: unknown) => void) => {
      this.msgListeners.push(cb);
    }
  };

  onDisconnect = {
    addListener: (cb: () => void) => {
      this.discListeners.push(cb);
    }
  };

  postMessage(msg: unknown) {
    if (this.disconnected) throw new Error("Attempting to use a disconnected port object");
    this.sent.push(msg as ClientMessage);
  }

  disconnect() {
    this.disconnected = true;
  }

  emitResponse(id: number, response: Response) {
    for (const cb of this.msgListeners) {
      cb({ id, response });
    }
  }

  triggerDisconnect() {
    this.disconnected = true;
    for (const cb of this.discListeners) {
      cb();
    }
  }
}

async function flushMicrotasks(rounds = 6) {
  for (let i = 0; i < rounds; i++) {
    await Promise.resolve();
  }
}

async function flushIdle() {
  await flushMicrotasks();
  await new Promise<void>((resolve) => setTimeout(resolve, 0));
  await flushMicrotasks();
}

describe("原生消息通道：延迟重载与握手健壮性", () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  it("首次请求是保存登录时，握手发现新版先完成 save_login，结束后才写 reloadedFor 并重载", async () => {
    const ports: FakeNativePort[] = [];
    const order: string[] = [];
    let reloadedFor: string | undefined;
    const reload = vi.fn(() => order.push("reload"));
    const setReloadedFor = vi.fn(async (v: string) => {
      reloadedFor = v;
      order.push(`set:${v}`);
    });

    const client = createNativeHostClient({
      connectNative: () => {
        const p = new FakeNativePort();
        ports.push(p);
        return p;
      },
      getLastErrorMessage: () => undefined,
      manifestVersion: "0.1.1",
      getReloadedFor: async () => reloadedFor,
      setReloadedFor,
      reload,
      hasPendingLogins: () => false
    });

    const savePromise = client.send({
      type: "save_login",
      url: "https://example.com/login",
      username: "alice",
      password: "FakePassword123!"
    });

    expect(ports).toHaveLength(1);
    const port = ports[0]!;
    expect(port.sent).toHaveLength(1);
    expect(port.sent[0]!.request.type).toBe("hello");

    // 握手返回新版本 0.2.0
    port.emitResponse(port.sent[0]!.id, {
      type: "hello",
      agent_version: "0.2.0",
      protocol_version: 1,
      initialized: true,
      locked: false
    });
    await flushMicrotasks();

    // save_login 尚未返回：不能提前写 reloadedFor 或重载
    expect(port.sent).toHaveLength(2);
    expect(port.sent[1]!.request.type).toBe("save_login");
    expect(setReloadedFor).not.toHaveBeenCalled();
    expect(reload).not.toHaveBeenCalled();

    // save_login 正常返回
    port.emitResponse(port.sent[1]!.id, {
      type: "item_saved",
      item_id: "item-1",
      group_id: "group-1",
      version: 1
    });
    const res = await savePromise;
    order.push(`resp:${res.type}`);
    await flushIdle();

    expect(res).toEqual({
      type: "item_saved",
      item_id: "item-1",
      group_id: "group-1",
      version: 1
    });
    expect(setReloadedFor).toHaveBeenCalledTimes(1);
    expect(reload).toHaveBeenCalledTimes(1);
    // 先拿到响应，再写 reloadedFor，最后 reload
    expect(order).toEqual(["resp:item_saved", "set:0.2.0", "reload"]);
  });

  it("并发请求全部完成后才写入 reloadedFor 并重载，期间不丢任何一个请求", async () => {
    const ports: FakeNativePort[] = [];
    let reloadedFor: string | undefined;
    const reload = vi.fn();
    const setReloadedFor = vi.fn(async (v: string) => {
      reloadedFor = v;
    });

    const client = createNativeHostClient({
      connectNative: () => {
        const p = new FakeNativePort();
        ports.push(p);
        return p;
      },
      getLastErrorMessage: () => undefined,
      manifestVersion: "0.1.1",
      getReloadedFor: async () => reloadedFor,
      setReloadedFor,
      reload,
      hasPendingLogins: () => false
    });

    const p1 = client.send({ type: "status" });
    const p2 = client.send({ type: "fill_candidates", url: "https://github.com/login" });
    const p3 = client.send({
      type: "save_login",
      url: "https://github.com/login",
      username: "bob",
      password: "FakePassword456!"
    });

    const port = ports[0]!;
    // 三个并发请求共用同一条连接与一次 hello
    expect(ports).toHaveLength(1);
    expect(port.sent).toHaveLength(1);
    expect(port.sent[0]!.request.type).toBe("hello");

    port.emitResponse(port.sent[0]!.id, {
      type: "hello",
      agent_version: "0.2.0",
      protocol_version: 1,
      initialized: true,
      locked: false
    });
    await flushMicrotasks();

    expect(port.sent.map((m) => m.request.type)).toEqual([
      "hello",
      "status",
      "fill_candidates",
      "save_login"
    ]);
    expect(reload).not.toHaveBeenCalled();

    // 乱序依次返回前两个请求，仍不能重载
    port.emitResponse(port.sent[2]!.id, { type: "fill_candidates", candidates: [] });
    port.emitResponse(port.sent[1]!.id, {
      type: "status",
      agent_version: "0.2.0",
      initialized: true,
      locked: false
    });
    await flushMicrotasks();
    expect(setReloadedFor).not.toHaveBeenCalled();
    expect(reload).not.toHaveBeenCalled();

    // 最后一个请求返回后才写 reloadedFor 并重载一次
    port.emitResponse(port.sent[3]!.id, {
      type: "item_saved",
      item_id: "i2",
      group_id: "g1",
      version: 1
    });

    const [r1, r2, r3] = await Promise.all([p1, p2, p3]);
    await flushIdle();
    expect(r1.type).toBe("status");
    expect(r2.type).toBe("fill_candidates");
    expect(r3.type).toBe("item_saved");
    expect(setReloadedFor).toHaveBeenCalledTimes(1);
    expect(setReloadedFor).toHaveBeenCalledWith("0.2.0");
    expect(reload).toHaveBeenCalledTimes(1);
  });

  it("存在待保存登录且中途断线重连时，不丢请求，待保存登录清空后才重载", async () => {
    const ports: FakeNativePort[] = [];
    let pendingLogin = true;
    let reloadedFor: string | undefined;
    const reload = vi.fn();
    const setReloadedFor = vi.fn(async (v: string) => {
      reloadedFor = v;
    });

    const client = createNativeHostClient({
      connectNative: () => {
        const p = new FakeNativePort();
        ports.push(p);
        return p;
      },
      getLastErrorMessage: () => "native host exited",
      manifestVersion: "0.1.1",
      getReloadedFor: async () => reloadedFor,
      setReloadedFor,
      reload,
      hasPendingLogins: () => pendingLogin
    });

    // 第一次连接：完成 status，因存在待保存登录而推迟重载（也不写 reloadedFor）
    const s1 = client.send({ type: "status" });
    const port1 = ports[0]!;
    port1.emitResponse(port1.sent[0]!.id, {
      type: "hello",
      agent_version: "0.2.0",
      protocol_version: 1,
      initialized: true,
      locked: false
    });
    await flushMicrotasks();
    port1.emitResponse(port1.sent[1]!.id, {
      type: "status",
      agent_version: "0.2.0",
      initialized: true,
      locked: false
    });
    expect((await s1).type).toBe("status");
    await flushIdle();
    expect(setReloadedFor).not.toHaveBeenCalled();
    expect(reload).not.toHaveBeenCalled();

    // 模拟 native host 断线
    port1.triggerDisconnect();
    await flushMicrotasks();

    // 断线后发起保存登录：自动建立新连接、握手并送达 save_login
    const saveReq = client.send({
      type: "save_login",
      url: "https://bank.example/login",
      username: "carol",
      password: "FakePassword789!"
    });
    expect(ports).toHaveLength(2);
    const port2 = ports[1]!;
    port2.emitResponse(port2.sent[0]!.id, {
      type: "hello",
      agent_version: "0.2.0",
      protocol_version: 1,
      initialized: true,
      locked: false
    });
    await flushMicrotasks();
    expect(port2.sent[1]!.request.type).toBe("save_login");

    // 保存完成后清空待保存登录并通知空闲检查 -> 此时才写 reloadedFor 并重载一次
    port2.emitResponse(port2.sent[1]!.id, {
      type: "item_saved",
      item_id: "i3",
      group_id: "g1",
      version: 1
    });
    pendingLogin = false;
    const saved = await saveReq;
    client.notifyIdleCheck();
    await flushIdle();

    expect(saved.type).toBe("item_saved");
    expect(setReloadedFor).toHaveBeenCalledTimes(1);
    expect(setReloadedFor).toHaveBeenCalledWith("0.2.0");
    expect(reload).toHaveBeenCalledTimes(1);
  });

  it("握手收到非 hello 回复时明确报错并清理连接，不再发业务请求；后续请求可重连", async () => {
    const ports: FakeNativePort[] = [];
    const client = createNativeHostClient({
      connectNative: () => {
        const p = new FakeNativePort();
        ports.push(p);
        return p;
      },
      getLastErrorMessage: () => undefined,
      manifestVersion: "0.1.1",
      getReloadedFor: async () => undefined,
      setReloadedFor: async () => {},
      reload: vi.fn(),
      hasPendingLogins: () => false
    });

    const p1 = client.send({ type: "status" });
    const port1 = ports[0]!;
    port1.emitResponse(port1.sent[0]!.id, {
      type: "error",
      code: "protocol",
      message: "browser 入口连接数已达上限"
    });

    await expect(p1).rejects.toThrow("browser 入口连接数已达上限");
    // 没再发业务请求，且旧连接已清理断开
    expect(port1.sent).toHaveLength(1);
    expect(port1.disconnected).toBe(true);

    // 后续请求可重新建连
    const p2 = client.send({ type: "status" });
    expect(ports).toHaveLength(2);
    const port2 = ports[1]!;
    port2.emitResponse(port2.sent[0]!.id, {
      type: "hello",
      agent_version: "0.1.1",
      protocol_version: 1,
      initialized: true,
      locked: false
    });
    await flushMicrotasks();
    port2.emitResponse(port2.sent[1]!.id, {
      type: "status",
      agent_version: "0.1.1",
      initialized: true,
      locked: false
    });
    expect((await p2).type).toBe("status");
  });

  it("握手超时时明确报错并清理连接，不等 65 秒业务超时", async () => {
    vi.useFakeTimers();
    const ports: FakeNativePort[] = [];
    const client = createNativeHostClient({
      connectNative: () => {
        const p = new FakeNativePort();
        ports.push(p);
        return p;
      },
      getLastErrorMessage: () => undefined,
      manifestVersion: "0.1.1",
      getReloadedFor: async () => undefined,
      setReloadedFor: async () => {},
      reload: vi.fn(),
      hasPendingLogins: () => false,
      handshakeTimeoutMs: 5_000,
      requestTimeoutMs: 65_000
    });

    const p1 = client.send({ type: "status" });
    const port1 = ports[0]!;
    expect(port1.sent).toHaveLength(1);

    // 到 5 秒握手超时立即报错，不等 65 秒
    const assertion = expect(p1).rejects.toThrow(/握手超时/);
    await vi.advanceTimersByTimeAsync(5_000);
    await assertion;
    expect(port1.sent).toHaveLength(1);
    expect(port1.disconnected).toBe(true);
  });

  it("写 storage（setReloadedFor）失败时不打断业务请求也不死循环重载", async () => {
    const ports: FakeNativePort[] = [];
    const reload = vi.fn();
    const client = createNativeHostClient({
      connectNative: () => {
        const p = new FakeNativePort();
        ports.push(p);
        return p;
      },
      getLastErrorMessage: () => undefined,
      manifestVersion: "0.1.1",
      getReloadedFor: async () => undefined,
      setReloadedFor: async () => {
        throw new Error("storage quota exceeded");
      },
      reload,
      hasPendingLogins: () => false
    });

    const p1 = client.send({ type: "status" });
    const port = ports[0]!;
    port.emitResponse(port.sent[0]!.id, {
      type: "hello",
      agent_version: "0.2.0",
      protocol_version: 1,
      initialized: true,
      locked: false
    });
    await flushMicrotasks();
    port.emitResponse(port.sent[1]!.id, {
      type: "status",
      agent_version: "0.2.0",
      initialized: true,
      locked: false
    });

    expect((await p1).type).toBe("status");
    await flushIdle();
    expect(reload).not.toHaveBeenCalled();

    // 后续业务请求仍能正常完成
    const p2 = client.send({ type: "status" });
    await flushMicrotasks();
    port.emitResponse(port.sent[2]!.id, {
      type: "status",
      agent_version: "0.2.0",
      initialized: true,
      locked: false
    });
    expect((await p2).type).toBe("status");
  });
});
