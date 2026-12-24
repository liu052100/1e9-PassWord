//! 密码体检：只返回结论；高敏感条目不确认就不查，也不能借“重复”试出它的密码。

use super::*;

/// 假的强密码。
const STRONG: &str = "kV7#xw2!Rp9$Lm4@Zq";

async fn add(d: &Dev, title: &str, user: &str, pass: &str, s: Sensitivity) -> Uuid {
    let mut item = draft(title, pass, Some(s), false);
    item.urls = vec![];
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

async fn run(d: &Dev, include_high: bool) -> Response {
    d.call_as(
        Channel::Desktop,
        Request::PasswordCheckup(PasswordCheckupRequest { include_high }),
    )
    .await
}

async fn checkup(d: &Dev, include_high: bool) -> PasswordCheckup {
    match run(d, include_high).await {
        Response::PasswordCheckup(c) => c,
        other => panic!("{other:?}"),
    }
}

async fn last_log(d: &Dev) -> LogEntry {
    match d
        .call_as(Channel::Desktop, Request::Log(LogRequest::default()))
        .await
    {
        Response::Log(l) => l.entries.into_iter().next().unwrap(),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn finds_weak_passwords_with_reasons() {
    let d = Dev::new(150);
    d.init_local().await;
    let n = Sensitivity::Normal;
    for (title, pass) in [
        ("常见", "password1"),
        ("键盘", "zxcvfr"),
        ("重复", "aaaaaaaa"),
        ("example", "Example2024"),
        ("短", "x7Kq"),
        ("强", STRONG),
        ("空", ""),
    ] {
        add(&d, title, "", pass, n).await;
    }
    let c = checkup(&d, false).await;
    assert_eq!((c.checked, c.high_skipped), (6, 0));
    let reason = |t: &str| {
        c.weak
            .iter()
            .find(|w| w.entry.title == t)
            .map(|w| (w.very_weak, w.reason))
    };
    assert_eq!(reason("常见"), Some((true, WeakReason::Common)));
    assert_eq!(reason("重复"), Some((true, WeakReason::Repeated)));
    assert_eq!(reason("example").map(|r| r.1), Some(WeakReason::Personal));
    assert_eq!(reason("短").map(|r| r.1), Some(WeakReason::Simple));
    assert!(reason("键盘").is_some());
    assert_eq!(reason("强"), None);
    // 最弱的在前
    let flags: Vec<bool> = c.weak.iter().map(|w| w.very_weak).collect();
    assert!(flags.is_sorted_by(|a, b| a >= b), "{flags:?}");
    assert!(c.reused.is_empty());
    assert_eq!(d.confirmer.calls(), 0);

    let log = last_log(&d).await;
    assert_eq!(
        (log.action, log.outcome, log.item_id),
        (LogAction::Read, LogOutcome::Allowed, None)
    );
    let text = serde_json::to_string(&(&c, &log)).unwrap();
    for secret in ["password1", "aaaaaaaa", "Example2024", "x7Kq", STRONG] {
        assert!(!text.contains(secret));
    }
}

#[tokio::test]
async fn words_from_title_username_and_url_count_as_personal() {
    let d = Dev::new(154);
    d.init_local().await;
    for pass in ["wiki2024", "CorpDemo#99", "reader_77"] {
        let mut item = draft("团队 Wiki（测试）", pass, Some(Sensitivity::Normal), false);
        item.urls = vec![];
        item.fields[0].value = SecretString::from("wiki_reader@corp-demo.example");
        // 内置登录模板的网址填在 url 字段里
        let mut url = item.fields[0].clone();
        url.label = "网址".into();
        url.kind = FieldKind::Url;
        url.value = SecretString::from("https://wiki.corp-demo.example/login");
        item.fields.push(url);
        d.call(Request::CreateItem(CreateItemRequest {
            group_id: d.default_group().await,
            item,
        }))
        .await;
    }
    let c = checkup(&d, false).await;
    let reasons: Vec<_> = c.weak.iter().map(|w| w.reason).collect();
    assert_eq!(reasons, vec![WeakReason::Personal; 3]);
}

#[test]
fn long_keys_full_of_lookalike_symbols_are_quick() {
    // 100 个字符全是能换成字母的符号：整串算一遍要几百毫秒，几百条就超过通道的等待时间
    let key: String = "4@8({[<3691!|70$5+%2".chars().cycle().take(100).collect();
    let mut mixed: Vec<char> = key.chars().collect();
    for i in 0..mixed.len() {
        mixed.swap(i, (i * 37 + 11) % 100);
    }
    let key: String = mixed.into_iter().collect();
    let t = std::time::Instant::now();
    assert!(crate::checkup::weakness(&key, &[]).is_none());
    assert!(t.elapsed().as_secs() < 5, "{:?}", t.elapsed());
    // 开头不够强的长密码仍然看整串
    assert!(crate::checkup::weakness(&"a".repeat(200), &[]).is_some());
}

#[tokio::test]
async fn groups_reused_passwords_across_items() {
    let d = Dev::new(151);
    d.init_local().await;
    let n = Sensitivity::Normal;
    add(&d, "乙", "u2", STRONG, n).await;
    add(&d, "甲", "u1", STRONG, n).await;
    let gone = add(&d, "回收站里的", "u3", STRONG, n).await;
    d.call(Request::TrashItem(ItemIdRequest { item_id: gone }))
        .await;
    // 同一条目里两个字段一样，不算重复使用
    let mut twice = draft("自己和自己", "Yb3!uT8&nE5*cW1", Some(n), false);
    let mut again = twice.fields[1].clone();
    again.label = "旧密码".into();
    twice.fields.push(again);
    d.call(Request::CreateItem(CreateItemRequest {
        group_id: d.default_group().await,
        item: twice,
    }))
    .await;

    let c = checkup(&d, false).await;
    assert_eq!(c.checked, 4);
    assert_eq!(c.reused.len(), 1);
    let names: Vec<_> = c.reused[0]
        .entries
        .iter()
        .map(|e| (e.title.as_str(), e.username.as_deref()))
        .collect();
    assert_eq!(names, vec![("乙", Some("u2")), ("甲", Some("u1"))]);
}

#[tokio::test]
async fn high_items_need_one_confirmation() {
    let d = Dev::new(152);
    d.init_local().await;
    add(&d, "普通", "u", STRONG, Sensitivity::Normal).await;
    add(&d, "高甲", "u", STRONG, Sensitivity::High).await;
    add(&d, "高乙", "u", "123456", Sensitivity::High).await;

    // 不确认时只说有几个没查：和高敏感条目用了同一个密码也不能透露
    let before = d.confirmer.calls();
    let c = checkup(&d, false).await;
    assert_eq!((c.checked, c.high_skipped), (1, 2));
    assert!(c.weak.is_empty() && c.reused.is_empty());
    assert_eq!(d.confirmer.calls(), before);

    d.confirmer.set(FakeDecision::Reject);
    expect_denied(run(&d, true).await, DeniedReason::UserRejected);
    assert_eq!(last_log(&d).await.outcome, LogOutcome::Denied);

    d.confirmer.set(FakeDecision::Approve);
    let c = checkup(&d, true).await;
    assert_eq!((c.checked, c.high_skipped), (3, 0));
    assert_eq!(c.weak.len(), 1);
    assert_eq!(c.reused[0].entries.len(), 2);
    assert_eq!(d.confirmer.calls(), before + 2);
    assert_eq!(last_log(&d).await.outcome, LogOutcome::Confirmed);
}

#[tokio::test]
async fn no_confirmation_when_there_is_nothing_sensitive() {
    let d = Dev::new(153);
    d.init_local().await;
    add(&d, "普通", "u", STRONG, Sensitivity::Normal).await;
    assert_eq!(checkup(&d, true).await.checked, 1);
    assert_eq!(d.confirmer.calls(), 0);
    d.lock().await;
    expect_error(run(&d, false).await, LocalErrorCode::Locked);
}
