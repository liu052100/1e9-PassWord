//! 应急卡 HTML（用浏览器打开后打印成 PDF / 纸张）。

use pw_core::chrono::{DateTime, Utc};
use pw_proto::local::{EmergencyKitInfo, Mode};

fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// 生成应急卡 HTML。
pub fn render(kit: &EmergencyKitInfo, now: DateTime<Utc>) -> String {
    let server = match (kit.mode, &kit.server_url) {
        (Mode::Sync, Some(url)) => esc(url),
        (Mode::Sync, None) => "（同步模式，服务端地址未知）".to_string(),
        (Mode::Local, _) => "本地模式（没有服务器，数据在本机和本地备份文件里）".to_string(),
    };
    let restore = match kit.mode {
        Mode::Local => {
            "<li>在新电脑上安装 pw，运行 <code>pw backup restore &lt;备份文件&gt;</code>，输入主密码和上面的额外密钥。</li>\
             <li>备份文件默认在“文档”目录下的 <code>1e9-PassWord 备份</code>（Linux：<code>~/Documents/1e9-PassWord-backups</code>）。</li>"
        }
        Mode::Sync => {
            "<li>在新电脑上安装 pw，运行 <code>pw join --server &lt;上面的服务端地址&gt;</code>，输入额外密钥和主密码。</li>\
             <li>在任何一台已有设备上运行 <code>pw device approve &lt;配对码&gt;</code> 批准；设备全丢了时登录服务器运行 <code>pw-server device approve &lt;配对码&gt;</code>。</li>\
             <li>也可以用本地备份文件恢复：<code>pw backup restore &lt;备份文件&gt;</code>。</li>"
        }
    };
    format!(
        r#"<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<title>1e9-PassWord 应急卡</title>
<style>
  @page {{ size: A4; margin: 18mm; }}
  body {{ font-family: "Microsoft YaHei", "Noto Sans CJK SC", sans-serif; color: #111; max-width: 720px; margin: 24px auto; line-height: 1.6; }}
  h1 {{ font-size: 24px; margin: 0 0 4px; }}
  .sub {{ color: #555; margin-bottom: 20px; }}
  .box {{ border: 2px solid #111; border-radius: 8px; padding: 14px 18px; margin: 14px 0; }}
  .label {{ font-size: 13px; color: #555; }}
  .key {{ font-family: Consolas, "DejaVu Sans Mono", monospace; font-size: 22px; letter-spacing: 1px; word-break: break-all; }}
  .blank {{ border-bottom: 1px solid #111; height: 36px; }}
  .warn {{ background: #fff4d6; border-left: 4px solid #d08a00; padding: 10px 14px; }}
  code {{ font-family: Consolas, "DejaVu Sans Mono", monospace; background: #f1f1f1; padding: 0 4px; border-radius: 3px; }}
  @media print {{ .noprint {{ display: none; }} }}
</style>
</head>
<body>
<h1>1e9-PassWord 应急卡</h1>
<div class="sub">生成时间：{time}（UTC）　账户编号：{account}</div>

<p class="noprint warn">请在浏览器里按 Ctrl+P 打印（或“另存为 PDF”）后，<b>删除这个 HTML 文件</b>：它含有额外密钥的明文。</p>

<div class="box">
  <div class="label">额外密钥（Secret Key）</div>
  <div class="key">{secret}</div>
</div>

<div class="box">
  <div class="label">服务端</div>
  <div>{server}</div>
</div>

<div class="box">
  <div class="label">主密码（手写在这里，或单独记在别处）</div>
  <div class="blank"></div>
</div>

<h2>怎么用</h2>
<ol>
  <li>解锁需要<b>主密码 + 额外密钥</b>，两者缺一不可。主密码忘了<b>无法找回</b>。</li>
  <li>额外密钥只存在你的设备上和这张卡上，服务器上没有。</li>
  {restore}
</ol>

<h2>保管</h2>
<ul>
  <li>把这张卡打印出来，放在安全的地方（例如家里的抽屉、保险柜）。</li>
  <li>不要拍照上传、不要存进网盘或聊天记录。</li>
  <li>改主密码后额外密钥不变；如果重新初始化了账户，要重新生成应急卡（<code>pw emergency-kit</code>）。</li>
</ul>
</body>
</html>
"#,
        time = now.format("%Y-%m-%d %H:%M"),
        account = esc(&kit.account_id.to_string()),
        secret = esc(kit.secret_key.expose()),
        server = server,
        restore = restore,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use pw_core::uuid::Uuid;

    #[test]
    fn renders_both_modes_and_escapes() {
        let kit = EmergencyKitInfo {
            account_id: Uuid::nil(),
            secret_key: "A1-FAKE00-AAAAAA-BBBBB-CCCCC-DDDDD-EEEEE".into(),
            mode: Mode::Sync,
            server_url: Some("https://vault.example.invalid/<x>".into()),
        };
        let now = "2026-12-14T08:00:00Z".parse().unwrap();
        let html = render(&kit, now);
        assert!(html.contains("A1-FAKE00-AAAAAA-BBBBB-CCCCC-DDDDD-EEEEE"));
        assert!(html.contains("https://vault.example.invalid/&lt;x&gt;"));
        assert!(html.contains("pw join"));
        assert!(html.contains("主密码"));
        let local = EmergencyKitInfo {
            mode: Mode::Local,
            server_url: None,
            ..kit
        };
        let html = render(&local, now);
        assert!(html.contains("本地模式"));
        assert!(html.contains("pw backup restore"));
    }
}
