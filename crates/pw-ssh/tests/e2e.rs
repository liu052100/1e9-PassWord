//! 端到端：起真代理（临时管道名 / 临时 socket），用系统自带的 OpenSSH 工具连它。
//!
//! - `ssh-add -l / -L / -D`：列钥匙、拒绝删除；
//! - `ssh-keygen -Y sign` 经代理签名，`ssh-keygen -Y verify` 验签；
//! - 有 `sshd` 的机器（Linux）：起一个临时 sshd（非 root、只听 127.0.0.1），用 `ssh` 经代理真实登录。
//!
//! 所有钥匙都在测试里现生成，不读 `~/.ssh`；`ssh` 只用临时目录里的公钥文件（`IdentitiesOnly=yes`）。
//! 找不到系统工具时打印 `SKIP` 并跳过对应步骤。

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
#[cfg(windows)]
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use pw_core::model::SecretString;
use pw_core::rng::{CryptoRng, DeterministicRng};
use pw_ssh::keys::{public_key_from_private, PublicKeyInfo};
use pw_ssh::{
    BoxFuture, Caller, ListenAddr, SignPurpose, SignRequest, SourceError, SshAgent, SshAgentConfig,
    SshIdentity, SshKeySource,
};
use ssh_key::private::RsaKeypair;
use ssh_key::{Algorithm, EcdsaCurve, LineEnding, PrivateKey};
use tempfile::TempDir;

// ---------- 测试钥匙与来源 ----------

const ALGS: [&str; 5] = ["ed25519", "rsa", "p256", "p384", "p521"];

fn gen_key(alg: &str, mut rng: impl CryptoRng) -> String {
    let key = match alg {
        "ed25519" => PrivateKey::random(&mut rng, Algorithm::Ed25519).unwrap(),
        "p256" => PrivateKey::random(
            &mut rng,
            Algorithm::Ecdsa {
                curve: EcdsaCurve::NistP256,
            },
        )
        .unwrap(),
        "p384" => PrivateKey::random(
            &mut rng,
            Algorithm::Ecdsa {
                curve: EcdsaCurve::NistP384,
            },
        )
        .unwrap(),
        "p521" => PrivateKey::random(
            &mut rng,
            Algorithm::Ecdsa {
                curve: EcdsaCurve::NistP521,
            },
        )
        .unwrap(),
        "rsa" => PrivateKey::new(RsaKeypair::random(&mut rng, 2048).unwrap().into(), "").unwrap(),
        _ => unreachable!(),
    };
    key.to_openssh(LineEnding::LF).unwrap().to_string()
}

struct TestKey {
    alg: &'static str,
    pem: String,
    info: PublicKeyInfo,
}

fn test_keys() -> Vec<TestKey> {
    keys_with_rng(DeterministicRng::from_seed_u64(1000))
}

fn keys_with_rng(mut rng: impl CryptoRng) -> Vec<TestKey> {
    ALGS.iter()
        .map(|&alg| {
            let pem = gen_key(alg, &mut rng);
            let info = public_key_from_private(&pem).unwrap();
            TestKey { alg, pem, info }
        })
        .collect()
}

#[derive(Default)]
struct MemorySource {
    keys: Vec<(SshIdentity, String)>,
    deny: bool,
    seen: Mutex<Vec<SignRequest>>,
}

impl MemorySource {
    fn new(keys: &[TestKey]) -> Self {
        Self {
            keys: keys
                .iter()
                .map(|k| {
                    (
                        SshIdentity {
                            key_blob: k.info.key_blob.clone(),
                            comment: format!("pw-test-{}", k.alg),
                        },
                        k.pem.clone(),
                    )
                })
                .collect(),
            ..Default::default()
        }
    }
}

impl SshKeySource for MemorySource {
    fn identities<'a>(
        &'a self,
        _caller: &'a Caller,
    ) -> BoxFuture<'a, Result<Vec<SshIdentity>, SourceError>> {
        Box::pin(async move { Ok(self.keys.iter().map(|(id, _)| id.clone()).collect()) })
    }

    fn private_key<'a>(
        &'a self,
        req: &'a SignRequest,
    ) -> BoxFuture<'a, Result<SecretString, SourceError>> {
        Box::pin(async move {
            self.seen.lock().unwrap().push(req.clone());
            if self.deny {
                return Err(SourceError::Denied);
            }
            self.keys
                .iter()
                .find(|(id, _)| id.key_blob == req.key_blob)
                .map(|(_, pem)| SecretString::new(pem.clone()))
                .ok_or(SourceError::NotFound)
        })
    }
}

// ---------- 临时目录、地址、系统工具 ----------

#[cfg(windows)]
fn unique() -> String {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    format!(
        "{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    )
}

fn private_dir() -> TempDir {
    let mut builder = tempfile::Builder::new();
    builder.prefix("pw-ssh-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    builder.tempdir().unwrap()
}

fn temp_addr(dir: &TempDir) -> ListenAddr {
    #[cfg(windows)]
    {
        let _ = dir;
        ListenAddr::NamedPipe(format!(r"\\.\pipe\pw-ssh-test-{}", unique()))
    }
    #[cfg(unix)]
    {
        ListenAddr::UnixSocket(dir.path().join("agent").join("ssh.sock"))
    }
}

/// 找系统 OpenSSH 工具。Windows 用系统自带的（不用 Git Bash 带的 msys 版本，它不认命名管道）。
fn tool(name: &str) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let p = PathBuf::from(r"C:\Windows\System32\OpenSSH").join(format!("{name}.exe"));
        p.exists().then_some(p)
    }
    #[cfg(unix)]
    {
        for dir in [
            "/usr/bin",
            "/usr/sbin",
            "/usr/local/bin",
            "/usr/local/sbin",
            "/bin",
        ] {
            let p = Path::new(dir).join(name);
            if p.exists() {
                return Some(p);
            }
        }
        None
    }
}

fn require(name: &str) -> Option<PathBuf> {
    let t = tool(name);
    if t.is_none() {
        eprintln!("SKIP: 找不到系统的 {name}");
    }
    t
}

/// 起代理，返回地址和后台任务。
async fn start_agent(
    dir: &TempDir,
    source: Arc<MemorySource>,
) -> (
    ListenAddr,
    tokio::task::JoinHandle<Result<(), pw_ssh::Error>>,
) {
    let addr = temp_addr(dir);
    let agent = SshAgent::bind(&SshAgentConfig::new(addr.clone())).unwrap();
    let task = tokio::spawn(agent.run(source));
    (addr, task)
}

/// 在阻塞线程池里跑外部命令（代理在同一个运行时里服务）。
async fn run(mut cmd: Command, addr: &ListenAddr, stdin: Option<Vec<u8>>) -> Output {
    cmd.env("SSH_AUTH_SOCK", addr.auth_sock_value())
        .env_remove("SSH_AGENT_PID")
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    tokio::task::spawn_blocking(move || {
        let mut child = cmd.spawn().expect("启动外部命令");
        if let Some(input) = stdin {
            use std::io::Write;
            child.stdin.take().unwrap().write_all(&input).unwrap();
        }
        child.wait_with_output().unwrap()
    })
    .await
    .unwrap()
}

fn text(out: &Output) -> String {
    format!(
        "status={:?}\nstdout={}\nstderr={}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

// ---------- 测试 ----------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn address_in_use_is_reported_clearly() {
    let dir = private_dir();
    let addr = temp_addr(&dir);
    let first = SshAgent::bind(&SshAgentConfig::new(addr.clone())).unwrap();
    let err = SshAgent::bind(&SshAgentConfig::new(addr.clone())).unwrap_err();
    match &err {
        pw_ssh::Error::AddressInUse { addr: a, hint } => {
            assert_eq!(a, &addr.to_string());
            assert!(!hint.is_empty());
        }
        other => panic!("应报地址被占用，实际：{other:?}"),
    }
    let msg = err.to_string();
    assert!(msg.contains("已被占用"), "{msg}");
    #[cfg(windows)]
    assert!(
        msg.contains("1Password") && msg.contains("ssh-agent"),
        "{msg}"
    );
    drop(first);
    // 释放后可以重新绑定
    SshAgent::bind(&SshAgentConfig::new(addr)).unwrap();
}

/// 管道被**别的进程**占着（模拟 1Password / Windows ssh-agent 服务）：报 AddressInUse，对方不受影响。
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pipe_held_by_another_process_is_reported() {
    let name = format!("pw-ssh-foreign-{}", unique());
    let full = format!(r"\\.\pipe\{name}");
    let script = format!(
        "$s = New-Object System.IO.Pipes.NamedPipeServerStream('{name}'); \
         [Console]::Out.WriteLine('ready'); [Console]::Out.Flush(); Start-Sleep -Seconds 30"
    );
    let mut child = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut line = String::new();
    std::io::BufRead::read_line(
        &mut std::io::BufReader::new(child.stdout.as_mut().unwrap()),
        &mut line,
    )
    .unwrap();
    assert_eq!(line.trim(), "ready");
    let res = SshAgent::bind(&SshAgentConfig::new(ListenAddr::NamedPipe(full.clone())));
    let still_there = Path::new(&full).exists();
    let _ = child.kill();
    let _ = child.wait();
    assert!(
        matches!(res, Err(pw_ssh::Error::AddressInUse { .. })),
        "{res:?}"
    );
    assert!(still_there, "对方的管道不应受影响");
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_pipe_dacl_only_grants_current_user() {
    let dir = private_dir();
    let (addr, task) = start_agent(&dir, Arc::new(MemorySource::default())).await;
    let name = addr.auth_sock_value();
    let name = name.strip_prefix(r"\\.\pipe\").unwrap();
    let mut cmd = Command::new("powershell");
    cmd.args(["-NoProfile", "-NonInteractive", "-Command", &format!(r#"
        $ErrorActionPreference = 'Stop'
        $client = [IO.Pipes.NamedPipeClientStream]::new('.', '{name}', 'InOut')
        $client.Connect(5000)
        $acl = $client.GetAccessControl()
        $rules = $acl.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])
        if (!$acl.AreAccessRulesProtected) {{ exit 1 }}
        if ($rules.Count -ne 1 -or $rules[0].AccessControlType -ne 'Allow') {{ exit 2 }}
        if ($rules[0].IdentityReference -ne [Security.Principal.WindowsIdentity]::GetCurrent().User) {{ exit 3 }}
        if (!$rules[0].PipeAccessRights.HasFlag([IO.Pipes.PipeAccessRights]::FullControl)) {{
            Write-Output ([int]$rules[0].PipeAccessRights)
            exit 4
        }}
    "#)]);
    let out = run(cmd, &addr, None).await;
    task.abort();
    assert!(out.status.success(), "{}", text(&out));
}

#[cfg(unix)]
#[tokio::test]
async fn connection_limit_and_shutdown() {
    use pw_ssh::proto::{encode_request, read_message, Request};
    use tokio::io::AsyncWriteExt;
    use tokio::net::UnixStream;
    let dir = private_dir();
    let mut config = SshAgentConfig::new(temp_addr(&dir));
    assert_eq!(config.max_connections, 64);
    config.max_connections = 1;
    let path = config.listen.auth_sock_value();
    let agent = SshAgent::bind(&config).unwrap();
    let task = tokio::spawn(agent.run(Arc::new(MemorySource::default())));
    let request = encode_request(&Request::RequestIdentities);
    let mut first = UnixStream::connect(&path).await.unwrap();
    first.write_all(&request).await.unwrap();
    assert!(read_message(&mut first).await.unwrap().is_some());
    let mut second = UnixStream::connect(&path).await.unwrap();
    second.write_all(&request).await.unwrap();
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(50), second.readable())
            .await
            .is_err()
    );
    drop(first);
    assert!(read_message(&mut second).await.unwrap().is_some());
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert!(read_message(&mut second).await.unwrap().is_none());
    assert!(!Path::new(&path).exists());
}

/// 本机默认管道 `\\.\pipe\openssh-ssh-agent` 如果已被占用（1Password 或 ssh-agent 服务），应报 AddressInUse。
/// 默认忽略：它碰的是真实的系统管道名（只尝试创建“第一个实例”，占用时必然失败，不会影响对方）。
#[cfg(windows)]
#[ignore]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn default_pipe_in_use_on_this_machine() {
    if !Path::new(pw_ssh::DEFAULT_WINDOWS_PIPE).exists() {
        eprintln!("SKIP: 默认管道当前没人占用");
        return;
    }
    let err = SshAgent::bind(&SshAgentConfig::platform_default().unwrap()).unwrap_err();
    eprintln!("{err}");
    assert!(matches!(err, pw_ssh::Error::AddressInUse { .. }));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn wrong_platform_address_is_unsupported() {
    #[cfg(windows)]
    let addr = ListenAddr::UnixSocket(PathBuf::from("x.sock"));
    #[cfg(unix)]
    let addr = ListenAddr::NamedPipe(r"\\.\pipe\x".into());
    assert!(matches!(
        SshAgent::bind(&SshAgentConfig::new(addr)),
        Err(pw_ssh::Error::Unsupported(_))
    ));
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unix_socket_permissions_stale_file_and_cleanup() {
    use std::os::unix::fs::PermissionsExt;
    let dir = private_dir();
    let path = dir.path().join("sub").join("ssh.sock");
    let addr = ListenAddr::UnixSocket(path.clone());
    // 留下真实的失效 socket。
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::set_permissions(
        path.parent().unwrap(),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
    let agent = SshAgent::bind(&SshAgentConfig::new(addr)).unwrap();
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    drop(agent);
    assert!(!path.exists(), "丢弃后应删除 socket 文件");

    // 父目录不存在时自动建成 0700
    let path2 = dir.path().join("fresh").join("ssh.sock");
    let _agent =
        SshAgent::bind(&SshAgentConfig::new(ListenAddr::UnixSocket(path2.clone()))).unwrap();
    let dmode = std::fs::metadata(path2.parent().unwrap())
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(dmode, 0o700);
}

#[cfg(unix)]
#[tokio::test]
async fn unix_bind_and_drop_preserve_unrelated_files() {
    use std::os::unix::fs::symlink;
    let dir = private_dir();
    let path = dir.path().join("ssh.sock");
    let config = SshAgentConfig::new(ListenAddr::UnixSocket(path.clone()));
    std::fs::write(&path, b"keep").unwrap();
    assert!(SshAgent::bind(&config).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b"keep");
    std::fs::remove_file(&path).unwrap();
    symlink(dir.path(), &path).unwrap();
    assert!(SshAgent::bind(&config).is_err());
    assert!(path.is_symlink());
    std::fs::remove_file(&path).unwrap();
    let agent = SshAgent::bind(&config).unwrap();
    std::fs::remove_file(&path).unwrap();
    std::fs::write(&path, b"replacement").unwrap();
    drop(agent);
    assert_eq!(std::fs::read(&path).unwrap(), b"replacement");
}

#[cfg(unix)]
#[tokio::test]
async fn unix_rejects_unusable_address_before_creating_it() {
    let dir = private_dir();
    let path = dir.path().join("x".repeat(110)).join("ssh.sock");
    let config = SshAgentConfig::new(ListenAddr::UnixSocket(path.clone()));
    assert!(SshAgent::bind(&config).is_err());
    assert!(!path.exists());
}

#[cfg(unix)]
#[tokio::test]
async fn unix_rejects_unprotected_directory() {
    use std::os::unix::fs::PermissionsExt;
    let dir = private_dir();
    let parent = dir.path().join("shared");
    std::fs::create_dir(&parent).unwrap();
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o777)).unwrap();
    let path = parent.join("ssh.sock");
    let config = SshAgentConfig::new(ListenAddr::UnixSocket(path.clone()));
    assert!(SshAgent::bind(&config).is_err());
    assert!(!path.exists());
}

#[test]
fn test_directory_is_private() {
    let dir = private_dir();
    assert_ne!(dir.path(), private_dir().path());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(dir.path()).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ssh_add_lists_keys_and_cannot_modify() {
    let Some(ssh_add) = require("ssh-add") else {
        return;
    };
    let keys = test_keys();
    let dir = private_dir();
    let source = Arc::new(MemorySource::new(&keys));
    let (addr, task) = start_agent(&dir, source.clone()).await;

    // ssh-add -l：指纹和注释
    let mut cmd = Command::new(&ssh_add);
    cmd.arg("-l");
    let out = run(cmd, &addr, None).await;
    assert!(out.status.success(), "{}", text(&out));
    let listed = String::from_utf8_lossy(&out.stdout).to_string();
    eprintln!("ssh-add -l:\n{listed}");
    for k in &keys {
        assert!(
            listed.contains(&k.info.fingerprint),
            "缺 {} 的指纹：{listed}",
            k.alg
        );
        assert!(listed.contains(&format!("pw-test-{}", k.alg)), "{listed}");
    }
    assert_eq!(listed.lines().count(), keys.len());

    // ssh-add -L：完整公钥行
    let mut cmd = Command::new(&ssh_add);
    cmd.arg("-L");
    let out = run(cmd, &addr, None).await;
    assert!(out.status.success(), "{}", text(&out));
    let listed = String::from_utf8_lossy(&out.stdout).to_string();
    for k in &keys {
        assert!(listed.contains(&k.info.openssh), "{listed}");
    }

    // ssh-add -D（删除全部）被拒绝；之后列表不变
    let mut cmd = Command::new(&ssh_add);
    cmd.arg("-D");
    let out = run(cmd, &addr, None).await;
    assert!(!out.status.success(), "删除应被拒绝：{}", text(&out));

    // ssh-add <私钥文件>（添加）被拒绝
    let keyfile = dir.path().join("extra_key");
    std::fs::write(
        &keyfile,
        gen_key("ed25519", DeterministicRng::from_seed_u64(9)),
    )
    .unwrap();
    restrict_key_file(&keyfile);
    let mut cmd = Command::new(&ssh_add);
    cmd.arg(&keyfile);
    let out = run(cmd, &addr, None).await;
    assert!(!out.status.success(), "添加应被拒绝：{}", text(&out));

    let mut cmd = Command::new(&ssh_add);
    cmd.arg("-l");
    let out = run(cmd, &addr, None).await;
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).lines().count(),
        keys.len()
    );
    assert!(source.seen.lock().unwrap().is_empty(), "列钥匙不应取私钥");
    task.abort();
}

/// ssh 工具要求私钥文件只有本人可读。
fn restrict_key_file(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    #[cfg(windows)]
    {
        // 去掉继承的权限，只给当前用户读写。
        let user = std::env::var("USERNAME").unwrap();
        let st = Command::new("icacls")
            .arg(path)
            .args(["/inheritance:r", "/grant:r"])
            .arg(format!("{user}:F"))
            .stdout(Stdio::null())
            .status()
            .unwrap();
        assert!(st.success());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ssh_keygen_signs_through_agent_and_verifies() {
    let Some(keygen) = require("ssh-keygen") else {
        return;
    };
    let keys = test_keys();
    let dir = private_dir();
    let source = Arc::new(MemorySource::new(&keys));
    let (addr, task) = start_agent(&dir, source.clone()).await;

    let data = b"1e9-PassWord ssh agent e2e\n".to_vec();
    let data_path = dir.path().join("data.txt");
    std::fs::write(&data_path, &data).unwrap();

    for (i, k) in keys.iter().enumerate() {
        let pub_path = dir.path().join(format!("{}.pub", k.alg));
        std::fs::write(&pub_path, format!("{} pw-test-{}\n", k.info.openssh, k.alg)).unwrap();
        let sig_path = dir.path().join("data.txt.sig");
        let _ = std::fs::remove_file(&sig_path);

        // -f 给公钥文件：ssh-keygen 会找代理里对应的私钥来签
        let mut cmd = Command::new(&keygen);
        cmd.args(["-Y", "sign", "-n", "file", "-f"])
            .arg(&pub_path)
            .arg(&data_path);
        let out = run(cmd, &addr, None).await;
        assert!(out.status.success(), "{} 签名失败：{}", k.alg, text(&out));
        let sig_text = std::fs::read_to_string(&sig_path).unwrap();
        assert!(sig_text.contains("BEGIN SSH SIGNATURE"));

        // 用 ssh-keygen 验签
        let allowed = dir.path().join("allowed_signers");
        std::fs::write(&allowed, format!("tester@pw {}\n", k.info.openssh)).unwrap();
        let mut cmd = Command::new(&keygen);
        cmd.args(["-Y", "verify", "-n", "file", "-I", "tester@pw", "-f"])
            .arg(&allowed)
            .arg("-s")
            .arg(&sig_path);
        let out = run(cmd, &addr, Some(data.clone())).await;
        assert!(out.status.success(), "{} 验签失败：{}", k.alg, text(&out));

        // 再用 ssh-key 库独立验一遍
        let sig = ssh_key::SshSig::from_pem(sig_text.as_bytes()).unwrap();
        let pk = ssh_key::PublicKey::from_openssh(&k.info.openssh).unwrap();
        pk.verify("file", &data, &sig).unwrap();

        // 改过的数据验不过
        let mut cmd = Command::new(&keygen);
        cmd.args(["-Y", "verify", "-n", "file", "-I", "tester@pw", "-f"])
            .arg(&allowed)
            .arg("-s")
            .arg(&sig_path);
        let out = run(cmd, &addr, Some(b"tampered".to_vec())).await;
        assert!(!out.status.success(), "篡改的数据不应验过");

        // 来源收到的请求：用途、调用方
        let seen = source.seen.lock().unwrap();
        let req = &seen[i];
        assert_eq!(req.key_blob, k.info.key_blob);
        assert_eq!(
            req.purpose,
            SignPurpose::SshSig {
                namespace: "file".into()
            }
        );
        assert!(req.caller.pid.is_some(), "应取到调用方进程号");
        let exe = req.caller.exe.as_ref().expect("应取到调用方路径");
        assert!(
            exe.file_name()
                .unwrap()
                .to_string_lossy()
                .to_lowercase()
                .starts_with("ssh-keygen"),
            "{}",
            exe.display()
        );
        if k.alg == "rsa" {
            // ssh-keygen 签 SSHSIG 时对 RSA 要 rsa-sha2-512
            assert!(req.flags.rsa_sha2_512(), "{:?}", req.flags);
        }
    }
    task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn denied_by_source_fails_signing() {
    let Some(keygen) = require("ssh-keygen") else {
        return;
    };
    let keys = test_keys();
    let dir = private_dir();
    let mut src = MemorySource::new(&keys[..1]);
    src.deny = true;
    let source = Arc::new(src);
    let (addr, task) = start_agent(&dir, source.clone()).await;

    let pub_path = dir.path().join("k.pub");
    std::fs::write(&pub_path, format!("{}\n", keys[0].info.openssh)).unwrap();
    let data_path = dir.path().join("d.txt");
    std::fs::write(&data_path, b"x").unwrap();
    let mut cmd = Command::new(&keygen);
    cmd.args(["-Y", "sign", "-n", "file", "-f"])
        .arg(&pub_path)
        .arg(&data_path);
    let out = run(cmd, &addr, None).await;
    assert!(!out.status.success(), "拒绝后不应签成：{}", text(&out));
    assert_eq!(source.seen.lock().unwrap().len(), 1);
    task.abort();
}

#[test]
fn encrypted_openssh_key_is_classified_as_encrypted() {
    let Some(keygen) = require("ssh-keygen") else {
        return;
    };
    let dir = private_dir();
    let path = dir.path().join("encrypted");
    let status = Command::new(keygen)
        .args(["-q", "-t", "ed25519", "-a", "1", "-N", "test-only", "-f"])
        .arg(&path)
        .status()
        .unwrap();
    assert!(status.success());
    let pem = std::fs::read_to_string(path).unwrap();
    assert_eq!(
        public_key_from_private(&pem),
        Err(pw_ssh::KeyError::Encrypted)
    );
}

/// 真实登录：起一个临时 sshd（非 root，只听 127.0.0.1，只认临时 authorized_keys），
/// 对每种钥匙用 `ssh` 经代理登录并执行 `echo`。
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn real_ssh_login_through_agent() {
    let Some(sshd) = require("sshd") else {
        return;
    };
    let (Some(ssh), Some(keygen)) = (require("ssh"), require("ssh-keygen")) else {
        return;
    };
    // 真 sshd 不得授权可由仓库固定种子重建的测试密钥。
    let keys = keys_with_rng(pw_core::rng::os_rng());
    let dir = private_dir();
    let host_key = dir.path().join("host_ed25519");
    let st = Command::new(&keygen)
        .args(["-q", "-t", "ed25519", "-N", "", "-f"])
        .arg(&host_key)
        .status()
        .unwrap();
    assert!(st.success());
    let authorized = dir.path().join("authorized_keys");
    let lines: String = keys
        .iter()
        .map(|k| format!("{} pw-test-{}\n", k.info.openssh, k.alg))
        .collect();
    std::fs::write(&authorized, lines).unwrap();
    restrict_key_file(&authorized);

    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let config = dir.path().join("sshd_config");
    std::fs::write(
        &config,
        format!(
            "Port {port}\nListenAddress 127.0.0.1\nHostKey {}\nAuthorizedKeysFile {}\n\
             PidFile {}\nStrictModes no\nPasswordAuthentication no\nKbdInteractiveAuthentication no\n\
             PubkeyAuthentication yes\nUsePAM no\nDisableForwarding yes\nPermitTTY no\n\
             ForceCommand echo pw-ssh-login-ok\n",
            host_key.display(),
            authorized.display(),
            dir.path().join("sshd.pid").display()
        ),
    )
    .unwrap();
    let mut daemon = Command::new(&sshd)
        .arg("-D")
        .arg("-e")
        .arg("-f")
        .arg(&config)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(dir.path().join("sshd.log")).unwrap())
        .spawn()
        .expect("启动 sshd");
    struct Kill<'a>(&'a mut std::process::Child);
    impl Drop for Kill<'_> {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let _guard = Kill(&mut daemon);
    // 等 sshd 开始监听
    let mut up = false;
    for _ in 0..100 {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            up = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let log = || std::fs::read_to_string(dir.path().join("sshd.log")).unwrap_or_default();
    assert!(up, "sshd 没起来：{}", log());

    let user = std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap();
    for k in &keys {
        // 每种钥匙单独一个代理，只放这一把，确认是它签的
        let source = Arc::new(MemorySource::new(std::slice::from_ref(k)));
        let (addr, task) = start_agent(&dir, source.clone()).await;
        let pub_path = dir.path().join(format!("login-{}.pub", k.alg));
        std::fs::write(&pub_path, format!("{}\n", k.info.openssh)).unwrap();
        let mut cmd = Command::new(&ssh);
        cmd.args(["-F", "none", "-T", "-p", &port.to_string()])
            .args(["-o", "BatchMode=yes"])
            .args(["-o", "StrictHostKeyChecking=no"])
            .arg("-o")
            .arg(format!(
                "UserKnownHostsFile={}",
                dir.path().join("known_hosts").display()
            ))
            .args(["-o", "IdentitiesOnly=yes"])
            .args(["-o", "PreferredAuthentications=publickey"])
            .arg("-o")
            .arg(format!("IdentityAgent={}", addr.auth_sock_value()))
            .arg("-i")
            .arg(&pub_path)
            .arg(format!("{user}@127.0.0.1"))
            .arg("echo pw-ssh-login-ok");
        let out = run(cmd, &addr, None).await;
        assert!(
            out.status.success()
                && String::from_utf8_lossy(&out.stdout).contains("pw-ssh-login-ok"),
            "{} 登录失败：{}\nsshd 日志：{}",
            k.alg,
            text(&out),
            log()
        );
        let seen = source.seen.lock().unwrap().clone();
        assert!(!seen.is_empty(), "{} 应经过代理签名", k.alg);
        assert_eq!(
            seen[0].purpose,
            SignPurpose::UserAuth { user: user.clone() }
        );
        if k.alg == "rsa" {
            assert!(
                seen[0].flags.rsa_sha2_512() || seen[0].flags.rsa_sha2_256(),
                "{:?}",
                seen[0].flags
            );
        }
        eprintln!("{} 经代理登录成功（flags {:?}）", k.alg, seen[0].flags);
        task.abort();
        let _ = task.await;
    }
}
