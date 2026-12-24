# 1e9-PassWord 浏览器插件（Chrome / Edge MV3）

本目录是 1e9-PassWord 的 Chrome / Microsoft Edge Manifest V3 浏览器扩展。插件本身**不保存、不缓存任何主密码或加密密钥**，所有匹配、揭晓、验证码计算与新登录保存均通过 Chrome Native Messaging 连接本机 `uno.1e9.pw`（即 `pw native-host` → `pw agent`）完成。

## 固定扩展 ID

`public/manifest.json` 内置了用于固定扩展 ID 的 RSA 公钥（`key` 字段），在 Chrome 与 Edge 加载未打包目录或打包后，扩展 ID 固定为：

```text
pdmljikbkcbfnojgfmoadbkeegnnpgjp
```

`native-host/uno.1e9.pw.json.template` 中的 `allowed_origins` 已锁定为：

```text
chrome-extension://pdmljikbkcbfnojgfmoadbkeegnnpgjp/
```

## 权限最小化说明

`manifest.json` 仅申请以下 6 项最小权限，**未申请 `host_permissions: ["<all_urls>"]` 也不申请 `tabs` 权限**：

| 权限 | 用途 |
|---|---|
| `activeTab` | 用户点击工具栏图标打开 360px 弹窗时，临时授予对当前活动标签页的网址读取与填充权限 |
| `scripting` | 当目标标签页在安装扩展前已打开时，仅向顶层主框架（`frameIds: [0]`）按需注入填充函数 |
| `storage` | 记住哪些网站不再提示保存、为哪个版本重新加载过（绝不存放任何凭据或密钥） |
| `nativeMessaging` | Service Worker 连接本机原生消息主机 `uno.1e9.pw`（`pw native-host`），原样转发 `pw-proto` 本机通道的 `ClientMessage` / `AgentMessage` JSON |
| `offscreen`、`clipboardWrite` | 复制后到时清空剪贴板 |

- **跨域 `iframe` 隔离**：`content_scripts` 显式声明 `"all_frames": false`，内容脚本入口二次校验 `window.top === window.self`，Service Worker 校验 `sender.frameId === 0`，弹窗下发填充固定指定 `{ frameId: 0 }`，确保跨域或子框架 `iframe` 绝不会触发自动填充。
- **登录框旁边的账号列表**：内容放在扩展自己的 `menu.html` 里，嵌进网页时网页读不到；被遮挡、变透明或正在移动时不接受点击。它只能凭一次性会话编号操作当前网站的账号，详见[接口说明](../../docs/接口说明.md)第 70 条。
- **保存提示（`check_login`、`save_login`）**：先问本机有没有存过，存过且密码相同就不提示。提示放在扩展自己的 `save.html` 里，和账号列表用同样的隔离和防遮挡。待保存的密码只在后台 Service Worker 内存中：提交的登录保留 120 秒，刚生成的强密码保留 10 分钟；保存、点“暂不”或关掉标签页立即丢弃，绝不落盘。
- **图标上的数字**：页面可见时把网址发给本机 `pw agent` 查有几个账号，不出本机。
- **快捷键**：`Alt+P` 打开账号列表，可在浏览器的扩展快捷键页修改。

## 构建与加载

```bash
# 生产构建（连接真实本机 uno.1e9.pw 原生消息桥）
npm run build --workspace=@1e9pw/browser-extension

# 测试构建（注入内存假 native 传输供 Playwright E2E 与界面截图测试）
npm run build:test --workspace=@1e9pw/browser-extension
```

正式构建输出在 `apps/browser-extension/dist/`（不含任何假数据，`npm run build` 结束时由 `scripts/check-no-fake-data.mjs` 扫描把关）；测试构建输出在 `apps/browser-extension/dist-mock/`，只给 E2E 和截图用，不要加载到日常浏览器。在 Chrome (`chrome://extensions`) 或 Edge (`edge://extensions`) 打开“开发者模式” → “加载已解压的扩展程序” → 选择 `apps/browser-extension/dist` 即可。

## 注册本机原生消息主机（`uno.1e9.pw`）

使用安装包时，Windows 安装器自动注册，Linux 运行 `pw setup-integration`。两者都直接启动 `pw`，无需再运行下面的开发注册脚本。加载路径和卸载见[安装与使用](../../docs/安装与使用.md)。

- **Windows（PowerShell，仅写当前用户 `HKCU`，无需管理员权限）**：
  ```powershell
  pwsh -File apps/browser-extension/native-host/register.ps1 -PwExePath C:\path\to\pw.exe
  ```
- **Linux（写入 `~/.config/google-chrome/NativeMessagingHosts/` 与 `~/.config/microsoft-edge/NativeMessagingHosts/`）**：
  ```bash
  bash apps/browser-extension/native-host/register.sh /path/to/pw
  ```
