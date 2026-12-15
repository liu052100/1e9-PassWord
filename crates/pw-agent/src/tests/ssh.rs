//! SSH 钥匙来源：保存时算好公钥和指纹；列钥匙不弹框；高敏感的签名每次确认；锁定时没有钥匙；
//! 地址被占用时只记状态、agent 照常运行。钥匙都是测试里现生成的假钥匙。

use super::*;
use crate::config::SshConfig;
use crate::ssh::{AgentSshSource, FINGERPRINT_LABEL, PUBLIC_KEY_LABEL};
use pw_ssh::{SignFlags, SignPurpose, SignRequest, SourceError, SshKeySource};
use ssh_key::{Algorithm, LineEnding, PrivateKey};

fn fake_key(seed: u64) -> PrivateKey {
    PrivateKey::random(
        &mut DeterministicRng::from_seed_u64(seed),
        Algorithm::Ed25519,
    )
    .unwrap()
}

async fn create_ssh_item(
    d: &Dev,
    title: &str,
    key: &PrivateKey,
    sens: Option<Sensitivity>,
) -> Uuid {
    let group_id = d.default_group().await;
    let pem = key.to_openssh(LineEnding::LF).unwrap();
    match d
        .call(Request::CreateItem(CreateItemRequest {
            group_id,
            item: ItemDraft {
                template: "ssh_key".into(),
                title: title.into(),
                urls: vec![],
                fields: vec![DraftField {
                    label: "私钥".into(),
                    kind: FieldKind::SshPrivateKey,
                    value: SecretString::from(pem.as_str()),
                }],
                notes: String::new(),
                tags: vec![],
                sensitivity: sens,
                ai_readable: false,
            },
        }))
        .await
    {
        Response::ItemSaved(s) => s.item_id,
        other => panic!("{other:?}"),
    }
}

fn sign_req(key: &PrivateKey) -> SignRequest {
    SignRequest {
        key_blob: key.public_key().to_bytes().unwrap(),
        flags: SignFlags::default(),
        purpose: SignPurpose::UserAuth { user: "git".into() },
        caller: pw_ssh::Caller {
            pid: Some(4242),
            exe: None,
        },
    }
}

#[tokio::test]
async fn key_source_lists_and_signs_with_confirmation() {
    let d = Dev::new(60);
    d.init_local().await;
    let normal = fake_key(1);
    let high = fake_key(2);
    let n_id = create_ssh_item(&d, "普通钥匙", &normal, None).await;
    let h_id = create_ssh_item(&d, "高敏感钥匙", &high, Some(Sensitivity::High)).await;

    // 保存时算好公钥、指纹
    for (id, key) in [(n_id, &normal), (h_id, &high)] {
        let labels: Vec<String> = d
            .item(id)
            .await
            .summary
            .fields
            .into_iter()
            .map(|f| f.label)
            .collect();
        assert!(labels.contains(&PUBLIC_KEY_LABEL.to_string()));
        assert!(labels.contains(&FINGERPRINT_LABEL.to_string()));
        let vals = d.reveal_all(id).await;
        let public = vals.iter().find(|(l, _)| l == PUBLIC_KEY_LABEL).unwrap();
        assert!(public
            .1
            .starts_with(&key.public_key().to_openssh().unwrap()));
        let fp = vals.iter().find(|(l, _)| l == FINGERPRINT_LABEL).unwrap();
        assert!(fp.1.starts_with("SHA256:"));
    }
    let before = d.confirmer.calls();

    let src = AgentSshSource::new(d.agent.clone());
    let caller = pw_ssh::Caller::default();
    let ids = src.identities(&caller).await.unwrap();
    assert_eq!(ids.len(), 2, "高敏感的也列出（用存好的公钥，不弹框）");
    assert_eq!(d.confirmer.calls(), before, "列钥匙不弹框");

    // 普通：直接给
    let pem = src.private_key(&sign_req(&normal)).await.unwrap();
    assert!(pem.expose().contains("OPENSSH PRIVATE KEY"));
    assert_eq!(d.confirmer.calls(), before);
    // 高敏感：每次确认
    src.private_key(&sign_req(&high)).await.unwrap();
    src.private_key(&sign_req(&high)).await.unwrap();
    assert_eq!(d.confirmer.calls(), before + 2);
    d.confirmer.set(FakeDecision::Reject);
    assert_eq!(
        src.private_key(&sign_req(&high)).await.unwrap_err(),
        SourceError::Denied
    );
    // 不认识的钥匙
    assert_eq!(
        src.private_key(&sign_req(&fake_key(3))).await.unwrap_err(),
        SourceError::NotFound
    );

    // 访问日志：渠道 ssh，带调用方进程号
    match d
        .call(Request::Log(LogRequest {
            item_id: Some(h_id),
            ..Default::default()
        }))
        .await
    {
        Response::Log(l) => {
            let signs: Vec<_> = l
                .entries
                .iter()
                .filter(|e| e.action == LogAction::SshSign)
                .collect();
            assert_eq!(signs.len(), 3);
            assert!(signs
                .iter()
                .all(|e| e.channel == Channel::Ssh && e.pid == Some(4242)));
            assert!(signs.iter().any(|e| e.outcome == LogOutcome::Denied));
        }
        other => panic!("{other:?}"),
    }

    // 回收站里的不列
    d.call(Request::TrashItem(ItemIdRequest { item_id: n_id }))
        .await;
    assert_eq!(src.identities(&caller).await.unwrap().len(), 1);

    // 锁定：没有钥匙
    d.lock().await;
    assert!(src.identities(&caller).await.unwrap().is_empty());
    assert_eq!(
        src.private_key(&sign_req(&high)).await.unwrap_err(),
        SourceError::Locked
    );
}

#[tokio::test]
async fn rsa_sha1_requires_explicit_config_before_confirmation() {
    use pw_ssh::proto::{
        encode_request, parse_response, read_message, Request as SshRequest,
        Response as SshResponse,
    };
    use tokio::io::AsyncWriteExt;

    let rsa = ssh_key::private::RsaKeypair::random(&mut DeterministicRng::from_seed_u64(63), 2048)
        .unwrap();
    let key = PrivateKey::new(rsa.into(), "").unwrap();
    for (file, allowed) in [(None, false), (Some("[ssh]\nallow_rsa_sha1 = true"), true)] {
        let dir = tempfile::tempdir().unwrap();
        if let Some(file) = file {
            crate::sys::create_private_dir(&dir.path().join("home")).unwrap();
            std::fs::write(dir.path().join("home/config.toml"), file).unwrap();
        }
        let d = Dev::in_dir(64, dir);
        d.init_local().await;
        create_ssh_item(&d, "RSA", &key, Some(Sensitivity::High)).await;
        let addr = unique_channel(&d.dir.path().join("ssh"));
        let mut cfg = d.agent.config().ssh.clone();
        cfg.enabled = true;
        cfg.address = Some(addr.clone());
        let task = crate::ssh::start(d.agent.clone(), &cfg).unwrap();
        let status = serde_json::to_value(d.status().await).unwrap();
        assert_eq!(status["ssh_agent"]["allow_rsa_sha1"], allowed);
        #[cfg(windows)]
        let mut client = tokio::net::windows::named_pipe::ClientOptions::new()
            .open(addr)
            .unwrap();
        #[cfg(unix)]
        let mut client = tokio::net::UnixStream::connect(addr).await.unwrap();
        let mut calls = d.confirmer.calls();
        for (flags, algorithm) in [(0, "ssh-rsa"), (2, "rsa-sha2-256"), (4, "rsa-sha2-512")] {
            let request = SshRequest::Sign {
                key_blob: key.public_key().to_bytes().unwrap(),
                data: b"sample".to_vec(),
                flags: SignFlags(flags),
            };
            client.write_all(&encode_request(&request)).await.unwrap();
            let response =
                parse_response(&read_message(&mut client).await.unwrap().unwrap()).unwrap();
            if flags == 0 && !allowed {
                assert_eq!(response, SshResponse::Failure);
            } else {
                calls += 1;
                let SshResponse::Signature(bytes) = response else {
                    panic!("签名失败")
                };
                let signature = ssh_key::Signature::try_from(bytes.as_slice()).unwrap();
                assert_eq!(signature.algorithm().as_str(), algorithm);
            }
            assert_eq!(d.confirmer.calls(), calls);
        }
        task.abort();
        let _ = task.await;
    }
}

#[tokio::test]
async fn start_reports_status_and_tolerates_busy_address() {
    let d = Dev::new(61);
    let addr = unique_channel(&d.dir.path().join("ssh"));
    let cfg = SshConfig {
        enabled: true,
        address: Some(addr.clone()),
        allow_rsa_sha1: true,
    };
    let first = crate::ssh::start(d.agent.clone(), &cfg).expect("应启动");
    let s = d.status().await.ssh_agent.unwrap();
    assert!(s.running);
    assert!(s.allow_rsa_sha1);
    assert!(s.error.is_none());

    // 另一个 agent 用同一地址：不启动、记错误，本身照常工作
    let e = Dev::new(62);
    assert!(crate::ssh::start(e.agent.clone(), &cfg).is_none());
    let s = e.status().await.ssh_agent.unwrap();
    assert!(!s.running);
    assert!(s.allow_rsa_sha1);
    assert!(s.error.is_some());
    e.init_local().await;
    assert!(e.titles().await.is_empty());

    // 关掉
    let off = SshConfig {
        enabled: false,
        address: None,
        allow_rsa_sha1: false,
    };
    first.abort();
    let _ = first.await;
    assert!(crate::ssh::start(d.agent.clone(), &off).is_none());
    let s = d.status().await.ssh_agent.unwrap();
    assert!(!s.running && !s.allow_rsa_sha1 && s.error.is_some());
}

#[test]
fn config_accepts_only_explicit_boolean_true() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths {
        home: dir.path().join("data"),
        config_dir: dir.path().into(),
    };
    for (text, allowed) in [
        ("ssh.allow_rsa_sha1 = true", true),
        ("ssh.allow_rsa_sha1 = false", false),
        ("ssh.allow_rsa_sha1 = 'true'", false),
        ("ssh.allow_rsa_sha1 = true\n[", false),
        ("[ssh]", false),
    ] {
        std::fs::write(paths.config_dir.join("config.toml"), text).unwrap();
        let cfg = AgentConfig::with_paths(paths.clone(), unique_channel(dir.path()));
        assert_eq!(cfg.ssh.allow_rsa_sha1, allowed);
    }
}

/// 全系统审查：同一把钥匙同时存在普通和高敏感两个条目里时，签名一律按高敏感确认。
#[tokio::test]
async fn duplicate_key_in_high_item_always_prompts() {
    let d = Dev::new(64);
    d.init_local().await;
    let key = fake_key(7);
    // 先建高敏感、再建普通，以及反过来，各种遍历顺序都要确认
    create_ssh_item(&d, "公司里的副本", &key, Some(Sensitivity::High)).await;
    create_ssh_item(&d, "个人里的副本", &key, None).await;
    let src = AgentSshSource::new(d.agent.clone());
    let before = d.confirmer.calls();
    for _ in 0..4 {
        src.private_key(&sign_req(&key)).await.unwrap();
    }
    assert_eq!(d.confirmer.calls(), before + 4);
    d.confirmer.set(FakeDecision::Reject);
    assert_eq!(
        src.private_key(&sign_req(&key)).await.unwrap_err(),
        SourceError::Denied
    );
}
