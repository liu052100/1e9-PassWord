//! SSH 代理的钥匙来源（实现 `pw_ssh::SshKeySource`，见 `docs/接口说明.md` 第 4 节、第 26–34 条）。
//!
//! - 列钥匙：“SSH 密钥”条目（有 `ssh_private_key` 字段、不在回收站）的“公钥”字段；公钥字段为空时，
//!   普通敏感度的现读私钥推公钥，高敏感的跳过（不为了列钥匙弹确认框）。锁定时返回空列表。
//! - 签名：按公钥找到条目；高敏感每次都确认；记访问日志（渠道 `ssh`）；把私钥文本交给 pw-ssh 签名。
//! - 保存“SSH 密钥”条目时把公钥和指纹算好写进条目（[`fill_ssh_public_fields`]）。

use std::sync::Arc;

use pw_core::model::{Field, FieldKind, Item, SecretString, Sensitivity};
use pw_core::uuid::Uuid;
use pw_proto::local::{Channel, LogAction, LogOutcome, SshAgentStatus};
use pw_ssh::{
    BoxFuture, ListenAddr, SignRequest, SourceError, SshAgent, SshAgentConfig, SshIdentity,
    SshKeySource,
};

use crate::agent::{lock, Agent, Caller};
use crate::config::SshConfig;

/// “公钥”字段的显示名。
pub const PUBLIC_KEY_LABEL: &str = "公钥";
/// “指纹”字段的显示名。
pub const FINGERPRINT_LABEL: &str = "指纹";

fn public_line(item: &Item) -> Option<&str> {
    item.fields
        .iter()
        .find(|f| f.label == PUBLIC_KEY_LABEL && !f.value.is_empty())
        .map(|f| f.value.expose())
}

fn private_field(item: &Item) -> Option<&Field> {
    item.first_of_kind(&FieldKind::SshPrivateKey)
        .filter(|f| !f.value.is_empty())
}

/// 一个条目对应的 SSH 公钥（不弹框）。
fn identity_of(item: &Item) -> Option<SshIdentity> {
    if item.trashed {
        return None;
    }
    let private = private_field(item)?;
    if let Some(line) = public_line(item) {
        if let Ok(id) = SshIdentity::from_openssh_public(line, Some(&item.title)) {
            return Some(id);
        }
    }
    if item.sensitivity == Sensitivity::Normal {
        return SshIdentity::from_private_key(private.value.expose(), &item.title).ok();
    }
    None
}

/// 保存“SSH 密钥”条目前调用：私钥能解析时，把“公钥”“指纹”字段填好（没有就加上）。
/// 私钥解析不了（带口令、格式不认识）时不动。
pub fn fill_ssh_public_fields<R: pw_core::rng::CryptoRng + ?Sized>(item: &mut Item, rng: &mut R) {
    let Some(private) = private_field(item) else {
        return;
    };
    let Ok(info) = pw_ssh::keys::public_key_from_private(private.value.expose()) else {
        return;
    };
    for (label, value) in [
        (PUBLIC_KEY_LABEL, info.openssh.clone()),
        (FINGERPRINT_LABEL, info.fingerprint.clone()),
    ] {
        match item.fields.iter_mut().find(|f| f.label == label) {
            Some(f) => f.value = SecretString::new(value),
            None => {
                let mut f = Field::new(label, FieldKind::Text, value, rng);
                while item.field(&f.id).is_some() {
                    f.id = pw_core::model::new_field_id(rng);
                }
                item.fields.push(f);
            }
        }
    }
}

/// pw-agent 给 pw-ssh 的钥匙来源。
pub struct AgentSshSource {
    agent: Arc<Agent>,
}

impl AgentSshSource {
    /// 新建。
    pub fn new(agent: Arc<Agent>) -> Self {
        Self { agent }
    }

    /// 列出公钥（锁定时为空）。
    pub fn list(&self) -> Vec<SshIdentity> {
        let st = lock(&self.agent.state);
        let Some(u) = st.as_ref() else {
            return vec![];
        };
        let mut items: Vec<(&Uuid, &Item)> = u.items.iter().map(|(id, s)| (id, &s.item)).collect();
        items.sort_by(|a, b| a.1.title.cmp(&b.1.title).then(a.0.cmp(b.0)));
        items
            .into_iter()
            .filter_map(|(_, it)| identity_of(it))
            .collect()
    }

    /// 找到公钥对应的条目：(编号, 标题, 敏感度, 私钥字段编号)。
    ///
    /// 同一把钥匙可能存在多个条目里（比如从 1Password 的两个保险库各导入一份）。只要其中一份是高敏感，
    /// 就按高敏感那一份确认；不能因为 HashMap 的遍历顺序碰巧先找到普通那份而免确认。
    fn find(
        &self,
        key_blob: &[u8],
    ) -> Result<(Uuid, String, Sensitivity, String, Arc<()>), SourceError> {
        let st = lock(&self.agent.state);
        let u = st.as_ref().ok_or(SourceError::Locked)?;
        let mut best: Option<(&Uuid, &Item, &Field)> = None;
        for (id, s) in &u.items {
            if identity_of(&s.item).is_some_and(|i| i.key_blob == key_blob) {
                let Some(f) = private_field(&s.item) else {
                    continue;
                };
                let better = match best {
                    None => true,
                    Some((bid, bit, _)) => {
                        let rank = |it: &Item| it.sensitivity == Sensitivity::High;
                        (rank(&s.item), std::cmp::Reverse(id)) > (rank(bit), std::cmp::Reverse(bid))
                    }
                };
                if better {
                    best = Some((id, &s.item, f));
                }
            }
        }
        let (id, item, f) = best.ok_or(SourceError::NotFound)?;
        Ok((
            *id,
            item.title.clone(),
            item.sensitivity,
            f.id.clone(),
            u.revision.clone(),
        ))
    }

    async fn sign_key(&self, req: &SignRequest) -> Result<SecretString, SourceError> {
        let caller = Caller {
            source: None,
            channel: Channel::Ssh,
            pid: req.caller.pid,
            exe_path: req
                .caller
                .exe
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned()),
            started_at: None,
        };
        let (id, title, sens, field_id, revision) = self.find(&req.key_blob)?;
        let detail = Some(req.purpose.to_string());
        let mut outcome = LogOutcome::Allowed;
        if sens == Sensitivity::High {
            if self
                .agent
                .confirm(&caller, format!("用 SSH 密钥「{title}」做{}", req.purpose))
                .await
                .is_err()
            {
                self.agent.audit(
                    &caller,
                    LogAction::SshSign,
                    Some((id, title)),
                    vec![field_id],
                    LogOutcome::Denied,
                    detail,
                );
                return Err(SourceError::Denied);
            }
            outcome = LogOutcome::Confirmed;
        }
        let value = {
            let st = lock(&self.agent.state);
            let u = st.as_ref().ok_or(SourceError::Locked)?;
            u.check_revision(&revision)
                .map_err(|_| SourceError::Denied)?;
            let s = u.items.get(&id).ok_or(SourceError::NotFound)?;
            s.item
                .field(&field_id)
                .map(|f| f.value.clone())
                .ok_or(SourceError::NotFound)?
        };
        self.agent.audit(
            &caller,
            LogAction::SshSign,
            Some((id, title)),
            vec![field_id],
            outcome,
            detail,
        );
        Ok(value)
    }
}

impl SshKeySource for AgentSshSource {
    fn identities<'a>(
        &'a self,
        _caller: &'a pw_ssh::Caller,
    ) -> BoxFuture<'a, Result<Vec<SshIdentity>, SourceError>> {
        Box::pin(async move { Ok(self.list()) })
    }

    fn private_key<'a>(
        &'a self,
        req: &'a SignRequest,
    ) -> BoxFuture<'a, Result<SecretString, SourceError>> {
        Box::pin(self.sign_key(req))
    }
}

/// 解析配置里的监听地址。
pub fn listen_addr(cfg: &SshConfig) -> Result<ListenAddr, pw_ssh::Error> {
    match &cfg.address {
        #[cfg(windows)]
        Some(a) => Ok(ListenAddr::NamedPipe(a.clone())),
        #[cfg(not(windows))]
        Some(a) => Ok(ListenAddr::UnixSocket(a.into())),
        None => ListenAddr::platform_default(),
    }
}

/// 启动 SSH 代理（agent 启动时调用）。地址被占用等错误只记警告并写进状态，agent 照常运行。
pub fn start(agent: Arc<Agent>, cfg: &SshConfig) -> Option<tokio::task::JoinHandle<()>> {
    let mut status = SshAgentStatus {
        running: false,
        address: String::new(),
        allow_rsa_sha1: cfg.allow_rsa_sha1,
        error: None,
    };
    if !cfg.enabled {
        status.error = Some("已通过配置关闭 SSH 代理".into());
        agent.set_ssh_status(status);
        return None;
    }
    let addr = match listen_addr(cfg) {
        Ok(a) => a,
        Err(e) => {
            tracing::warn!("SSH 代理没有启动：{e}");
            status.error = Some(e.to_string());
            agent.set_ssh_status(status);
            return None;
        }
    };
    status.address = addr.auth_sock_value();
    let mut config = SshAgentConfig::new(addr);
    config.allow_rsa_sha1 = cfg.allow_rsa_sha1;
    match SshAgent::bind(&config) {
        Ok(ssh) => {
            status.running = true;
            agent.set_ssh_status(status.clone());
            let source: Arc<dyn SshKeySource> = Arc::new(AgentSshSource::new(agent.clone()));
            Some(tokio::spawn(async move {
                if let Err(e) = ssh.run(source).await {
                    tracing::warn!("SSH 代理停止：{e}");
                    status.running = false;
                    status.error = Some(e.to_string());
                    agent.set_ssh_status(status);
                }
            }))
        }
        Err(e) => {
            tracing::warn!("SSH 代理没有启动：{e}");
            status.error = Some(e.to_string());
            agent.set_ssh_status(status);
            None
        }
    }
}
