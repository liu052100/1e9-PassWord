"""Run real binaries against isolated fake vaults. Never echo subprocess output."""
import json
import os
from pathlib import Path
import re
import socket
import subprocess as sp
import sys
import tempfile
import time
import traceback
import zipfile
from contextlib import contextmanager, ExitStack

ROOT = Path(__file__).resolve().parents[2]
BIN = ROOT / "target/debug"
WIN = os.name == "nt"
EXT = ".exe" if WIN else ""
PW = BIN / ("pw" + EXT)
SERVER = BIN / ("pw-server" + EXT)
DESKTOP = BIN / ("1e9-password-desktop" + EXT)
MASTER = b"Only-for-integration-42!\n"
PASSWORD = "fixture-password"
TOKEN = "fixture-token"
REF = "pw://个人/ItToken/密钥"
PROBE = [sys.executable, "-c", "import os,sys; v=os.environ['IT_TOKEN']; print(v); print(v,file=sys.stderr)"]


def check(ok, message):
    if not ok:
        raise AssertionError(message)


def run(args, env, data=b"", rc=0, cwd=None, timeout=55):
    p = sp.run(args, input=data, cwd=cwd or env["HOME"], env=env,
               capture_output=True, timeout=timeout)
    if p.returncode != rc:
        try:
            code = json.loads(p.stdout)["error"]["code"]
        except (ValueError, KeyError, TypeError):
            code = "no JSON"
        raise RuntimeError(f"{Path(args[0]).name} exit {p.returncode} ({code})")
    return p


@contextmanager
def process(args, env, stderr=sp.DEVNULL):
    p = sp.Popen(args, env=env, cwd=env["HOME"], stdin=sp.PIPE,
                 stdout=sp.PIPE, stderr=stderr)
    try:
        yield p
    finally:
        if p.poll() is None:
            p.terminate()
            try:
                p.wait(5)
            except sp.TimeoutExpired:
                p.kill()
                p.wait()
        p.stdin.close()
        p.stdout.close()


def wait_for(predicate, seconds=10):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        result = predicate()
        if result:
            return result
        time.sleep(.15)
    raise TimeoutError("condition")


def agent(stack, base, label):
    home = base / label
    home.mkdir(mode=0o700)
    prefix = "\\\\.\\pipe\\" + base.name + "-" + label if WIN else str(home)
    addr = prefix + ("-ipc" if WIN else "/agent.sock")
    ssh = prefix + ("-ssh" if WIN else "/ssh.sock")
    env = {k: v for k, v in os.environ.items()
           if not k.startswith(("PW_", "GIT_", "SSH_")) and not v.startswith("pw://")}
    env.update(HOME=str(home), USERPROFILE=str(home), PW_HOME=str(home / "vault"),
               PW_PIPE_NAME=addr, PW_AGENT_SOCK=addr, PW_AGENT_AUTOSTART="0",
               PW_SSH_AGENT=ssh, SSH_AUTH_SOCK=ssh, PW_BIN=str(PW),
               XDG_CONFIG_HOME=str(home / "config"), XDG_CACHE_HOME=str(home / "cache"),
               XDG_DATA_HOME=str(home / "data"), APPDATA=str(home / "app"),
               LOCALAPPDATA=str(home / "local"), WEBVIEW2_USER_DATA_FOLDER=str(home / "webview"))
    print(label, "pw agent")
    p = stack.enter_context(process([PW, "agent"], env))
    env["IT_AGENT_PID"] = str(p.pid)

    def ready():
        check(p.poll() is None, "agent startup")
        return sp.run([PW, "--json", "status"], env=env, capture_output=True,
                      timeout=5).returncode == 0

    wait_for(ready)
    status = cli(env, "status")
    check(not status["initialized"] and status["ssh_agent"]["running"]
          and status["ssh_agent"]["address"] == ssh, "wrong agent")
    return env


def cli(env, *args, data=b"", rc=0):
    safe = ["<fixture>" if i and args[i-1] in ("--set", "approve") else str(v)
            for i, v in enumerate(args)]
    print(Path(env["HOME"]).name, "pw --json", *safe, end=" ", flush=True)
    p = run([PW, "--json", *args], env, data, rc, timeout=85)
    r = json.loads(p.stdout)
    if args[0] in ("ls", "search", "show", "log", "trash"):
        check(all(s.encode() not in p.stdout for s in [PASSWORD, TOKEN, "fixture-user",
              "BEGIN OPENSSH PRIVATE KEY"]), "unexpected field value")
    print("=>", r["error"]["code"] if rc else "ok")
    return r


def init(env):
    args = ["init", "--password-stdin", "--device-name", "IT-A"]
    if WIN:
        check(cli(env, *args, data=MASTER)["mode"] == "local", "local init")
        return
    # init 只向终端显示应急卡信息。只捕获本次生成的假库输出，不读设备密钥文件。
    import pty
    reader, writer = pty.openpty()
    try:
        p = sp.run([PW, "--json", *args], input=MASTER, stdout=writer, env=env,
                   stderr=sp.DEVNULL, timeout=60)
        check(p.returncode == 0, "pw init")
        raw = b""
        while b"}" not in raw:
            raw += os.read(reader, 4096)
        result = json.loads(raw)
        check(result["mode"] == "local", "local init")
        print("A pw --json init --password-stdin => local")
        return result["secret_key"].encode() + b"\n"
    finally:
        os.close(reader)
        os.close(writer)


def openssh(name):
    return Path(os.environ["SystemRoot"]) / "System32/OpenSSH" / (name + ".exe") if WIN else name


def keygen(env, path):
    run([openssh("ssh-keygen"), "-q", "-t", "ed25519", "-C", "it", "-N", "", "-f", path], env)


def import_archive(env):
    home = Path(env["HOME"])
    key = home / "client"
    keygen(env, key)
    items = [
        {"uuid": "k", "categoryUuid": "114", "overview": {"title": "ItSSH"},
         "details": {"sections": [{"title": "", "fields": [
             {"title": "private key", "id": "private_key",
              "value": {"sshKey": {"privateKey": key.read_text()}}}]}]}},
        {"uuid": "d", "categoryUuid": "006", "overview": {"title": "ItDoc"},
         "details": {"documentAttributes": {"fileName": "doc.txt", "documentId": "D1",
                                            "decryptedSize": 4}}},
        {"uuid": "l", "categoryUuid": "001", "overview": {"title": "ItArchived"},
         "state": "archived", "details": {"loginFields": [
             {"designation": "username", "fieldType": "T", "name": "u", "value": "demo"}]}}
    ]
    key.unlink()
    archive = home / "fixture.1pux"
    with zipfile.ZipFile(archive, "x") as z:
        z.writestr("export.attributes", '{"version":3}')
        z.writestr("export.data", json.dumps({"accounts": [{"vaults": [
            {"attrs": {"uuid": "V1", "name": "个人"}, "items": items}]}]}))
        z.writestr("files/D1__doc.txt", b"demo")
    report = cli(env, "import", archive)
    archive.unlink()
    check([(v["name"], v["items"]) for v in report["vaults"]] == [("个人", 3)]
          and report["attachments"] == 1 and len(report["warnings"]) == 1
          and "ItDoc" in report["warnings"][0]
          and report["converted_to_note"] == 1, "import report")
    cli(env, "attach", "save", "ItDoc", "doc.txt", "--out", "doc-copy")
    check((home / "doc-copy").read_bytes() == b"demo", "import attachment")
    print("import => 3 items, 1 attachment, 1 document converted to note")


def local(env):
    home = Path(env["HOME"])
    cli(env, "backup", "config", "--disable", "--dir", home / "backups")
    cli(env, "add", "ItLogin", "--url", "http://127.0.0.1/login", "--ai-readable",
        "--set", "用户名=fixture-user", "--set", "密码=" + PASSWORD,
        "--set", "一次性验证码=otpauth://totp/it?secret=JBSWY3DPEHPK3PXP")
    for title, template, field in [("ItToken", "api_key", "密钥=" + TOKEN),
                                   ("ItDB", "database", "库名=lab"),
                                   ("ItHost", "server", "主机=localhost"),
                                   ("ItNote", "secure_note", "正文=sample")]:
        cli(env, "add", title, "-t", template, "--set", field)
    import_archive(env)
    (home / "file.bin").write_bytes(bytes(range(256)))
    cli(env, "attach", "add", "ItLogin", "file.bin")
    items = cli(env, "ls")["items"]
    check({i["template"] for i in items} == {"login", "api_key", "database", "server",
                                            "ssh_key", "secure_note"}, "templates")
    check(len(cli(env, "search", "ItLogin")["items"]) == 1, "search")
    check(cli(env, "show", "ItLogin")["attachment_count"] == 1, "attachment")
    check(cli(env, "get", REF)["reference"] == REF, "get")
    cli(env, "get", REF, "--reveal", rc=3)
    check(re.fullmatch(r"\d{6}", cli(env, "totp", "ItLogin")["code"]), "totp")
    cli(env, "edit", "ItDB", "--title", "ItDB2")
    check([v["title"] for v in cli(env, "history", "ItDB2")["versions"]] ==
          ["ItDB2", "ItDB"], "history")
    cli(env, "rm", "ItDB2")
    check({i["title"] for i in cli(env, "trash")["items"]} ==
          {"ItDB2", "ItArchived"}, "trash")
    cli(env, "restore", "ItDB2")
    check(len(cli(env, "ls")["items"]) == 7, "restore")
    check(not cli(env, "backup", "ls")["backups"], "premature backup")
    cli(env, "backup", "config", "--enable")
    cli(env, "lock")
    cli(env, "unlock", "--password-stdin", data=MASTER)
    backup = Path(cli(env, "backup", "ls")["backups"][0]["path"])
    check(backup.parent == home / "backups" and backup.stat().st_size, "auto backup")
    print("automatic backup =>", backup.stat().st_size, "bytes")
    return backup


def compare(a, b):
    def snapshot(env):
        items = cli(env, "ls")["items"] + cli(env, "trash")["items"]
        return {i["id"]: i for i in items}

    def history(env):
        versions = cli(env, "history", "ItDB2")["versions"]
        for version in versions:
            # 设备显示名称只在本机解析，保留 updated_by_device 核对身份。
            version.pop("device_name", None)
        return versions

    check(snapshot(a) == snapshot(b), "item metadata")
    check(history(a) == history(b), "restored history")
    check(cli(b, "get", "pw://个人/ItLogin/密码", "--reveal")["value"] == PASSWORD, "field")
    cli(b, "attach", "save", "ItLogin", "file.bin", "--out", "received")
    check((Path(b["HOME"]) / "received").read_bytes() == bytes(range(256)), "blob")
    print("identical metadata, history, password and attachment")


def injection(env):
    home = Path(env["HOME"])
    run(["git", "init", "-q"], env)
    (home / ".pw.toml").write_text(f'[env]\nIT_TOKEN="{REF}"\n', encoding="utf-8")
    print("pw run -- python <probe>")
    r = run([PW, "run", "--", *PROBE], env)
    check(r.stdout.strip() == r.stderr.strip() == b"***", "mask")
    print("stdout=*** stderr=***")
    cli(env, "env", "--out", "it.env", rc=3)
    check(not (home / "it.env").exists(), "unignored env")
    (home / ".gitignore").write_text("/it.env\n")
    cli(env, "env", "--out", "it.env")
    check(TOKEN in (home / "it.env").read_text(), "ignored env")
    (home / "it.env").unlink()


def mcp(env):
    print("rmcp => pw mcp")
    p = run([BIN / "examples" / ("integration_mcp" + EXT), *PROBE], env)
    print(p.stdout.decode().strip())
    check(not cli(env, "show", "McpEdited")["ai_readable"], "MCP update")


def port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def listening(number):
    with socket.socket() as s:
        return s.connect_ex(("127.0.0.1", number)) == 0


def ssh(env):
    home = Path(env["HOME"])
    pub = home / "client.pub"
    kg = openssh("ssh-keygen")
    listing = run([openssh("ssh-add"), "-l"], env).stdout
    check(run([kg, "-lf", pub], env).stdout.split()[1] in listing, "fingerprint")
    print("ssh-add -l => matched ED25519")
    msg = b"it-message"
    sig = run([kg, "-Y", "sign", "-n", "it", "-f", pub], env, msg).stdout
    (home / "sig").write_bytes(sig)
    (home / "allowed").write_text("it " + pub.read_text())
    run([kg, "-Y", "verify", "-n", "it", "-I", "it", "-f", "allowed", "-s", "sig"], env, msg)
    print("ssh-keygen -Y sign / verify => ok")
    if not WIN:
        number = port()
        keygen(env, home / "host")
        (home / "known").write_text(f"[127.0.0.1]:{number} " + (home / "host.pub").read_text())
        config = home / "sshd_config"
        config.write_text(f"""Port {number}
ListenAddress 127.0.0.1
HostKey {home}/host
AuthorizedKeysFile {pub}
PidFile {home}/sshd.pid
PasswordAuthentication no
KbdInteractiveAuthentication no
UsePAM no
DisableForwarding yes
PermitTTY no
ForceCommand echo it-login-ok
""")
        with process(["/usr/sbin/sshd", "-D", "-e", "-f", config], env):
            wait_for(lambda: listening(number))
            p = run(["ssh", "-F", "/dev/null", "-p", str(number), "-i", pub,
                     "-o", "IdentitiesOnly=yes", "-o", "BatchMode=yes",
                     "-o", "UserKnownHostsFile=" + str(home / "known"),
                     "-o", "GlobalKnownHostsFile=/dev/null", "-o", "StrictHostKeyChecking=yes",
                     "-o", "IdentityAgent=" + env["SSH_AUTH_SOCK"], "127.0.0.1"], env)
            check(p.stdout.strip() == b"it-login-ok", "login")
            print("temporary sshd", number, "=> it-login-ok")
    entries = cli(env, "log")["entries"]
    check(sum(e["channel"] == "ssh" and e["action"] == "ssh_sign"
              for e in entries) >= (1 if WIN else 2), "SSH log")


def browser(env):
    prior = len(cli(env, "ls")["items"])
    p = sp.run(["node", Path(__file__).with_name("browser.mjs")],
               env=env, capture_output=True, timeout=75)
    print(p.stdout.decode().strip())
    check(p.returncode == 0 and len(cli(env, "ls")["items"]) == prior + 1, "browser save")
    check(any(e["channel"] == "browser" and e["action"] == "create"
              for e in cli(env, "log")["entries"]), "browser audit")


def restore(a, base, backup, key):
    with ExitStack() as stack:
        restored = agent(stack, base, "R")
        result = cli(restored, "backup", "restore", backup, "--password-stdin", data=MASTER + key)
        check(result["blobs"] == 2, "restored blob count")
        compare(a, restored)


def sync(a, base, key):
    number = port()
    listen = f"127.0.0.1:{number}"
    url = "http://" + listen
    args = [SERVER, "--data-dir", base / "server", "--listen", listen]
    code = run([*args, "init"], a).stdout
    print("pw-server init / serve", listen)

    def serve(stack):
        daemon = stack.enter_context(process([*args, "serve"], a))
        wait_for(lambda: listening(number))
        check(daemon.poll() is None, "server bind")
        return daemon

    with ExitStack() as stack:
        server = serve(stack)
        check(cli(a, "server", "connect", url, data=code)["mode"] == "sync", "connect")
        b = agent(stack, base, "B")
        print("B pw join --server", url, "--password-stdin")
        with process([PW, "join", "--server", url, "--device-name", "IT-B",
                      "--password-stdin"], b) as join:
            import select
            join.stdin.write(key + MASTER)
            join.stdin.flush()
            check(select.select([join.stdout], [], [], 60)[0], "pair timeout")
            match = re.search(rb"\d{6}", join.stdout.readline())
            check(match and len(cli(a, "device", "ls")["pending"]) == 1, "pair code")
            cli(a, "device", "approve", match[0].decode())
            check(join.wait(45) == 0, "join")
        compare(a, b)
        device = cli(b, "status")["device_id"]
        # 确保两台从同一版离线编辑，后台同步不会抢先上传。
        server.terminate()
        server.wait(5)
        cli(a, "edit", "ItDB2", "--title", "Earlier")
        cli(b, "edit", "ItDB2", "--title", "Later")
        serve(stack)
        for client in (a, b, a, b):
            cli(client, "sync")
        for client in (a, b):
            history = cli(client, "history", "Later")["versions"]
            check(history[0]["title"] == "Later" and any(v["title"] == "Earlier"
                  for v in history), "conflict")
        cli(a, "rm", "Later")
        cli(a, "sync")
        cli(b, "sync")
        check(any(i["title"] == "Later" for i in cli(b, "trash")["items"]), "remote trash")
        cli(b, "restore", "Later")
        cli(b, "sync")
        cli(a, "sync")
        check(any(i["title"] == "Later" for i in cli(a, "ls")["items"]), "remote restore")
        cli(a, "device", "revoke", device)
        check(cli(b, "sync", rc=1)["error"]["code"] == "token_revoked", "revocation")


def clipboard(env):
    check(env.get("DISPLAY", "").startswith(":") and "xvfb-run." in env.get("XAUTHORITY", ""),
          "run via xvfb-run")
    def read():
        return run(["xclip", "-selection", "clipboard", "-o"], env).stdout
    print("pw get <ref> --copy")
    start = time.monotonic()
    with process([PW, "get", REF, "--copy"], env) as copy:
        time.sleep(1)
        check(read() == TOKEN.encode(), "clipboard copy")
        time.sleep(27)
        check(read() == TOKEN.encode(), "early clear")
        check(copy.wait(8) == 0, "copy failed")
        wait_for(lambda: read() == b"", 3)
        elapsed = time.monotonic() - start
        check(29.9 <= elapsed < 36, "clear delay")
        print(f"clipboard +1s/+28s matched, +{elapsed:.1f}s empty")


def high(env):
    cli(env, "add", "ItHigh", "--sensitivity", "high", "--generate", "密码", "--ai-readable")
    start = time.monotonic()
    with process([PW, "--json", "get", "pw://个人/ItHigh/密码", "--reveal"], env) as p:
        time.sleep(3)
        check(run(["pgrep", "-P", env["IT_AGENT_PID"], "-x", "zenity"], env).stdout, "no dialog")
        check(p.wait(67) == 3, "confirmation did not deny")
        code = json.load(p.stdout)["error"]["code"]
        elapsed = time.monotonic() - start
        print(f"pw get ItHigh --reveal => zenity, {code} {elapsed:.1f}s")
        check(code == "denied:timeout" and 59 <= elapsed < 70, "confirmation timeout")
        wait_for(lambda: sp.run(["pgrep", "-P", env["IT_AGENT_PID"], "-x", "zenity"],
                                stdout=sp.DEVNULL).returncode == 1, 3)


def step(fn, *args):
    try:
        result = fn(*args)
        if fn is not main:
            print("PASS", fn.__name__)
        return result
    except Exception as e:
        location = traceback.extract_tb(e.__traceback__)[-1]
        reason = str(e) if isinstance(e, (AssertionError, RuntimeError)) else type(e).__name__
        print("FAIL", fn.__name__, location.name, location.lineno, reason)
        failures.append(fn.__name__)


def windows_desktop(env, attempts=3):
    target = ROOT / "target/integration"
    target.mkdir(exist_ok=True)
    image = target / "windows.png"
    image.unlink(missing_ok=True)
    with tempfile.TemporaryFile() as errors, process([DESKTOP], env, errors) as app:
        print("1e9-password-desktop.exe =>", env["PW_PIPE_NAME"])
        window = ["pwsh", "-NoProfile", "-File", Path(__file__).with_name("window.ps1"),
                  str(app.pid)]
        try:
            time.sleep(6)
            if app.poll() is not None:
                errors.seek(0)
                hr = re.search(rb"HRESULT\(0x[0-9a-fA-F]+\)", errors.read())
                reason = hr[0].decode() if hr else f"desktop exit {app.returncode}"
                if hr and attempts > 1:
                    # WebView2 偶发初始化失败（自动化会话里见过 0x80080005、0x8000FFFF），换个新进程再试
                    print("desktop start failed", reason, "=> retry")
                    retry = True
                else:
                    raise RuntimeError(reason)
            else:
                retry = False
                # WebView2 首次渲染完成前可能取不到图或取到空白；窗口不在前台时 Chromium 不绘制，
                # 而用户正在操作电脑时 Windows 不让后台进程置前，所以隔两秒重试
                for _ in range(6):
                    capture = sp.run([*window, image], env=env, capture_output=True, timeout=30)
                    if capture.returncode == 0 and image.stat().st_size > 25000:
                        break
                    time.sleep(2)
                check(capture.returncode != 2, "window inactive (cannot bring to foreground)")
                check(capture.returncode == 0, "capture failed")
                check(image.stat().st_size > 25000, "empty window")
                print("desktop => target/integration/windows.png")
        finally:
            if app.poll() is None:
                app.terminate()
                app.wait(5)
            run([*window, "-Cleanup"], env)
    if retry:
        windows_desktop(env, attempts - 1)


def main():
    with tempfile.TemporaryDirectory(prefix="pw-it-") as tmp, ExitStack() as stack:
        base = Path(tmp)
        a = agent(stack, base, "A")
        key = init(a)
        backup = local(a)
        print("PASS local")
        if not WIN:
            step(restore, a, base, backup, key)
        step(injection, a)
        step(mcp, a)
        step(ssh, a)
        if WIN:
            step(windows_desktop, a)
        else:
            step(browser, a)
            step(sync, a, base, key)
            step(clipboard, a)
            step(high, a)


if __name__ == "__main__":
    failures = []
    step(main)
    sys.exit(bool(failures))
