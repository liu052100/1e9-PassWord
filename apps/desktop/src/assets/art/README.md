# Arke 风格图标与插图

## 桌面插图

`apps/desktop/src/assets/art/` 下的四张 PNG 都带透明通道。预览底色为 `#1E1E1E`。

| 文件 | 尺寸（px） | 字节 | 用途 |
| --- | ---: | ---: | --- |
| [unlock.png](unlock.png) | 640 × 427 | 45588 | 解锁页的蓝色保险库与橙色转盘 |
| [empty.png](empty.png) | 640 × 427 | 34754 | 列表为空时显示的空文件夹 |
| [offline.png](offline.png) | 640 × 427 | 46859 | 后台程序未连接时显示的分离插头 |
| [welcome.png](welcome.png) | 640 × 427 | 48761 | 首次设置欢迎页的绿色盾牌与橙色钥匙 |

## 程序与插件图标

| 仓库路径 | 尺寸（px） | 字节 | 用途 |
| --- | ---: | ---: | --- |
| `apps/desktop/src-tauri/icons/icon-source.png` | 1024 × 1024 | 62228 | 桌面与插件共用的橙色钥匙母图 |
| `apps/browser-extension/public/icons/icon-16.png` | 16 × 16 | 462 | 插件工具栏 |
| `apps/browser-extension/public/icons/icon-32.png` | 32 × 32 | 1448 | 高分屏插件工具栏 |
| `apps/browser-extension/public/icons/icon-48.png` | 48 × 48 | 2080 | 扩展管理列表 |
| `apps/browser-extension/public/icons/icon-128.png` | 128 × 128 | 6092 | 扩展安装与详情 |

## 重做方法

使用内置 `image_gen`，每张图独立生成，开启透明背景。用 Pillow 保留圆角外的透明区域，将底板设为不透明的 `#242424`，钥匙设为 `#FF9138`，以 Lanczos 缩放至 1024 × 1024。插图清除低透明度杂点，统一线条颜色后以相同算法缩放至 640 × 427。

插件的 48 和 128 像素版直接缩放母图。32 和 16 像素版只放大钥匙，分别从母图四边向内裁 68 和 105 像素提取钥匙，再套用原底板的透明通道。16 像素版额外提高边缘对比度，让钥匙环和齿部更清楚。

在 `apps/desktop` 下运行以下命令。Tauri CLI 2.13.1 默认把 iOS 透明角填白，第二次运行用深灰底色生成最终文件，同时更新 Android 自适应图标的背景色。

```sh
npx tauri icon src-tauri/icons/icon-source.png
npx tauri icon src-tauri/icons/icon-source.png --ios-color "#242424"
```

### 母图提示词

> Use case: logo-brand. Create one square 1024 × 1024 application icon for a password vault, flat geometric vector style. One solid opaque dark charcoal #242424 rounded square, corner radius 22%, filling the canvas edge to edge. Only the four outside corners are transparent. Center one very simple bold monoline symbol in uniform vivid warm tangerine orange #FF9138. The symbol fills 68% of the square and must read instantly at 16 px. Use thick strokes about 10% of canvas width, rounded joins. A single classic key at 45 degrees, a large perfectly circular hollow ring in the top right joined to a straight diagonal shaft pointing down left, with two short distinct perpendicular teeth near the tip. No other shapes, no extra holes, no frame. Crisp plain solid colors. No text, numbers, people, brands, watermark, logos, shadows, glows, glass, gradients, texture, lighting effects, 3D or realism.

### 插图提示词

按「通用开头、单张主题、通用结尾」的顺序拼接，以空格分隔。

**通用开头**

> Use case: illustration-story. One small empty-state line illustration for a dark #1E1E1E desktop UI. Landscape 3:2 composition, centered, isolated on a truly transparent PNG canvas with clear margins. A beautifully simple modern file manager pictogram with a few tiny floating colorful geometric accents. Strictly flat 2D, orthographic front view. Clean smooth medium weight monoline outlines, about 3.5% of object height, round caps and rounded joins, uniform thickness. Hollow transparent interiors.

**单张主题**

- `unlock.png` — A closed vault safe, one softly rounded square periwinkle blue #78A9FF outline with two small hinge tabs, orange #FF9138 circular three-spoke safe wheel in center, tiny mint green indicator dot.
- `empty.png` — An open completely empty tabbed file folder, golden yellow #F8CA5C back outline, warm orange #FF9138 front outline, with a short dashed light blue arc drifting out above. Nothing inside it.
- `offline.png` — Two disconnected cable ends facing each other horizontally across a visible gap. A coral pink #FA829A two-prong plug on left, periwinkle blue #78A9FF socket on right, short curved trailing wires. Three small orange #FF9138 rays above the gap.
- `welcome.png` — A large mint green #62CF9B outline shield with a simple warm orange #FF9138 diagonal skeleton key floating centered inside, with a circular handle and two teeth. Celebratory but restrained.

**通用结尾**

> Flank the main object with two tiny four-point sparkles and three small dots in lavender, sky blue and orange. Balanced horizontal spacing, airy and friendly. No ground, no background panel or border. Crisp plain solid colors. No text, numbers, people, brands, watermark, logos, shadows, glows, glass, gradients, texture, lighting effects, 3D or realism.

## Tauri 生成文件

以下路径相对于 `apps/desktop/src-tauri/icons/`。共 52 个文件，含 18 个 iOS 和 17 个 Android 文件。表中列出正方形的实际边长，容器文件列出各档边长。桌面打包配置引用 `32x32.png`、`128x128.png`、`icon.png` 和 `icon.ico`。

| 相对路径 | 边长（px） | 字节 | 用途 |
| --- | ---: | ---: | --- |
| `32x32.png` | 32 | 1278 | 桌面应用图标 |
| `64x64.png` | 64 | 2865 | 桌面应用图标 |
| `128x128.png` | 128 | 6103 | 桌面应用图标 |
| `128x128@2x.png` | 256 | 12484 | 桌面应用图标 |
| `icon.icns` | 16、32、64、128、256、512、1024 | 159035 | macOS 程序图标 |
| `icon.ico` | 16、24、32、48、64、256 | 21055 | Windows 程序图标 |
| `icon.png` | 512 | 27648 | 桌面应用图标 |
| `Square30x30Logo.png` | 30 | 1188 | Windows AppX 磁贴 |
| `Square44x44Logo.png` | 44 | 1816 | Windows AppX 磁贴 |
| `Square71x71Logo.png` | 71 | 3220 | Windows AppX 磁贴 |
| `Square89x89Logo.png` | 89 | 4119 | Windows AppX 磁贴 |
| `Square107x107Logo.png` | 107 | 5103 | Windows AppX 磁贴 |
| `Square142x142Logo.png` | 142 | 6751 | Windows AppX 磁贴 |
| `Square150x150Logo.png` | 150 | 7210 | Windows AppX 磁贴 |
| `Square284x284Logo.png` | 284 | 14180 | Windows AppX 磁贴 |
| `Square310x310Logo.png` | 310 | 15463 | Windows AppX 磁贴 |
| `StoreLogo.png` | 50 | 2114 | Windows 商店 |
| `android/mipmap-anydpi-v26/ic_launcher.xml` | — | 261 | Android 自适应图标 |
| `android/mipmap-hdpi/ic_launcher_foreground.png` | 162 | 7737 | Android 前景 |
| `android/mipmap-hdpi/ic_launcher_round.png` | 72 | 2919 | Android 圆形图标 |
| `android/mipmap-hdpi/ic_launcher.png` | 72 | 3157 | Android 启动图标 |
| `android/mipmap-mdpi/ic_launcher_foreground.png` | 108 | 5163 | Android 前景 |
| `android/mipmap-mdpi/ic_launcher_round.png` | 48 | 1806 | Android 圆形图标 |
| `android/mipmap-mdpi/ic_launcher.png` | 48 | 1880 | Android 启动图标 |
| `android/mipmap-xhdpi/ic_launcher_foreground.png` | 216 | 10525 | Android 前景 |
| `android/mipmap-xhdpi/ic_launcher_round.png` | 96 | 4226 | Android 圆形图标 |
| `android/mipmap-xhdpi/ic_launcher.png` | 96 | 4356 | Android 启动图标 |
| `android/mipmap-xxhdpi/ic_launcher_foreground.png` | 324 | 16212 | Android 前景 |
| `android/mipmap-xxhdpi/ic_launcher_round.png` | 144 | 6376 | Android 圆形图标 |
| `android/mipmap-xxhdpi/ic_launcher.png` | 144 | 6890 | Android 启动图标 |
| `android/mipmap-xxxhdpi/ic_launcher_foreground.png` | 432 | 22459 | Android 前景 |
| `android/mipmap-xxxhdpi/ic_launcher_round.png` | 192 | 8557 | Android 圆形图标 |
| `android/mipmap-xxxhdpi/ic_launcher.png` | 192 | 9443 | Android 启动图标 |
| `android/values/ic_launcher_background.xml` | — | 118 | Android 底色 |
| `ios/AppIcon-20x20@1x.png` | 20 | 744 | iOS 应用图标 |
| `ios/AppIcon-20x20@2x-1.png` | 40 | 1526 | iOS 应用图标 |
| `ios/AppIcon-20x20@2x.png` | 40 | 1526 | iOS 应用图标 |
| `ios/AppIcon-20x20@3x.png` | 60 | 2501 | iOS 应用图标 |
| `ios/AppIcon-29x29@1x.png` | 29 | 1092 | iOS 应用图标 |
| `ios/AppIcon-29x29@2x-1.png` | 58 | 2388 | iOS 应用图标 |
| `ios/AppIcon-29x29@2x.png` | 58 | 2388 | iOS 应用图标 |
| `ios/AppIcon-29x29@3x.png` | 87 | 3651 | iOS 应用图标 |
| `ios/AppIcon-40x40@1x.png` | 40 | 1526 | iOS 应用图标 |
| `ios/AppIcon-40x40@2x-1.png` | 80 | 3347 | iOS 应用图标 |
| `ios/AppIcon-40x40@2x.png` | 80 | 3347 | iOS 应用图标 |
| `ios/AppIcon-40x40@3x.png` | 120 | 5071 | iOS 应用图标 |
| `ios/AppIcon-60x60@2x.png` | 120 | 5071 | iOS 应用图标 |
| `ios/AppIcon-60x60@3x.png` | 180 | 7699 | iOS 应用图标 |
| `ios/AppIcon-76x76@1x.png` | 76 | 3208 | iOS 应用图标 |
| `ios/AppIcon-76x76@2x.png` | 152 | 6548 | iOS 应用图标 |
| `ios/AppIcon-83.5x83.5@2x.png` | 167 | 7269 | iOS 应用图标 |
| `ios/AppIcon-512@2x.png` | 1024 | 59139 | iOS 应用图标 |
