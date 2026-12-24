//! 渠道规则（文档 §4.4、§7.2）。渠道不当作安全边界，只决定可用哪些操作；
//! 真正挡住读取的是“高敏感每次确认”（在 [`crate::agent`] 里按条目判断）。
//!
//! | 渠道 | 规则 |
//! |---|---|
//! | `mcp` | 只能用 MCP 工具需要的请求（列出、搜索、详情、历史、取值、引用、新建、修改、验证码、生成密码、模板、分组列表、状态、锁定、同步）；不能删除；不能改敏感度和“AI 可读”；`reveal` / `totp` 只对“AI 可读”条目返回值 |
//! | `cli` / `desktop` | 按敏感度规则 |
//! | `browser` | 只能用插件需要的请求（状态、锁定、唤起桌面、填充候选、搜索、详情、取值、验证码、生成密码、保存登录）；其余管理类请求一律拒绝 |
//! | `ssh` | 只在 agent 内部用，本机通道不接受 |
//!
//! 本机接入开关（`channel_config`）只有桌面程序能改：命令行和 MCP 都是 AI 能直接用的入口，
//! 不能让它们把自己重新打开。被关掉的命令行 / MCP 渠道只能查状态、锁定、唤起桌面。

use pw_proto::local::{Channel, ChannelSettings, DeniedReason, Request};

use crate::error::{AgentError, AgentResult};

/// 这个渠道能不能发这个请求（只看请求本身，不看条目）。
pub fn check_channel(channel: Channel, req: &Request) -> AgentResult<()> {
    match channel {
        Channel::Desktop if matches!(req, Request::OpenDesktop) => Err(
            AgentError::channel_not_allowed("唤起桌面仅限浏览器和命令行"),
        ),
        Channel::Browser if matches!(req, Request::Import1pux(_)) => {
            Err(AgentError::channel_not_allowed("导入仅限命令行和桌面"))
        }
        Channel::Cli if matches!(req, Request::ChannelConfig(_) | Request::McpHttpConfig(_)) => {
            Err(AgentError::channel_not_allowed(
                "本机接入开关只能在桌面程序里改",
            ))
        }
        // 命令行是 AI 能直接用的入口，不告诉它哪些条目的密码好猜
        Channel::Cli if matches!(req, Request::PasswordCheckup(_)) => Err(
            AgentError::channel_not_allowed("密码体检只能在桌面程序里用"),
        ),
        Channel::Browser => check_browser(req),
        Channel::Cli | Channel::Desktop => Ok(()),
        Channel::Ssh => Err(AgentError::channel_not_allowed(
            "ssh 渠道只在 agent 内部使用",
        )),
        Channel::Mcp => check_mcp(req),
    }
}

/// 渠道被关掉时只放行查状态、锁定、唤起桌面。
pub fn check_enabled(
    channel: Channel,
    req: &Request,
    settings: ChannelSettings,
) -> AgentResult<()> {
    if settings.allows(channel) || works_while_disabled(req) {
        return Ok(());
    }
    Err(disabled_error(channel))
}

/// 渠道被关掉时仍可用的请求（不碰条目内容）。
pub fn works_while_disabled(req: &Request) -> bool {
    matches!(
        req,
        Request::Hello(_) | Request::Status | Request::Lock | Request::OpenDesktop
    )
}

/// 请求执行期间渠道被关掉：结果不再返回（请求可能已经执行）。
pub fn disabled_after_error(channel: Channel) -> AgentError {
    match disabled_error(channel) {
        AgentError::Denied(d) => AgentError::denied(
            d.reason,
            format!("{}。这次请求的结果不再返回（可能已经执行）", d.message),
        ),
        other => other,
    }
}

/// 渠道被关掉时的拒绝（请求被拦，或连接被断开前发给对方的通知）。
pub fn disabled_error(channel: Channel) -> AgentError {
    let (what, page) = match channel {
        Channel::Mcp => ("MCP", "AI 接入"),
        _ => ("命令行", "命令行"),
    };
    AgentError::denied(
        DeniedReason::ChannelDisabled,
        format!(
            "{what}已在 1e9-PassWord 桌面程序里关闭；要用请在桌面程序「设置 → {page}」里打开（AI 智能体请告诉用户，不要绕过）"
        ),
    )
}

/// 浏览器渠道只放行插件用得到的请求。插件要渲染网页内容、接收内容脚本的消息，
/// 被攻破时不能借本机通道做导出、改备份目录、连服务端、批准设备、清空回收站、读写本机文件等管理操作。
fn check_browser(req: &Request) -> AgentResult<()> {
    match req {
        Request::Hello(_)
        | Request::Status
        | Request::Lock
        | Request::OpenDesktop
        | Request::FillCandidates(_)
        | Request::Search(_)
        | Request::List(_)
        | Request::GetItem(_)
        | Request::ListGroups
        | Request::Reveal(_)
        | Request::Totp(_)
        | Request::GeneratePassword(_)
        | Request::CheckLogin(_)
        | Request::SaveLogin(_) => Ok(()),
        other => Err(AgentError::channel_not_allowed(format!(
            "浏览器插件渠道不能使用 {}",
            other.name()
        ))),
    }
}

fn check_mcp(req: &Request) -> AgentResult<()> {
    match req {
        Request::Hello(_)
        | Request::Status
        | Request::Lock
        | Request::List(_)
        | Request::Search(_)
        | Request::GetItem(_)
        | Request::Reveal(_)
        | Request::History(_)
        | Request::ListGroups
        | Request::Templates
        | Request::Totp(_)
        | Request::GeneratePassword(_)
        | Request::Sync => Ok(()),
        Request::ResolveRefs(r) if r.purpose == pw_proto::local::RevealPurpose::Inject => Ok(()),
        Request::CreateItem(c) => {
            if c.item.sensitivity.is_some() || c.item.ai_readable {
                Err(AgentError::channel_not_allowed(
                    "AI 不能设置敏感度和“AI 可读”开关",
                ))
            } else {
                Ok(())
            }
        }
        Request::UpdateItem(u) => {
            if u.patch.touches_protected() {
                Err(AgentError::channel_not_allowed(
                    "AI 不能修改敏感度和“AI 可读”开关",
                ))
            } else if !u.patch.add_attachments.is_empty() || !u.patch.remove_attachments.is_empty()
            {
                Err(AgentError::channel_not_allowed("AI 不能增删附件"))
            } else {
                Ok(())
            }
        }
        Request::TrashItem(_) | Request::PurgeItem(_) => {
            Err(AgentError::channel_not_allowed("AI 不能删除条目"))
        }
        other => Err(AgentError::channel_not_allowed(format!(
            "AI（MCP）渠道不能使用 {}",
            other.name()
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pw_core::model::{ItemPatch, Sensitivity};
    use pw_core::uuid::Uuid;
    use pw_proto::local::*;

    fn draft() -> ItemDraft {
        ItemDraft {
            template: "api_key".into(),
            title: "OpenAI".into(),
            urls: vec![],
            fields: vec![],
            notes: String::new(),
            tags: vec![],
            sensitivity: None,
            ai_readable: false,
        }
    }

    fn denied(r: AgentResult<()>) -> bool {
        matches!(
            r,
            Err(AgentError::Denied(Denied {
                reason: DeniedReason::ChannelNotAllowed,
                ..
            }))
        )
    }

    #[test]
    fn open_desktop_is_only_for_browser_and_cli() {
        let req = Request::OpenDesktop;
        assert!(req.works_while_locked());
        assert_eq!(req.name(), "open_desktop");
        assert_eq!(
            serde_json::to_value(&req).unwrap(),
            serde_json::json!({"type":"open_desktop"})
        );
        for channel in [Channel::Browser, Channel::Cli] {
            check_channel(channel, &req).unwrap();
        }
        for channel in [Channel::Mcp, Channel::Ssh, Channel::Desktop] {
            assert!(denied(check_channel(channel, &req)));
        }
    }

    #[test]
    fn password_checkup_is_only_for_desktop() {
        let req = Request::PasswordCheckup(PasswordCheckupRequest::default());
        assert!(!req.works_while_locked());
        check_channel(Channel::Desktop, &req).unwrap();
        for channel in [Channel::Cli, Channel::Mcp, Channel::Browser, Channel::Ssh] {
            assert!(denied(check_channel(channel, &req)));
        }
    }

    #[test]
    fn mcp_cannot_delete_or_change_protection() {
        let id = Uuid::from_u128(1);
        assert!(denied(check_channel(
            Channel::Mcp,
            &Request::TrashItem(ItemIdRequest { item_id: id })
        )));
        assert!(denied(check_channel(
            Channel::Mcp,
            &Request::PurgeItem(ItemIdRequest { item_id: id })
        )));
        let patch = ItemPatch {
            sensitivity: Some(Sensitivity::Normal),
            ..Default::default()
        };
        assert!(denied(check_channel(
            Channel::Mcp,
            &Request::UpdateItem(UpdateItemRequest {
                item_id: id,
                base_version: None,
                patch,
                move_to_group: None
            })
        )));
        let patch = ItemPatch {
            ai_readable: Some(true),
            ..Default::default()
        };
        assert!(denied(check_channel(
            Channel::Mcp,
            &Request::UpdateItem(UpdateItemRequest {
                item_id: id,
                base_version: None,
                patch,
                move_to_group: None
            })
        )));
        let mut d = draft();
        d.ai_readable = true;
        assert!(denied(check_channel(
            Channel::Mcp,
            &Request::CreateItem(CreateItemRequest {
                group_id: id,
                item: d
            })
        )));
        let mut d = draft();
        d.sensitivity = Some(Sensitivity::Normal);
        assert!(denied(check_channel(
            Channel::Mcp,
            &Request::CreateItem(CreateItemRequest {
                group_id: id,
                item: d
            })
        )));
        assert!(denied(check_channel(Channel::Mcp, &Request::EmergencyKit)));
        assert!(denied(check_channel(
            Channel::Mcp,
            &Request::Export(ExportRequest { path: "x".into() })
        )));
        assert!(denied(check_channel(
            Channel::Mcp,
            &Request::Unlock(UnlockRequest {
                password: "x".into()
            })
        )));
    }

    #[test]
    fn mcp_allowed_set() {
        let id = Uuid::from_u128(1);
        for r in [
            Request::Status,
            Request::List(ListRequest::default()),
            Request::ListGroups,
            Request::Templates,
            Request::CreateItem(CreateItemRequest {
                group_id: id,
                item: draft(),
            }),
            Request::UpdateItem(UpdateItemRequest {
                item_id: id,
                base_version: None,
                patch: ItemPatch {
                    title: Some("x".into()),
                    ..Default::default()
                },
                move_to_group: None,
            }),
        ] {
            assert!(check_channel(Channel::Mcp, &r).is_ok(), "{}", r.name());
        }
    }

    #[test]
    fn browser_is_limited_to_extension_requests() {
        let id = Uuid::from_u128(1);
        for r in [
            Request::Status,
            Request::Lock,
            Request::OpenDesktop,
            Request::FillCandidates(FillCandidatesRequest {
                url: "https://example.test".into(),
            }),
            Request::CheckLogin(CheckLoginRequest {
                url: "https://example.test".into(),
                username: "u".into(),
                password: "x".into(),
                current_password: None,
                item_id: None,
            }),
            Request::Reveal(RevealRequest {
                item_id: id,
                field_ids: vec![],
                version: None,
                purpose: RevealPurpose::Fill,
            }),
            Request::GeneratePassword(Default::default()),
        ] {
            assert!(check_channel(Channel::Browser, &r).is_ok(), "{}", r.name());
        }
        for r in [
            Request::TrashItem(ItemIdRequest { item_id: id }),
            Request::PurgeItem(ItemIdRequest { item_id: id }),
            Request::EmergencyKit,
            Request::Export(ExportRequest { path: "x".into() }),
            Request::BackupConfig(BackupConfigRequest::default()),
            Request::ServerDisconnect,
            Request::ApproveDevice(ApproveDeviceRequest {
                pairing_code: "123456".into(),
                enrollment_id: None,
            }),
            Request::SaveAttachment(SaveAttachmentRequest {
                item_id: id,
                blob_id: id,
                path: "x".into(),
            }),
            Request::Unlock(UnlockRequest {
                password: "x".into(),
            }),
            Request::UpdateItem(UpdateItemRequest {
                item_id: id,
                base_version: None,
                patch: ItemPatch::default(),
                move_to_group: None,
            }),
        ] {
            assert!(denied(check_channel(Channel::Browser, &r)), "{}", r.name());
        }
    }

    #[test]
    fn only_desktop_can_change_channel_switches() {
        let r = Request::ChannelConfig(ChannelConfigRequest {
            cli: Some(true),
            mcp: Some(true),
        });
        assert!(check_channel(Channel::Desktop, &r).is_ok());
        for c in [Channel::Cli, Channel::Mcp, Channel::Browser] {
            assert!(denied(check_channel(c, &r)), "{c:?}");
        }
    }

    #[test]
    fn disabled_channel_only_keeps_status_lock_and_open_desktop() {
        let id = Uuid::from_u128(1);
        let off = ChannelSettings {
            cli: false,
            mcp: false,
        };
        for c in [Channel::Cli, Channel::Mcp] {
            for r in [Request::Status, Request::Lock, Request::OpenDesktop] {
                assert!(check_enabled(c, &r, off).is_ok(), "{c:?} {}", r.name());
            }
            for r in [
                Request::Search(SearchRequest {
                    query: "x".into(),
                    group_id: None,
                    limit: None,
                }),
                Request::GetItem(GetItemRequest {
                    item_id: id,
                    version: None,
                }),
                Request::Sync,
            ] {
                assert!(
                    matches!(
                        check_enabled(c, &r, off),
                        Err(AgentError::Denied(Denied {
                            reason: DeniedReason::ChannelDisabled,
                            ..
                        }))
                    ),
                    "{c:?} {}",
                    r.name()
                );
            }
        }
        // 桌面和浏览器不受影响；只关 MCP 时命令行照常
        for c in [Channel::Desktop, Channel::Browser] {
            assert!(check_enabled(c, &Request::Sync, off).is_ok());
        }
        let mcp_off = ChannelSettings {
            cli: true,
            mcp: false,
        };
        assert!(check_enabled(Channel::Cli, &Request::Sync, mcp_off).is_ok());
        assert!(check_enabled(Channel::Mcp, &Request::Sync, mcp_off).is_err());
    }

    #[test]
    fn local_channels_allow_trash_and_emergency_kit_but_ssh_cannot_connect() {
        let id = Uuid::from_u128(1);
        for c in [Channel::Cli, Channel::Desktop] {
            assert!(check_channel(c, &Request::TrashItem(ItemIdRequest { item_id: id })).is_ok());
            assert!(check_channel(c, &Request::EmergencyKit).is_ok());
        }
        assert!(denied(check_channel(Channel::Ssh, &Request::Status)));
    }
}
