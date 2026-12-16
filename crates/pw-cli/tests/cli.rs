//! 命令行端到端测试：真的跑 `pw` 可执行文件，连测试里的假 agent。

mod common;

use common::*;
use pw_core::model::{FieldChange, FieldKind, Sensitivity};
use pw_proto::local::*;
use serde_json::Value;

fn json_of(o: &std::process::Output) -> Value {
    serde_json::from_slice(&o.stdout).unwrap_or_else(|e| {
        panic!(
            "stdout 不是 JSON（{e}）：{}\nstderr：{}",
            stdout(o),
            stderr(o)
        )
    })
}

fn ok(o: &std::process::Output) {
    assert!(
        o.status.success(),
        "退出码 {:?}\nstdout：{}\nstderr：{}",
        o.status.code(),
        stdout(o),
        stderr(o)
    );
}

/// 给 `pw run` 当子进程用（见 common::child_main）。
#[test]
#[ignore]
fn child_helper() {
    child_main();
}

#[test]
fn noninteractive_update_needs_yes_and_no_agent() {
    let a = FakeAgent::start();
    let o = a.pw(&["update", "--json"]);
    assert!(!o.status.success());
    assert!(json_of(&o)["error"]["message"]
        .as_str()
        .unwrap()
        .contains("--yes"));
    assert!(a.hellos().is_empty());
}

#[test]
fn newer_vault_is_reported_before_detaching() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let store = pw_agent::store::Store::open(&home.join("vault.db")).unwrap();
    store.meta_set("schema_version", "9999").unwrap();
    drop(store);
    for args in [&["agent", "--detach"][..], &["status"]] {
        let o = std::process::Command::new(env!("CARGO_BIN_EXE_pw"))
            .env("PW_HOME", &home)
            .env("PW_PIPE_NAME", r"\\.\pipe\1e9pw-test-newer-vault")
            .env("PW_AGENT_SOCK", dir.path().join("none.sock"))
            .env("PW_AGENT_AUTOSTART", "1")
            .args(args)
            .output()
            .unwrap();
        assert!(!o.status.success());
        assert!(stderr(&o).contains(pw_agent::store::NEWER_VAULT));
    }
}

#[test]
fn hello_uses_cli_channel_and_status() {
    let a = FakeAgent::start();
    let o = a.pw(&["status"]);
    ok(&o);
    assert!(stdout(&o).contains("本地模式"));
    assert!(stdout(&o).contains("已解锁"));
    assert!(stdout(&o).contains("SSH_AUTH_SOCK=fake-ssh-address"));
    assert_eq!(a.hellos(), vec![Channel::Cli]);
    let o = a.pw(&["status", "--json"]);
    ok(&o);
    let v = json_of(&o);
    assert_eq!(v["mode"], "local");
    assert_eq!(v["locked"], false);
    assert_eq!(v["ssh_agent"]["running"], true);
}

#[test]
fn agent_not_running() {
    let a = FakeAgent::start();
    let mut cmd = a.command(&["status"]);
    #[cfg(windows)]
    cmd.env("PW_PIPE_NAME", r"\\.\pipe\1e9pw-test-does-not-exist");
    #[cfg(unix)]
    cmd.env("PW_AGENT_SOCK", "/nonexistent/1e9pw/agent.sock");
    let o = cmd.output().unwrap();
    assert_eq!(o.status.code(), Some(4), "{}", stderr(&o));
    assert!(stderr(&o).contains("没有运行"));
}

#[test]
fn ls_search_trash_hide_values() {
    let a = FakeAgent::start();
    let o = a.pw(&["ls"]);
    ok(&o);
    let out = stdout(&o);
    assert!(out.contains("个人/GitHub"));
    assert!(out.contains("公司/测试库"));
    assert!(out.contains("高敏感"));
    assert!(!out.contains("旧条目"));
    assert_no_secrets(&out);

    let o = a.pw(&["ls", "--json", "--group", "公司"]);
    ok(&o);
    let v = json_of(&o);
    assert_eq!(v["items"].as_array().unwrap().len(), 1);
    assert_no_secrets(&stdout(&o));
    let req = a.find(|r| matches!(r, Request::List(l) if l.group_id == Some(gid(2))));
    assert_eq!(req.len(), 1);

    let o = a.pw(&["search", "git", "--json"]);
    ok(&o);
    assert_eq!(json_of(&o)["items"][0]["title"], "GitHub");
    assert_no_secrets(&stdout(&o));

    let o = a.pw(&["trash"]);
    ok(&o);
    assert!(stdout(&o).contains("旧条目"));
    assert_no_secrets(&stdout(&o));

    let o = a.pw(&["ls", "--group", "不存在"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(stderr(&o).contains("找不到分组"));
}

#[test]
fn show_hides_values_and_prints_references() {
    let a = FakeAgent::start();
    let o = a.pw(&["show", "GitHub"]);
    ok(&o);
    let out = stdout(&o);
    assert!(out.contains("pw://个人/GitHub/密码"));
    assert!(out.contains("假备注"));
    assert!(out.contains("合同.pdf"));
    assert_no_secrets(&out);
    let o = a.pw(&["show", "个人/GitHub", "--json"]);
    ok(&o);
    let v = json_of(&o);
    assert_eq!(v["fields"][1]["reference"], "pw://个人/GitHub/密码");
    assert!(v["fields"][1].get("value").is_none());
    // 按编号
    let o = a.pw(&["show", &iid(3).to_string()]);
    ok(&o);
    assert!(stdout(&o).contains("测试库"));
    // 没有任何 reveal
    assert!(a
        .find(|r| matches!(r, Request::Reveal(_) | Request::ResolveRefs(_)))
        .is_empty());
}

#[test]
fn get_reveal_refused_when_not_terminal() {
    let a = FakeAgent::start();
    let o = a.pw(&["get", "pw://个人/GitHub/密码", "--reveal"]);
    assert_eq!(o.status.code(), Some(3));
    assert!(stderr(&o).contains("不是交互式终端"));
    assert_no_secrets(&stdout(&o));
    assert_no_secrets(&stderr(&o));
    // 根本没向 agent 取值
    assert!(a.find(|r| matches!(r, Request::Reveal(_))).is_empty());

    // --json 时错误也是 JSON
    let o = a.pw(&["--json", "get", "个人/GitHub/密码", "--reveal"]);
    assert_eq!(o.status.code(), Some(3));
    assert_eq!(json_of(&o)["error"]["code"], "refused");

    // 不带 --reveal：只给元数据
    let o = a.pw(&["get", "个人/GitHub/密码"]);
    ok(&o);
    assert!(stdout(&o).contains("已隐藏"));
    assert_no_secrets(&stdout(&o));
}

#[test]
fn get_reveal_allowed_for_ai_readable() {
    let a = FakeAgent::start();
    let o = a.pw(&["get", "pw://个人/OpenAI/密钥", "--reveal"]);
    ok(&o);
    assert_eq!(stdout(&o).trim(), OPENAI_KEY);
    let reveals = a.find(|r| matches!(r, Request::Reveal(_)));
    match &reveals[0] {
        Request::Reveal(r) => {
            assert_eq!(r.item_id, iid(2));
            assert_eq!(r.field_ids, vec!["f_key".to_string()]);
            assert_eq!(r.purpose, RevealPurpose::Display);
        }
        _ => unreachable!(),
    }
    let o = a.pw(&["get", "个人/OpenAI/密钥", "--reveal", "--json"]);
    ok(&o);
    assert_eq!(json_of(&o)["value"], OPENAI_KEY);
}

#[test]
fn get_errors() {
    let a = FakeAgent::start();
    let o = a.pw(&["get", "pw://个人/不存在/密码", "--reveal"]);
    assert_eq!(o.status.code(), Some(1));
    let o = a.pw(&["get", "pw://只有两段/x", "--reveal"]);
    assert_eq!(o.status.code(), Some(1));
    // --copy 会动真实剪贴板，这里不测成功路径（剪贴板本身在 pw-agent 里有忽略的手动测试）
    // --reveal 和 --copy 互斥
    let o = a.pw(&["get", "个人/OpenAI/密钥", "--copy", "--reveal"]);
    assert_eq!(o.status.code(), Some(2));
}

#[test]
fn unlock_lock_and_passwd_from_stdin() {
    let a = FakeAgent::start();
    let o = a.pw(&["lock"]);
    ok(&o);
    assert!(a.state.lock().unwrap().locked);
    // 锁定时其他命令报 locked（非终端不会提示输入）
    let o = a.pw(&["ls"]);
    assert_eq!(o.status.code(), Some(5));
    assert!(stderr(&o).contains("pw unlock"));
    // 错密码
    let o = a.pw_with(&["unlock", "--password-stdin"], Some("wrong\n"), None);
    assert_eq!(o.status.code(), Some(1));
    // 对的
    let o = a.pw_with(
        &["unlock", "--password-stdin"],
        Some(&format!("{MASTER}\n")),
        None,
    );
    ok(&o);
    assert!(!a.state.lock().unwrap().locked);
    // 不是终端且没 --password-stdin：报错，提示用 --password-stdin
    let o = a.pw(&["unlock"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(stderr(&o).contains("--password-stdin"));
    // 改主密码：两行（当前、新）
    let o = a.pw_with(
        &["passwd", "--password-stdin"],
        Some(&format!("{MASTER}\nnew-fake-master\n")),
        None,
    );
    ok(&o);
    let reqs = a.find(|r| matches!(r, Request::ChangePassword(_)));
    match &reqs[0] {
        Request::ChangePassword(c) => assert_eq!(c.new_password.expose(), "new-fake-master"),
        _ => unreachable!(),
    }
    // 主密码不在任何输出里
    assert!(!stdout(&o).contains(MASTER) && !stderr(&o).contains(MASTER));
    // 命令行参数传主密码：没有这个参数
    let o = a.pw(&["unlock", "--password", MASTER]);
    assert_eq!(o.status.code(), Some(2));
}

#[test]
fn add_sends_draft() {
    let a = FakeAgent::start();
    let o = a.pw(&[
        "add",
        "新服务",
        "--group",
        "公司",
        "--template",
        "login",
        "--url",
        "https://x.example.invalid",
        "--set",
        "用户名=alice",
        "--set",
        "备注项=hello",
        "--generate",
        "密码",
        "--tag",
        "t1",
        "--sensitivity",
        "high",
        "--json",
    ]);
    ok(&o);
    assert_eq!(json_of(&o)["item_id"], iid(99).to_string());
    let reqs = a.find(|r| matches!(r, Request::CreateItem(_)));
    let Request::CreateItem(c) = &reqs[0] else {
        unreachable!()
    };
    assert_eq!(c.group_id, gid(2));
    assert_eq!(c.item.template, "login");
    assert_eq!(c.item.title, "新服务");
    assert_eq!(c.item.urls, vec!["https://x.example.invalid"]);
    assert_eq!(c.item.sensitivity, Some(Sensitivity::High));
    assert!(!c.item.ai_readable);
    let f = |l: &str| c.item.fields.iter().find(|f| f.label == l).unwrap();
    assert_eq!(f("用户名").value.expose(), "alice");
    assert_eq!(f("密码").value.expose(), GEN_PW);
    assert_eq!(f("密码").kind, FieldKind::Password);
    assert_eq!(f("备注项").kind, FieldKind::Text);
    assert!(f("网址").value.is_empty());
    // 生成的密码不回显
    assert!(!stdout(&o).contains(GEN_PW));

    // 多个分组又没写 --group
    let o = a.pw(&["add", "x"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(stderr(&o).contains("--group"));
    // 不存在的模板
    let o = a.pw(&["add", "x", "-g", "个人", "-t", "nope"]);
    assert_eq!(o.status.code(), Some(2));
    // 用 --set 写机密字段会提醒
    let o = a.pw(&["add", "x", "-g", "个人", "--set", "密码=abc"]);
    ok(&o);
    assert!(stderr(&o).contains("--secret"));
    // --secret 在非终端下读不到
    let o = a.pw(&["add", "x", "-g", "个人", "--secret", "密码"]);
    assert_eq!(o.status.code(), Some(2));
}

#[test]
fn edit_builds_patch() {
    let a = FakeAgent::start();
    let o = a.pw(&[
        "edit",
        "GitHub",
        "--title",
        "GitHub 新",
        "--set",
        "用户名=bob",
        "--set",
        "新字段=v",
        "--generate",
        "密码",
        "--remove-field",
        "一次性验证码",
        "--move-to",
        "公司",
        "--ai-readable",
        "true",
    ]);
    ok(&o);
    let reqs = a.find(|r| matches!(r, Request::UpdateItem(_)));
    let Request::UpdateItem(u) = &reqs[0] else {
        unreachable!()
    };
    assert_eq!(u.item_id, iid(1));
    assert_eq!(u.base_version, Some(3));
    assert_eq!(u.move_to_group, Some(gid(2)));
    assert_eq!(u.patch.title.as_deref(), Some("GitHub 新"));
    assert_eq!(u.patch.ai_readable, Some(true));
    assert!(u.patch.fields.contains(&FieldChange::Set {
        id: "f_user".into(),
        label: None,
        kind: None,
        value: Some("bob".into())
    }));
    assert!(u.patch.fields.iter().any(
        |c| matches!(c, FieldChange::Add { label, value, .. } if label == "新字段" && value.expose() == "v")
    ));
    assert!(u.patch.fields.iter().any(
        |c| matches!(c, FieldChange::Set { id, value: Some(v), .. } if id == "f_pass" && v.expose() == GEN_PW)
    ));
    assert!(u.patch.fields.contains(&FieldChange::Remove {
        id: "f_totp".into()
    }));
    // 没东西可改
    let o = a.pw(&["edit", "GitHub"]);
    assert_eq!(o.status.code(), Some(2));
    // 删不存在的字段
    let o = a.pw(&["edit", "GitHub", "--remove-field", "无"]);
    assert_eq!(o.status.code(), Some(2));
}

#[test]
fn rm_history_restore() {
    let a = FakeAgent::start();
    let o = a.pw(&["rm", "GitHub"]);
    ok(&o);
    assert_eq!(
        a.find(|r| matches!(r, Request::TrashItem(i) if i.item_id == iid(1)))
            .len(),
        1
    );
    // 彻底删除：非终端必须 --yes
    let o = a.pw(&["rm", "旧条目", "--purge"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(a.find(|r| matches!(r, Request::PurgeItem(_))).is_empty());
    let o = a.pw(&["rm", "旧条目", "--purge", "--yes"]);
    ok(&o);
    assert_eq!(
        a.find(|r| matches!(r, Request::PurgeItem(i) if i.item_id == iid(4)))
            .len(),
        1
    );
    // 不在回收站的不能彻底删除
    let o = a.pw(&["rm", &iid(1).to_string(), "--purge", "--yes"]);
    assert_eq!(o.status.code(), Some(2));

    let o = a.pw(&["history", "GitHub"]);
    ok(&o);
    assert!(stdout(&o).contains("v2"));
    assert!(stdout(&o).contains("GitHub 旧名"));
    let o = a.pw(&["history", "GitHub", "--json"]);
    ok(&o);
    assert_eq!(json_of(&o)["versions"].as_array().unwrap().len(), 2);

    let o = a.pw(&["restore", "旧条目"]);
    ok(&o);
    let o = a.pw(&["restore", "GitHub", "--version", "1"]);
    ok(&o);
    assert_eq!(
        a.find(
            |r| matches!(r, Request::RestoreItem(x) if x.version == Some(1) && x.item_id == iid(1))
        )
        .len(),
        1
    );
}

#[test]
fn totp_and_gen() {
    let a = FakeAgent::start();
    // 非终端、非 AI 可读：拒绝
    let o = a.pw(&["totp", "GitHub"]);
    assert_eq!(o.status.code(), Some(3));
    assert!(!stdout(&o).contains(TOTP_CODE));
    assert!(a.find(|r| matches!(r, Request::Totp(_))).is_empty());
    // AI 可读条目可以
    let o = a.pw(&["totp", "OpenAI", "--json"]);
    ok(&o);
    assert_eq!(json_of(&o)["code"], TOTP_CODE);
    let o = a.pw(&["totp", "pw://个人/OpenAI/密钥"]);
    ok(&o);
    assert!(stdout(&o).contains(TOTP_CODE));

    let o = a.pw(&["gen", "--length", "32", "--no-symbols"]);
    ok(&o);
    assert_eq!(stdout(&o).trim(), GEN_PW);
    let reqs = a.find(|r| matches!(r, Request::GeneratePassword(_)));
    let Request::GeneratePassword(p) = &reqs[0] else {
        unreachable!()
    };
    assert_eq!(p.length, 32);
    assert!(!p.symbols && p.digits && p.uppercase && p.lowercase);
}

fn run_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join(".pw.toml"),
        "[env]\nDATABASE_URL = \"pw://公司/测试库/密码\"\nPLAIN = \"plain-value\"\n",
    )
    .unwrap();
    dir
}

#[test]
fn run_masks_output_and_passes_exit_code() {
    let a = FakeAgent::start();
    let dir = run_dir();
    let sub = dir.path().join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    let mut args = vec!["run".to_string(), "--".to_string()];
    args.extend(child_argv("child_helper"));
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let o = a
        .command(&args)
        .current_dir(&sub)
        .env("PW_TEST_CHILD", "print")
        .env("OPENAI_API_KEY", "pw://个人/OpenAI/密钥")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    let err = stderr(&o);
    // 退出码透传
    assert_eq!(o.status.code(), Some(7), "stdout：{out}\nstderr：{err}");
    // 两个密钥都被遮住（其中一个被拆在两次写入之间）
    assert!(
        out.contains("BEGIN db=*** key=*** plain=plain-value"),
        "{out}"
    );
    assert!(err.contains("ERR key=***"), "{err}");
    assert_no_secrets(&out);
    assert_no_secrets(&err);
    // 二进制输出原样通过
    assert!(o.stdout.windows(3).any(|w| w == [0u8, 0xff, 0xfe]));
    // 一次 resolve_refs 取完，用途 inject
    let reqs = a.find(|r| matches!(r, Request::ResolveRefs(_)));
    assert_eq!(reqs.len(), 1);
    let Request::ResolveRefs(r) = &reqs[0] else {
        unreachable!()
    };
    assert_eq!(r.purpose, RevealPurpose::Inject);
    assert_eq!(r.refs.len(), 2);
}

#[test]
fn run_reports_bad_reference() {
    let a = FakeAgent::start();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join(".pw.toml"),
        "[env]\nX = \"pw://个人/没有/密码\"\n",
    )
    .unwrap();
    let o = a.pw_with(&["run", "--", "does-not-matter"], None, Some(dir.path()));
    assert_eq!(o.status.code(), Some(1));
    // 坏的 .pw.toml
    std::fs::write(dir.path().join(".pw.toml"), "[env]\nX = 1\n").unwrap();
    let o = a.pw_with(&["run", "--", "x"], None, Some(dir.path()));
    assert_eq!(o.status.code(), Some(1));
    assert!(stderr(&o).contains(".pw.toml"));
}

fn git(dir: &std::path::Path, args: &[&str]) -> bool {
    std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// 含密钥的文件在 Linux 上必须是 0600（不依赖 umask）；Windows 上不检查。
fn assert_private(path: &std::path::Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let m = std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(m, 0o600, "{} 的权限是 {m:o}", path.display());
    }
    #[cfg(not(unix))]
    assert!(path.exists());
}

/// 预先放一个权限很宽的旧文件，验证写出后被收紧。
fn loose_file(path: &std::path::Path) {
    std::fs::write(path, b"old content").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o666)).unwrap();
    }
}

#[test]
fn env_requires_git_ignore() {
    let a = FakeAgent::start();
    let dir = run_dir();
    // 不在 git 仓库里：要 --force
    let o = a.pw_with(&["env", "--out", ".env"], None, Some(dir.path()));
    assert_eq!(o.status.code(), Some(3), "{}", stderr(&o));
    assert!(stderr(&o).contains("--force"));
    assert!(!dir.path().join(".env").exists());
    let o = a.pw_with(&["env", "--out", ".env", "--force"], None, Some(dir.path()));
    ok(&o);
    let text = std::fs::read_to_string(dir.path().join(".env")).unwrap();
    assert!(text.contains(&format!("DATABASE_URL=\"{DB_PASS}\"")));
    assert!(text.contains("PLAIN=\"plain-value\""));
    assert!(stderr(&o).contains("明文"));
    assert_no_secrets(&stdout(&o));
    assert_private(&dir.path().join(".env"));

    if !git(dir.path(), &["init", "-q"]) {
        eprintln!("没有 git，跳过 git 部分");
        return;
    }
    // 在仓库里但没被忽略：拒绝（--force 也不行）
    let o = a.pw_with(
        &["env", "--out", "local.env", "--force"],
        None,
        Some(dir.path()),
    );
    assert_eq!(o.status.code(), Some(3));
    assert!(stderr(&o).contains(".gitignore"));
    assert!(!dir.path().join("local.env").exists());
    // 被忽略：可以
    std::fs::write(dir.path().join(".gitignore"), "local.env\n").unwrap();
    loose_file(&dir.path().join("local.env"));
    let o = a.pw_with(&["env", "--out", "local.env"], None, Some(dir.path()));
    ok(&o);
    assert_private(&dir.path().join("local.env"));
    let text = std::fs::read_to_string(dir.path().join("local.env")).unwrap();
    assert!(!text.contains("old content"));
}

#[test]
fn import_prints_report_and_reminder() {
    let a = FakeAgent::start();
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("fake.1pux");
    std::fs::write(&f, b"PK fake").unwrap();
    let o = a.pw(&["import", f.to_str().unwrap()]);
    ok(&o);
    assert!(stdout(&o).contains("共 12 个条目"));
    assert!(stdout(&o).contains("个人：12"));
    assert!(stdout(&o).contains("假信用卡"));
    assert!(stderr(&o).contains("请立即删除"));
    let reqs = a.find(|r| matches!(r, Request::Import1pux(_)));
    let Request::Import1pux(r) = &reqs[0] else {
        unreachable!()
    };
    assert!(std::path::Path::new(&r.path).is_absolute());
    let o = a.pw(&["import", "nope.1pux"]);
    assert_eq!(o.status.code(), Some(2));
    let o = a.pw(&["--json", "import", f.to_str().unwrap()]);
    ok(&o);
    assert_eq!(json_of(&o)["converted_to_note"], 3);
}

#[test]
fn emergency_kit_writes_file_not_stdout() {
    let a = FakeAgent::start();
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("kit.html");
    let o = a.pw(&["emergency-kit", "--out", f.to_str().unwrap()]);
    ok(&o);
    assert_private(&f);
    // 覆盖一个权限很宽的旧文件：也收紧成 0600
    loose_file(&f);
    let o = a.pw(&["emergency-kit", "--out", f.to_str().unwrap()]);
    ok(&o);
    assert_private(&f);
    assert!(!stdout(&o).contains(SECRET_KEY));
    let html = std::fs::read_to_string(&f).unwrap();
    assert!(html.contains(SECRET_KEY));
    assert!(html.contains("本地模式"));
    assert!(html.contains("主密码"));
}

#[test]
fn init_and_join() {
    let a = FakeAgent::with_state({
        let mut s = State::sample();
        s.initialized = false;
        s
    });
    let o = a.pw_with(
        &["init", "--password-stdin", "--json"],
        Some("fake-new-master\n"),
        None,
    );
    ok(&o);
    let v = json_of(&o);
    assert_eq!(v["mode"], "local");
    // stdout 不是终端：不输出额外密钥
    assert!(v.get("secret_key").is_none());
    assert!(!stdout(&o).contains(SECRET_KEY));
    assert!(stderr(&o).contains("pw emergency-kit"));
    let reqs = a.find(|r| matches!(r, Request::Init(_)));
    let Request::Init(i) = &reqs[0] else {
        unreachable!()
    };
    assert_eq!(i.password.expose(), "fake-new-master");
    assert!(i.server.is_none());
    // 同步模式
    a.state.lock().unwrap().initialized = false;
    let o = a.pw_with(
        &[
            "init",
            "--server",
            "https://vault.example.invalid",
            "--setup-code",
            "SETUP-1",
            "--password-stdin",
        ],
        Some("pw2\n"),
        None,
    );
    ok(&o);
    assert!(stdout(&o).contains("同步模式"));

    let o = a.pw_with(
        &[
            "join",
            "--server",
            "https://vault.example.invalid",
            "--password-stdin",
        ],
        Some(&format!("{SECRET_KEY}\n{MASTER}\n")),
        None,
    );
    ok(&o);
    assert!(stdout(&o).contains("123456"));
    assert!(stdout(&o).contains("已批准"));
    assert!(a.state.lock().unwrap().join_polls >= 1);
    let reqs = a.find(|r| matches!(r, Request::Join(_)));
    let Request::Join(j) = &reqs[0] else {
        unreachable!()
    };
    assert_eq!(j.secret_key.expose(), SECRET_KEY);
}

#[test]
fn admin_commands() {
    let a = FakeAgent::start();
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("b.1e9pw");
    for args in [
        vec!["export", "--out", out.to_str().unwrap()],
        vec!["device", "ls"],
        vec!["device", "approve", "123456"],
        vec!["device", "revoke", &iid(5).to_string()],
        vec!["log", "--limit", "5", "--item", "GitHub"],
        vec!["log", "--since", "2026-12-01T00:00:00Z"],
        vec!["template", "ls"],
        vec!["group", "ls"],
        vec!["group", "add", "新组", "--sensitivity", "high"],
        vec!["group", "edit", "个人", "--name", "私人"],
        vec![
            "server",
            "connect",
            "https://vault.example.invalid",
            "--setup-code",
            "S1",
        ],
        vec!["server", "disconnect", "--yes"],
        vec!["backup", "now"],
        vec!["backup", "ls"],
        vec!["backup", "config", "--keep", "10", "--disable"],
        vec!["backup", "restore", out.to_str().unwrap()],
        vec!["sync"],
        vec![
            "attach",
            "save",
            "GitHub",
            "合同.pdf",
            "--out",
            out.to_str().unwrap(),
        ],
        vec!["attach", "add", "GitHub", out.to_str().unwrap()],
    ] {
        eprintln!("运行 {args:?}");
        let o = a.pw(&args);
        ok(&o);
        // --json 也能用
        let mut j = vec!["--json"];
        j.extend(args.iter().copied());
        let o = a.pw(&j);
        ok(&o);
        let _ = json_of(&o);
    }
    assert!(!a
        .find(|r| matches!(r, Request::RevokeDevice(d) if d.device_id == iid(5)))
        .is_empty());
    assert!(!a.find(|r| matches!(r, Request::BackupConfig(c) if c.keep == Some(10) && c.enabled == Some(false))).is_empty());
    assert!(!a
        .find(
            |r| matches!(r, Request::CreateGroup(c) if c.default_sensitivity == Sensitivity::High)
        )
        .is_empty());
    assert!(!a.find(|r| matches!(r, Request::UpdateGroup(u) if u.group_id == gid(1) && u.name.as_deref() == Some("私人")))
        .is_empty());
    assert!(!a.find(|r| matches!(r, Request::SaveAttachment(s) if s.blob_id == pw_core::uuid::Uuid::from_u128(77)))
        .is_empty());
    // 本机已初始化时恢复不要密码
    assert!(a
        .find(|r| matches!(r, Request::BackupRestore(b) if b.password.is_some()))
        .is_empty());
    // 非终端下断开要 --yes
    let o = a.pw(&["server", "disconnect"]);
    assert_eq!(o.status.code(), Some(2));
    let o = a.pw(&["backup", "config", "--keep", "0"]);
    assert_eq!(o.status.code(), Some(2));
    let o = a.pw(&["device", "revoke", "not-a-uuid"]);
    assert_eq!(o.status.code(), Some(2));
}

#[test]
fn backup_restore_on_fresh_device_asks_for_password_and_key() {
    let a = FakeAgent::with_state({
        let mut s = State::sample();
        s.initialized = false;
        s
    });
    let o = a.pw_with(
        &["backup", "restore", "b.1e9pw", "--password-stdin"],
        Some(&format!("{MASTER}\n{SECRET_KEY}\n")),
        None,
    );
    ok(&o);
    let reqs = a.find(|r| matches!(r, Request::BackupRestore(_)));
    let Request::BackupRestore(b) = &reqs[0] else {
        unreachable!()
    };
    assert_eq!(b.password.as_ref().unwrap().expose(), MASTER);
    assert_eq!(b.secret_key.as_ref().unwrap().expose(), SECRET_KEY);
}

#[test]
fn json_errors_and_usage() {
    let a = FakeAgent::start();
    let o = a.pw(&["--json", "show", "不存在"]);
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(json_of(&o)["error"]["code"], "not_found");
    let o = a.pw(&["nonsense"]);
    assert_eq!(o.status.code(), Some(2));
    let o = a.pw(&["--help"]);
    ok(&o);
}

#[test]
fn private_writes_resist_links_and_do_not_create_directories() {
    let a = FakeAgent::start();
    let dir = run_dir();
    let root = dir.path();
    let target = root.join("ordinary");
    std::fs::write(&target, "original").unwrap();
    std::fs::hard_link(&target, root.join(".env")).unwrap();
    let _ = a.pw_with(&["env", "--out", ".env", "--force"], None, Some(root));
    assert!(std::fs::read(&target).unwrap() == b"original");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&target, root.join("kit")).unwrap();
        let _ = a.pw_with(&["emergency-kit", "--out", "kit"], None, Some(root));
        assert!(std::fs::read(&target).unwrap() == b"original");
    }
    let o = a.pw_with(
        &["env", "--out", "missing/.env", "--force"],
        None,
        Some(root),
    );
    assert!(!o.status.success() && !root.join("missing").exists());
}

#[test]
fn git_errors_inside_repo_do_not_enable_force() {
    let a = FakeAgent::start();
    let dir = run_dir();
    let root = dir.path();
    std::fs::write(root.join(".git"), "gitdir: missing").unwrap();
    let o = a.pw_with(&["env", "--out", ".env", "--force"], None, Some(root));
    assert_eq!(o.status.code(), Some(3));
    assert!(!root.join(".env").exists());
}

#[test]
fn malformed_set_is_not_echoed() {
    let a = FakeAgent::start();
    let o = a.pw(&["edit", "GitHub", "--set", GH_PASS, "--json"]);
    assert_eq!(o.status.code(), Some(2));
    assert_no_secrets(&stdout(&o));
    assert_no_secrets(&stderr(&o));
}

#[test]
fn positional_master_is_rejected_without_echo() {
    let a = FakeAgent::start();
    let o = a.pw(&["unlock", MASTER]);
    assert_eq!(o.status.code(), Some(2));
    assert!(!stdout(&o).contains(MASTER) && !stderr(&o).contains(MASTER));
}

#[test]
fn env_project_wins_and_bad_keys_are_rejected() {
    let a = FakeAgent::start();
    let dir = run_dir();
    let run = || {
        a.command(&["env", "--out", "config.env", "--force"])
            .current_dir(dir.path())
            .env("DATABASE_URL", "pw://个人/OpenAI/密钥")
            .env("FROM_PARENT", "pw://个人/GitHub/密码")
            .output()
            .unwrap()
    };
    ok(&run());
    let text = std::fs::read_to_string(dir.path().join("config.env")).unwrap();
    assert!(text.contains(DB_PASS) && text.contains(GH_PASS) && !text.contains(OPENAI_KEY));
    std::fs::write(dir.path().join(".pw.toml"), "[env]\n'A=B' = 'x'\n").unwrap();
    assert!(!run().status.success());
}

#[cfg(unix)]
#[test]
fn non_utf8_environment_does_not_panic() {
    use std::os::unix::ffi::OsStrExt;
    let a = FakeAgent::start();
    let dir = run_dir();
    let o = a
        .command(&["run", "--", "/bin/true"])
        .current_dir(dir.path())
        .env("PW_TEST_INVALID", std::ffi::OsStr::from_bytes(b"\xff"))
        .output()
        .unwrap();
    ok(&o);
}

#[test]
fn revocation_during_read_suppresses_output() {
    for args in [
        vec!["get", "个人/OpenAI/密钥", "--reveal"],
        vec!["totp", "个人/OpenAI/密钥"],
    ] {
        let a = FakeAgent::start();
        a.state.lock().unwrap().revoke_on_read = true;
        let o = a.pw(&args);
        assert_eq!(o.status.code(), Some(3));
        assert_no_secrets(&stdout(&o));
        assert!(!stdout(&o).contains(TOTP_CODE));
    }
}

#[cfg(unix)]
#[test]
fn env_does_not_follow_ignored_symlinks() {
    let a = FakeAgent::start();
    let dir = run_dir();
    let root = dir.path();
    assert!(git(root, &["init", "-q"]));
    std::fs::write(root.join(".gitignore"), ".env\n").unwrap();
    let target = root.join("tracked");
    std::fs::write(&target, "old").unwrap();
    assert!(git(root, &["add", "tracked"]));
    std::os::unix::fs::symlink(&target, root.join(".env")).unwrap();
    let o = a.pw_with(&["env", "--out", ".env", "--force"], None, Some(root));
    assert!(!o.status.success());
    assert!(std::fs::read(&target).unwrap() == b"old");
}

#[test]
fn sensitive_arguments_are_redacted_in_debug() {
    let field: pw_cli::mcp::FieldArg =
        serde_json::from_value(serde_json::json!({"label":"name","value":GH_PASS})).unwrap();
    assert_no_secrets(&format!("{field:?}"));
    let args = pw_cli::cli::Command::Init {
        server: None,
        setup_code: Some(GH_PASS.into()),
        device_name: None,
        pw: Default::default(),
    };
    assert_no_secrets(&format!("{args:?}"));
}

#[test]
fn share_cli_lists_safe_progress_and_refuses_link_in_pipe() {
    let a = FakeAgent::start();
    let o = a.pw(&["share", "ls", "--json"]);
    ok(&o);
    assert!(json_of(&o)["groups"].is_array());
    let o = a.pw(&["share", "joins", "--json"]);
    ok(&o);
    assert!(json_of(&o)["joins"][0].get("code").is_none());
    let o = a.pw(&["share", "invite", "个人", "--name", "甲"]);
    assert_eq!(o.status.code(), Some(3));
    let o = a.pw(&["share", "join", "secret-argument-for-test", "bad-argument"]);
    assert!(!stderr(&o).contains("secret-argument-for-test"));
}
