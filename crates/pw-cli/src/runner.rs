//! `pw run` / `pw env` / MCP `run` 共用：找 `.pw.toml`、收集引用、批量取值、带遮盖地执行命令。

use crate::error::{CliError, Result};
use crate::expect;
use crate::lookup::Requester;
use crate::mask::Masker;
use process_wrap::tokio::{ChildWrapper, CommandWrap, KillOnDrop};
use pw_core::model::SecretString;
use pw_proto::local::{
    Channel, Denied, DeniedReason, Request, ResolveRefsRequest, Response, RevealPurpose,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

/// 项目配置文件名。
pub const PW_TOML: &str = ".pw.toml";

/// 从 `start` 往上找 `.pw.toml`。
pub fn find_pw_toml(start: &Path) -> Option<PathBuf> {
    let mut dir = Some(start);
    while let Some(d) = dir {
        let p = d.join(PW_TOML);
        if p.is_file() {
            return Some(p);
        }
        dir = d.parent();
    }
    None
}

/// 读 `.pw.toml` 的 `[env]`（值必须是字符串）。
pub fn load_pw_toml(path: &Path) -> Result<Vec<(String, String)>> {
    let text = std::fs::read_to_string(path)?;
    parse_pw_toml(&text).map_err(|e| CliError::Other(format!("{} 格式不对：{e}", path.display())))
}

/// 解析 `.pw.toml` 文本。
pub fn parse_pw_toml(text: &str) -> std::result::Result<Vec<(String, String)>, String> {
    let v: toml::Table = text
        .parse()
        .map_err(|e: toml::de::Error| e.message().to_string())?;
    let mut out = Vec::new();
    if let Some(env) = v.get("env") {
        let env = env.as_table().ok_or("[env] 应该是一个表")?;
        for (k, val) in env {
            let s = val
                .as_str()
                .ok_or_else(|| format!("[env] 里的 {k} 应该是字符串"))?;
            out.push((k.clone(), s.to_string()));
        }
    }
    Ok(out)
}

/// 要注入的环境变量：名字 → 引用（或 `.pw.toml` 里直接写的普通值）。
#[derive(Default, Clone)]
pub struct EnvPlan {
    /// 名字 → 值或引用（后来的覆盖先来的）
    pub vars: BTreeMap<String, String>,
    /// 用到的 `.pw.toml`
    pub source: Option<PathBuf>,
}

impl EnvPlan {
    /// 所有不同的引用。
    pub fn refs(&self) -> Vec<String> {
        let mut refs: Vec<String> = self
            .vars
            .values()
            .filter(|v| pw_core::reference::is_reference(v))
            .cloned()
            .collect();
        refs.sort();
        refs.dedup();
        refs
    }
}

/// 环境可能含非 UTF-8 的其他变量，不能让 std::env::vars 在这里 panic。
pub(crate) fn environment() -> impl Iterator<Item = (String, String)> {
    std::env::vars_os()
        .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
}

/// 收集：先 `.pw.toml` 的 `[env]`，再当前环境里值是 `pw://` 的变量（同名时 `.pw.toml` 优先）。
pub fn plan_env(
    cwd: &Path,
    environment: impl IntoIterator<Item = (String, String)>,
    use_environment: bool,
) -> Result<EnvPlan> {
    let mut plan = EnvPlan::default();
    if let Some(p) = find_pw_toml(cwd) {
        for (k, v) in load_pw_toml(&p)? {
            plan.vars.insert(k, v);
        }
        plan.source = Some(p);
    }
    if use_environment {
        for (k, v) in environment {
            if pw_core::reference::is_reference(&v) {
                #[cfg(windows)]
                if plan.vars.keys().any(|name| name.eq_ignore_ascii_case(&k)) {
                    continue;
                }
                plan.vars.entry(k).or_insert(v);
            }
        }
    }
    Ok(plan)
}

/// 解析好的环境变量（值是明文）。
pub struct ResolvedEnv {
    /// 名字 → 值
    pub vars: Vec<(String, SecretString)>,
    /// 取到的明文（用来遮盖）
    pub secrets: Vec<SecretString>,
}

impl std::fmt::Debug for ResolvedEnv {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names: Vec<_> = self.vars.iter().map(|(k, _)| k).collect();
        f.debug_struct("ResolvedEnv").field("vars", &names).finish()
    }
}

impl ResolvedEnv {
    /// 遮盖器。
    pub fn masker(&self) -> Masker {
        Masker::new(self.secrets.iter().map(|s| s.expose()))
    }
}

/// 用 `resolve_refs` 一次取完所有引用的值（高敏感的合并成一次确认）。
///
/// 没有引用时也先问一次 agent：入口在桌面程序里被关掉就不执行（`channel` 是调用方自己的渠道）。
pub async fn resolve_env<R: Requester>(
    r: &R,
    plan: &EnvPlan,
    purpose: RevealPurpose,
    channel: Channel,
) -> Result<ResolvedEnv> {
    if plan
        .vars
        .keys()
        .any(|k| k.is_empty() || k.contains(['=', '\0', '\r', '\n']))
    {
        return Err(CliError::Usage("环境变量名无效".into()));
    }
    let refs = plan.refs();
    let mut values: BTreeMap<String, SecretString> = BTreeMap::new();
    if refs.is_empty() {
        let st = expect!(r.call(Request::Status).await?, Response::Status)?;
        if !st.channels.allows(channel) {
            let what = if channel == Channel::Mcp {
                "MCP"
            } else {
                "命令行"
            };
            return Err(CliError::Denied(Denied {
                reason: DeniedReason::ChannelDisabled,
                message: format!(
                    "{what}已在 1e9-PassWord 桌面程序里关闭；要用请在桌面程序「设置 → 本机接入」里打开（AI 智能体请告诉用户，不要绕过）"
                ),
            }));
        }
    } else {
        let resolved = expect!(
            r.call(Request::ResolveRefs(ResolveRefsRequest {
                refs: refs.clone(),
                purpose,
            }))
            .await?,
            Response::Resolved
        )?;
        for v in resolved.values {
            values.insert(v.reference, v.value);
        }
        for want in &refs {
            if !values.contains_key(want) {
                return Err(CliError::Other(format!("agent 没有返回引用 {want} 的值")));
            }
        }
    }
    let mut vars = Vec::new();
    let mut secrets = Vec::new();
    for (k, v) in &plan.vars {
        if pw_core::reference::is_reference(v) {
            let val = values[v].clone();
            secrets.push(val.clone());
            vars.push((k.clone(), val));
        } else {
            vars.push((k.clone(), SecretString::new(v.clone())));
        }
    }
    Ok(ResolvedEnv { vars, secrets })
}

// ---------------------------------------------------------------------------
// 执行
// ---------------------------------------------------------------------------

/// 子进程输出去哪。
#[derive(Debug, Clone, Copy)]
pub enum OutputMode {
    /// 实时转发到本进程的 stdout / stderr（`pw run`）
    Forward,
    /// 收集起来，每路最多这么多字节（MCP `run`）
    Capture(usize),
}

/// 执行结果。
#[derive(Default)]
pub struct RunOutcome {
    /// 退出码（被超时杀掉时为空）
    pub exit_code: Option<i32>,
    /// 是否超时被杀
    pub timed_out: bool,
    /// 收集到的 stdout（已遮盖）
    pub stdout: Vec<u8>,
    /// 收集到的 stderr（已遮盖）
    pub stderr: Vec<u8>,
    /// 收集时是否截断了
    pub truncated: bool,
}

/// 执行参数。
pub struct RunSpec<'a> {
    /// 命令和参数
    pub argv: &'a [String],
    /// 工作目录
    pub cwd: Option<&'a Path>,
    /// 额外环境变量
    pub env: &'a [(String, SecretString)],
    /// 遮盖用的值
    pub secrets: &'a [SecretString],
    /// 输出方式
    pub output: OutputMode,
    /// 超时
    pub timeout: Option<Duration>,
    /// 子进程 stdin 是否继承（MCP 下必须是 false：stdin 是协议通道）
    pub inherit_stdin: bool,
}

/// Windows 上按 PATHEXT 找 `npm` → `npm.cmd` 之类（std 只会补 `.exe`）。
#[cfg(windows)]
fn resolve_program(name: &str) -> PathBuf {
    let p = Path::new(name);
    if p.extension().is_some() || p.components().count() > 1 {
        return p.to_path_buf();
    }
    let exts = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            for ext in exts.split(';').filter(|e| !e.is_empty()) {
                let cand = dir.join(format!("{name}{}", ext.to_ascii_lowercase()));
                if cand.is_file() {
                    return cand;
                }
            }
        }
    }
    p.to_path_buf()
}

#[cfg(not(windows))]
fn resolve_program(name: &str) -> PathBuf {
    PathBuf::from(name)
}

async fn pump<R: AsyncRead + Unpin>(
    mut src: R,
    mut masker: Masker,
    to_stderr: bool,
    mode: OutputMode,
) -> std::io::Result<(Vec<u8>, bool)> {
    let mut buf = zeroize::Zeroizing::new(vec![0u8; 8192]);
    let mut collected = Vec::new();
    let mut truncated = false;
    let emit = |data: Vec<u8>, collected: &mut Vec<u8>, truncated: &mut bool| -> Option<Vec<u8>> {
        match mode {
            OutputMode::Forward => Some(data),
            OutputMode::Capture(limit) => {
                let room = limit.saturating_sub(collected.len());
                if data.len() > room {
                    *truncated = true;
                }
                collected.extend_from_slice(&data[..data.len().min(room)]);
                None
            }
        }
    };
    loop {
        let n = src.read(&mut buf).await?;
        let out = if n == 0 {
            masker.finish()
        } else {
            masker.push(&buf[..n])
        };
        if let Some(data) = emit(out, &mut collected, &mut truncated) {
            if !data.is_empty() {
                if to_stderr {
                    let mut e = tokio::io::stderr();
                    e.write_all(&data).await?;
                    e.flush().await?;
                } else {
                    let mut o = tokio::io::stdout();
                    o.write_all(&data).await?;
                    o.flush().await?;
                }
            }
        }
        if n == 0 {
            break;
        }
    }
    Ok((collected, truncated))
}

#[cfg(unix)]
fn exit_code_of(status: std::process::ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(0))
}

#[cfg(not(unix))]
fn exit_code_of(status: std::process::ExitStatus) -> i32 {
    status.code().unwrap_or(1)
}

/// 执行命令：注入环境变量，输出遮盖，退出码透传；`Forward` 模式下 Ctrl+C 转给子进程。
pub async fn run_masked(spec: RunSpec<'_>) -> Result<RunOutcome> {
    run_masked_until(spec, CancellationToken::new()).await
}

pub(crate) async fn run_masked_until(
    spec: RunSpec<'_>,
    stop: CancellationToken,
) -> Result<RunOutcome> {
    let (prog, args) = spec
        .argv
        .split_first()
        .ok_or_else(|| CliError::Usage("缺少要执行的命令".into()))?;
    let mut cmd = tokio::process::Command::new(resolve_program(prog));
    cmd.args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(if spec.inherit_stdin {
            Stdio::inherit()
        } else {
            Stdio::null()
        });
    if let Some(cwd) = spec.cwd {
        cmd.current_dir(cwd);
    }
    for (k, v) in spec.env {
        cmd.env(k, v.expose());
    }
    let mut cmd = CommandWrap::from(cmd);
    cmd.wrap(KillOnDrop);
    if spec.timeout.is_some() {
        #[cfg(unix)]
        cmd.wrap(process_wrap::tokio::ProcessGroup::leader());
        #[cfg(windows)]
        cmd.wrap(process_wrap::tokio::JobObject);
    }
    if stop.is_cancelled() {
        return Err(CliError::Other("MCP 已关闭".into()));
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| CliError::Other(format!("无法启动 {prog}：{e}")))?;
    drop(cmd);
    let stdout = child.stdout().take().expect("piped");
    let stderr = child.stderr().take().expect("piped");
    let mk = || Masker::new(spec.secrets.iter().map(|s| s.expose()));
    let out = pump(stdout, mk(), false, spec.output);
    let err = pump(stderr, mk(), true, spec.output);
    let forward = matches!(spec.output, OutputMode::Forward);
    let wait = async {
        if !forward {
            return child.wait().await;
        }
        #[cfg(unix)]
        let mut sigterm =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        loop {
            #[cfg(unix)]
            let term = sigterm.recv();
            #[cfg(not(unix))]
            let term = std::future::pending::<Option<()>>();
            tokio::select! {
                st = child.wait() => return st,
                r = tokio::signal::ctrl_c() => {
                    r?;
                    forward_interrupt(child.as_ref(), libc_sigint());
                }
                _ = term => forward_interrupt(child.as_ref(), libc_sigterm()),
            }
        }
    };
    // 子进程退出后后代仍可能持有管道。等待退出和读到 EOF 共用一个期限。
    let run = async { tokio::try_join!(wait, out, err) };
    let (status, (stdout, t1), (stderr, t2)) = match spec.timeout {
        None => run.await?,
        Some(limit) => {
            let result = tokio::select! {
                biased;
                _ = stop.cancelled() => None,
                r = tokio::time::timeout(limit, run) => r.ok(),
            };
            match result {
                Some(r) => r?,
                None => {
                    // start_kill 作用于整个进程组或 Job Object，含仍占用管道的后代。
                    child.start_kill()?;
                    let _ = tokio::time::timeout(Duration::from_secs(1), child.wait()).await;
                    if stop.is_cancelled() {
                        return Err(CliError::Other("MCP 已关闭".into()));
                    }
                    return Ok(RunOutcome {
                        timed_out: true,
                        ..Default::default()
                    });
                }
            }
        }
    };
    Ok(RunOutcome {
        exit_code: Some(exit_code_of(status)),
        timed_out: false,
        stdout,
        stderr,
        truncated: t1 || t2,
    })
}

#[cfg(unix)]
fn libc_sigint() -> i32 {
    libc::SIGINT
}
#[cfg(unix)]
fn libc_sigterm() -> i32 {
    libc::SIGTERM
}
#[cfg(not(unix))]
fn libc_sigint() -> i32 {
    2
}
#[cfg(not(unix))]
fn libc_sigterm() -> i32 {
    15
}

/// 把中断信号转给子进程。
///
/// - Windows：Ctrl+C 是发给整个控制台的，子进程和我们在同一个控制台里，已经收到了；我们只是不退出，等它结束。
/// - Linux：终端里按 Ctrl+C 时，前台进程组（含子进程）都会收到 SIGINT，此时不再重复发送；
///   stdin 不是终端（例如被别的程序用 `kill -INT` 单独发给 pw）时才转发。SIGTERM 总是转发。
#[allow(unused_variables)]
fn forward_interrupt(child: &dyn ChildWrapper, sig: i32) {
    #[cfg(unix)]
    {
        use std::io::IsTerminal;
        if sig == libc::SIGINT && std::io::stdin().is_terminal() {
            return;
        }
        if let Some(pid) = child.id() {
            // SAFETY: kill 只是给自己的子进程发信号
            unsafe {
                libc::kill(pid as libc::pid_t, sig);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(windows)]
    fn windows_project_names_are_case_insensitive() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(PW_TOML), "[env]\nKey = 'pw://g/i/a'").unwrap();
        let plan = plan_env(dir.path(), [("KEY".into(), "pw://g/i/b".into())], true).unwrap();
        assert_eq!(plan.refs(), vec!["pw://g/i/a"]);
    }

    #[test]
    fn pw_toml_parsing() {
        let v = parse_pw_toml(
            "[env]\nDATABASE_URL = \"pw://项目/测试库/连接串\"\nPLAIN = \"x\"\n[other]\na=1\n",
        )
        .unwrap();
        assert_eq!(v.len(), 2);
        assert!(parse_pw_toml("[env]\nA = 1\n").is_err());
        assert!(parse_pw_toml("env = 3").is_err());
        assert!(parse_pw_toml("").unwrap().is_empty());
    }

    #[test]
    fn find_upwards_and_project_override() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(PW_TOML),
            "[env]\nA = \"pw://g/i/a\"\nB = \"plain\"\nC = \"pw://g/i/c\"\n",
        )
        .unwrap();
        let sub = dir.path().join("x").join("y");
        std::fs::create_dir_all(&sub).unwrap();
        assert_eq!(find_pw_toml(&sub).unwrap(), dir.path().join(PW_TOML));
        let env = vec![
            ("C".to_string(), "pw://g/i/c2".to_string()),
            ("D".to_string(), "pw://g/i/d".to_string()),
            ("E".to_string(), "not-a-ref".to_string()),
        ];
        let plan = plan_env(&sub, env.clone(), true).unwrap();
        assert_eq!(plan.vars["C"], "pw://g/i/c");
        assert_eq!(plan.vars["B"], "plain");
        assert!(!plan.vars.contains_key("E"));
        assert_eq!(plan.refs(), vec!["pw://g/i/a", "pw://g/i/c", "pw://g/i/d"]);
        let plan = plan_env(&sub, env, false).unwrap();
        assert_eq!(plan.vars.len(), 3);
    }
}
