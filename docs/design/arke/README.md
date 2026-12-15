# Arke 风格实现截图

浅色在 `light/`，深色在 `dark/`，两边文件名一样。全部用假数据：

- 桌面程序用 `npm run build:mock --workspace=@1e9pw/desktop` 的测试构建，在浏览器里跑，1440×900（窄窗口那张是 920×700）。
- 插件弹窗用 `npm run build:test --workspace=@1e9pw/browser-extension` 的测试构建，360px 宽，2 倍分辨率。
- 网页保存提示是把测试构建的插件装进浏览器，在假登录页上提交一次截的。

重新生成：先跑上面两条构建，再 `node scripts/capture-screenshots.mjs`；只重截几张用 `--only desktop-list,extension-banner`。

浏览器里截不到原生部分：云母半透明、Windows 窗口按钮（最小化 / 最大化 / 关闭）只在桌面程序里出现，真机验收见 [DESIGN.md](../DESIGN.md) 第 12 节。

| 文件 | 页面 |
|---|---|
| desktop-unlock.png | 解锁页 |
| desktop-setup.png | 首次设置 |
| desktop-offline.png | 后台离线页 |
| desktop-list.png | 条目列表：默认列表视图（带列头）+ 右侧检视，选中高敏感条目 |
| desktop-cards.png | 条目列表：卡片视图 |
| desktop-menu.png | 条目右键菜单（顶部一排快捷图标 + 菜单项） |
| desktop-empty.png | 搜索没有结果 |
| desktop-detail-high.png | 条目详情：高敏感条目 |
| desktop-detail-ai.png | 条目详情：AI 可读条目 |
| desktop-hello-confirm.png | 读取高敏感字段时的本机确认弹窗 |
| desktop-edit.png | 编辑条目 |
| desktop-new.png | 新建条目 |
| desktop-discard-confirm.png | 编辑中点“新建条目”时的放弃确认框（程序内弹窗，不用原生对话框） |
| desktop-trash-confirm.png | 右键菜单“移入回收站”的确认框 |
| desktop-settings.png | 设置页：外观（主题三选一、字体）、本机接入、备份 |
| desktop-devices.png | 设备页（同步模式） |
| desktop-logs.png | 访问日志 |
| desktop-trash.png | 回收站 |
| desktop-groups.png | 分组管理 |
| desktop-templates.png | 模板管理 |
| desktop-compact.png | 侧栏收成 48px 图标栏（Ctrl+B） |
| desktop-narrow-filter.png | 920px 窄窗口 + 类型筛选：搜索框提示筛选范围、可一键清除 |
| extension-popup-unlocked.png | 插件弹窗：已解锁、当前网站匹配（含验证码条） |
| extension-popup-search.png | 插件弹窗：全库搜索 |
| extension-popup-generator.png | 插件弹窗：密码生成器 |
| extension-popup-locked.png | 插件弹窗：已锁定 |
| extension-banner.png | 网页上的“保存到 1e9-PassWord？”提示（跟随系统浅色 / 深色） |
