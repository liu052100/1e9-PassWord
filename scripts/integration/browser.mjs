import { chromium } from "playwright";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { createServer } from "node:http";
import { once } from "node:events";
import { strict as assert } from "node:assert";

const home = process.env.HOME;
assert(home.includes("/pw-it-") && process.env.PW_PIPE_NAME.startsWith(home + "/"));
const dist = join(import.meta.dirname, "../../apps/browser-extension/dist");
const profile = join(home, "browser");
const template = JSON.parse(readFileSync(join(dist, "../native-host/uno.1e9.pw.json.template")));
template.path = process.env.PW_BIN;
const hosts = join(profile, "NativeMessagingHosts");
mkdirSync(hosts, { recursive: true });
writeFileSync(join(hosts, template.name + ".json"), JSON.stringify(template));

const server = createServer((req, res) => {
  res.setHeader("Content-Type", "text/html");
  res.end('<form onsubmit="event.preventDefault()"><input autocomplete="username" id="u"><input type="password" id="p"><button>Login</button></form>');
});
server.listen(0, "127.0.0.1");
await once(server, "listening");
let context;
let stage = "launch";
try {
  context = await chromium.launchPersistentContext(profile, {
    executablePath: process.env.CHROME_PATH,
    headless: false,
    args: ["--headless=new", "--disable-background-networking", "--enable-unsafe-extension-debugging",
           "--disable-extensions-except=" + dist, "--load-extension=" + dist]
  });
  context.setDefaultTimeout(8000);
  const worker = context.serviceWorkers()[0] ?? await context.waitForEvent("serviceworker");
  assert.equal(new URL(worker.url()).hostname, "pdmljikbkcbfnojgfmoadbkeegnnpgjp");
  const page = context.pages()[0];
  const url = "http://127.0.0.1:" + server.address().port + "/login";
  await page.goto(url);
  const browser = await context.browser().newBrowserCDPSession();
  const {targetInfos} = await browser.send("Target.getTargets", {filter:[{type:"tab"}]});
  const targetInfo = targetInfos.find(t => t.url === url) ?? targetInfos[0];
  const fill = async (title, username, password) => {
    stage = "action";
    await page.bringToFront();
    await browser.send("Extensions.triggerAction", {
      id: new URL(worker.url()).hostname, targetId: targetInfo.targetId
    });
    stage = "popup";
    // 让登录页保持活动，在后台打开同一份正式弹窗 HTML 以便 Playwright 操作。
    const ready = context.waitForEvent("page");
    await worker.evaluate(() => chrome.tabs.create({url: chrome.runtime.getURL("popup.html"), active:false}));
    const popup = await ready;
    stage = "native candidates";
    const card = popup.getByTestId("popup-candidate-card").filter({hasText:title});
    await card.getByTestId("popup-fill-btn").click();
    stage = "fields";
    await page.waitForFunction(() => document.querySelector("#p").value.length > 0);
    assert(await page.locator("#u").inputValue() === username);
    assert(await page.locator("#p").inputValue() === password);
    await popup.close();
  };
  await fill("ItLogin", "fixture-user", "fixture-password");
  console.log("Chromium popup => filled both fields");
  stage = "save";
  await page.bringToFront();
  await page.locator("#u").fill("new-user");
  await page.locator("#p").fill("fixture-new-password");
  await page.locator("button").click();
  await page.getByTestId("pw-save-login-host").waitFor({state:"attached"});
  let card;
  for (let i = 0; i < 50 && !card; i++) {
    card = page.frames().find((f) => f.url().endsWith("/save.html"));
    if (!card) await page.waitForTimeout(100);
  }
  const button = card.getByTestId("save-confirm");
  await button.waitFor();
  // 提示要连续看得见一小段时间才接受点击
  await page.waitForTimeout(800);
  await button.click();
  await page.getByTestId("pw-save-login-host").waitFor({state:"detached"});
  await page.reload();
  await fill("new-user", "new-user", "fixture-new-password");
  console.log("Chromium submit => save => reload => refilled both fields");
} catch (error) {
  console.log("FAIL browser", stage, error.name);
  process.exitCode = 1;
} finally {
  await context?.close();
  server.close();
}
