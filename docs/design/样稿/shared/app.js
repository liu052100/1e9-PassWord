/* 1e9-PassWord 液态玻璃样稿交互脚本（纯前端虚构数据，无任何真实凭据，兼容 file:// 直接打开） */
(function () {
  'use strict';

  /* ---------- 1. 主题管理：跟随 prefers-color-scheme + 页面手动切换 + URL ?theme=light|dark ---------- */
  var STORAGE_KEY = '1e9pw_demo_theme';
  var mediaDark = window.matchMedia ? window.matchMedia('(prefers-color-scheme: dark)') : { matches: false };

  function getUrlTheme() {
    try {
      var p = new URLSearchParams(window.location.search).get('theme');
      if (p === 'light' || p === 'dark') return p;
    } catch (e) {}
    return null;
  }

  function getSavedTheme() {
    var fromUrl = getUrlTheme();
    if (fromUrl) return fromUrl;
    try {
      var s = sessionStorage.getItem(STORAGE_KEY);
      if (s === 'light' || s === 'dark') return s;
    } catch (e) {}
    return 'auto';
  }

  function getEffectiveTheme(mode) {
    if (mode === 'light' || mode === 'dark') return mode;
    return mediaDark.matches ? 'dark' : 'light';
  }

  function applyTheme(mode) {
    var root = document.documentElement;
    if (mode === 'light' || mode === 'dark') {
      root.setAttribute('data-theme', mode);
    } else {
      root.removeAttribute('data-theme');
    }
    var effective = getEffectiveTheme(mode);
    root.setAttribute('data-effective-theme', effective);
    updateThemeButtons(mode, effective);
  }

  function updateThemeButtons(mode, effective) {
    var btns = document.querySelectorAll('[data-action="toggle-theme"]');
    for (var i = 0; i < btns.length; i++) {
      var btn = btns[i];
      var labelEl = btn.querySelector('.js-theme-label');
      var iconSun = btn.querySelector('.js-icon-sun');
      var iconMoon = btn.querySelector('.js-icon-moon');
      var suffix = mode === 'auto' ? '（跟随系统）' : '';
      if (labelEl) {
        labelEl.textContent = (effective === 'dark' ? '深色' : '浅色') + suffix;
      }
      if (iconSun && iconMoon) {
        iconSun.style.display = effective === 'dark' ? 'none' : 'inline-block';
        iconMoon.style.display = effective === 'dark' ? 'inline-block' : 'none';
      }
      btn.setAttribute('aria-label', '切换浅色或深色外观，当前为' + (effective === 'dark' ? '深色' : '浅色'));
    }
    // 更新页面内跳转链接以保持当前手动选择的主题（不污染无参打开的默认行为）
    if (getUrlTheme()) {
      var links = document.querySelectorAll('a[data-keep-theme]');
      for (var j = 0; j < links.length; j++) {
        var href = links[j].getAttribute('href') || '';
        var base = href.split('?')[0];
        links[j].setAttribute('href', base + '?theme=' + effective);
      }
    }
  }

  // 立即应用，避免闪烁
  var currentThemeMode = getSavedTheme();
  applyTheme(currentThemeMode);

  if (mediaDark.addEventListener) {
    mediaDark.addEventListener('change', function () {
      if (currentThemeMode === 'auto') applyTheme('auto');
    });
  }

  window.PWTheme = {
    toggle: function () {
      var eff = getEffectiveTheme(currentThemeMode);
      currentThemeMode = eff === 'dark' ? 'light' : 'dark';
      try { sessionStorage.setItem(STORAGE_KEY, currentThemeMode); } catch (e) {}
      applyTheme(currentThemeMode);
      showToast('已切换为' + (currentThemeMode === 'dark' ? '深色模式' : '浅色模式') + '（再次刷新前保持，默认跟随系统）');
    },
    set: function (mode) {
      currentThemeMode = mode;
      try {
        if (mode === 'auto') sessionStorage.removeItem(STORAGE_KEY);
        else sessionStorage.setItem(STORAGE_KEY, mode);
      } catch (e) {}
      applyTheme(mode);
    },
    getEffective: function () {
      return getEffectiveTheme(currentThemeMode);
    }
  };

  /* ---------- 2. 虚构演示条目数据（严禁真实数据） ---------- */
  window.PW_ITEMS = [
    {
      id: 'corp-vpn',
      title: '公司 VPN 核心网关',
      group: '公司',
      template: '登录',
      templateKey: 'login',
      subtitle: 'lin.zhou@corp-demo.internal · vpn.corp-demo.internal',
      url: 'https://vpn.corp-demo.internal',
      username: 'lin.zhou@corp-demo.internal',
      fakeSecret: 'Demo$Vpn_9842!Glass#FakeOnly',
      totp: '482 915',
      totpAlt: '819 304',
      highSensitive: true,
      aiReadable: false,
      ref: 'pw://公司/公司 VPN 核心网关/密码',
      updated: '今天 09:40 · Windows 11',
      version: 'v4',
      tags: ['#内网入口', '#必检确认']
    },
    {
      id: 'github-main',
      title: 'GitHub 个人主账号',
      group: '个人',
      template: '登录',
      templateKey: 'login',
      subtitle: 'dev_lin@example.org · github.com',
      url: 'https://github.com',
      username: 'dev_lin@example.org',
      fakeSecret: 'Demo!Gh_7731*Crystal#FakePwd',
      totp: '739 204',
      totpAlt: '305 661',
      highSensitive: false,
      aiReadable: false,
      ref: 'pw://个人/GitHub 个人主账号/密码',
      updated: '昨天 22:15 · 1e9 笔记本 (Linux)',
      version: 'v6',
      tags: ['#开源', '#2FA']
    },
    {
      id: 'aliyun-ram',
      title: '阿里云 RAM 主控密钥',
      group: '公司',
      template: 'API 密钥',
      templateKey: 'api',
      subtitle: 'LTAI5tDemoFakeKey9921 · 到期 2027-03-01',
      url: 'https://ram.console.aliyun.com',
      username: 'LTAI5tDemoFakeKey9921',
      fakeSecret: 'DemoSecret_AliRam_0091FakeKeyX82',
      totp: '',
      highSensitive: true,
      aiReadable: false,
      ref: 'pw://公司/阿里云 RAM 主控密钥/密钥',
      updated: '3 天前 · Windows 11',
      version: 'v2',
      tags: ['#云平台', '#季度轮换']
    },
    {
      id: 'ycc-pg',
      title: '测试库 (PostgreSQL 16)',
      group: '项目-ycc',
      template: '数据库',
      templateKey: 'db',
      subtitle: '10.24.0.18:5432 / ycc_staging · ycc_tester',
      url: 'postgresql://10.24.0.18:5432/ycc_staging',
      username: 'ycc_tester',
      fakeSecret: 'pg_DemoStaging_2026!FakeConn',
      totp: '',
      highSensitive: false,
      aiReadable: true,
      ref: 'pw://项目-ycc/测试库/连接串',
      updated: '今天 08:12 · 1e9 笔记本 (Linux)',
      version: 'v3',
      tags: ['#MCP可读', '#测试环境']
    },
    {
      id: 'ssh-standby',
      title: '备用同步机 SSH 主密钥',
      group: '基础设施',
      template: 'SSH 密钥',
      templateKey: 'ssh',
      subtitle: 'ed25519 · SHA256:xK9pFakeDemoFingerprint77',
      url: 'ssh://198.51.100.42:22',
      username: 'ops_demo',
      fakeSecret: '-----BEGIN OPENSSH PRIVATE KEY----- (Demo Fake Key Placeholder)',
      totp: '',
      highSensitive: true,
      aiReadable: false,
      ref: 'pw://基础设施/备用同步机 SSH 主密钥/私钥',
      updated: '1 周前 · Windows 11',
      version: 'v1',
      tags: ['#ssh-agent', '#ed25519']
    },
    {
      id: 'openai-dev',
      title: 'OpenAI 开发沙盒密钥',
      group: '个人',
      template: 'API 密钥',
      templateKey: 'api',
      subtitle: '平台：OpenAI API · 月度限额 $20',
      url: 'https://platform.openai.com',
      username: 'org-demo-sandbox',
      fakeSecret: 'sk-proj-DemoFakeOnly0000NoRealKey9999',
      totp: '',
      highSensitive: false,
      aiReadable: true,
      ref: 'pw://个人/OpenAI/密钥',
      updated: '5 天前 · Windows 11',
      version: 'v5',
      tags: ['#MCP可读', '#AI代理']
    },
    {
      id: 'ci-server',
      title: 'Linux Mint 构建测试机',
      group: '项目-ycc',
      template: '服务器',
      templateKey: 'server',
      subtitle: '192.168.50.21:22 · ci-runner',
      url: 'ssh://192.168.50.21:22',
      username: 'ci-runner',
      fakeSecret: 'Demo_MintRunner#8821_Fake',
      totp: '',
      highSensitive: false,
      aiReadable: false,
      ref: 'pw://项目-ycc/Linux Mint 构建测试机/密码',
      updated: '2 周前 · 1e9 笔记本 (Linux)',
      version: 'v2',
      tags: ['#内网CI']
    },
    {
      id: 'emergency-note',
      title: '应急卡与新设备配对备忘',
      group: '个人',
      template: '安全笔记',
      templateKey: 'note',
      subtitle: '纸质应急卡存放于家用防火盒 · 新设备用 pw join 6 位码批准',
      url: '',
      username: '',
      fakeSecret: '虚构笔记正文：1. 应急卡含 128 位额外密钥，服务器不存；2. 新设备执行 pw join 后在已登录桌面端输入 6 位配对码批准。',
      totp: '',
      highSensitive: false,
      aiReadable: false,
      ref: 'pw://个人/应急卡与新设备配对备忘/正文',
      updated: '1 个月前 · Windows 11',
      version: 'v1',
      tags: ['#灾备']
    }
  ];

  /* ---------- 3. 轻提示 Toast（含 30 秒剪贴板自动清除模拟） ---------- */
  var toastTimer = null;
  function showToast(msg, withCountdown) {
    var box = document.getElementById('pw-toast');
    if (!box) {
      box = document.createElement('div');
      box.id = 'pw-toast';
      box.className = 'pw-toast';
      box.setAttribute('role', 'status');
      box.setAttribute('aria-live', 'polite');
      document.body.appendChild(box);
    }
    if (toastTimer) clearInterval(toastTimer);
    if (withCountdown) {
      var left = 30;
      var render = function () {
        box.innerHTML = '<span>' + msg + '</span><strong class="pw-toast-timer">' + left + 's 后清空剪贴板</strong>';
      };
      render();
      box.classList.add('is-visible');
      toastTimer = setInterval(function () {
        left -= 1;
        if (left <= 0) {
          clearInterval(toastTimer);
          box.innerHTML = '<span>剪贴板已自动清除（未写入系统剪贴板历史）</span>';
          setTimeout(function () { box.classList.remove('is-visible'); }, 1800);
        } else {
          render();
        }
      }, 1000);
    } else {
      box.innerHTML = '<span>' + msg + '</span>';
      box.classList.add('is-visible');
      toastTimer = setTimeout(function () {
        box.classList.remove('is-visible');
      }, 2800);
    }
  }
  window.PWShowToast = showToast;

  /* ---------- 4. DOM 就绪后绑定各页面通用交互 ---------- */
  document.addEventListener('DOMContentLoaded', function () {
    // 重新同步一次按钮标签
    applyTheme(currentThemeMode);

    // 主题按钮
    document.addEventListener('click', function (e) {
      var themeBtn = e.target.closest('[data-action="toggle-theme"]');
      if (themeBtn) {
        e.preventDefault();
        window.PWTheme.toggle();
        return;
      }

      // 复制动作
      var copyBtn = e.target.closest('[data-copy]');
      if (copyBtn) {
        e.preventDefault();
        var label = copyBtn.getAttribute('data-copy');
        var isSecret = copyBtn.getAttribute('data-secret') === 'true';
        var needConfirm = copyBtn.getAttribute('data-high-sensitive') === 'true' && !window.__pwConfirmedOnce;
        if (needConfirm) {
          openHelloPrompt('读取高敏感字段「' + label + '」', function () {
            window.__pwConfirmedOnce = true;
            showToast('Windows Hello 已确认 · 已复制' + label, isSecret);
          });
          return;
        }
        showToast('已复制' + label + (isSecret ? '（不进 Windows 剪贴板历史）' : ''), isSecret);
        return;
      }

      // 密码显示/隐藏切换
      var revealBtn = e.target.closest('[data-action="toggle-secret"]');
      if (revealBtn) {
        e.preventDefault();
        var targetId = revealBtn.getAttribute('data-target');
        var secretEl = document.getElementById(targetId);
        if (!secretEl) return;
        var isMasked = secretEl.getAttribute('data-masked') !== 'false';
        var highSens = secretEl.getAttribute('data-high-sensitive') === 'true';
        var doToggle = function () {
          if (isMasked) {
            secretEl.textContent = secretEl.getAttribute('data-plain') || 'Demo$Vpn_9842!Glass#FakeOnly';
            secretEl.setAttribute('data-masked', 'false');
            secretEl.classList.add('is-revealed');
            revealBtn.textContent = '隐藏';
          } else {
            secretEl.textContent = '••••••••••••••••••••••••••••';
            secretEl.setAttribute('data-masked', 'true');
            secretEl.classList.remove('is-revealed');
            revealBtn.textContent = '显示';
          }
        };
        if (isMasked && highSens && !window.__pwConfirmedOnce) {
          openHelloPrompt('显示高敏感条目明文密码', function () {
            window.__pwConfirmedOnce = true;
            doToggle();
            showToast('本机确认通过 · 明文已显示（访问日志已记录 desktop 渠道）');
          });
        } else {
          doToggle();
        }
        return;
      }

      // 解锁页：主密码明文切换
      var eyeBtn = e.target.closest('[data-action="toggle-input"]');
      if (eyeBtn) {
        e.preventDefault();
        var inp = document.getElementById(eyeBtn.getAttribute('data-target'));
        if (inp) {
          var toText = inp.type === 'password';
          inp.type = toText ? 'text' : 'password';
          eyeBtn.textContent = toText ? '隐藏' : '显示';
        }
        return;
      }

      // 解锁页：Windows Hello 解锁演示
      var helloBtn = e.target.closest('[data-action="hello-unlock"]');
      if (helloBtn) {
        e.preventDefault();
        helloBtn.classList.add('is-verifying');
        var txt = helloBtn.querySelector('.js-hello-text');
        if (txt) txt.textContent = '正在请求 Windows Hello 本机验证…';
        setTimeout(function () {
          if (txt) txt.textContent = '验证通过 · 正在载入密码库';
          showToast('Windows Hello 解锁成功 · 本次会话持续至本机关机或手动锁定');
          setTimeout(function () {
            var nextHref = 'list.html' + (getUrlTheme() ? '?theme=' + window.PWTheme.getEffective() : '');
            window.location.href = nextHref;
          }, 650);
        }, 700);
        return;
      }

      // 详情页：编辑模式切换
      var editBtn = e.target.closest('[data-action="toggle-edit"]');
      if (editBtn) {
        e.preventDefault();
        var card = document.querySelector('.js-detail-root') || document.body;
        var editing = card.classList.toggle('is-editing');
        editBtn.textContent = editing ? '保存修改 (生成 v5)' : '编辑条目';
        editBtn.classList.toggle('is-primary-active', editing);
        var editables = document.querySelectorAll('.js-editable-field');
        for (var k = 0; k < editables.length; k++) {
          if (editing) {
            editables[k].setAttribute('contenteditable', 'true');
            editables[k].classList.add('is-editable-focus');
          } else {
            editables[k].removeAttribute('contenteditable');
            editables[k].classList.remove('is-editable-focus');
          }
        }
        showToast(editing ? '已进入编辑模式：可直接点击字段值修改' : '已保存为历史版本 v5（旧版本 v4 已完整保留）');
        return;
      }

      // 详情页：历史版本面板切换
      var histBtn = e.target.closest('[data-action="toggle-history"]');
      if (histBtn) {
        e.preventDefault();
        var drawer = document.getElementById('history-drawer');
        if (drawer) {
          var open = drawer.classList.toggle('is-open');
          drawer.setAttribute('aria-hidden', open ? 'false' : 'true');
        }
        return;
      }

      // 详情页：回滚演示
      var rollbackBtn = e.target.closest('[data-action="rollback-version"]');
      if (rollbackBtn) {
        e.preventDefault();
        var ver = rollbackBtn.getAttribute('data-ver') || 'v3';
        showToast('已从 ' + ver + ' 回滚并生成新版本快照（历史记录不丢失）');
        var d = document.getElementById('history-drawer');
        if (d) d.classList.remove('is-open');
        return;
      }

      // 详情页：敏感度分段按钮
      var sensBtn = e.target.closest('[data-sensitivity]');
      if (sensBtn) {
        e.preventDefault();
        var level = sensBtn.getAttribute('data-sensitivity');
        var allSens = document.querySelectorAll('[data-sensitivity]');
        for (var s = 0; s < allSens.length; s++) {
          allSens[s].classList.toggle('is-active', allSens[s] === sensBtn);
          allSens[s].setAttribute('aria-pressed', allSens[s] === sensBtn ? 'true' : 'false');
        }
        var secretNode = document.getElementById('detail-secret-val');
        var badgeNode = document.getElementById('detail-sens-badge');
        var descNode = document.getElementById('detail-sens-desc');
        var isHigh = level === 'high';
        window.__pwConfirmedOnce = false;
        if (secretNode) secretNode.setAttribute('data-high-sensitive', isHigh ? 'true' : 'false');
        var secretCard = document.getElementById('detail-secret-card');
        if (secretCard) secretCard.classList.toggle('pw-card--high', isHigh);
        if (badgeNode) {
          var usePw = badgeNode.classList.contains('pw-badge');
          badgeNode.textContent = isHigh ? '高敏感 · 每次确认' : '普通敏感度';
          badgeNode.className = usePw
            ? (isHigh ? 'pw-badge pw-badge--amber' : 'pw-badge pw-badge--neutral')
            : (isHigh ? 'badge badge-warn' : 'badge badge-neutral');
        }
        if (descNode) {
          descNode.textContent = isHigh
            ? '每次显示、复制、pw run 注入、浏览器填充或 SSH 签名均需 Windows Hello / polkit 人工确认。'
            : '解锁期间直接读取不弹框；适合日常高频且非核心资产。';
        }
        showToast('敏感度已设为「' + (isHigh ? '高敏感' : '普通') + '」（AI 代理无权通过 MCP 修改此项）');
        return;
      }

      // 详情页：切换演示条目预设（公司 VPN vs 项目测试库）
      var presetBtn = e.target.closest('[data-detail-preset]');
      if (presetBtn) {
        e.preventDefault();
        switchDetailPreset(presetBtn.getAttribute('data-detail-preset'));
        var pBtns = document.querySelectorAll('[data-detail-preset]');
        for (var pb = 0; pb < pBtns.length; pb++) {
          pBtns[pb].classList.toggle('is-active', pBtns[pb] === presetBtn);
        }
        return;
      }

      // 插件弹窗：一键填充演示
      var fillBtn = e.target.closest('[data-action="popup-fill"]');
      if (fillBtn) {
        e.preventDefault();
        var itemTitle = fillBtn.getAttribute('data-item') || 'GitHub 个人主账号';
        var isHighFill = fillBtn.getAttribute('data-high') === 'true';
        if (isHighFill) {
          openHelloPrompt('浏览器请求填充「' + itemTitle + '」到 github.com', function () {
            fillBtn.textContent = '已填充 ✓';
            showToast('Windows Hello 已确认 · 凭据已填充至 github.com 主框架');
            setTimeout(function () { fillBtn.textContent = '填充'; }, 2000);
          });
        } else {
          var orig = fillBtn.textContent;
          fillBtn.textContent = '已填充 ✓';
          fillBtn.classList.add('is-filled');
          showToast('已向 github.com 填充「' + itemTitle + '」（跨域 iframe 已跳过）');
          setTimeout(function () {
            fillBtn.textContent = orig;
            fillBtn.classList.remove('is-filled');
          }, 1800);
        }
        return;
      }

      // 插件弹窗：唤起桌面端解锁演示
      var wakeBtn = e.target.closest('[data-action="wake-desktop"]');
      if (wakeBtn) {
        e.preventDefault();
        wakeBtn.textContent = '已唤起桌面程序…';
        showToast('已通过 pw native-host 唤起桌面端解锁窗口');
        setTimeout(function () {
          var unlockUrl = 'unlock.html' + (getUrlTheme() ? '?theme=' + window.PWTheme.getEffective() : '');
          window.location.href = unlockUrl;
        }, 850);
        return;
      }

      // 插件弹窗：锁定/解锁视图聚焦切换
      var popupStateBtn = e.target.closest('[data-popup-focus]');
      if (popupStateBtn) {
        e.preventDefault();
        var state = popupStateBtn.getAttribute('data-popup-focus');
        var cards = document.querySelectorAll('[data-popup-card]');
        for (var c = 0; c < cards.length; c++) {
          cards[c].classList.toggle('is-spotlight', cards[c].getAttribute('data-popup-card') === state);
        }
        var sBtns = document.querySelectorAll('[data-popup-focus]');
        for (var sb = 0; sb < sBtns.length; sb++) {
          sBtns[sb].classList.toggle('is-active', sBtns[sb] === popupStateBtn);
        }
        showToast(state === 'locked' ? '聚焦：密码库锁定态提示卡片' : '聚焦：已解锁网址匹配与自动填充卡片');
        return;
      }

      // 本地模式 / 同步模式演示状态切换（解锁页与列表页）
      var modeBtn = e.target.closest('[data-vault-mode]');
      if (modeBtn) {
        e.preventDefault();
        var vMode = modeBtn.getAttribute('data-vault-mode');
        var mBtns = document.querySelectorAll('[data-vault-mode]');
        for (var mb = 0; mb < mBtns.length; mb++) {
          var active = mBtns[mb].getAttribute('data-vault-mode') === vMode;
          mBtns[mb].classList.toggle('is-active', active);
          mBtns[mb].setAttribute('aria-pressed', active ? 'true' : 'false');
        }
        var statusPrimary = document.querySelectorAll('.js-vault-mode-status');
        var statusSub = document.querySelectorAll('.js-vault-mode-sub');
        for (var sp = 0; sp < statusPrimary.length; sp++) {
          statusPrimary[sp].textContent = vMode === 'local'
            ? '本地 · 上次备份 今天 09:12'
            : '已同步 · 2 分钟前';
        }
        for (var ss = 0; ss < statusSub.length; ss++) {
          statusSub[ss].textContent = vMode === 'local'
            ? '仅本地模式（无需服务器） · 自动备份保留 30 份'
            : '已连接服务器同步 (vault.demo.example) · 自动备份已开启';
        }
        var unlockModeBadge = document.getElementById('unlock-mode-badge');
        if (unlockModeBadge) {
          var usePwMode = unlockModeBadge.classList.contains('pw-badge');
          unlockModeBadge.textContent = vMode === 'local'
            ? '本地模式 · 数据仅存本机'
            : '已连接服务器同步 · vault.demo.example';
          unlockModeBadge.className = usePwMode
            ? (vMode === 'local' ? 'pw-badge pw-badge--ai' : 'pw-badge pw-badge--primary')
            : (vMode === 'local' ? 'badge badge-ok' : 'badge badge-accent');
        }
        showToast(vMode === 'local' ? '当前演示：本地模式（本地 · 上次备份 今天 09:12）' : '当前演示：服务器同步模式（已同步 · 2 分钟前）');
        return;
      }

      // 首次启动向导：选择本地模式 vs 连接服务器
      var setupCard = e.target.closest('[data-setup-mode]');
      if (setupCard) {
        var sMode = setupCard.getAttribute('data-setup-mode');
        var allCards = document.querySelectorAll('[data-setup-mode]');
        for (var sc = 0; sc < allCards.length; sc++) {
          var sel = allCards[sc] === setupCard;
          allCards[sc].classList.toggle('is-selected', sel);
          allCards[sc].setAttribute('aria-checked', sel ? 'true' : 'false');
        }
        var srvBox = document.getElementById('setup-server-fields');
        if (srvBox) srvBox.style.display = sMode === 'server' ? 'flex' : 'none';
        var kitModeEl = document.getElementById('kit-mode-val');
        if (kitModeEl) {
          kitModeEl.textContent = sMode === 'server'
            ? '同步模式 · https://vault.demo.example'
            : '仅本地使用（无需服务器 · 默认开启本地自动备份）';
        }
        return;
      }

      // 首次启动向导：下载应急卡 PDF 演示
      var kitDl = e.target.closest('[data-action="save-emergency-kit"]');
      if (kitDl) {
        e.preventDefault();
        kitDl.textContent = '已导出应急卡 PDF ✓';
        var chk = document.getElementById('kit-saved-check');
        if (chk) chk.checked = true;
        showToast('已生成离线应急卡 1e9-PassWord-EmergencyKit-Demo.pdf，请打印妥善保管');
        return;
      }

      // 首次启动向导：完成初始化
      var finishBtn = e.target.closest('[data-action="finish-setup"]');
      if (finishBtn) {
        e.preventDefault();
        showToast('密码库初始化完成 · 本地自动备份已启用（Documents\\1e9-PassWord 备份）');
        setTimeout(function () {
          var toList = 'list.html' + (getUrlTheme() ? '?theme=' + window.PWTheme.getEffective() : '');
          window.location.href = toList;
        }, 650);
        return;
      }
    });

    // 解锁表单提交
    var unlockForm = document.getElementById('unlock-form');
    if (unlockForm) {
      unlockForm.addEventListener('submit', function (e) {
        e.preventDefault();
        var inp = document.getElementById('master-password');
        if (inp && !inp.value.trim()) {
          inp.value = 'Demo-Master-Passphrase-2026';
        }
        showToast('主密码 + 本机 128 位额外密钥校验通过 · 正在进入密码库');
        setTimeout(function () {
          var nextHref = 'list.html' + (getUrlTheme() ? '?theme=' + window.PWTheme.getEffective() : '');
          window.location.href = nextHref;
        }, 550);
      });
    }

    // AI 可读开关
    var aiToggle = document.getElementById('ai-readable-toggle');
    if (aiToggle) {
      aiToggle.addEventListener('change', function () {
        var on = aiToggle.checked;
        var statusTxt = document.getElementById('ai-readable-status');
        if (statusTxt) {
          statusTxt.textContent = on
            ? '已开启：允许 pw mcp 的 get / totp 工具读取明文（高敏感条目仍需人工确认）'
            : '已关闭：MCP 仅能检索标题、字段名与 pw:// 引用，拒绝返回任何明文值';
        }
        showToast(on ? '已开启「AI 可读」：MCP get / totp 现可读取此条目' : '已关闭「AI 可读」：AI 代理仅能获取 pw:// 引用');
      });
    }

    // 列表页：实时搜索 + 分组筛选 + 模板筛选
    initListFiltering();
    // 插件弹窗内实时搜索
    initPopupSearch();
    // TOTP 30 秒实时倒计时
    initTotpTimers();
  });

  /* ---------- 5. 高敏感 Windows Hello 模拟确认弹层 ---------- */
  function openHelloPrompt(reasonText, onConfirm) {
    var modal = document.getElementById('pw-hello-modal');
    if (!modal) {
      modal = document.createElement('div');
      modal.id = 'pw-hello-modal';
      modal.className = 'pw-hello-modal';
      modal.innerHTML =
        '<div class="pw-hello-dialog" role="dialog" aria-modal="true" aria-labelledby="pw-hello-title">' +
          '<div class="pw-hello-badge">Windows Hello / polkit 本机确认</div>' +
          '<h3 id="pw-hello-title">高敏感条目访问确认</h3>' +
          '<p class="pw-hello-reason"></p>' +
          '<p class="pw-hello-meta">请求渠道：<code>desktop (1e9-PassWord.exe · PID 14820)</code> · 60 秒无响应自动拒绝</p>' +
          '<div class="pw-hello-actions">' +
            '<button type="button" class="pw-btn-ghost js-hello-cancel">拒绝 (Denied)</button>' +
            '<button type="button" class="pw-btn-solid js-hello-ok">模拟指纹 / 面容通过</button>' +
          '</div>' +
        '</div>';
      document.body.appendChild(modal);
    }
    modal.querySelector('.pw-hello-reason').textContent = reasonText;
    modal.classList.add('is-open');

    var okBtn = modal.querySelector('.js-hello-ok');
    var cancelBtn = modal.querySelector('.js-hello-cancel');
    var cleanup = function () {
      modal.classList.remove('is-open');
      okBtn.onclick = null;
      cancelBtn.onclick = null;
    };
    okBtn.onclick = function () {
      cleanup();
      if (onConfirm) onConfirm();
    };
    cancelBtn.onclick = function () {
      cleanup();
      showToast('已拒绝本次高敏感读取（访问日志已记录：拒绝）');
    };
  }

  /* ---------- 6. 列表页过滤（分组 + 模板 + 关键词） ---------- */
  function initListFiltering() {
    var searchInput = document.getElementById('vault-search');
    var rows = document.querySelectorAll('.js-vault-item');
    if (!rows.length) return;

    var activeGroup = 'all';
    var activeTpl = 'all';

    function applyFilter() {
      var q = searchInput ? searchInput.value.trim().toLowerCase() : '';
      var shown = 0;
      for (var i = 0; i < rows.length; i++) {
        var r = rows[i];
        var g = r.getAttribute('data-group') || '';
        var t = r.getAttribute('data-template') || '';
        var text = (r.textContent || '').toLowerCase();
        var matchG = activeGroup === 'all' || g === activeGroup;
        var matchT = activeTpl === 'all' || t === activeTpl;
        var matchQ = !q || text.indexOf(q) !== -1;
        var ok = matchG && matchT && matchQ;
        r.style.display = ok ? '' : 'none';
        if (ok) shown++;
      }
      var countEl = document.getElementById('list-visible-count');
      if (countEl) countEl.textContent = shown + ' 项';
      var emptyEl = document.getElementById('list-empty-state');
      if (emptyEl) emptyEl.style.display = shown === 0 ? 'block' : 'none';
    }

    if (searchInput) {
      searchInput.addEventListener('input', applyFilter);
      document.addEventListener('keydown', function (e) {
        if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'k') {
          e.preventDefault();
          searchInput.focus();
        }
      });
    }

    document.addEventListener('click', function (e) {
      var gBtn = e.target.closest('[data-filter-group]');
      if (gBtn) {
        e.preventDefault();
        activeGroup = gBtn.getAttribute('data-filter-group');
        var allG = document.querySelectorAll('[data-filter-group]');
        for (var i = 0; i < allG.length; i++) allG[i].classList.toggle('is-active', allG[i] === gBtn);
        var headingEl = document.getElementById('current-group-heading');
        if (headingEl) headingEl.textContent = activeGroup === 'all' ? '全部条目' : activeGroup;
        applyFilter();
        return;
      }

      var tBtn = e.target.closest('[data-filter-tpl]');
      if (tBtn) {
        e.preventDefault();
        activeTpl = tBtn.getAttribute('data-filter-tpl');
        var allT = document.querySelectorAll('[data-filter-tpl]');
        for (var j = 0; j < allT.length; j++) allT[j].classList.toggle('is-active', allT[j] === tBtn);
        applyFilter();
        return;
      }

      // 选中条目高亮并更新右侧预览卡（如果页面有预览区）
      var row = e.target.closest('.js-vault-item');
      if (row && !e.target.closest('a, button')) {
        for (var r = 0; r < rows.length; r++) rows[r].classList.toggle('is-selected', rows[r] === row);
        updateQuickPreview(row.getAttribute('data-id'));
      }
    });
  }

  function updateQuickPreview(itemId) {
    var item = null;
    for (var i = 0; i < window.PW_ITEMS.length; i++) {
      if (window.PW_ITEMS[i].id === itemId) { item = window.PW_ITEMS[i]; break; }
    }
    if (!item) return;
    var setTxt = function (id, val) {
      var el = document.getElementById(id);
      if (el) el.textContent = val;
    };
    setTxt('preview-title', item.title);
    setTxt('preview-meta', item.group + ' · ' + item.template + ' · ' + item.version);
    setTxt('preview-user', item.username || '（无账号字段）');
    setTxt('preview-url', item.url || '（无网址）');
    setTxt('preview-ref', item.ref);
    setTxt('preview-updated', item.updated);
    var sensEl = document.getElementById('preview-sens');
    if (sensEl) {
      var usePwS = sensEl.classList.contains('pw-badge');
      sensEl.textContent = item.highSensitive ? '高敏感 · 每次读取需本机确认' : '普通 · 解锁后免弹框';
      sensEl.className = usePwS
        ? (item.highSensitive ? 'pw-badge pw-badge--amber' : 'pw-badge pw-badge--neutral')
        : (item.highSensitive ? 'badge badge-warn' : 'badge badge-neutral');
    }
    var aiEl = document.getElementById('preview-ai');
    if (aiEl) {
      var usePwA = aiEl.classList.contains('pw-badge');
      aiEl.textContent = item.aiReadable ? 'AI 可读：开启' : 'AI 可读：关闭';
      aiEl.className = usePwA
        ? (item.aiReadable ? 'pw-badge pw-badge--ai' : 'pw-badge pw-badge--neutral')
        : (item.aiReadable ? 'badge badge-accent' : 'badge badge-neutral');
    }
  }

  /* ---------- 7. 详情页预设切换（演示高敏感登录 vs AI可读数据库） ---------- */
  function switchDetailPreset(presetKey) {
    var isDb = presetKey === 'ycc-pg';
    var setTxt = function (id, val) {
      var el = document.getElementById(id);
      if (el) el.textContent = val;
    };
    setTxt('detail-title', isDb ? '测试库 (PostgreSQL 16)' : '公司 VPN 核心网关');
    setTxt('detail-group-pill', isDb ? '项目-ycc · 数据库模板' : '公司 · 登录模板');
    setTxt('detail-user-label', isDb ? '主机与用户' : '登录账号');
    setTxt('detail-user-val', isDb ? '10.24.0.18:5432 / ycc_tester' : 'lin.zhou@corp-demo.internal');
    setTxt('detail-url-val', isDb ? 'postgresql://10.24.0.18:5432/ycc_staging' : 'https://vpn.corp-demo.internal');
    setTxt('detail-ref-val', isDb ? 'pw://项目-ycc/测试库/连接串' : 'pw://公司/公司 VPN 核心网关/密码');
    var secretEl = document.getElementById('detail-secret-val');
    if (secretEl) {
      secretEl.setAttribute('data-plain', isDb ? 'postgres://ycc_tester:pg_DemoStaging_2026!Fake@10.24.0.18:5432/ycc_staging' : 'Demo$Vpn_9842!Glass#FakeOnly');
      secretEl.textContent = '••••••••••••••••••••••••••••';
      secretEl.setAttribute('data-masked', 'true');
      secretEl.classList.remove('is-revealed');
      secretEl.setAttribute('data-high-sensitive', isDb ? 'false' : 'true');
    }
    var aiToggle = document.getElementById('ai-readable-toggle');
    if (aiToggle) {
      aiToggle.checked = isDb;
      aiToggle.dispatchEvent(new Event('change'));
    }
    var targetSens = document.querySelector('[data-sensitivity="' + (isDb ? 'normal' : 'high') + '"]');
    if (targetSens) targetSens.click();
  }

  /* ---------- 8. 插件弹窗内实时搜索 ---------- */
  function initPopupSearch() {
    var inp = document.getElementById('popup-search');
    if (!inp) return;
    var items = document.querySelectorAll('.js-popup-item');
    inp.addEventListener('input', function () {
      var q = inp.value.trim().toLowerCase();
      for (var i = 0; i < items.length; i++) {
        var txt = (items[i].textContent || '').toLowerCase();
        items[i].style.display = (!q || txt.indexOf(q) !== -1) ? '' : 'none';
      }
    });
  }

  /* ---------- 9. TOTP 30 秒实时倒计时与自动轮换虚构验证码 ---------- */
  function initTotpTimers() {
    var codeEls = document.querySelectorAll('.js-totp-code');
    var secEls = document.querySelectorAll('.js-totp-sec');
    var barEls = document.querySelectorAll('.js-totp-bar');
    var ringEls = document.querySelectorAll('.js-totp-ring');
    if (!secEls.length && !barEls.length && !ringEls.length) return;

    var remaining = 22; // 初始停在 22 秒，截图和实时观看都很清晰
    var flipped = false;

    function tick() {
      var pct = Math.max(4, Math.round((remaining / 30) * 100));
      var urgent = remaining <= 6;
      for (var i = 0; i < secEls.length; i++) {
        secEls[i].textContent = remaining + 's';
        secEls[i].classList.toggle('is-urgent', urgent);
      }
      for (var j = 0; j < barEls.length; j++) {
        barEls[j].style.width = pct + '%';
        barEls[j].classList.toggle('is-urgent', urgent);
      }
      for (var r = 0; r < ringEls.length; r++) {
        // SVG circle r=15 -> circumference ~ 94.25
        var offset = 94.25 * (1 - remaining / 30);
        ringEls[r].style.strokeDashoffset = offset.toFixed(2);
        ringEls[r].classList.toggle('is-urgent', urgent);
      }
      if (remaining === 30) {
        flipped = !flipped;
        for (var c = 0; c < codeEls.length; c++) {
          var a = codeEls[c].getAttribute('data-code-a') || '482 915';
          var b = codeEls[c].getAttribute('data-code-b') || '819 304';
          codeEls[c].textContent = flipped ? b : a;
        }
      }
    }

    tick();
    setInterval(function () {
      remaining -= 1;
      if (remaining <= 0) remaining = 30;
      tick();
    }, 1000);
  }
})();
