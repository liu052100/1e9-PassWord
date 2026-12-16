use super::*;
use pw_core::share::Role;

fn permission(role: Role) -> &'static str {
    match role {
        Role::Read => "只读",
        Role::Edit => "可编辑",
    }
}
fn terminal() -> bool {
    stdout_is_terminal() && std::io::stdin().is_terminal() && std::io::stderr().is_terminal()
}
fn interactive() -> Result<()> {
    if terminal() {
        Ok(())
    } else {
        Err(CliError::Refused(
            "请在交互式终端中操作共享链接或核对码".into(),
        ))
    }
}
fn yes(msg: &str) -> Result<()> {
    if prompt::confirm(msg)? == Some(true) {
        Ok(())
    } else {
        Err(CliError::Other("已取消".into()))
    }
}
fn name(s: Option<String>) -> Result<String> {
    s.map_or_else(|| prompt::read_line("昵称"), Ok)
}
fn id(s: &str) -> Result<Uuid> {
    Uuid::parse_str(s).map_err(|_| CliError::Usage("编号格式不正确".into()))
}
fn print_roster(g: &ShareGroup) {
    if let Some(list) = &g.confirm_recipients {
        eprintln!("将收到新组钥匙的成员名单");
        if list.is_empty() {
            eprintln!("无人");
        }
        for m in list {
            eprintln!("{}  {}  {}", m.member_id, m.member_name, permission(m.role));
        }
    }
}
fn print_groups(l: &ShareList) {
    if l.groups.is_empty() {
        println!("暂无共享分组");
    }
    for g in &l.groups {
        println!("分组 {}", g.group_id);
        if let Some(t) = g.rotation_id {
            println!("正在换钥匙  {t}");
        }
        if let Some(i) = g.blocked_item_id {
            println!("条目 {i} 无法解密，换钥匙暂停，本组暂时不能写入。可用 pw share rotation {} abort 中止，修复后 retry 或换设备接手。",g.group_id);
        }
        print_roster(g);
        for i in &g.invites {
            println!(
                "邀请 {}  {:?}  {}  到期 {}",
                i.inv,
                i.state,
                permission(i.role),
                fmt_time(&i.expires_at)
            );
        }
        for i in &g.awaiting_invites {
            println!("邀请记录尚未同步  {i}");
        }
        for p in &g.pending {
            let status = match p.status {
                PendingStatus::Ready => "待批准",
                PendingStatus::WaitingReveal => "等待公布",
                PendingStatus::RejectOnly => "申请校验失败或错码已达五次，只能拒绝并重新邀请",
            };
            println!(
                "{status}  {}  {}  {}",
                p.member_id,
                p.member_name,
                permission(p.role)
            );
        }
        for m in &g.members {
            println!(
                "成员 {}  {}  {}  {:?}  加入 {}  最后同步 {}",
                m.member_id,
                m.member_name,
                permission(m.role),
                m.status,
                fmt_time(&m.joined_at),
                m.last_sync_at
                    .as_ref()
                    .map(fmt_time)
                    .unwrap_or_else(|| "无".into())
            );
        }
    }
}
fn safe(v: &ShareJoinState) -> serde_json::Value {
    let mut value = json!(v);
    if !terminal() {
        if let Some(obj) = value.as_object_mut() {
            obj.remove("code");
        }
    }
    value
}
fn print_join(v: &ShareJoinState) {
    use ShareJoinStatus::*;
    print!(
        "{}  {} · {}  {}  ",
        v.join_id,
        v.owner_name,
        v.group_name,
        permission(v.role)
    );
    match &v.status {
        Preview {} => println!("预览"),
        Submitting {} => println!("正在核实提交结果"),
        WaitingOwner {} => println!("等待主人上线"),
        Pending { code } if terminal() => println!("待批准，核对码 {}", code.expose()),
        Pending { .. } => println!("待批准，请在交互终端查看核对码"),
        Approved { link_id } => println!("已加入，连接 {link_id}，可用 pw share leave 退出"),
        Rejected {} => println!("已拒绝"),
        Expired {} => println!("已过期"),
        Cancelled {} => println!("已取消"),
        Failed {} => println!("申请失败或无法核验，请重查状态或让主人拒绝后重新邀请"),
    }
}
/// 已加入共享的同步错误，给人看的说法。
fn link_error(code: &LocalErrorCode) -> String {
    match code {
        LocalErrorCode::TokenRevoked => {
            "主人的服务器拒绝了访问，可能已被移出这个共享分组；再确认几次无误后，本机会自动清除这个分组的缓存".into()
        }
        LocalErrorCode::ServerUnreachable => "连不上主人的服务器，稍后会自动重试".into(),
        LocalErrorCode::RollbackDetected => "共享记录校验失败，可能被替换或回滚".into(),
        other => format!("同步出错：{}", other.as_str()),
    }
}
async fn list(s: &Session) -> Result<ShareList> {
    expect!(s.call(Request::ShareList).await?, Response::ShareList)
}
async fn progress(s: &Session, r: Request) -> Result<()> {
    let v = expect!(s.call(r).await?, Response::ShareJoinState)?;
    s.out(&safe(&v), || print_join(&v));
    Ok(())
}
fn missing() -> CliError {
    CliError::Other("找不到此编号，请先运行 pw share ls".into())
}
pub(super) async fn run(s: &Session, cmd: ShareCmd) -> Result<()> {
    use ShareCmd::*;
    let req = match cmd {
        Ls => {
            let l = list(s).await?;
            s.out(&l, || print_groups(&l));
            return Ok(());
        }
        Invite {
            group,
            name: n,
            role,
        } => {
            interactive()?;
            let mut r = ShareInviteRequest {
                group_id: lookup::find_group(s, &group).await?.id,
                owner_name: name(n)?,
                role: role.into(),
                current_password: None,
            };
            let mut resp = s.call(Request::ShareInvite(r.clone())).await?;
            if matches!(&resp,Response::Error(e) if e.code==LocalErrorCode::InvalidRequest&&e.message=="首次共享需要当前主密码")
            {
                r.current_password = Some(prompt::read_secret("当前主密码", false)?);
                resp = s.call(Request::ShareInvite(r)).await?;
            }
            let v = expect!(resp, Response::ShareInvited)?;
            s.out(&v, || {
                println!(
                    "邀请链接只显示一次，到期 {}\n{}",
                    fmt_time(&v.expires_at),
                    v.url.expose()
                )
            });
            return Ok(());
        }
        InviteCancel { inv } => {
            let inv = id(&inv)?;
            let g = list(s)
                .await?
                .groups
                .into_iter()
                .find(|g| g.invites.iter().any(|i| i.inv == inv))
                .ok_or_else(missing)?;
            Request::ShareInviteCancel(ShareInviteCancelRequest {
                group_id: g.group_id,
                inv,
            })
        }
        Approve { ref member }
        | Reject { ref member }
        | Role { ref member, .. }
        | Remove { ref member } => {
            let member_id = id(member)?;
            let g = list(s)
                .await?
                .groups
                .into_iter()
                .find(|g| {
                    g.pending.iter().any(|v| v.member_id == member_id)
                        || g.members.iter().any(|v| v.member_id == member_id)
                })
                .ok_or_else(missing)?;
            let group_id = g.group_id;
            let r = ShareMemberRequest {
                group_id,
                member_id,
            };
            match cmd {
                Approve { .. } => {
                    let p = g
                        .pending
                        .iter()
                        .find(|v| v.member_id == member_id)
                        .ok_or_else(missing)?;
                    match p.status {
                        PendingStatus::RejectOnly => {
                            return Err(CliError::Other("只能拒绝并重新邀请".into()))
                        }
                        PendingStatus::WaitingReveal => {
                            return Err(CliError::Other("等待主人公布".into()))
                        }
                        PendingStatus::Ready => {}
                    }
                    interactive()?;
                    eprintln!(
                        "分组 {group_id}  申请人 {}  {}",
                        p.member_name,
                        permission(p.role)
                    );
                    Request::ShareApprove(ShareApproveRequest {
                        group_id,
                        member_id,
                        code: prompt::read_secret("对方提供的六位核对码", false)?,
                    })
                }
                Reject { .. } => Request::ShareReject(r),
                Role { role, .. } => Request::ShareSetRole(ShareSetRoleRequest {
                    group_id,
                    member_id,
                    role: role.into(),
                }),
                _ => Request::ShareRemove(r),
            }
        }
        Rotation { group, action } => {
            let group_id = lookup::find_group(s, &group).await?.id;
            let g = list(s)
                .await?
                .groups
                .into_iter()
                .find(|g| g.group_id == group_id)
                .ok_or_else(missing)?;
            let rotation_id = g.rotation_id.ok_or_else(missing)?;
            let action = match action {
                BatchAction::Abort => RotationAction::Abort,
                BatchAction::Retry => {
                    if g.confirm_recipients.is_some() {
                        print_roster(&g);
                        yes("确认以上名单并继续换钥匙？")?;
                    }
                    RotationAction::Retry
                }
            };
            Request::ShareRotation(ShareRotationRequest {
                group_id,
                rotation_id,
                action,
            })
        }
        Join { name: n } => {
            interactive()?;
            let url = prompt::read_secret("邀请链接", false)?;
            let v = expect!(
                s.call(Request::ShareJoin(ShareJoinRequest::Preview {
                    url,
                    member_name: name(n)?
                }))
                .await?,
                Response::ShareJoinState
            )?;
            if !matches!(v.status, ShareJoinStatus::Preview {}) {
                return Err(missing());
            }
            yes(&format!(
                "加入 {} 的分组「{}」（{}）？",
                v.owner_name,
                v.group_name,
                permission(v.role)
            ))?;
            return progress(
                s,
                Request::ShareJoin(ShareJoinRequest::Accept { join_id: v.join_id }),
            )
            .await;
        }
        Joins => {
            let joins = match s.call(Request::ShareJoins).await? {
                Response::ShareJoins { joins } => joins,
                v => return Err(crate::error::fail(v)),
            };
            s.out(
                &json!({"joins":joins.iter().map(safe).collect::<Vec<_>>()}),
                || {
                    if joins.is_empty() {
                        println!("暂无进行中的申请");
                    }
                    for v in &joins {
                        print_join(v);
                    }
                },
            );
            return Ok(());
        }
        Status { join_id: Some(v) } => {
            return progress(
                s,
                Request::ShareJoinStatus(ShareJoinStatusRequest { join_id: id(&v)? }),
            )
            .await
        }
        Status { join_id: None } => {
            let status = expect!(s.call(Request::Status).await?, Response::Status)?;
            s.out(&status.shared_groups, || {
                if status.shared_groups.is_empty() {
                    println!("暂无已加入的共享");
                }
                for g in &status.shared_groups {
                    println!(
                        "连接 {}  分组 {}  {}  最近同步 {}",
                        g.link_id,
                        g.group_id,
                        permission(g.role),
                        g.last_sync_at
                            .as_ref()
                            .map(fmt_time)
                            .unwrap_or_else(|| "无".into()),
                    );
                    if let Some(e) = &g.error {
                        println!("{}", link_error(e));
                    }
                    if g.rotating {
                        println!("正在换钥匙");
                    }
                    if g.local_only {
                        println!("升级你的服务器后才能在你的其他设备上看到共享分组");
                    }
                }
            });
            return Ok(());
        }
        Cancel { join_id } => {
            return progress(
                s,
                Request::ShareJoin(ShareJoinRequest::Cancel {
                    join_id: id(&join_id)?,
                }),
            )
            .await
        }
        Leave {
            link_id,
            force_local,
        } => {
            let link_id = id(&link_id)?;
            yes(if force_local {
                "仅本机强制退出？未发修改会丢失，主人端令牌仍可能有效，其他设备不退出。"
            } else {
                "退出共享并清除本机缓存？"
            })?;
            Request::ShareLeave(ShareLeaveRequest {
                link_id,
                force_local,
            })
        }
    };
    let removed = matches!(req, Request::ShareRemove(_));
    expect_ok(s.call(req).await?)?;
    s.out(&json!({"ok":true}), || {
        if removed {
            println!("成员已移除，请逐个修改对方看过的密码。")
        } else {
            println!("已完成")
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::link_error;
    use pw_proto::local::LocalErrorCode;

    #[test]
    fn removed_member_gets_a_plain_explanation_not_a_raw_code() {
        let text = link_error(&LocalErrorCode::TokenRevoked);
        assert!(text.contains("移出"), "{text}");
        assert!(text.contains("自动清除"), "{text}");
        assert!(!text.contains("token_revoked"), "{text}");
        assert!(link_error(&LocalErrorCode::ServerUnreachable).contains("连不上"));
        assert!(link_error(&LocalErrorCode::Internal).contains("internal"));
    }
}
