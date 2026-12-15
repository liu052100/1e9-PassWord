<script lang="ts">
  import { detectDesktopOs, type Mode } from "@1e9pw/ui-shared";

  interface Props {
    accountId: string;
    secretKey: string;
    mode: Mode;
    serverUrl?: string | null;
    deviceLabel?: string;
  }

  let {
    accountId,
    secretKey,
    mode,
    serverUrl = null,
    deviceLabel = detectDesktopOs() === "windows" ? "Windows 桌面程序" : "Linux 桌面程序"
  }: Props = $props();
</script>

<section class="pw-print-only" aria-label="可打印离线应急卡">
  <div class="pw-emergency-sheet">
    <div style="display:flex;justify-content:space-between;align-items:flex-start;border-bottom:1px solid #d0d9e8;padding-bottom:14px;margin-bottom:18px">
      <div>
        <div style="font-size:12px;font-weight:700;color:#8f3f04;text-transform:uppercase">1e9-PassWord Emergency Kit · 最高机密离线凭证</div>
        <h1 style="margin:4px 0 0;font-size:22px">1e9-PassWord 离线应急卡</h1>
      </div>
      <div style="font-size:12px;color:#495a73;text-align:right">
        <div>生成日期：{new Date().toISOString().slice(0, 10)}</div>
        <div>终端：{deviceLabel}</div>
      </div>
    </div>

    <p style="margin:0 0 16px;font-size:13px;line-height:1.6;color:#2d3c53">
      解锁或从加密备份（<code>.1e9pw</code>）恢复密码库时，必须同时拥有 <strong>主密码 + 下方 128 位额外密钥</strong>。服务端与任何第三方均不保存额外密钥，遗失无法找回。请将本页打印或另存为离线 PDF 妥善保管。
    </p>

    <div style="padding:14px 16px;border:1.5px solid #b45309;border-radius:12px;background:#fffbf5;margin-bottom:16px">
      <div style="font-size:12px;font-weight:700;color:#8f3f04;margin-bottom:6px">128 位额外密钥 (Secret Key)</div>
      <div class="pw-mono pw-tabular" style="font-size:16px;font-weight:700;letter-spacing:0.06em;color:#0f1828">
        {secretKey}
      </div>
    </div>

    <div style="display:grid;grid-template-columns:1fr 1fr;gap:12px;font-size:13px;margin-bottom:18px">
      <div style="padding:10px 12px;border:1px solid #d0d9e8;border-radius:10px">
        <div style="font-size:11.5px;color:#495a73">账户编号 (Account UUID)</div>
        <div class="pw-mono" style="font-weight:600;word-break:break-all">{accountId}</div>
      </div>
      <div style="padding:10px 12px;border:1px solid #d0d9e8;border-radius:10px">
        <div style="font-size:11.5px;color:#495a73">运行模式</div>
        <div style="font-weight:600">
          {mode === "sync" ? `服务器同步 (${serverUrl || "自建服务端"})` : "本地模式（无需服务器 · 本地自动备份）"}
        </div>
      </div>
    </div>

    <div style="padding:14px 16px;border:1px dashed #495a73;border-radius:10px">
      <div style="font-size:12px;font-weight:700;color:#2d3c53;margin-bottom:18px">
        主密码手写栏（请打印后手写填写，切勿在电子档中保存明文主密码）：
      </div>
      <div style="border-bottom:1px solid #97a8c3;height:22px"></div>
    </div>
  </div>
</section>
