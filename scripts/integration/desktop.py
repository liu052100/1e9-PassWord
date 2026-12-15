"""Drive the real Tauri WebKit webview in the Linux graphical session."""
import base64
import http.client
import json
import os
from pathlib import Path
import tempfile
import time
from contextlib import ExitStack

from check import agent, check, cli, process, port, wait_for, DESKTOP, MASTER, ROOT


def test(env):
    target = ROOT / "target/integration"
    target.mkdir(exist_ok=True)
    env["TAURI_WEBVIEW_AUTOMATION"] = "true"
    env["XAUTHORITY"] = os.environ.get("XAUTHORITY", str(Path.home() / ".Xauthority"))
    number = port()
    session = ""

    def request(method, path, body=None):
        conn = http.client.HTTPConnection("127.0.0.1", number, timeout=40)
        try:
            conn.request(method, "/session" + session + path,
                         json.dumps(body) if body else None, {"Content-Type": "application/json"})
            r = conn.getresponse()
            result = json.load(r)["value"]
            check(r.status == 200, f"{path} {r.status} {result.get('error') if isinstance(result, dict) else ''}")
            return result
        finally:
            conn.close()

    def js(script, *args):
        return request("POST", "/execute/sync", {"script": script, "args": args})

    def click(selector):
        print("click", selector)
        wait_for(lambda: js("""
            const el = document.querySelector(arguments[0]);
            if (!el || el.disabled) return false;
            el.click();
            return true;
        """, selector), 45)

    def password(selector):
        js("""
            const input = document.querySelector(arguments[0]);
            input.value = arguments[1];
            input.dispatchEvent(new Event("input", {bubbles:true}));
        """, selector, MASTER.decode().strip())

    def capture(name):
        time.sleep(1)
        png = base64.b64decode(request("GET", "/screenshot"))
        check(png.startswith(b"\x89PNG") and len(png) > 25000, "screenshot")
        (target / (name + ".png")).write_bytes(png)
        print(name, "captured")

    with process(["WebKitWebDriver", "--host=127.0.0.1", "-p", str(number)], env) as driver:
        time.sleep(.5)
        check(driver.poll() is None, "driver startup")
        caps = {"webkitgtk:browserOptions": {"binary": str(DESKTOP), "args": []}}
        result = request("POST", "", {"capabilities": {"alwaysMatch": caps}})
        session = "/" + result["sessionId"]
        try:
            wait_for(lambda: js("return !!document.querySelector('#setup-mp-1')"))
            capture("wizard")
            password("#setup-mp-1")
            password("#setup-mp-2")
            # 不在测试机打印应急卡，避免把假密钥交给系统打印队列。
            js("window.print = () => {};")
            click('[data-testid="export-kit-btn"]')
            click('[data-testid="kit-saved-checkbox"]')
            check(cli(env, "status")["initialized"], "wizard init")
            click('[data-testid="finish-setup-btn"]')
            wait_for(lambda: js("return !!document.querySelector('[data-testid=new-item-btn]')"))
            cli(env, "add", "DesktopSample", "--url", "https://demo.invalid", "--generate", "密码")
            check(not cli(env, "show", "DesktopSample")["has_totp"], "empty TOTP")
            click('[title="快捷键 Ctrl+L"]')
            wait_for(lambda: js("return !!document.querySelector('#master-password-input')"))
            check(cli(env, "status")["locked"], "lock")
            capture("unlock")
            password("#master-password-input")
            click('[data-testid="unlock-submit-btn"]')
            wait_for(lambda: js("return !!document.querySelector('[data-item-title=DesktopSample]')"), 45)
            check(not cli(env, "status")["locked"], "unlock")
            capture("list")
            click('[data-testid="open-detail-btn"]')
            wait_for(lambda: js("return document.querySelector('[data-testid=detail-title-heading]')?.textContent.includes('DesktopSample')"))
            capture("detail")
            print("PASS desktop")
        finally:
            request("DELETE", "")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="pw-it-") as tmp, ExitStack() as stack:
        test(agent(stack, Path(tmp), "D"))
