//! 各子命令的实现。

mod sharing;
use crate::agent_cmd;
use crate::cli::*;
use crate::client::{channel_address, connect_or_spawn, connect_raw, AgentClient};
use crate::error::{expect_ok, CliError, Result};
use crate::expect;
use crate::lookup::{self, Requester, Scope};
use crate::prompt;
use crate::runner;
use pw_core::chrono::{DateTime, Local, Utc};
use pw_core::model::{FieldChange, FieldKind, ItemPatch, SecretString, Sensitivity};
use pw_core::password::PasswordPolicy;
use pw_core::uuid::Uuid;
use pw_proto::local::*;
use serde::Serialize;
use serde_json::json;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};

/// 一次命令行会话：一条连接 + 输出格式。
pub struct Session {
    /// 到 agent 的连接
    pub client: AgentClient,
    /// `--json`
    pub json: bool,
}

impl Requester for Session {
    /// 发请求；遇到“已锁定”且在交互式终端里时，提示输入主密码解锁后重试一次。
    async fn call(&self, req: Request) -> Result<Response> {
        let resp = self.client.request(req.clone()).await?;
        if let Response::Error(e) = &resp {
            if e.code == LocalErrorCode::Locked
                && std::io::stdin().is_terminal()
                && std::io::stderr().is_terminal()
                && !matches!(req, Request::Unlock(_))
            {
                eprintln!("pw 已锁定，请输入主密码解锁。");
                let password = prompt::read_secret("主密码", false)?;
                expect_ok(
                    self.client
                        .request(Request::Unlock(UnlockRequest { password }))
                        .await?,
                )?;
                return Ok(self.client.request(req).await?);
            }
        }
        Ok(resp)
    }
}

impl Session {
    fn out<T: Serialize>(&self, value: &T, human: impl FnOnce()) {
        if self.json {
            println!(
                "{}",
                serde_json::to_string_pretty(value).expect("JSON 序列化")
            );
        } else {
            human();
        }
    }
}

fn stdout_is_terminal() -> bool {
    std::io::stdout().is_terminal()
}

fn absolute(p: &Path) -> Result<PathBuf> {
    Ok(std::path::absolute(p)?)
}

fn fmt_time(t: &DateTime<Utc>) -> String {
    t.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string()
}

fn sens_name(s: Sensitivity) -> &'static str {
    match s {
        Sensitivity::Normal => "普通",
        Sensitivity::High => "高敏感",
    }
}

fn mode_name(m: Option<Mode>) -> &'static str {
    match m {
        Some(Mode::Local) => "本地模式",
        Some(Mode::Sync) => "同步模式",
        None => "未初始化",
    }
}

fn parse_uuid(s: &str, what: &str) -> Result<Uuid> {
    Uuid::parse_str(s.strip_prefix("id:").unwrap_or(s))
        .map_err(|_| CliError::Usage(format!("{what}「{s}」不是有效的编号")))
}

/// 执行子命令，返回退出码。
pub async fn dispatch(command: Command, json: bool) -> Result<i32> {
    if let Command::Update { check, yes } = command {
        return update(check, yes, json).await;
    }
    let client = connect_or_spawn(Channel::Cli).await?;
    let s = Session { client, json };
    run(&s, command).await
}

pub(crate) async fn update_mirror(addr: &str) -> Option<String> {
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        // 在已有流上握手，断线时不会重连并拉起 agent。
        let stream = connect_raw(addr).await.ok()?;
        let client = AgentClient::handshake(stream, Channel::Cli).await.ok()?;
        match client.request(Request::Status).await.ok()? {
            Response::Status(status) if status.mode == Some(Mode::Sync) => status.server_url,
            _ => None,
        }
    })
    .await
    .ok()
    .flatten()
}

async fn update(check: bool, yes: bool, json: bool) -> Result<i32> {
    if !check && !yes && !(std::io::stdin().is_terminal() && std::io::stderr().is_terminal()) {
        return Err(CliError::Usage(
            "非交互式终端安装更新请加 --yes，或用 --check 只检查版本".into(),
        ));
    }
    let mirror = update_mirror(&channel_address()).await;
    let info = pw_update::check(env!("CARGO_PKG_VERSION"), mirror.as_deref()).await;
    if let Some(error) = &info.error {
        eprintln!("pw：{error}");
    } else if info.available {
        let latest = info.latest.as_deref().unwrap_or_default();
        if !json {
            println!("发现新版本 {latest}（当前版本 {}）", info.current);
        }
        if !check {
            if !yes && prompt::confirm(&format!("安装版本 {latest} 并重启程序？"))? != Some(true)
            {
                return Err(CliError::Other("已取消，没有安装".into()));
            }
            let package = pw_update::download(info.asset().map_err(CliError::Other)?, |_| {})
                .await
                .map_err(CliError::Other)?;
            if let Some(warning) = pw_update::install(package, |_| {}).map_err(CliError::Other)? {
                eprintln!("警告：{warning}");
            }
            if !json {
                #[cfg(windows)]
                println!("已启动更新安装器。");
                #[cfg(target_os = "linux")]
                println!("已安装版本 {latest}。");
            }
        }
    } else if !json {
        println!("当前版本 {}，没有可用更新。", info.current);
    }
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&info).expect("JSON 序列化")
        );
    }
    Ok(i32::from(info.error.is_some()))
}

async fn run(s: &Session, command: Command) -> Result<i32> {
    match command {
        Command::Init {
            server,
            setup_code,
            device_name,
            pw,
        } => init(s, server, setup_code, device_name, pw).await?,
        Command::Join {
            server,
            device_name,
            no_wait,
            pw,
        } => join(s, server, device_name, no_wait, pw).await?,
        Command::Unlock { pw } => {
            let password = prompt::read_secret("主密码", pw.password_stdin)?;
            expect_ok(
                s.client
                    .request(Request::Unlock(UnlockRequest { password }))
                    .await?,
            )?;
            s.out(&json!({"ok": true}), || println!("已解锁。"));
        }
        Command::Lock => {
            expect_ok(s.call(Request::Lock).await?)?;
            s.out(&json!({"ok": true}), || println!("已锁定。"));
        }
        Command::Status => status(s).await?,
        Command::OpenDesktop => {
            expect_ok(s.call(Request::OpenDesktop).await?)?;
            s.out(&json!({"ok": true}), || println!("已请求唤起桌面程序。"));
        }
        Command::Ls {
            group,
            template,
            tag,
            trash,
        } => {
            let group_id = match group {
                Some(g) => Some(lookup::find_group(s, &g).await?.id),
                None => None,
            };
            let items = lookup::list_items(
                s,
                ListRequest {
                    group_id,
                    trashed: trash,
                    template,
                    tag,
                },
            )
            .await?;
            print_items(s, &items);
        }
        Command::Search {
            query,
            group,
            limit,
        } => {
            let group_id = match group {
                Some(g) => Some(lookup::find_group(s, &g).await?.id),
                None => None,
            };
            let items = expect!(
                s.call(Request::Search(SearchRequest {
                    query,
                    group_id,
                    limit
                }))
                .await?,
                Response::Items
            )?
            .items;
            print_items(s, &items);
        }
        Command::Show { item, version } => show(s, &item, version).await?,
        Command::Get {
            reference,
            reveal,
            copy,
        } => get(s, &reference, reveal, copy).await?,
        Command::Add(a) => add(s, a).await?,
        Command::Edit(a) => edit(s, a).await?,
        Command::Rm { item, purge, yes } => rm(s, &item, purge, yes).await?,
        Command::History { item } => {
            let it = lookup::find_item(s, &item, Scope::Both).await?;
            let h = expect!(
                s.call(Request::History(ItemIdRequest { item_id: it.id }))
                    .await?,
                Response::History
            )?;
            s.out(&h, || {
                println!("「{}」的历史版本（新的在前）：", it.title);
                for v in &h.versions {
                    println!(
                        "  v{:<4} {}  {}{}{}",
                        v.version,
                        fmt_time(&v.updated_at),
                        v.title,
                        v.device_name
                            .as_ref()
                            .map(|d| format!("  [{d}]"))
                            .unwrap_or_default(),
                        if v.trashed { "  （回收站）" } else { "" }
                    );
                }
                println!("回滚：pw restore {} --version <版本>", it.id);
            });
        }
        Command::Restore { item, version } => {
            let it = lookup::find_item(s, &item, Scope::Both).await?;
            let saved = expect!(
                s.call(Request::RestoreItem(RestoreItemRequest {
                    item_id: it.id,
                    version
                }))
                .await?,
                Response::ItemSaved
            )?;
            s.out(&saved, || match version {
                Some(v) => println!(
                    "已把「{}」回滚到 v{v}（新版本 v{}）。",
                    it.title, saved.version
                ),
                None => println!("已从回收站恢复「{}」。", it.title),
            });
        }
        Command::Trash => {
            let items = lookup::list_items(
                s,
                ListRequest {
                    trashed: true,
                    ..Default::default()
                },
            )
            .await?;
            if !s.json {
                println!("回收站（30 天后彻底删除）：");
            }
            print_items(s, &items);
        }
        Command::Totp { target, copy } => totp(s, &target, copy).await?,
        Command::Gen(g) => gen(s, g).await?,
        Command::Run { command } => return pw_run(s, command).await,
        Command::Env { out, force } => pw_env(s, &out, force).await?,
        Command::Import { file } => import(s, &file).await?,
        Command::Export { out } => {
            let path = absolute(&out)?;
            let r = expect!(
                s.call(Request::Export(ExportRequest {
                    path: path.to_string_lossy().into_owned()
                }))
                .await?,
                Response::Exported
            )?;
            s.out(&r, || {
                println!(
                    "已导出到 {}（{} 条记录，{} 个附件，{} 字节）。",
                    r.path, r.records, r.blobs, r.bytes
                );
                println!("这个文件是加密的，要用主密码 + 额外密钥才能解开。");
            });
        }
        Command::Device(d) => device(s, d).await?,
        Command::Share(cmd) => sharing::run(s, cmd).await?,
        Command::Log { since, item, limit } => log(s, since, item, limit).await?,
        Command::Template(t) => template(s, t).await?,
        Command::Group(g) => group(s, g).await?,
        Command::Attach(a) => attach(s, a).await?,
        Command::Passwd { pw } => {
            let current = prompt::read_secret("当前主密码", pw.password_stdin)?;
            let new = prompt::new_password("新主密码", pw.password_stdin)?;
            expect_ok(
                s.call(Request::ChangePassword(ChangePasswordRequest {
                    current_password: current,
                    new_password: new,
                }))
                .await?,
            )?;
            s.out(&json!({"ok": true}), || {
                println!("主密码已修改。额外密钥不变，应急卡上的主密码栏请重新填写。")
            });
        }
        Command::EmergencyKit { out } => emergency_kit(s, &out).await?,
        Command::Server(c) => server(s, c).await?,
        Command::Backup(b) => backup(s, b).await?,
        Command::Sync => {
            let r = expect!(s.call(Request::Sync).await?, Response::Synced)?;
            s.out(&r, || {
                println!(
                    "同步完成：拉取 {} 个版本，推送 {} 个版本。",
                    r.pulled, r.pushed
                )
            });
        }
        #[cfg(target_os = "linux")]
        Command::SetupIntegration { .. } => unreachable!("注册不走会话"),
        #[cfg(windows)]
        Command::Installer { .. } => unreachable!("安装程序步骤不走会话"),
        Command::Update { .. }
        | Command::Agent { .. }
        | Command::Mcp { .. }
        | Command::NativeHost { .. } => {
            unreachable!("这些命令不走会话")
        }
    }
    Ok(0)
}

// ---------------------------------------------------------------------------

async fn init(
    s: &Session,
    server: Option<String>,
    setup_code: Option<String>,
    device_name: Option<String>,
    pw: PasswordInput,
) -> Result<()> {
    let server = match server {
        Some(url) => {
            let code = match setup_code {
                Some(c) => c,
                None => prompt::read_line("服务端的一次性初始化码（pw-server init 打印的）")?,
            };
            Some(ServerSetup {
                server_url: url,
                setup_code: code,
            })
        }
        None => None,
    };
    if !pw.password_stdin {
        eprintln!("设置主密码。忘了主密码无法找回，请务必记住。");
    }
    let password = prompt::new_password("主密码", pw.password_stdin)?;
    let r = expect!(
        s.call(Request::Init(InitRequest {
            password,
            server,
            device_name
        }))
        .await?,
        Response::Initialized
    )?;
    let show_key = stdout_is_terminal();
    if s.json {
        let mut v = json!({"account_id": r.account_id, "device_id": r.device_id, "mode": r.mode});
        if show_key {
            v["secret_key"] = json!(r.secret_key.expose());
        }
        println!("{}", serde_json::to_string_pretty(&v).expect("JSON"));
    } else {
        println!("初始化完成（{}）。", mode_name(Some(r.mode)));
        if show_key {
            println!();
            println!("你的额外密钥：{}", r.secret_key.expose());
            println!("解锁要用 主密码 + 额外密钥。额外密钥只在本机和应急卡上，服务器上没有。");
        }
    }
    eprintln!("下一步：运行 pw emergency-kit 生成应急卡，打印出来放在安全的地方。");
    Ok(())
}

async fn join(
    s: &Session,
    server: String,
    device_name: Option<String>,
    no_wait: bool,
    pw: PasswordInput,
) -> Result<()> {
    let secret_key = prompt::read_secret("额外密钥（A1-…，应急卡上有）", pw.password_stdin)?;
    let password = prompt::read_secret("主密码", pw.password_stdin)?;
    let mut st = expect!(
        s.call(Request::Join(JoinRequest {
            server_url: server,
            secret_key,
            password,
            device_name
        }))
        .await?,
        Response::JoinState
    )?;
    if let Some(code) = &st.pairing_code {
        if !s.json {
            println!("配对码：{code}");
            println!("请在已有设备上运行 pw device approve {code}（或在桌面程序里批准）。");
        }
    }
    if !no_wait {
        if !s.json {
            eprintln!("等待批准……（Ctrl+C 可退出，之后用 pw join 的结果用 pw status 查看）");
        }
        while st.status == JoinProgress::Pending {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            st = expect!(s.call(Request::JoinStatus).await?, Response::JoinState)?;
        }
    }
    s.out(&st, || match st.status {
        JoinProgress::Approved => println!("已批准，本设备加入完成并已解锁。"),
        JoinProgress::Pending => println!("加入请求已发出，等待批准。"),
        JoinProgress::Rejected => println!("加入请求被拒绝了。"),
        JoinProgress::Expired => println!("加入请求过期了，请重新运行 pw join。"),
        JoinProgress::None => println!("没有进行中的加入请求。"),
    });
    match st.status {
        JoinProgress::Rejected | JoinProgress::Expired => {
            Err(CliError::Other("没有加入成功".into()))
        }
        _ => Ok(()),
    }
}

async fn status(s: &Session) -> Result<()> {
    let st = expect!(s.call(Request::Status).await?, Response::Status)?;
    s.out(&st, || {
        println!("pw agent {}", st.agent_version);
        if !st.initialized {
            println!("还没初始化：运行 pw init（本地模式）或 pw init --server <地址>，新设备用 pw join。");
            return;
        }
        println!("模式：{}", mode_name(st.mode));
        println!("状态：{}", if st.locked { "已锁定" } else { "已解锁" });
        if let Some(a) = st.account_id {
            println!("账户：{a}");
        }
        if let Some(d) = &st.device_name {
            println!("设备：{d}");
        }
        if let Some(u) = &st.server_url {
            println!("服务端：{u}");
        }
        if st.mode == Some(Mode::Sync) {
            println!(
                "上次同步：{}",
                st.last_sync_at.as_ref().map(fmt_time).unwrap_or("从未".into())
            );
            if st.pending_changes > 0 {
                println!("待推送的修改：{}", st.pending_changes);
            }
            if let Some(e) = &st.sync_error {
                println!("同步错误：{e}");
            }
        }
        println!(
            "上次备份：{}",
            st.last_backup_at.as_ref().map(fmt_time).unwrap_or("从未".into())
        );
        if let Some(e) = &st.backup_error {
            println!("备份错误：{e}");
        }
        println!("命令行：{}", if st.channels.cli { "开" } else { "关（在桌面程序「设置 → 命令行」里打开）" });
        println!("MCP：{}", if st.channels.mcp { "开" } else { "关（在桌面程序「设置 → AI 接入」里打开）" });
        if let Some(ssh) = &st.ssh_agent {
            if ssh.running {
                println!("SSH 代理：运行中（SSH_AUTH_SOCK={}）", ssh.address);
                if ssh.allow_rsa_sha1 {
                    println!("  已开启 RSA/SHA-1 兼容（只为连老服务器；不需要时请在 agent 配置里关掉）");
                }
            } else {
                println!(
                    "SSH 代理：没启动（{}）",
                    ssh.error.as_deref().unwrap_or("原因不明")
                );
            }
        }
    });
    Ok(())
}

fn print_items(s: &Session, items: &[ItemSummary]) {
    s.out(&json!({ "items": items }), || {
        if items.is_empty() {
            println!("（没有条目）");
            return;
        }
        for i in items {
            let mut flags = Vec::new();
            if i.sensitivity == Sensitivity::High {
                flags.push("高敏感");
            }
            if i.ai_readable {
                flags.push("AI 可读");
            }
            if i.has_totp {
                flags.push("验证码");
            }
            if i.attachment_count > 0 {
                flags.push("附件");
            }
            let flags = if flags.is_empty() {
                String::new()
            } else {
                format!("  [{}]", flags.join(","))
            };
            println!(
                "{}/{}  ({}){}  {}",
                i.group_name, i.title, i.template, flags, i.id
            );
        }
    });
}

async fn show(s: &Session, spec: &str, version: Option<u64>) -> Result<()> {
    let it = lookup::find_item(s, spec, Scope::Both).await?;
    let d = lookup::get_item(s, it.id, version).await?;
    let groups = lookup::list_groups(s).await?;
    let items = lookup::list_items(s, ListRequest::default()).await?;
    let refs: Vec<String> = d
        .summary
        .fields
        .iter()
        .map(|f| lookup::reference_for(&groups, &items, &d.summary, f))
        .collect();
    if s.json {
        let mut v = serde_json::to_value(&d).expect("JSON");
        if let Some(fields) = v.get_mut("fields").and_then(|f| f.as_array_mut()) {
            for (f, r) in fields.iter_mut().zip(&refs) {
                f["reference"] = json!(r);
            }
        }
        println!("{}", serde_json::to_string_pretty(&v).expect("JSON"));
        return Ok(());
    }
    let sm = &d.summary;
    println!("{}", sm.title);
    println!(
        "  分组：{}    模板：{}    版本：v{}",
        sm.group_name, sm.template, sm.version
    );
    println!(
        "  敏感度：{}    AI 可读：{}{}",
        sens_name(sm.sensitivity),
        if sm.ai_readable { "是" } else { "否" },
        if sm.trashed {
            "    （在回收站）"
        } else {
            ""
        }
    );
    for u in &sm.urls {
        println!("  网址：{u}");
    }
    if !sm.tags.is_empty() {
        println!("  标签：{}", sm.tags.join("、"));
    }
    println!("  字段（值已隐藏，用 pw get <引用> --reveal 查看）：");
    for (f, r) in sm.fields.iter().zip(&refs) {
        println!("    {} [{}]  {}", f.label, f.kind, r);
    }
    if !d.notes.is_empty() {
        println!("  备注：");
        for line in d.notes.lines() {
            println!("    {line}");
        }
    }
    for a in &d.attachments {
        println!("  附件：{}（{} 字节）  {}", a.name, a.size, a.blob_id);
    }
    println!(
        "  创建：{}    修改：{}",
        fmt_time(&d.created_at),
        fmt_time(&sm.updated_at)
    );
    println!("  编号：{}", sm.id);
    Ok(())
}

/// 非终端下拒绝输出明文的提示。
fn refuse_non_terminal(what: &str) -> CliError {
    CliError::Refused(format!(
        "输出不是交互式终端，拒绝显示{what}的明文（防止 AI 或脚本意外读到密钥）。\n\
         请在终端里运行；程序要用密钥请改用 pw run -- <命令>；确实要让 AI 读取，请在条目上打开“AI 可读”。"
    ))
}

async fn get(s: &Session, reference: &str, reveal: bool, copy: bool) -> Result<()> {
    let (item, field) = lookup::locate_ref(s, reference).await?;
    if !reveal && !copy {
        let r = lookup::normalize_ref(reference);
        s.out(
            &json!({"reference": r, "item_id": item.id, "field_id": field.id, "label": field.label, "kind": field.kind}),
            || {
                println!("{}/{} → {} [{}]：（已隐藏）", item.group_name, item.title, field.label, field.kind);
                println!("加 --reveal 在终端里显示，或 --copy 复制到剪贴板（30 秒后清除）。");
            },
        );
        return Ok(());
    }
    if reveal && !stdout_is_terminal() && !item.ai_readable {
        return Err(refuse_non_terminal("字段"));
    }
    let purpose = if copy {
        RevealPurpose::Copy
    } else {
        RevealPurpose::Display
    };
    let v = expect!(
        s.call(Request::Reveal(RevealRequest {
            item_id: item.id,
            field_ids: vec![field.id.clone()],
            version: None,
            purpose
        }))
        .await?,
        Response::Revealed
    )?;
    if reveal && !stdout_is_terminal() && (v.item_id != item.id || v.version != item.version) {
        return Err(CliError::Refused("条目已变更，请重新读取".into()));
    }
    let value = v
        .fields
        .into_iter()
        .find(|f| f.field_id == field.id)
        .ok_or_else(|| CliError::Other("agent 没有返回这个字段".into()))?
        .value;
    if copy {
        let h = agent_cmd::copy_secret(value.expose())?;
        drop(value);
        s.out(&json!({"copied": true}), || {
            println!(
                "已复制「{}」，{} 秒后清除（Ctrl+C 立即清除）。",
                field.label,
                agent_cmd::CLIPBOARD_CLEAR_SECS
            )
        });
        agent_cmd::wait_and_clear(h).await?;
    } else {
        s.out(&json!({"value": value.expose()}), || {
            println!("{}", value.expose())
        });
    }
    Ok(())
}

fn split_set(arg: &str) -> Result<(String, String)> {
    let (k, v) = arg
        .split_once('=')
        .ok_or_else(|| CliError::Usage("--set 应写成 显示名=值".into()))?;
    if k.is_empty() {
        return Err(CliError::Usage("--set 的显示名不能为空".into()));
    }
    Ok((k.to_string(), v.to_string()))
}

async fn generate_password<R: Requester>(r: &R) -> Result<SecretString> {
    Ok(expect!(
        r.call(Request::GeneratePassword(PasswordPolicy::default()))
            .await?,
        Response::Password
    )?
    .value)
}

fn warn_if_secret_set(label: &str, kind: &FieldKind) {
    if kind.is_secret() {
        eprintln!(
            "注意：「{label}」是机密字段，用 --set 写在命令行上会留在 shell 历史里；建议改用 --secret {label}。"
        );
    }
}

async fn add(s: &Session, a: AddArgs) -> Result<()> {
    let groups = lookup::list_groups(s).await?;
    let group = match &a.group {
        Some(g) => lookup::pick_group(&groups, g)?,
        None if groups.len() == 1 => groups[0].clone(),
        None if groups.is_empty() => {
            return Err(CliError::Usage(
                "还没有分组，请先运行 pw group add <名称>".into(),
            ))
        }
        None => {
            let names: Vec<_> = groups.iter().map(|g| g.name.as_str()).collect();
            return Err(CliError::Usage(format!(
                "有多个分组，请用 --group 指定：{}",
                names.join("、")
            )));
        }
    };
    let templates = expect!(s.call(Request::Templates).await?, Response::Templates)?.templates;
    let template = pw_core::template::find_template(&templates, &a.template).ok_or_else(|| {
        CliError::Usage(format!("没有模板「{}」（pw template ls 查看）", a.template))
    })?;
    let mut fields: Vec<DraftField> = template
        .fields
        .iter()
        .map(|f| DraftField {
            label: f.label.clone(),
            kind: f.kind.clone(),
            value: SecretString::default(),
        })
        .collect();
    fn put(
        fields: &mut Vec<DraftField>,
        label: &str,
        default_kind: FieldKind,
        value: SecretString,
    ) {
        if let Some(f) = fields.iter_mut().find(|f| f.label == label) {
            f.value = value;
        } else {
            fields.push(DraftField {
                label: label.to_string(),
                kind: default_kind,
                value,
            });
        }
    }
    for set in &a.set {
        let (k, v) = split_set(set)?;
        if let Some(f) = fields.iter().find(|f| f.label == k) {
            warn_if_secret_set(&k, &f.kind);
        }
        put(&mut fields, &k, FieldKind::Text, SecretString::new(v));
    }
    for label in &a.secret {
        let v = prompt::read_secret(label, false)?;
        put(&mut fields, label, FieldKind::Password, v);
    }
    for label in &a.generate {
        let v = generate_password(s).await?;
        put(&mut fields, label, FieldKind::Password, v);
    }
    let saved = expect!(
        s.call(Request::CreateItem(CreateItemRequest {
            group_id: group.id,
            item: ItemDraft {
                template: template.id.clone(),
                title: a.title.clone(),
                urls: a.url,
                fields,
                notes: a.notes.unwrap_or_default(),
                tags: a.tag,
                sensitivity: a.sensitivity.map(Into::into),
                ai_readable: a.ai_readable,
            }
        }))
        .await?,
        Response::ItemSaved
    )?;
    s.out(&saved, || {
        println!(
            "已在「{}」新建「{}」（{}）。",
            group.name, a.title, saved.item_id
        )
    });
    Ok(())
}

async fn edit(s: &Session, a: EditArgs) -> Result<()> {
    let it = lookup::find_item(s, &a.item, Scope::Active).await?;
    let mut patch = ItemPatch {
        title: a.title,
        notes: a.notes,
        sensitivity: a.sensitivity.map(Into::into),
        ai_readable: a.ai_readable,
        ..Default::default()
    };
    if !a.url.is_empty() {
        patch.urls = Some(a.url);
    }
    if !a.tag.is_empty() {
        patch.tags = Some(a.tag);
    }
    let field_id = |label: &str| -> Result<Option<String>> {
        let hits: Vec<_> = it.fields.iter().filter(|f| f.label == label).collect();
        match hits.len() {
            0 => Ok(None),
            1 => Ok(Some(hits[0].id.clone())),
            n => Err(CliError::Usage(format!(
                "条目里有 {n} 个字段叫「{label}」，请先在桌面程序里改名"
            ))),
        }
    };
    let change = |label: &str, kind: FieldKind, value: SecretString| -> Result<FieldChange> {
        Ok(match field_id(label)? {
            Some(id) => FieldChange::Set {
                id,
                label: None,
                kind: None,
                value: Some(value),
            },
            None => FieldChange::Add {
                id: None,
                label: label.to_string(),
                kind,
                value,
            },
        })
    };
    for set in &a.set {
        let (k, v) = split_set(set)?;
        if let Some(f) = it.fields.iter().find(|f| f.label == k) {
            warn_if_secret_set(&k, &f.kind);
        }
        patch
            .fields
            .push(change(&k, FieldKind::Text, SecretString::new(v))?);
    }
    for label in &a.secret {
        let v = prompt::read_secret(label, false)?;
        patch.fields.push(change(label, FieldKind::Password, v)?);
    }
    for label in &a.generate {
        let v = generate_password(s).await?;
        patch.fields.push(change(label, FieldKind::Password, v)?);
    }
    for label in &a.remove_field {
        let id = field_id(label)?
            .ok_or_else(|| CliError::Usage(format!("条目里没有字段「{label}」")))?;
        patch.fields.push(FieldChange::Remove { id });
    }
    let move_to_group = match &a.move_to {
        Some(g) => Some(lookup::find_group(s, g).await?.id),
        None => None,
    };
    if patch.is_empty() && move_to_group.is_none() {
        return Err(CliError::Usage("没有要改的内容".into()));
    }
    let saved = expect!(
        s.call(Request::UpdateItem(UpdateItemRequest {
            item_id: it.id,
            base_version: Some(it.version),
            patch,
            move_to_group
        }))
        .await?,
        Response::ItemSaved
    )?;
    s.out(&saved, || {
        println!("已修改「{}」（新版本 v{}）。", it.title, saved.version)
    });
    Ok(())
}

async fn rm(s: &Session, spec: &str, purge: bool, yes: bool) -> Result<()> {
    if purge {
        let it = lookup::find_item(s, spec, Scope::Trash).await?;
        if !it.trashed {
            return Err(CliError::Usage(format!(
                "「{}」不在回收站里；先 pw rm 放进回收站",
                it.title
            )));
        }
        if !yes {
            match prompt::confirm(&format!(
                "彻底删除「{}」及其全部历史版本和附件，无法恢复。确定？",
                it.title
            ))? {
                Some(true) => {}
                Some(false) => return Err(CliError::Other("已取消".into())),
                None => return Err(CliError::Usage("不是交互式终端，彻底删除请加 --yes".into())),
            }
        }
        expect_ok(
            s.call(Request::PurgeItem(ItemIdRequest { item_id: it.id }))
                .await?,
        )?;
        s.out(&json!({"ok": true, "item_id": it.id}), || {
            println!("已彻底删除「{}」。", it.title)
        });
    } else {
        let it = lookup::find_item(s, spec, Scope::Active).await?;
        let saved = expect!(
            s.call(Request::TrashItem(ItemIdRequest { item_id: it.id }))
                .await?,
            Response::ItemSaved
        )?;
        s.out(&saved, || {
            println!(
                "已把「{}」放进回收站（30 天内可用 pw restore 恢复）。",
                it.title
            )
        });
    }
    Ok(())
}

async fn totp(s: &Session, target: &str, copy: bool) -> Result<()> {
    let is_ref = pw_core::reference::is_reference(target) || target.matches('/').count() >= 2;
    let (item, req_target) = if is_ref {
        let (item, field) = lookup::locate_ref(s, target).await?;
        let id = item.id;
        (
            item,
            FieldTarget::Id {
                item_id: id,
                field_id: Some(field.id),
            },
        )
    } else {
        let item = lookup::find_item(s, target, Scope::Active).await?;
        let id = item.id;
        (
            item,
            FieldTarget::Id {
                item_id: id,
                field_id: None,
            },
        )
    };
    if !copy && !stdout_is_terminal() && !item.ai_readable {
        return Err(refuse_non_terminal("验证码"));
    }
    let v = expect!(
        s.call(Request::Totp(TotpRequest { target: req_target }))
            .await?,
        Response::Totp
    )?;
    if !copy && !stdout_is_terminal() {
        lookup::check_ai_version(s, &item).await?;
    }
    if copy {
        let h = agent_cmd::copy_secret(v.code.expose())?;
        s.out(
            &json!({"copied": true, "remaining_secs": v.remaining_secs}),
            || {
                println!(
                    "已复制验证码（本周期还剩 {} 秒），{} 秒后清除（Ctrl+C 立即清除）。",
                    v.remaining_secs,
                    agent_cmd::CLIPBOARD_CLEAR_SECS
                )
            },
        );
        agent_cmd::wait_and_clear(h).await?;
    } else {
        s.out(
            &json!({"code": v.code.expose(), "remaining_secs": v.remaining_secs, "period": v.period}),
            || println!("{}  （还剩 {} 秒）", v.code.expose(), v.remaining_secs),
        );
    }
    Ok(())
}

async fn gen(s: &Session, g: GenArgs) -> Result<()> {
    let policy = PasswordPolicy {
        length: g.length,
        lowercase: !g.no_lowercase,
        uppercase: !g.no_uppercase,
        digits: !g.no_digits,
        symbols: !g.no_symbols,
        avoid_ambiguous: g.avoid_ambiguous,
    };
    let v = expect!(
        s.call(Request::GeneratePassword(policy)).await?,
        Response::Password
    )?
    .value;
    if g.copy {
        let h = agent_cmd::copy_secret(v.expose())?;
        s.out(&json!({"copied": true}), || {
            println!(
                "已复制新密码，{} 秒后清除（Ctrl+C 立即清除）。",
                agent_cmd::CLIPBOARD_CLEAR_SECS
            )
        });
        agent_cmd::wait_and_clear(h).await?;
    } else {
        // 新生成、还没存进库的密码，可以直接输出
        s.out(&json!({"value": v.expose()}), || println!("{}", v.expose()));
    }
    Ok(())
}

async fn pw_run(s: &Session, argv: Vec<String>) -> Result<i32> {
    let cwd = std::env::current_dir()?;
    let plan = runner::plan_env(&cwd, runner::environment(), true)?;
    if plan.refs().is_empty() {
        eprintln!("pw run：没有找到 .pw.toml 的 [env]，环境变量里也没有 pw:// 引用，按原样执行。");
    }
    let env = runner::resolve_env(s, &plan, RevealPurpose::Inject, Channel::Cli).await?;
    let outcome = runner::run_masked(runner::RunSpec {
        argv: &argv,
        cwd: None,
        env: &env.vars,
        secrets: &env.secrets,
        output: runner::OutputMode::Forward,
        timeout: None,
        inherit_stdin: true,
    })
    .await?;
    Ok(outcome.exit_code.unwrap_or(1))
}

/// 只有在仓库外才返回 None；检查失败不允许用 --force 越过仓库规则。
pub fn git_ignored(path: &Path) -> Option<bool> {
    let dir = path.parent()?.canonicalize().ok()?;
    let mut git = std::process::Command::new("git");
    // 检查实际目标目录，避免调用方的 GIT_DIR、GIT_INDEX_FILE 等重定向检查。
    for (key, _) in std::env::vars_os() {
        if key
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
        {
            git.env_remove(key);
        }
    }
    let st = git
        .current_dir(&dir)
        .args(["check-ignore", "-q", "--"])
        .arg(path.file_name()?)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    match st.map(|s| s.code()) {
        Ok(Some(0)) => Some(true),
        Ok(Some(1)) => Some(false),
        _ if dir.ancestors().any(|d| {
            d.ends_with(".git")
                || !matches!(d.join(".git").symlink_metadata(),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound)
        }) =>
        {
            Some(false)
        }
        _ => None,
    }
}

/// dotenv 格式的值：双引号，转义 `\` `"` 换行。
pub fn dotenv_quote(v: &str) -> String {
    let mut out = String::with_capacity(v.len() + 2);
    out.push('"');
    for c in v.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// 写只有本人能读的文件。
pub fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let parent = path.parent().unwrap_or(Path::new("."));
    if let Ok(meta) = path.symlink_metadata() {
        if !meta.is_file() {
            return Err(std::io::Error::other("目标不是普通文件"));
        }
    }
    // 不向旧 inode 写明文（硬链接、已有的读句柄），写完再原子替换。
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(data)?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|e| e.error)?;
    Ok(())
}

async fn pw_env(s: &Session, out: &Path, force: bool) -> Result<()> {
    let path = absolute(out)?;
    let parent = path
        .parent()
        .ok_or_else(|| CliError::Usage("请指定输出文件".into()))?;
    let path = parent.canonicalize()?.join(
        path.file_name()
            .ok_or_else(|| CliError::Usage("请指定输出文件".into()))?,
    );
    match git_ignored(&path) {
        Some(true) => {}
        Some(false) => {
            return Err(CliError::Refused(format!(
                "{} 没有被 git 忽略，拒绝把明文写进去（防止误提交）。请先把它加进 .gitignore。",
                path.display()
            )))
        }
        None if force => {}
        None => {
            return Err(CliError::Refused(format!(
            "{} 不在 git 仓库里（或没装 git），没法确认它不会被提交。确认要写明文请加 --force。",
            path.display()
        )))
        }
    }
    let cwd = std::env::current_dir()?;
    let plan = runner::plan_env(&cwd, runner::environment(), true)?;
    if plan.source.is_none() && plan.vars.is_empty() {
        return Err(CliError::Usage("当前目录及上级目录里没有 .pw.toml".into()));
    }
    let env = runner::resolve_env(s, &plan, RevealPurpose::Inject, Channel::Cli).await?;
    let mut text = zeroize::Zeroizing::new(String::new());
    for (k, v) in &env.vars {
        text.push_str(k);
        text.push('=');
        text.push_str(&zeroize::Zeroizing::new(dotenv_quote(v.expose())));
        text.push('\n');
    }
    eprintln!(
        "注意：{} 里是明文密钥，用完请删除；平时优先用 pw run -- <命令>。",
        path.display()
    );
    write_private(&path, text.as_bytes())?;
    s.out(
        &json!({"path": path, "vars": env.vars.iter().map(|(k, _)| k).collect::<Vec<_>>()}),
        || println!("已写入 {} 个变量到 {}。", env.vars.len(), path.display()),
    );
    Ok(())
}

async fn import(s: &Session, file: &Path) -> Result<()> {
    let path = absolute(file)?;
    if !path.is_file() {
        return Err(CliError::Usage(format!("找不到文件 {}", path.display())));
    }
    if !s.json {
        eprintln!("正在导入 {} ……", path.display());
    }
    let r = expect!(
        s.call(Request::Import1pux(ImportRequest {
            path: path.to_string_lossy().into_owned()
        }))
        .await?,
        Response::ImportReport
    )?;
    s.out(&r, || {
        let total: u32 = r.vaults.iter().map(|v| v.items).sum();
        println!("导入完成：共 {total} 个条目，{} 个附件。", r.attachments);
        for v in &r.vaults {
            println!("  {}：{} 个条目", v.name, v.items);
        }
        if r.converted_to_note > 0 {
            println!(
                "  {} 个条目没有对应模板，转成了安全笔记（字段都保留了）。",
                r.converted_to_note
            );
        }
        if !r.warnings.is_empty() {
            println!("说明：");
            for w in &r.warnings {
                println!("  - {w}");
            }
        }
    });
    eprintln!();
    eprintln!(
        "⚠ 导出文件 {} 是明文，请立即删除它，并清空回收站（Linux 上清空废纸篓）。",
        path.display()
    );
    Ok(())
}

async fn device(s: &Session, d: DeviceCmd) -> Result<()> {
    match d {
        DeviceCmd::Ls => {
            let r = expect!(s.call(Request::Devices).await?, Response::Devices)?;
            s.out(&r, || {
                if r.devices.is_empty() && r.pending.is_empty() {
                    println!("（没有设备；本地模式下没有设备管理）");
                }
                for d in &r.devices {
                    println!(
                        "{}{}  {:?}  最近：{}  {}",
                        d.name,
                        if d.is_current { "（本机）" } else { "" },
                        d.platform,
                        d.last_seen_at.as_ref().map(fmt_time).unwrap_or("-".into()),
                        d.id
                    );
                }
                for p in &r.pending {
                    println!(
                        "待批准：{}  {:?}  过期：{}  {}",
                        p.name,
                        p.platform,
                        fmt_time(&p.expires_at),
                        p.id
                    );
                }
            });
        }
        DeviceCmd::Approve {
            pairing_code,
            enrollment,
        } => {
            let enrollment_id = enrollment.map(|e| parse_uuid(&e, "加入请求")).transpose()?;
            expect_ok(
                s.call(Request::ApproveDevice(ApproveDeviceRequest {
                    pairing_code,
                    enrollment_id,
                }))
                .await?,
            )?;
            s.out(&json!({"ok": true}), || println!("已批准。"));
        }
        DeviceCmd::Revoke { device_id } => {
            let device_id = parse_uuid(&device_id, "设备")?;
            expect_ok(
                s.call(Request::RevokeDevice(RevokeDeviceRequest { device_id }))
                    .await?,
            )?;
            s.out(&json!({"ok": true}), || {
                println!("已作废设备 {device_id}。")
            });
        }
    }
    Ok(())
}

async fn log(
    s: &Session,
    since: Option<String>,
    item: Option<String>,
    limit: Option<u32>,
) -> Result<()> {
    let since = since
        .map(|t| {
            DateTime::parse_from_rfc3339(&t)
                .map(|d| d.with_timezone(&Utc))
                .map_err(|_| CliError::Usage(format!("时间「{t}」格式不对，应为 RFC 3339")))
        })
        .transpose()?;
    let item_id = match item {
        Some(i) => Some(lookup::find_item(s, &i, Scope::Both).await?.id),
        None => None,
    };
    let r = expect!(
        s.call(Request::Log(LogRequest {
            since,
            item_id,
            limit
        }))
        .await?,
        Response::Log
    )?;
    s.out(&r, || {
        for e in &r.entries {
            println!(
                "{}  {:<8} {:<10} {:<10} {}{}{}",
                fmt_time(&e.time),
                to_snake(&e.channel),
                to_snake(&e.action),
                to_snake(&e.outcome),
                e.item_title.clone().unwrap_or_default(),
                e.exe_path
                    .as_ref()
                    .map(|p| format!(
                        "  [{}{}]",
                        p,
                        e.pid.map(|p| format!(" #{p}")).unwrap_or_default()
                    ))
                    .unwrap_or_default(),
                e.detail
                    .as_ref()
                    .map(|d| format!("  {d}"))
                    .unwrap_or_default(),
            );
        }
        if r.entries.is_empty() {
            println!("（没有记录）");
        }
    });
    Ok(())
}

fn to_snake<T: Serialize>(v: &T) -> String {
    serde_json::to_value(v)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default()
}

const TEMPLATE_FILE_HEADER: &str = "# 1e9-PassWord 自定义模板。同编号会替换内置模板，新编号会追加。\n\
# 例：\n\
# [[template]]\n\
# id = \"wifi\"\n\
# name = \"Wi-Fi\"\n\
# fields = [ { label = \"网络名\", kind = \"text\" }, { label = \"密码\", kind = \"password\" } ]\n";

async fn template(s: &Session, t: TemplateCmd) -> Result<()> {
    let list = expect!(s.call(Request::Templates).await?, Response::Templates)?;
    match t {
        TemplateCmd::Ls => s.out(&list, || {
            for t in &list.templates {
                let fields: Vec<String> = t
                    .fields
                    .iter()
                    .map(|f| format!("{}[{}]", f.label, f.kind))
                    .collect();
                println!(
                    "{}  {}{}：{}",
                    t.id,
                    t.name,
                    if t.builtin { "" } else { "（自定义）" },
                    fields.join("、")
                );
            }
            if let Some(f) = &list.user_file {
                println!("自定义模板文件：{f}（pw template edit 编辑）");
            }
        }),
        TemplateCmd::Edit => {
            let file = PathBuf::from(
                list.user_file
                    .ok_or_else(|| CliError::Other("agent 没有给出模板文件的位置".into()))?,
            );
            if !file.exists() {
                if let Some(dir) = file.parent() {
                    std::fs::create_dir_all(dir)?;
                }
                std::fs::write(&file, TEMPLATE_FILE_HEADER)?;
            }
            let editor = std::env::var("VISUAL")
                .or_else(|_| std::env::var("EDITOR"))
                .unwrap_or_else(|_| {
                    if cfg!(windows) {
                        "notepad".into()
                    } else {
                        "nano".into()
                    }
                });
            let mut parts = editor.split_whitespace();
            let prog = parts.next().unwrap_or("notepad");
            let st = std::process::Command::new(prog)
                .args(parts)
                .arg(&file)
                .status()
                .map_err(|e| CliError::Other(format!("打不开编辑器 {prog}：{e}")))?;
            if !st.success() {
                return Err(CliError::Other("编辑器异常退出".into()));
            }
            let text = std::fs::read_to_string(&file)?;
            match pw_core::template::parse_user_templates(&text) {
                Ok(t) => println!("已保存 {}（{} 个自定义模板）。", file.display(), t.len()),
                Err(e) => {
                    return Err(CliError::Other(format!(
                        "{} 有错误：{e}。请再运行 pw template edit 修改",
                        file.display()
                    )))
                }
            }
        }
    }
    Ok(())
}

async fn group(s: &Session, g: GroupCmd) -> Result<()> {
    match g {
        GroupCmd::Ls => {
            let groups = lookup::list_groups(s).await?;
            s.out(&json!({ "groups": groups }), || {
                for g in &groups {
                    println!(
                        "{}  {} 个条目  默认{}  {}",
                        g.name,
                        g.item_count,
                        sens_name(g.default_sensitivity),
                        g.id
                    );
                }
                if groups.is_empty() {
                    println!("（没有分组）");
                }
            });
        }
        GroupCmd::Add {
            name,
            icon,
            sensitivity,
        } => {
            let r = expect!(
                s.call(Request::CreateGroup(CreateGroupRequest {
                    name: name.clone(),
                    icon,
                    default_sensitivity: sensitivity.into()
                }))
                .await?,
                Response::GroupSaved
            )?;
            s.out(&r, || println!("已新建分组「{name}」（{}）。", r.group_id));
        }
        GroupCmd::Edit {
            group,
            name,
            icon,
            sensitivity,
        } => {
            let g = lookup::find_group(s, &group).await?;
            let r = expect!(
                s.call(Request::UpdateGroup(UpdateGroupRequest {
                    group_id: g.id,
                    name,
                    icon,
                    default_sensitivity: sensitivity.map(Into::into)
                }))
                .await?,
                Response::GroupSaved
            )?;
            s.out(&r, || println!("已修改分组「{}」。", g.name));
        }
    }
    Ok(())
}

async fn attach(s: &Session, a: AttachCmd) -> Result<()> {
    match a {
        AttachCmd::Add { item, file, name } => {
            let it = lookup::find_item(s, &item, Scope::Active).await?;
            let path = absolute(&file)?;
            let saved = expect!(
                s.call(Request::AddAttachment(AddAttachmentRequest {
                    item_id: it.id,
                    path: path.to_string_lossy().into_owned(),
                    name
                }))
                .await?,
                Response::ItemSaved
            )?;
            s.out(&saved, || {
                println!("已给「{}」加上附件 {}。", it.title, path.display())
            });
        }
        AttachCmd::Save {
            item,
            attachment,
            out,
        } => {
            let it = lookup::find_item(s, &item, Scope::Both).await?;
            let d = lookup::get_item(s, it.id, None).await?;
            let hits: Vec<_> = d
                .attachments
                .iter()
                .filter(|a| a.name == attachment || a.blob_id.to_string() == attachment)
                .collect();
            let att = match hits.len() {
                0 => {
                    return Err(CliError::Usage(format!(
                        "「{}」没有附件「{attachment}」",
                        it.title
                    )))
                }
                1 => hits[0],
                _ => {
                    return Err(CliError::Usage(format!(
                        "有多个附件叫「{attachment}」，请用附件编号（pw show 查看）"
                    )))
                }
            };
            let path = absolute(&out)?;
            expect_ok(
                s.call(Request::SaveAttachment(SaveAttachmentRequest {
                    item_id: it.id,
                    blob_id: att.blob_id,
                    path: path.to_string_lossy().into_owned(),
                }))
                .await?,
            )?;
            s.out(&json!({"ok": true, "path": path}), || {
                println!(
                    "已把附件「{}」解密保存到 {}（明文，用完请删除）。",
                    att.name,
                    path.display()
                )
            });
        }
    }
    Ok(())
}

async fn emergency_kit(s: &Session, out: &Path) -> Result<()> {
    let kit = expect!(s.call(Request::EmergencyKit).await?, Response::EmergencyKit)?;
    let path = absolute(out)?;
    let html = zeroize::Zeroizing::new(crate::emergency_kit::render(&kit, Utc::now()));
    write_private(&path, html.as_bytes())?;
    s.out(&json!({"path": path}), || {
        println!("应急卡已写到 {}。", path.display());
        println!("用浏览器打开它，按 Ctrl+P 打印（或“另存为 PDF”后打印），然后删除这个 HTML 文件——它含有额外密钥的明文。");
    });
    Ok(())
}

async fn server(s: &Session, c: ServerCmd) -> Result<()> {
    let st = match c {
        ServerCmd::Connect {
            url,
            setup_code,
            device_name,
        } => {
            let setup_code = match setup_code {
                Some(c) => c,
                None => prompt::read_line("服务端的一次性初始化码（pw-server init 打印的）")?,
            };
            if !s.json {
                eprintln!("正在把本地全部数据上传到 {url} ……");
            }
            expect!(
                s.call(Request::ServerConnect(ServerConnectRequest {
                    server_url: url,
                    setup_code,
                    device_name
                }))
                .await?,
                Response::Status
            )?
        }
        ServerCmd::Disconnect { yes } => {
            if !yes {
                match prompt::confirm(
                    "转成本地模式：保留本机数据，作废本设备在服务端的令牌。确定？",
                )? {
                    Some(true) => {}
                    Some(false) => return Err(CliError::Other("已取消".into())),
                    None => return Err(CliError::Usage("不是交互式终端，请加 --yes 确认".into())),
                }
            }
            expect!(s.call(Request::ServerDisconnect).await?, Response::Status)?
        }
    };
    s.out(&st, || println!("现在是{}。", mode_name(st.mode)));
    Ok(())
}

async fn backup(s: &Session, b: BackupCmd) -> Result<()> {
    match b {
        BackupCmd::Now => {
            let r = expect!(s.call(Request::BackupNow).await?, Response::BackupDone)?;
            s.out(&r, || println!("已备份到 {}（{} 字节）。", r.path, r.bytes));
        }
        BackupCmd::Ls => {
            let r = expect!(s.call(Request::BackupList).await?, Response::Backups)?;
            s.out(&r, || {
                print_backup_settings(&r.settings);
                for b in &r.backups {
                    println!(
                        "  {}  {} 字节  {}",
                        fmt_time(&b.created_at),
                        b.bytes,
                        b.path
                    );
                }
                if r.backups.is_empty() {
                    println!("  （还没有备份）");
                }
            });
        }
        BackupCmd::Config {
            dir,
            keep,
            enable,
            disable,
        } => {
            if keep == Some(0) {
                return Err(CliError::Usage("--keep 至少是 1".into()));
            }
            let dir = dir
                .map(|d| absolute(&d).map(|p| p.to_string_lossy().into_owned()))
                .transpose()?;
            let enabled = if enable {
                Some(true)
            } else if disable {
                Some(false)
            } else {
                None
            };
            let r = expect!(
                s.call(Request::BackupConfig(BackupConfigRequest {
                    enabled,
                    dir,
                    keep
                }))
                .await?,
                Response::BackupSettings
            )?;
            s.out(&r, || print_backup_settings(&r));
        }
        BackupCmd::Restore { file, pw } => {
            let path = absolute(&file)?;
            let st = expect!(s.call(Request::Status).await?, Response::Status)?;
            let (password, secret_key) = if st.initialized {
                (None, None)
            } else {
                let p = prompt::read_secret("备份时的主密码", pw.password_stdin)?;
                let k = prompt::read_secret("额外密钥（A1-…）", pw.password_stdin)?;
                (Some(p), Some(k))
            };
            let r = expect!(
                s.call(Request::BackupRestore(BackupRestoreRequest {
                    path: path.to_string_lossy().into_owned(),
                    password,
                    secret_key
                }))
                .await?,
                Response::Restored
            )?;
            s.out(&r, || {
                println!(
                    "已恢复：账户 {}，{} 条记录，{} 个附件。",
                    r.account_id, r.records, r.blobs
                )
            });
        }
    }
    Ok(())
}

fn print_backup_settings(b: &BackupSettings) {
    println!(
        "自动备份：{}    目录：{}    保留：{} 份    上次：{}",
        if b.enabled { "开" } else { "关" },
        b.dir,
        b.keep,
        b.last_backup_at
            .as_ref()
            .map(fmt_time)
            .unwrap_or("从未".into())
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dotenv_quoting() {
        assert_eq!(dotenv_quote("a\"b\\c\nd"), "\"a\\\"b\\\\c\\nd\"");
    }

    #[test]
    fn git_ignore_check() {
        let dir = tempfile::tempdir().unwrap();
        // 不在 git 仓库里
        let outside = dir.path().join("plain").join(".env");
        assert_eq!(git_ignored(&outside), None);
        // 建个仓库
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let ok = std::process::Command::new("git")
            .arg("init")
            .arg("-q")
            .arg(&repo)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !ok {
            eprintln!("没有 git，跳过");
            return;
        }
        std::fs::write(repo.join(".gitignore"), ".env\n").unwrap();
        assert_eq!(git_ignored(&repo.join(".env")), Some(true));
        assert_eq!(git_ignored(&repo.join("config.env")), Some(false));
    }
}
