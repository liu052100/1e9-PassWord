//! 托管本机 MCP HTTP。配置修改串行执行，子进程回连查 status 不取配置锁。

use crate::{agent::lock, store::Store, Agent, AgentConfig, AgentError, AgentResult, Caller};
use process_wrap::tokio::{ChildWrapper, CommandWrap, KillOnDrop};
use pw_core::{encoding::encode_b64, model::SecretString, rand_core::Rng};
use pw_proto::local::*;
use std::{collections::VecDeque, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Command,
    sync::{oneshot, watch, Mutex},
    task::JoinHandle,
    time::{sleep, timeout, Instant},
};
use zeroize::Zeroizing;

const META: &str = "mcp_http";

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Config {
    enabled: bool,
    port: u16,
    token: SecretString,
}

struct Controller {
    config: Option<Config>,
    worker: Option<(oneshot::Sender<bool>, JoinHandle<()>)>,
}

pub(crate) struct Service {
    control: Mutex<Controller>,
    state: watch::Sender<(McpHttpStatus, Option<String>)>,
}

impl Service {
    pub fn load(store: &Store) -> AgentResult<Self> {
        let config: Option<Config> = store.meta_json(META)?;
        let status = McpHttpStatus {
            enabled: config.as_ref().is_some_and(|c| c.enabled),
            running: false,
            port: config.as_ref().map_or(MCP_HTTP_PORT, |c| c.port),
        };
        Ok(Self {
            control: Mutex::new(Controller {
                config,
                worker: None,
            }),
            state: watch::Sender::new((status, None)),
        })
    }

    pub fn status(&self) -> McpHttpStatus {
        self.state.borrow().0
    }

    pub async fn start(&self, agent: &Agent) {
        let mut control = self.control.lock().await;
        if control.worker.is_none() && self.status().enabled {
            self.restart(&mut control, agent).await;
        }
    }

    pub async fn stop(&self) {
        self.control.lock().await.stop(false).await;
        self.state.send_modify(|(s, _)| s.running = false);
    }

    pub async fn channels(
        &self,
        agent: &Agent,
        caller: &Caller,
        req: ChannelConfigRequest,
    ) -> AgentResult<ChannelSettings> {
        let mut control = self.control.lock().await;
        let old = agent.channel_settings().mcp;
        let next = agent.channel_config(caller, req)?;
        if old != next.mcp && self.status().enabled {
            self.restart(&mut control, agent).await;
        }
        Ok(next)
    }

    pub async fn configure(
        &self,
        agent: &Agent,
        caller: &Caller,
        req: McpHttpConfigRequest,
    ) -> AgentResult<McpHttpSettings> {
        let mut control = self.control.lock().await;
        let old = self.status();
        let port = req.port.unwrap_or(old.port);
        if port < 1024 {
            return Err(AgentError::invalid("端口必须在 1024–65535 之间"));
        }
        let enabled = req.enabled.unwrap_or(old.enabled);
        let rotate = req.rotate_token.unwrap_or(false);
        let changed = enabled != old.enabled || port != old.port || rotate;
        if changed || (control.config.is_none() && agent.is_unlocked()) {
            let token = match &control.config {
                Some(c) if !rotate => c.token.clone(),
                _ => {
                    let mut bytes = Zeroizing::new([0u8; 32]);
                    lock(&agent.rng).fill_bytes(&mut *bytes);
                    encode_b64(&*bytes).into()
                }
            };
            let config = Config {
                enabled,
                port,
                token,
            };
            lock(&agent.store).meta_set_json(META, &config)?;
            control.config = Some(config);
            if changed {
                agent.audit(
                    caller,
                    LogAction::Admin,
                    None,
                    vec![],
                    LogOutcome::Allowed,
                    Some(format!(
                        "MCP HTTP：{}，端口 {port}{}",
                        if enabled { "开启" } else { "关闭" },
                        if rotate { "，已轮换令牌" } else { "" }
                    )),
                );
                self.restart(&mut control, agent).await;
            }
        }
        let (status, error) = self.state.borrow().clone();
        Ok(McpHttpSettings {
            enabled,
            port,
            running: status.running,
            error,
            url: format!("http://127.0.0.1:{port}/mcp"),
            token: control
                .config
                .as_ref()
                .filter(|_| agent.is_unlocked())
                .map(|c| c.token.clone()),
        })
    }

    async fn restart(&self, control: &mut Controller, agent: &Agent) {
        let mcp = agent.channel_settings().mcp;
        control.stop(!mcp).await;
        let Some(c) = control.config.clone() else {
            return;
        };
        self.state.send_replace((
            McpHttpStatus {
                enabled: c.enabled,
                port: c.port,
                running: false,
            },
            None,
        ));
        if !c.enabled || !mcp {
            return;
        }
        let (stop, stopped) = oneshot::channel();
        let (ready, started) = oneshot::channel();
        let task = tokio::spawn(supervise(
            agent.cfg.clone(),
            c,
            self.state.clone(),
            stopped,
            ready,
        ));
        control.worker = Some((stop, task));
        let _ = started.await;
    }
}

impl Controller {
    async fn stop(&mut self, channel_disabled: bool) {
        if let Some((stop, task)) = self.worker.take() {
            let _ = stop.send(channel_disabled);
            let _ = task.await;
        }
    }
}

async fn supervise(
    cfg: AgentConfig,
    config: Config,
    state: watch::Sender<(McpHttpStatus, Option<String>)>,
    mut stop: oneshot::Receiver<bool>,
    ready: oneshot::Sender<()>,
) {
    let mut ready = Some(ready);
    let mut failures = VecDeque::new();
    loop {
        let result = tokio::select! {
            biased;
            _ = &mut stop => return,
            result = launch(&cfg, &config) => result,
        };
        let reason = match result {
            Ok((mut child, mut stdin)) => {
                state.send_modify(|(s, e)| {
                    s.running = true;
                    *e = None;
                });
                drop(ready.take());
                tokio::select! {
                    disabled = &mut stop => {
                        // 管道 EOF 可能先于渠道通知到达，显式传递拒绝退出码。
                        if disabled == Ok(true) {
                            let _ = stdin.write_u8(3).await;
                        }
                        drop(stdin);
                        if !matches!(timeout(Duration::from_secs(3), child.wait()).await, Ok(Ok(_))) {
                            let _ = child.start_kill();
                            let _ = timeout(Duration::from_secs(1), child.wait()).await;
                        }
                        return;
                    }
                    _ = child.wait() => "MCP HTTP 服务意外退出",
                }
            }
            Err(reason) => reason,
        };
        let now = Instant::now();
        failures.retain(|&t| now.duration_since(t) < Duration::from_secs(60));
        failures.push_back(now);
        let halted = failures.len() >= 5;
        state.send_modify(|(s, e)| {
            s.running = false;
            *e = Some(if halted {
                format!("{reason}，1 分钟内失败 5 次，已停止重试，请检查后重新开启")
            } else {
                reason.into()
            });
        });
        drop(ready.take());
        if halted {
            return;
        }
        tokio::select! {
            _ = &mut stop => return,
            _ = sleep(Duration::from_secs(1 << (failures.len()-1))) => {}
        }
    }
}

async fn launch(
    cfg: &AgentConfig,
    config: &Config,
) -> Result<(Box<dyn ChildWrapper>, tokio::process::ChildStdin), &'static str> {
    let exe = match &cfg.mcp_http_exe {
        Some(path) => path.clone(),
        None => std::env::current_exe()
            .map_err(|_| "找不到本机 pw 程序")?
            .with_file_name(format!("pw{}", std::env::consts::EXE_SUFFIX)),
    };
    let mut cmd = Command::new(exe);
    cmd.args(["mcp", "--http", "--port", &config.port.to_string()])
        .env("PW_PIPE_NAME", &cfg.channel_address)
        .env("PW_AGENT_SOCK", &cfg.channel_address)
        .env("PW_AGENT_AUTOSTART", "0")
        .env_remove("PW_MCP_TOKEN")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    let mut cmd = CommandWrap::from(cmd);
    cmd.wrap(KillOnDrop);
    #[cfg(windows)]
    cmd.wrap(process_wrap::tokio::JobObject);
    #[cfg(unix)]
    cmd.wrap(process_wrap::tokio::ProcessGroup::leader());
    let mut child = cmd.spawn().map_err(|_| "无法启动本机 pw mcp 程序")?;
    drop(cmd);
    let mut stdin = child.stdin().take().ok_or("无法向 MCP HTTP 服务传递配置")?;
    let stdout = child.stdout().take().ok_or("无法取得 MCP HTTP 服务状态")?;
    let ack = timeout(Duration::from_secs(12), async {
        stdin.write_all(config.token.expose().as_bytes()).await?;
        stdin.write_all(b"\n").await?;
        BufReader::new(stdout).lines().next_line().await
    })
    .await;
    match ack {
        Ok(Ok(Some(s))) if s == "READY" => Ok((child, stdin)),
        Ok(Ok(Some(s))) if s == "IN_USE" => Err("MCP HTTP 端口已被占用"),
        Err(_) => Err("MCP HTTP 服务启动超时"),
        _ => Err("MCP HTTP 服务启动失败，请检查端口和 MCP 入口"),
    }
}
