//! 浏览器插件用的请求：按网址和端口找候选、判断刚提交的登录是否已保存、更新已有条目。

use super::*;

/// 建一条只有网址不同的登录。
async fn login(d: &Dev, title: &str, url: &str, user: &str, pass: &str, s: Sensitivity) -> Uuid {
    let mut item = draft(title, pass, Some(s), false);
    item.urls = vec![url.into()];
    item.fields[0].value = SecretString::from(user);
    match d
        .call(Request::CreateItem(CreateItemRequest {
            group_id: d.default_group().await,
            item,
        }))
        .await
    {
        Response::ItemSaved(s) => s.item_id,
        other => panic!("{other:?}"),
    }
}

async fn candidates(d: &Dev, url: &str) -> Vec<FillCandidate> {
    match d
        .call_as(
            Channel::Browser,
            Request::FillCandidates(FillCandidatesRequest { url: url.into() }),
        )
        .await
    {
        Response::FillCandidates(c) => c.candidates,
        other => panic!("{other:?}"),
    }
}

async fn check(d: &Dev, url: &str, user: &str, pass: &str, old: Option<&str>) -> LoginCheck {
    check_picked(d, url, user, pass, old, None).await
}

async fn check_picked(
    d: &Dev,
    url: &str,
    user: &str,
    pass: &str,
    old: Option<&str>,
    item_id: Option<Uuid>,
) -> LoginCheck {
    match d
        .call_as(
            Channel::Browser,
            Request::CheckLogin(CheckLoginRequest {
                url: url.into(),
                username: user.into(),
                password: pass.into(),
                current_password: old.map(SecretString::from),
                item_id,
            }),
        )
        .await
    {
        Response::LoginCheck(c) => c,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn candidates_put_same_port_first_and_name_the_site() {
    let d = Dev::new(140);
    d.init_local().await;
    let n = Sensitivity::Normal;
    login(&d, "A 旧系统", "http://192.0.2.10:8080", "a", "p", n).await;
    login(&d, "B 没写端口", "192.0.2.10", "b", "p", n).await;
    login(&d, "C 本系统", "https://192.0.2.10:9527/login", "c", "p", n).await;

    let got = candidates(&d, "https://192.0.2.10:9527/index").await;
    let brief: Vec<_> = got
        .iter()
        .map(|c| (c.title.as_str(), c.same_port, c.site.as_str(), c.http_ok))
        .collect();
    assert_eq!(
        brief,
        vec![
            ("C 本系统", true, "192.0.2.10:9527", false),
            ("A 旧系统", false, "192.0.2.10:8080", true),
            ("B 没写端口", false, "192.0.2.10", false),
        ]
    );
    // http 和 https 的默认端口算同一个
    assert!(candidates(&d, "http://192.0.2.10/")
        .await
        .iter()
        .any(|c| c.title == "B 没写端口" && c.same_port));
}

#[tokio::test]
async fn urls_without_scheme_but_with_port_match() {
    let d = Dev::new(141);
    d.init_local().await;
    let n = Sensitivity::Normal;
    login(&d, "域名带端口", "git.example.test:8443", "a", "p", n).await;
    login(&d, "本机", "localhost:3000", "a", "p", n).await;
    login(&d, "不是网址", "mailto:a@example.test", "a", "p", n).await;
    let git = candidates(&d, "https://git.example.test:8443/").await;
    assert_eq!(git.len(), 1);
    assert!(git[0].same_port);
    assert_eq!(candidates(&d, "http://localhost:3000/").await.len(), 1);
}

#[tokio::test]
async fn check_login_tells_same_changed_and_new() {
    let d = Dev::new(142);
    d.init_local().await;
    let n = Sensitivity::Normal;
    let id = login(&d, "甲", "https://a.example.test", "Alice", "old-pw", n).await;
    let url = "https://a.example.test/login";

    let same = check(&d, url, " alice ", "old-pw", None).await;
    assert_eq!(
        (same.status, same.item_id),
        (LoginCheckStatus::Same, Some(id))
    );
    // 同一注册域名下用的是同一套账号密码，也不用再存
    let sso = check(&d, "https://b.example.test/", "alice", "old-pw", None).await;
    assert_eq!(sso.status, LoginCheckStatus::Same);

    let changed = check(&d, url, "alice", "new-pw", None).await;
    assert_eq!(
        (changed.status, changed.item_id, changed.title.as_deref()),
        (LoginCheckStatus::Changed, Some(id), Some("甲"))
    );
    for (url, user) in [
        (url, "bob"),
        // 别的端口、别的主机上的同名账号是另一个账号，不能当成改密码
        ("https://a.example.test:8443/", "alice"),
        ("https://b.example.test/", "alice"),
    ] {
        let c = check(&d, url, user, "new-pw", None).await;
        assert_eq!(
            (c.status, c.item_id),
            (LoginCheckStatus::New, None),
            "{url}"
        );
    }
    assert_eq!(d.confirmer.calls(), 0);
}

#[tokio::test]
async fn check_login_finds_account_on_change_password_page() {
    let d = Dev::new(143);
    d.init_local().await;
    let n = Sensitivity::Normal;
    let url = "https://a.example.test/settings";
    let a = login(&d, "甲", "https://a.example.test", "alice", "pw-a", n).await;
    // 只有一个账号时不需要旧密码
    let only = check(&d, url, "", "fresh", None).await;
    assert_eq!(
        (only.status, only.item_id),
        (LoginCheckStatus::Changed, Some(a))
    );

    let b = login(&d, "乙", "https://a.example.test", "bob", "pw-b", n).await;
    let by_old = check(&d, url, "", "fresh", Some("pw-b")).await;
    assert_eq!(
        (by_old.status, by_old.item_id),
        (LoginCheckStatus::Changed, Some(b))
    );
    // 分不清是哪个账号时不乱改
    let unsure = check(&d, url, "", "fresh", None).await;
    assert_eq!(unsure.status, LoginCheckStatus::New);
}

#[tokio::test]
async fn check_login_does_not_guess_between_accounts_with_the_same_name() {
    let d = Dev::new(148);
    d.init_local().await;
    let n = Sensitivity::Normal;
    let url = "https://a.example.test/login";
    let a = login(&d, "租户一", "https://a.example.test", "alice", "pw-a", n).await;
    let b = login(&d, "租户二", "https://a.example.test", "alice", "pw-b", n).await;
    let bob = login(&d, "别人", "https://a.example.test", "bob", "pw-c", n).await;
    let ask = |old, picked| check_picked(&d, url, "alice", "fresh", old, picked);
    let changed = |id| (LoginCheckStatus::Changed, Some(id));
    let brief = |c: LoginCheck| (c.status, c.item_id);

    // 分不清就当新登录，不覆盖任何一个
    assert_eq!(brief(ask(None, None).await), (LoginCheckStatus::New, None));
    // 用户刚选过的、旧密码对得上的，都能认出来
    assert_eq!(brief(ask(None, Some(a)).await), changed(a));
    assert_eq!(brief(ask(None, Some(b)).await), changed(b));
    assert_eq!(brief(ask(Some("pw-b"), None).await), changed(b));
    // 旧密码明确指向另一个时以旧密码为准；旧密码谁都对不上时以选过的为准
    assert_eq!(brief(ask(Some("pw-b"), Some(a)).await), changed(b));
    assert_eq!(brief(ask(Some("typo"), Some(a)).await), changed(a));
    // 旧密码同时对得上另外两个：不猜，也不去改选过的那个
    login(&d, "租户三", "https://a.example.test", "alice", "pw-b", n).await;
    assert_eq!(
        brief(ask(Some("pw-b"), Some(a)).await),
        (LoginCheckStatus::New, None)
    );
    // 选过的条目用户名对不上，不能算
    assert_eq!(
        brief(ask(None, Some(bob)).await),
        (LoginCheckStatus::New, None)
    );
}

#[tokio::test]
async fn check_login_never_compares_high_sensitivity_passwords() {
    let d = Dev::new(144);
    d.init_local().await;
    let id = login(
        &d,
        "机密",
        "https://a.example.test",
        "alice",
        "secret",
        Sensitivity::High,
    )
    .await;
    let url = "https://a.example.test/login";
    // 猜对和猜错的结论必须一样
    let right = check(&d, url, "alice", "secret", None).await;
    let wrong = check(&d, url, "alice", "guess", None).await;
    assert_eq!(right, wrong);
    assert_eq!(
        (right.status, right.item_id),
        (LoginCheckStatus::Exists, Some(id))
    );
    let old_right = check(&d, url, "", "x", Some("secret")).await;
    let old_wrong = check(&d, url, "", "x", Some("guess")).await;
    assert_eq!(old_right, old_wrong);
    assert_eq!(d.confirmer.calls(), 0);
}

#[tokio::test]
async fn updating_a_login_keeps_one_url_per_site() {
    let d = Dev::new(145);
    d.init_local().await;
    let id = login(
        &d,
        "甲",
        "https://a.example.test/login",
        "alice",
        "old",
        Sensitivity::Normal,
    )
    .await;
    for (url, urls) in [
        ("https://a.example.test/change", 1),
        ("https://a.example.test:8443/", 2),
    ] {
        let r = d
            .call_as(
                Channel::Browser,
                Request::SaveLogin(SaveLoginRequest {
                    url: url.into(),
                    username: "alice".into(),
                    password: format!("new-{urls}").as_str().into(),
                    title: None,
                    group_id: None,
                    item_id: Some(id),
                }),
            )
            .await;
        assert!(matches!(r, Response::ItemSaved(_)), "{r:?}");
        assert_eq!(d.item(id).await.summary.urls.len(), urls, "{url}");
    }
    assert_eq!(d.titles().await.len(), 1);
}

#[tokio::test]
async fn recently_used_login_comes_first_within_the_same_rank() {
    let d = Dev::new(146);
    d.init_local().await;
    let n = Sensitivity::Normal;
    login(&d, "A", "https://a.example.test", "a", "p", n).await;
    let b = login(&d, "B", "https://a.example.test", "b", "p", n).await;
    let other = login(&d, "别的端口", "https://a.example.test:8443", "c", "p", n).await;
    let order = || async {
        candidates(&d, "https://a.example.test/")
            .await
            .into_iter()
            .map(|c| c.title)
            .collect::<Vec<_>>()
    };
    let read = |item_id, purpose| {
        d.call_as(
            Channel::Browser,
            Request::Reveal(RevealRequest {
                item_id,
                version: None,
                field_ids: vec![],
                purpose,
            }),
        )
    };
    // 只是看一眼不算用过
    read(b, RevealPurpose::Display).await;
    assert_eq!(order().await, ["A", "B", "别的端口"]);
    read(b, RevealPurpose::Fill).await;
    // 用过的也不会越过端口更匹配的
    read(other, RevealPurpose::Copy).await;
    assert_eq!(order().await, ["B", "A", "别的端口"]);
}

#[tokio::test]
async fn new_login_goes_to_the_chosen_group() {
    let d = Dev::new(147);
    d.init_local().await;
    let default = d.default_group().await;
    let target = match d
        .call(Request::CreateGroup(CreateGroupRequest {
            name: "工作".into(),
            icon: String::new(),
            default_sensitivity: Sensitivity::Normal,
        }))
        .await
    {
        Response::GroupSaved(g) => g.group_id,
        other => panic!("{other:?}"),
    };
    match d.call_as(Channel::Browser, Request::ListGroups).await {
        Response::Groups(g) => {
            assert_eq!(g.groups.len(), 2);
            for g in g.groups {
                assert_eq!(g.is_default, g.id == default, "{}", g.name);
            }
        }
        other => panic!("{other:?}"),
    }
    for (group_id, want) in [(None, default), (Some(target), target)] {
        let r = d
            .call_as(
                Channel::Browser,
                Request::SaveLogin(SaveLoginRequest {
                    url: "https://a.example.test/".into(),
                    username: "alice".into(),
                    password: "pw".into(),
                    title: Some("我的标题".into()),
                    group_id,
                    item_id: None,
                }),
            )
            .await;
        match r {
            Response::ItemSaved(s) => assert_eq!(s.group_id, want),
            other => panic!("{other:?}"),
        }
    }
    assert!(d.titles().await.iter().all(|t| t == "我的标题"));
}
