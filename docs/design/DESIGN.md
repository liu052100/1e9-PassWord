# 1e9-PassWord 界面设计规范（DESIGN.md）

> **本文件是 `apps/desktop`（Tauri 桌面程序）与 `apps/browser-extension`（Chrome / Edge MV3 插件）唯一的视觉与交互设计正本。**
> CSS 变量与基础组件类在同目录 [tokens.css](tokens.css)；桌面布局类在 `apps/ui-shared/src/layout.css`；图标在 `apps/ui-shared/src/icons.ts` + `components/Icon.svelte`。
> 界面开发只用这些变量和类，不另行硬编码颜色。浅色、深色两套实现截图见 [arke/](arke/)。

界面学的是用户自己用的文件管理器 **Arke**（[Koimsurai/Arke](https://github.com/Koimsurai/Arke)，AGPL-3.0）。只借鉴它的尺寸、配色思路和交互，**不复制它的代码和图标**。

历史：

- 2026-12-14 以前是“液态玻璃”，旧样稿在 [样稿/](样稿/) 和 [截图-实现/](截图-实现/)，只作参考，不再维护。
- 2026-12-14 第一版 Arke 风格只学了布局：只有深色、6px 圆角、独立状态栏。
- 2026-12-15 第二版按 Arke 本身对齐：两套主题加跟随系统、Windows 11 云母、字体可选、默认列表视图、状态行并进内容区。

---

## 1. 设计总纲

1. **两套主题加跟随系统**：浅色、深色、跟随系统三选一，默认跟随系统。插件弹窗和网页保存提示没有设置项，直接跟随系统。
2. **框架 + 纸**：窗口分成两层。外层“框架”（`--pw-frame`）放顶栏和侧栏；内容放在一张圆角 8px 的“纸”（`--pw-paper`）上，纸和框架之间留 4px 缝。层次靠这两层底色加 1px 细线，不用渐变和光晕。
3. **Windows 11 云母**：原生窗口开启云母成功后，框架和纸都换成半透明色，透出桌面壁纸的颜色。Windows 10、Linux 和浏览器里没有云母，用不透明底色。
4. **一种强调色**：橙色只用在主按钮、焦点和进度上。高敏感（琥珀）、AI 可读（绿）、危险（红）各有自己的颜色，不和橙色混用。
5. **紧凑**：信息密度和 Arke 一样，顶栏 48px、工具条 44px、列表行 32px、正文 14px。
6. **字体可选**：默认 Maple Mono，等宽，中英文同宽；设置里可以换，换了能一键恢复默认。

---

## 2. 主题与材质

### 2.1 怎么切换

| 属性 | 值 | 谁设置 |
|---|---|---|
| `<html data-theme>` | `light` / `dark`；不写这个属性表示跟随系统 | 桌面程序按设置写（`apps/desktop/src/lib/appearance.ts`）；插件从不写 |
| `<html data-material>` | `mica`；不写表示不透明 | 只在桌面程序把原生窗口主题设好、并且后台确认云母开启成功后写 |

- tokens.css 的选择器是 `:root, :root[data-theme="dark"]`（默认深色）、`:root[data-theme="light"]`，以及 `@media (prefers-color-scheme: light) { :root:not([data-theme]) }`（没写属性时跟随系统）。
- 设置存在本机 `localStorage`：`pw.theme`（`light` / `dark` / `system`，默认 `system`）、`pw.font`（默认 `maple`）。跟随系统时监听系统主题变化，立刻换。
- 桌面程序同时调用 Tauri 的 `setTheme`，让原生标题区和云母的明暗跟界面一致。

### 2.2 云母（Mica）

- 后台在窗口创建时调 `window_vibrancy::apply_mica`，成功才把平台标记成 `win11-mica`，`desktop_info` 返回 `material: "mica"`；失败（Windows 10、Linux）返回不透明。界面拿到 `mica` 才写 `data-material="mica"`。
- 云母时 `--pw-frame` 换成 `--pw-frame-mica`，`--pw-paper` 换成 `--pw-paper-mica`；`html`、`body`、`.pw-app-stage` 透明，只在框架和纸这两层上色，避免叠了好几层把云母盖死。
- 窗口无系统边框（`tauri.conf.json` 里 `decorations: false`，透明窗口）。顶栏整条可以拖动窗口（`data-tauri-drag-region`），双击最大化；右上角自己画最小化 / 最大化（还原）/ 关闭三个按钮（`WindowControls.svelte`，每个 46px 宽，关闭悬停红底 `#c42b1c`）。浏览器里的测试构建没有这三个按钮。

---

## 3. 色彩

颜色分两层：

- **原色**：每套主题各写一组不透明色（`--pw-ground`、`--pw-surface`、`--pw-overlay`）和文字 / 强调色的 RGB 分量（`--pw-ink-rgb`、`--pw-signal-rgb` 等）。
- **语义色**：由原色按透明度算出来，写成 `rgb(var(--pw-ink-rgb) / 0.08)` 这样的形式。不用 `color-mix()` 和相对颜色语法，因为 Linux 上的 WebKitGTK 版本可能不支持。

### 3.1 底色

| 变量 | 深色 | 浅色 | 用途 |
|---|---|---|---|
| `--pw-ground` → `--pw-frame` | `#101012` | `#f3f3f3` | 框架：顶栏、侧栏、窗口底 |
| `--pw-surface` → `--pw-paper` | `#18191b` | `#fbfbfb` | 纸：内容区；输入框底 |
| `--pw-card` | 白 4.5% | 白 80% | 纸上的卡片 |
| `--pw-overlay` | `#222326` | `#ffffff` | 菜单、弹窗、Toast |
| `--pw-wash` / `--pw-wash-strong` | 文字色 4.5% / 8% | 同左 | 悬停 / 按下 |
| `--pw-here-fill` / `--pw-here-line` | `#252628` / 文字色 12% | 纸色 / 细线色 | 侧栏当前项 |
| `--pw-line` / `--pw-line-strong` | 文字色 8% / 16% | 文字色 10% / 22% | 分隔线 / 控件边线 |
| `--pw-frame-mica` / `--pw-paper-mica` | `rgb(16 16 18 / .5)` / `rgb(30 31 34 / .45)` | `rgb(243 243 243 / .35)` / `rgb(255 255 255 / .7)` | 云母时的框架 / 纸 |
| `--pw-veil` / `--pw-scrim` | 黑 32% / 20% | 近黑 32% / 20% | 弹窗遮罩 / 临时遮罩 |

### 3.2 文字

| 变量 | 深色 | 浅色 | 用途 |
|---|---|---|---|
| `--pw-ink` | `rgb(205 208 213)` | `rgb(27 27 27)` | 正文、标题、字段值 |
| `--pw-muted` | 文字色 77% | 文字色 78% | 次级正文、说明 |
| `--pw-subtle` | 文字色 65% | 文字色 64% | 字段名、计数、时间、占位符 |
| `--pw-ink-disabled` | 文字色 34% | 文字色 36% | 禁用 |

### 3.3 强调色与语义色

| 角色 | 变量 | 深色 | 浅色 | 用途 |
|---|---|---|---|---|
| **强调橙** | `--pw-signal`（文字 `--pw-primary-text`，底上的字 `--pw-on-signal`） | `rgb(251 146 60)`，底上字 `#1a0f0a` | `rgb(194 65 12)`，文字 `#ae390b`，底上字白 | 主按钮、键盘焦点外的强调、TOTP 进度环、开关开启、揭晓后的明文、设置里改过的行左侧细线 |
| **高敏感琥珀** | `--pw-amber*` | `rgb(226 179 64)`，文字 `#ecc55f` | `rgb(135 80 0)` | 高敏感条目左侧 2px 竖条、“高敏感”徽标、确认弹窗、锁定态插件弹窗 |
| **AI 可读绿** | `--pw-ai*` | `rgb(108 203 95)` | `rgb(16 124 16)`，文字 `#0f700f` | “AI 可读”徽标和开关、在线圆点、“已开启” |
| **危险红** | `--pw-danger*` | `rgb(240 122 140)` | `rgb(196 49 75)`，文字 `#b02b43` | 移入回收站、彻底删除、作废设备、断开服务器、错误提示、日志“拒绝” |

列表选中行平时是中性浅底（`--pw-wash`），列表有键盘焦点时换成淡橙底（`--pw-signal-wash`），提示键盘正落在这里。高敏感一律是“左侧琥珀竖条 + 高敏感徽标”，和选中可以同时出现。

### 3.4 图标分类色

只用在图形上（不用作文字）。深色按 OKLCH 亮度 0.74、彩度 0.12 取色，浅色按亮度 0.55、彩度 0.15，保证在各自底色上 ≥ 3:1。

| 变量 | 深色 | 浅色 | 用在 |
|---|---|---|---|
| `--pw-icon-blue` | `#6db0f4` | `#0f74c5` | 登录、设备、同步、网址 |
| `--pw-icon-green` | `#78bf7b` | `#278733` | SSH 密钥、备份、AI |
| `--pw-icon-purple` | `#b699eb` | `#8059bb` | 数据库、日志、历史版本 |
| `--pw-icon-pink` | `#e38ab5` | `#af467e` | 安全笔记 |
| `--pw-icon-yellow` | `#c8a747` | `#936b00` | 分组、API 密钥、高敏感盾牌 |
| `--pw-icon-teal` | `#2ac3bb` | `#008b85` | 服务器、模板、验证码、引用 |
| `--pw-icon-orange` | `#e5955d` | `#b15300` | 程序标识、“全部条目” |
| `--pw-icon-gray` | `#ababab` | `#717171` | 回收站、设置、附件 |

### 3.5 阴影

`--pw-elev-1`（只有 1px 细边）、`--pw-elev-2`（弹窗）、`--pw-elev-menu`（右键菜单）、`--pw-elev-float`（浮层）、`--pw-elev-tooltip`（提示）。深色阴影更重，浅色只有淡淡一圈。

### 3.6 旧变量名

`--pw-surface-0/1/2/3/4`、`--pw-surface-chrome`、`--pw-ink-1/2/3`、`--pw-primary*`、`--pw-glass-*` 仍然保留，指向上面的新变量，只为了不一次改动所有组件。**新代码用新名字**。

---

## 4. 字体

只用本机已装字体，**不打包字体文件，不请求网络字体**。

- `--pw-font-ui` 是界面字体，默认等于 `--pw-font-mono`：

  ```
  "Maple Mono Normal NF CN", "Maple Mono NF CN", "Maple Mono CN", "Maple Mono",
  "Sarasa Mono SC", "Sarasa Term SC", "JetBrains Mono", "Cascadia Mono", "Consolas",
  "Microsoft YaHei UI", "Microsoft YaHei", "Noto Sans Mono CJK SC", "Noto Sans CJK SC", monospace
  ```

- 设置 → 外观 → 字体可以选：默认（Maple Mono）、系统界面字体、更纱黑体等宽、JetBrains Mono、Cascadia Mono、微软雅黑。选了别的，行左侧出现橙色细线和“↺”按钮，点一下恢复默认。选中的字体没装时，按上面的顺序往后退。
- `--pw-font-mono` 不跟着设置变，留给 `pw://` 引用、命令、代码这类内容。
- 字距不额外加宽（`--pw-letter-spacing: normal`）。

| 变量 | 字号 | 用途 |
|---|---|---|
| `--pw-text-2xl` | 24px | 解锁页、离线页主标题；验证码 |
| `--pw-text-xl` | 20px | 详情页条目标题、设置页标题 |
| `--pw-text-lg` | 15px | 检视栏标题、弹窗标题 |
| `--pw-text-base` | 14px | 默认正文、列表行、侧栏 |
| `--pw-text-md` | 13px | 按钮、卡片小标题、面包屑 |
| `--pw-text-sm` | 12px | 说明、列头、状态行 |
| `--pw-text-xs` | 11px | 徽标、计数 |

验证码、倒计时、计数、版本号、时间都加 `.pw-tabular`（等宽数字）。

---

## 5. 尺寸、间距、圆角

| 变量 | 值 | 用途 |
|---|---|---|
| `--pw-topbar-height` | 48px | 顶栏 |
| `--pw-toolbar-height` | 44px | 纸顶部的工具条（面包屑 + 视图切换） |
| `--pw-column-height` | 30px | 列表列头 |
| `--pw-row-height` | 32px | 列表行（另有 21 / 28 / 40 三档备用） |
| `--pw-sidebar-width` / `--pw-sidebar-row` | 248px / 32px | 侧栏宽 / 侧栏项高；收起成图标栏时 48px 宽 |
| `--pw-control-height` | 32px（小号 26、更小 24、弹窗内 30） | 按钮、输入框 |
| `--pw-dialog-width` / `--pw-dialog-wide` | 420px / 520px | 弹窗 |
| `--pw-menu-min-width` | 240px | 右键菜单 |
| `--pw-paper-gap` | 4px | 纸和框架之间的缝 |
| `--pw-list-inset` | 16px | 列表左右留白 |

- 间距以 4px 为基准：`--pw-space-half`（2）、`-1`（4）、`-1-half`（6）、`-2`（8）、`-3`（12）、`-4`（16）、`-5`（20）、`-6`（24）、`-8`（32）。
- 圆角：`--pw-radius-sm` 4px（徽标、小按钮）、`--pw-radius-md` 8px（按钮、输入框、卡片、菜单）、`--pw-radius-lg` 12px（弹窗）、`--pw-radius-paper` 8px（纸）、`--pw-radius-full`（圆点、开关）。

---

## 6. 布局

### 6.1 桌面窗口

```
┌─────────────────────────────────────────────────────────────────────────────┐
│ 🔒1e9-PassWord ← ⟳ ▯ │   [🔍 搜索密码库 (Ctrl+K)        Ctrl+K]   │ +新建 ⬚ 🔒 │ – □ × │  顶栏 48px（框架，可拖动）
├──────────────┬──────────────────────────────────────────────────────────────┤
│ ◈ 全部条目 10 │ ╭──────────────────────────────────────────────────────────╮ │
│ ──────────── │ │ ↑ › 全部条目 › 公司                    ⧉ 🔗 ↗ │ ☰ ▦ │ ▯ │ │  工具条 44px
│ ▾ 常用类型    │ │ 名称              分组     类型      修改时间 ↓   │ 检视栏 │ │  列头 30px
│ 登录 API 数据库│ │ ▌公司 VPN 核心网关 高敏感  公司    登录    12-14 04:05│ 300px  │ │  行 32px
│ 服务器 SSH 笔记│ │  测试库 AI 可读    项目    数据库  12-14 03:12   │        │ │
│ ──────────── │ │  …                                              │        │ │
│ ▾ 分组      + │ │                                                 │        │ │
│ 📁 个人     4 │ │                                                 │        │ │
│ 📁 公司 高敏 3 │ │ 10 项 · 选中 1 项   ● 本地 · 上次备份 … · pw agent 运行中 … │ │  状态行（纸底部）
│ 回收站 模板 … │ ╰──────────────────────────────────────────────────────────╯ │  纸：圆角 8px，四周留 4px
└──────────────┴──────────────────────────────────────────────────────────────┘
       侧栏 248px（框架）
```

- **顶栏**（`.pw-topbar`，框架色，整条可拖动窗口）：
  - 左边：程序标识、后退、刷新、收起侧栏（Ctrl+B）。
  - 中间：搜索框（`.pw-topsearch`，`Ctrl+K`）；按类型筛选时提示筛选范围，带一键清除的小标签。
  - 右边：“新建条目”（主按钮）、立即备份、锁定（Ctrl+L），最右是窗口按钮（只有原生窗口有）。
  - 解锁页、离线页、首次设置时只留程序标识和窗口按钮。
- **侧栏**（`.pw-sidebar`，框架色，248px）：
  - 顶部“全部条目”。
  - “常用类型”：3 列模板图标网格（`.pw-fav-grid`），点一下按模板筛选，再点取消。
  - “分组”：带数量的列表，标题右边“+”进分组管理；默认高敏感的分组用带锁文件夹图标加“高敏”徽标。
  - 两个小节都能折叠，折叠状态存在 `pw.collapsed.*`。
  - 底部固定：回收站、模板、设备、日志、设置。日志后的数字和日志页用同一个上限（`apps/desktop/src/lib/limits.ts` 的 `LOG_LIMIT` = 100），到上限显示“100+”。
  - 当前项：`--pw-here-fill` 底 + `--pw-here-line` 边，不用橙色。
  - **Ctrl+B 收成 48px 图标栏**（`.pw-body.is-compact`），只留图标，鼠标悬停看名字；状态存在 `pw.collapsed.sidebar`。
- **纸**（`.pw-main`）：四周离框架 4px，圆角 8px，1px 细边。从上到下：
  - 工具条（`.pw-context`）：“上一级”、面包屑、选中条目的快捷操作（复制密钥 / 复制引用 / 打开详情）、列表 / 卡片视图切换、检视栏开关。
  - 内容区。
  - **状态行**（`.pw-statusbar`）在纸的最底部，不再是独立的窗口状态栏：左边条目数和选中数，查到新版本时紧随其后显示可点击按钮「有新版本 x.y.z」（`.pw-statusbar-update`，高 `20px`、圆角 `4px`、`--pw-signal-wash` 底 + `--pw-primary-border` 边 + `--pw-primary-text` 字、`flex-shrink: 0` 不被截断，点它跳到「设置 → 关于与更新」；锁定或离线页仅显示文字），右边运行模式、备份 / 同步时间、`pw agent`、SSH 代理、HTTP 服务运行时显示 `MCP HTTP :端口`、MCP 保护。
- **列表页**：
  - **默认列表视图**（`.pw-item-rows`）：带列头“名称 / 分组 / 类型 / 修改时间”。点列头排序，再点倒序，排序存在 `pw.sort`；默认按修改时间倒序。
  - 卡片视图（`.pw-item-grid`，最小宽 232px）是第二种视图。
  - 右侧 300px 检视栏（`.pw-inspector`）显示选中条目的元数据和 `pw://` 引用。
  - 键盘：上下 / Home / End 移动，Enter 打开详情。
  - 右键、菜单键或 Shift+F10 打开条目菜单（见 7 节）。
- **窄窗口**：
  - ≤ 1240px：隐藏搜索框里的快捷键提示。
  - ≤ 1080px：检视栏收起，单击直接进详情。CSS 断点和 `App.svelte` 的 `NARROW_QUERY` 是同一个值。
  - 顶栏是“左 | 搜索框 | 右”三栏，按钮区不会被压扁。
- **详情 / 新建 / 编辑**：主栏放字段卡，右侧 320px 是权限与访问记录栏。
- **管理页**（回收站、分组、模板、设备、日志、设置）：页头是图标 + 标题 + 徽标，下面是设置卡片。卡片标题在卡片外（`.pw-card-title`）；卡片里每一行（`.pw-setting-row`）是“图标 + 名称 + 说明 / 右侧控件”，行之间用细线分开。

### 6.2 设置页

设置页采用**左侧分类导航 + 右侧内容**两栏布局（`.pw-settings-layout`），共 8 个分类：外观、AI 接入、命令行、备份与恢复、迁移、运行模式与同步、安全维护、关于与更新。上次所选分类记在 `localStorage` 的 `pw.settings.section`，默认「外观」。

- **分类导航**（`.pw-settings-nav` / `.pw-settings-nav-btn`）：
  - 宽窗口固定 `184px` 宽、`position: sticky; top: 0`，与右侧内容间隔 `20px`（`--pw-space-5`）。
  - 每项高 `32px`（`--pw-sidebar-row`）、水平内边距 `10px`、圆角 `8px`（`--pw-radius-md`）、图标 `15px` + `14px` 正文；当前项用 `--pw-here-fill` 底、`--pw-here-line` 边、`--pw-ink` 600 字重（和侧栏一致，不用橙色），悬停 `--pw-wash`，按下 `--pw-wash-strong`。
  - `role="tablist"`（宽窗口 `aria-orientation="vertical"`，窄窗口 `horizontal`），所有标签均通过 `aria-controls` 关联对应 `role="tabpanel"` 与 `aria-labelledby`；支持方向键（`↑`/`↓`/`←`/`→`）、`Home`/`End` 切换，键盘焦点统一 2px `--pw-focus-ring`。
  - 窄窗口（`≤ 960px`）自动切为顶部单行横排可滚动导航条，底边 `1px solid var(--pw-line)`，避免挤压内容区。
- **标签页**（用于「AI 接入」等分页内容）：
  - **主标签**（`.pw-tabs` / `.pw-tab-btn`）：等宽分段条，`3px` 内边距、`--pw-wash` 底 + `1px solid var(--pw-line)` 边、圆角 `8px`；标签高 `30px`、`13px` 字（`--pw-text-md`），选中项用 `--pw-here-fill` 底 + `--pw-here-line` 边 + 600 字重。
  - **子标签**（`.pw-subtabs` / `.pw-subtab-btn`）：用于「本地 stdio / HTTP 服务」，底边 `1px solid var(--pw-line)` 通栏分隔，标签高 `34px`、`13px` 字，选中项底部 `2px solid var(--pw-signal)` 强调线 + `--pw-ink` 600 字重，右侧放「查看 MCP 调用记录」快捷入口。
  - **客户端标签**（`.pw-client-tabs` / `.pw-client-tab`）：横排可换行，`--pw-wash` 容器底，每项高 `28px`、`12px` 字（`--pw-text-sm`），已配置项可附绿点（`.pw-dot`）、异常项附琥珀点（`.pw-dot--amber`）。
- **代码块与复制按钮**（`.pw-code-block` / `.pw-code-head` / `.pw-code-pre`）：
  - 容器用 `--pw-wash` 底、`1px solid var(--pw-line)` 边、圆角 `8px`（`--pw-radius-md`），兼容浅色、深色与 Windows 11 云母。
  - 顶栏 `.pw-code-head` 左右布局：左侧 `12px` 说明文字（`--pw-subtle`），右侧小号无边框复制按钮（`.pw-btn.pw-btn--quiet.pw-btn--sm`，高 `26px`、`13px` 复制图标 + “复制”），底边 `1px solid var(--pw-line)`。
  - 正文 `.pw-code-pre` 用 `--pw-font-mono`、`12px`（`--pw-text-sm`）、行高 `1.55`、内边距 `10px 12px`、`--pw-ink` 文字，长行可换行并支持横向滚动。
  - 复制普通配置走 `copyPlain` 并弹 Toast；Bearer Token 显示区设 `user-select: none` 并拦截原生 `copy` 事件，只能走专用复制按钮（`copySecretText`，不进剪贴板历史、30 秒倒计时清空）。
- **状态卡片、提示条与数据表**：
  - 状态卡片（`.pw-stat-grid` / `.pw-stat-card`）：2 列网格（窄窗口 1 列），卡片内边距 `10px 12px`，`11px` 标题（`--pw-subtle`）+ `13px` 数值。
  - 提示条（`.pw-banner`）：`9px 12px` 内边距、圆角 `8px`，按语义区分 `--neutral` / `--amber` / `--ai` / `--danger`（错误条用 `--pw-danger-surface` 底 + `--pw-danger-border` 边 + `--pw-danger-text` 字）。
  - 能力表与命令表（`.pw-data-table`）：表头 `11px` `--pw-subtle`，单元格内边距 `9px 12px`，行间 `1px solid var(--pw-line)` 分隔，窄窗口在 `.pw-table-wrap` 内横向滚动。
  - 一键写入客户端配置、开启 HTTP 方式 `run`、轮换 Bearer Token 等有影响操作，必须弹程序内 `ConfirmModal` 确认，禁止原生 `confirm` / `alert`。

### 6.3 设置 → 外观

- **主题**：三张预览小图横排，分别是“浅色 / 深色 / 跟随系统”。选中的一张描橙边，键盘可左右切换（单选组）。
- **字体**：下拉框，下面一行用所选字体预览“1e9-PassWord 密码库 Aa 123”。改过时出现“↺”恢复默认。
- 改过的行左侧有 2px 橙色细线（`inset 2px 0 var(--pw-signal)`），和 Arke 一样。

### 6.4 设置 → 关于与更新

- **版本与自动检查卡片**（`.pw-settings-card`）：
  - 第一行：程序名、当前版本号徽标（`.pw-tabular`）、状态徽标（已是最新 `--ai` / 有新版本 `--primary` / 检查失败 `--danger` / 检查中 `--neutral`）、上次检查时间（存在 `localStorage` 的 `pw.update.lastCheckedAt`）和「检查更新」按钮。
  - 第二行：「自动检查更新」开关（存在 `localStorage` 的 `pw.update.autoCheck`，默认开启，开着时启动 10 秒后查一次，之后每 24 小时一次），说明会查询 GitHub，同步模式还会查询同步服务器。更新请求不上传密码库数据，接收请求的服务器能看到本机 IP 和当前版本号。
  - 第三行：「源代码」（`MIT 开源` 徽标），显示仓库短地址 `github.com/liu052100/1e9-PassWord`（可选中复制），右侧「复制链接」「打开」两个描边小按钮；「打开」调桌面命令 `open_repo` 用系统浏览器打开，打不开时 Toast 提示可复制链接自己打开。
  - 检查失败或已是最新时在卡内以 `.pw-banner--danger`（含「重试」按钮）或 `.pw-banner--ai` 反馈结果。
- **可用更新卡片**（查到新版时显示）：
  - 顶行展示新版本号、发布时间（`.pw-tabular`）和橙色「更新」主按钮。
  - 更新说明按空行分段落以纯文本显示（`white-space: pre-line`，禁止作为 HTML 渲染）。
  - 点「更新」先弹程序内 `ConfirmModal`，说明会下载新版、验证签名、安装并重启后台代理（完成后需重新解锁）；有未保存的编辑内容时额外提醒继续更新会丢失。
  - 安装中显示阶段文案（`下载中 x%` / `验证签名…` / `正在安装…`）与 6px 圆角进度条（`.pw-progress-track` `--pw-wash-strong` 槽 + `.pw-progress-fill` `--pw-signal` 橙色填充，带 `aria-valuetext` 与阶段级 `aria-live="polite"`）；收到 `update-warning` 提示时以 `.pw-banner--amber` 展示警告（非错误）；安装失败以 `.pw-banner--danger` 显示中文原因与「重试」按钮，验签失败明确提示「签名验证失败，已停止安装」，不提供跳过验签选项。
- **签名与校验说明卡片**：简要说明同步模式同时从同步服务器和 GitHub Releases 下载、用先完成且验签通过的那份，每次下载都用内置公钥校验 minisign 签名和版本。

---

## 7. 组件

| 组件 | 类名 | 要点 |
|---|---|---|
| 按钮 | `.pw-btn` + `--primary` / `--outline` / `--subtle` / `--quiet` / `--quiet-danger` / `--danger` / `--danger-outline` / `--amber`，`--sm` 小号 | 高 32px，圆角 8px；主按钮橙底；`--glass`、`--ghost` 是旧名，等同 `--outline`、`--quiet`；禁用 `opacity .5` |
| 图标按钮 | `.pw-icon-btn`，`--xs` / `--lg` | 28×28（xs 24、lg 32），透明底，悬停 `--pw-wash` |
| 输入框 | `.pw-input-group` + `.pw-input`；`.pw-textarea`；`.pw-select` | 纸色底，`--pw-line-strong` 边；焦点 2px 内描边；出错红边，并在下方写中文原因 |
| 徽标 | `.pw-badge--amber / --ai / --primary / --danger / --neutral` | 圆角 4px，11px 字，1px 边 |
| 开关 | `.pw-switch`（AI 可读用 `.pw-switch--ai`） | 开启橙色（AI 可读绿色） |
| 分段控制 | `.pw-segmented` | 选中项浅底；“高敏感”选中时琥珀底 |
| 卡片 | `.pw-card`；设置卡 `.pw-settings-card` | 高敏感加 `.pw-card--high`：左侧 2px 琥珀竖条 |
| 右键菜单 | `ItemMenu.svelte`（`role="menu"`） | 顶部一排三个快捷图标（复制密钥 / 复制引用 / 打开详情），下面是“打开详情 Enter / 复制密钥 / 复制用户名 / 复制 pw:// 引用 / 移入回收站”；`--pw-overlay` 底、`--pw-elev-menu` 阴影；上下键循环、Enter 执行、Esc 关闭并把焦点还给行；靠近窗口边缘时向左 / 向上翻 |
| 本机确认弹窗 | `.pw-hello-modal` / `.pw-hello-dialog` | `--pw-overlay` 底，琥珀边；写清请求动作、渠道、60 秒自动拒绝 |
| 放弃确认 | `ConfirmModal` | 离开有未保存内容的编辑 / 新建页前弹出（新建、Ctrl+N、切分组 / 条目 / 管理页、返回、手动锁定），新建时切换模板会丢掉已填字段时也弹。“有未保存内容”指和进入时的表单快照有差异，什么都没改不弹。编辑中“移入回收站”禁用，退出按钮叫“放弃修改”。保存进行中整张表单禁用。外部锁定和后台掉线不弹框，直接关掉确认框并清理。同一时间只有一个确认框，迟到的本机确认排队等它关闭。焦点落在“继续编辑”，Esc 等于取消，背景 inert，快捷键不生效。**界面里不许用 `window.confirm` / `alert` / `prompt`**：Tauri 的 WebView 里它们可能不弹框直接返回，`no-native-dialogs.test.ts` 会检查 |
| Toast | `.pw-toast` | 底部居中；复制密钥后显示“30s 后清空剪贴板”倒计时 |
| 插图 | `.pw-art` | 解锁页、空列表、离线页、首次设置欢迎页；图片在 `apps/desktop/src/assets/art/`，缺图时退回线条图标 |

密码、私钥、备注默认掩码；揭晓后的明文用 `--pw-primary-text`。TOTP 圆环平时橙色，剩余 ≤ 6 秒变红。

键盘焦点统一是 2px 内描边（`--pw-focus-ring: inset 0 0 0 2px var(--pw-ink)`）。搜索框这类“外框 + 里面的输入框”只描外框，里面的输入框不再描一圈。

---

## 8. 图标

- 全部是自己画的内联 SVG 线条图标：`24×24` 画布、`fill="none"`、线宽 `1.75`（14px 及以下 `2`）、圆头圆角，只用 `<path>`，定义在 `apps/ui-shared/src/icons.ts`。**不用 Arke 的图标文件。**
- 两种用法，不要混用：
  - 普通图标：`<Icon name="search" size={16} />`。`name` 只认图标表里的名字（`Object.hasOwn` 判断），不认识的显示通用模板图标。
  - 条目 / 模板图标：`<Icon template={item.template} highSensitive={…} size={18} />`。只有 6 个内置模板（`login` / `api_key` / `database` / `server` / `ssh_key` / `secure_note`）有专属图标，其他模板 id（含自定义模板，哪怕和 `trash`、`lock` 等图标名同名）都显示通用模板图标；`highSensitive` 让登录条目显示琥珀盾牌。**按模板显示图标时必须传 `template`，不要传 `name`**，否则自定义模板 id 会撞上界面图标。
  - `tone` 覆盖颜色（`"current"` = 跟随文字色）。
- 内容类图标（模板、分组、回收站、设备、日志、设置……）默认带分类色；操作类图标（搜索、锁、加号、箭头、复制……）跟随文字色。
- 尺寸：工具栏和按钮内 13–15px；侧栏 15px；常用类型网格 22px；列表行 15px；卡片 18px；详情页 22–24px。

---

## 9. 动效

| 变量 | 值 | 用在 |
|---|---|---|
| `--pw-dur-fast` | 120ms | 悬停、按下、颜色变化 |
| `--pw-dur-menu` | 80ms | 右键菜单出现 |
| `--pw-dur-base` | 180ms | 弹窗、面板进场 |
| `--pw-dur-exit` | 120ms | 退场 |
| `--pw-dur-flash` | 1600ms | 定位后的一闪提示 |

缓动：进场 `--pw-ease-out`（`cubic-bezier(.23,1,.32,1)`），面板 `--pw-ease-panel`（`cubic-bezier(.33,1,.68,1)`），退场 `--pw-ease-exit`（`cubic-bezier(.11,0,.5,0)`）。位移只用 4 / 8 / 12px（`--pw-shift-sm/md/lg`），不做缩放和弹跳。`prefers-reduced-motion` 时时长和位移都归零。

---

## 10. 浏览器插件

- **弹窗**宽 360px，最高 560px，跟随系统浅 / 深色（插件不写 `data-theme`），没有云母。
  - 顶栏（`.pw-mv3-head`）：程序标识、运行模式小标签、锁定按钮。
  - 搜索框（`.pw-mv3-search`）聚焦时外框变橙；匹配列表每项带图标，高敏感带琥珀竖条，键盘选中项有浅底。
  - 底栏（`.pw-mv3-foot`）：生成随机密码、“跨域 iframe 不自动填充”。
  - 锁定态（`.pw-mv3-popup--locked`）：琥珀提示 + “唤起桌面程序解锁”。
  - 打开后焦点在搜索框；上下键切换；Enter 填充当前标签页主框架；跨域 iframe 不填。
- **网页里的“保存到 1e9-PassWord？”提示**（content script，Shadow DOM）：
  - 跟随系统浅 / 深色（在网页里查 `prefers-color-scheme`，查不到时用深色），系统切换时跟着变（`apps/browser-extension/src/bannerTheme.ts`）。
  - 用 `:host { all: initial }` 并显式设置字体、行高、大小写、对齐，不继承网页排版；宽度 `min(316px, 100vw - 32px)`。
  - Shadow DOM 拿不到 CSS 变量，颜色来自 `apps/ui-shared/src/palette.ts` 的 `PALETTE_LIGHT` / `PALETTE_DARK`。这两组值由 `palette.test.ts` 逐项和 `tokens.css` 两套主题核对，改 tokens 时要同步。

---

## 11. 对比度（WCAG 2.1）

两套主题都检查，透明色先叠到实际底色上再算：

- 所有文字在所有底色（框架、纸、卡片、悬停、按下、选中、输入框、弹窗）以及对应徽标浅底上 **≥ 4.5:1**，实心按钮上的字也一样。
- 图标分类色是图形，**≥ 3:1**。

`npm run check:contrast`（`scripts/check-contrast.mjs`）直接解析 `tokens.css` 计算，单元测试也会跑。2026-12-15 实测最低值：

| 角色 | 深色 | 浅色 |
|---|---|---|
| `--pw-ink` | 8.51 | 12.73 |
| `--pw-muted` | 5.73 | 7.00 |
| `--pw-subtle` | 4.55 | 4.58 |
| `--pw-primary-text` | 5.81 | 4.58 |
| `--pw-amber-text` | 6.20 | 4.85 |
| `--pw-ai-text` | 6.10 | 4.64 |
| `--pw-danger-text` | 4.86 | 4.74 |
| 主按钮 / 危险按钮上的字 | 6.69 / 6.36 | 4.57 / 5.11 |
| 图标分类色（8 种） | 最低 5.37（粉） | 最低 3.08（青） |

---

## 12. 验收

- **浏览器里**：`npm run build:mock --workspace=@1e9pw/desktop` + `npm run build:test --workspace=@1e9pw/browser-extension`，再 `node scripts/capture-screenshots.mjs`，浅色、深色全套截图出到 [arke/](arke/)。端到端测试 `npm run test:e2e` 覆盖主题切换、字体、右键菜单、保存提示跟随系统主题。
- **原生窗口**（浏览器里看不到，要在真机上看）：
  - Windows 11：云母透出壁纸色，浅 / 深切换后云母明暗跟着变；顶栏能拖动、双击最大化；三个窗口按钮可用；窗口边缘能拉伸。
  - Windows 10 / Linux：没有云母，显示不透明底色，其余同上。

2026-12-15 在 Windows 11 上用假数据测试构建（`--features mock-agent`，另换 identifier 避开正在运行的正式程序）实测：

| 项目 | 结果 |
|---|---|
| 云母（浅色） | 通过：框架取色 `#f7f3e7`、纸 `#fcfbf8`，透出壁纸暖色（不透明时应为 `#f3f3f3` / `#fbfbfb`） |
| 云母（深色，设置里切换） | 通过：框架 `#191816`（不透明时 `#101012`），原生主题跟着变 |
| 最大化 / 还原按钮 | 通过（按钮文字跟着变，还原回到原位置和大小） |
| 最小化按钮 | 通过（保持最小化） |
| 关闭按钮 | 通过（进程退出） |
| 拖动顶栏移动窗口 | 通过 |
| 双击顶栏最大化 | 通过 |
| 拖窗口边缘拉伸 | 通过命中测试：四边和右下角分别返回 `HTLEFT` / `HTRIGHT` / `HTTOP` / `HTBOTTOM` / `HTBOTTOMRIGHT`，窗口带可调边框样式；没有用真鼠标实际拖 |
| Windows 10 不透明回退 | 未测 |

同日在 1e9 笔记本（Linux Mint 22.3，Cinnamon，X11，2 倍缩放）用同样的测试构建实测（另换 D-Bus 名称避开正在运行的正式程序）：

| 项目 | 结果 |
|---|---|
| 不透明底色（无云母） | 通过 |
| 跟随系统深色、设置里切浅色，重开后保持 | 通过 |
| 最大化 / 还原按钮 | 通过（按钮文字跟着变） |
| 最小化按钮 | 通过。用自动化工具的无障碍“按下”会在最小化后立刻把窗口拉回来，是工具的问题：把最小化延后 1.5 秒执行就能保持最小化 |
| 拖动顶栏移动、双击顶栏最大化 / 还原 | 通过 |
| 拖右下角调整大小 | 通过 |
| 再启动一次只唤回已有窗口（单实例） | 通过（包括已最小化时） |
| 字体 | 本机没装 Maple Mono，按字体栈退到 Noto Sans CJK，界面正常 |
| 下拉框文字 | 原来上下有内边距，Noto Sans CJK 的字底被切掉；已改成不留上下内边距、由下拉框自己居中 |
