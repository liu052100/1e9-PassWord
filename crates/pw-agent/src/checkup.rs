//! 密码体检：找出弱密码和重复使用的密码，只返回结论，不返回密码。
//!
//! 高敏感条目默认不查，只报告有几个没查：同一个密码在普通条目和高敏感条目里都有时，
//! “重复”这个结论等于告诉对方高敏感条目的密码。要一起查就先走一次本机确认。

use std::collections::{HashMap, HashSet};

use pw_core::model::{FieldKind, SecretString, Sensitivity};
use pw_proto::local::{
    CheckupEntry, LogAction, LogOutcome, PasswordCheckup, PasswordCheckupRequest, ReusedPassword,
    WeakPassword, WeakReason,
};
use zxcvbn::feedback::Warning;
use zxcvbn::Score;

use crate::agent::{host_of, Agent, Caller};
use crate::error::{AgentError, AgentResult};

/// 待查的一个密码。
struct Candidate {
    entry: CheckupEntry,
    value: SecretString,
    /// 条目自己的标题、用户名、主机名：拿它们拼的密码也算好猜
    hints: Vec<String>,
}

impl Agent {
    pub(crate) async fn password_checkup(
        &self,
        caller: &Caller,
        r: PasswordCheckupRequest,
    ) -> AgentResult<PasswordCheckup> {
        let (high, revision) = self.with_state(|u| {
            let high = u
                .items
                .values()
                .filter(|s| !s.item.trashed && s.item.sensitivity == Sensitivity::High)
                .filter(|s| s.item.fields.iter().any(is_password))
                .count();
            Ok((high as u32, u.revision.clone()))
        })?;
        let log = |outcome| {
            self.audit(
                caller,
                LogAction::Read,
                None,
                vec![],
                outcome,
                Some("密码体检".into()),
            )
        };
        let mut outcome = LogOutcome::Allowed;
        if r.include_high && high > 0 {
            let action = format!("体检 {high} 个高敏感条目的密码（只看强弱和重复，不显示密码）");
            if let Err(e) = self.confirm(caller, action).await {
                log(LogOutcome::Denied);
                return Err(e);
            }
            outcome = LogOutcome::Confirmed;
        }

        let res = async {
            let candidates = self.with_state(|u| {
                u.check_revision(&revision)?;
                let mut out = Vec::new();
                for (id, s) in &u.items {
                    let it = &s.item;
                    if it.trashed || (it.sensitivity == Sensitivity::High && !r.include_high) {
                        continue;
                    }
                    let username = it
                        .username_field()
                        .map(|f| f.value.expose().trim().to_string())
                        .filter(|v| !v.is_empty());
                    let mut hints = vec![it.title.clone()];
                    hints.extend(username.clone());
                    hints.extend(it.all_urls().into_iter().filter_map(host_of));
                    add_words(&mut hints);
                    let group = u.groups.get(&s.group_id).map(|g| g.group.name.clone());
                    for f in it.fields.iter().filter(|f| is_password(f)) {
                        out.push(Candidate {
                            entry: CheckupEntry {
                                item_id: *id,
                                field_id: f.id.clone(),
                                field_label: f.label.clone(),
                                title: it.title.clone(),
                                template: it.template.clone(),
                                group_name: group.clone().unwrap_or_default(),
                                username: username.clone(),
                                sensitivity: it.sensitivity,
                            },
                            value: f.value.clone(),
                            hints: hints.clone(),
                        });
                    }
                }
                Ok(out)
            })?;
            // 几百个密码要算上一会儿，不占着密码库的锁和异步线程
            let mut report = tokio::task::spawn_blocking(move || examine(candidates))
                .await
                .map_err(|_| AgentError::internal("密码体检异常结束"))?;
            self.with_state(|u| u.check_revision(&revision))?;
            report.high_skipped = if r.include_high { 0 } else { high };
            Ok(report)
        }
        .await;
        log(if res.is_ok() {
            outcome
        } else {
            LogOutcome::Failed
        });
        res
    }
}

fn is_password(f: &pw_core::model::Field) -> bool {
    f.kind == FieldKind::Password && !f.value.expose().is_empty()
}

fn examine(mut all: Vec<Candidate>) -> PasswordCheckup {
    all.sort_by(|a, b| (&a.entry.title, a.entry.item_id).cmp(&(&b.entry.title, b.entry.item_id)));
    let mut weak: Vec<WeakPassword> = all
        .iter()
        .filter_map(|c| {
            let (very_weak, reason) = weakness(c.value.expose(), &c.hints)?;
            Some(WeakPassword {
                entry: c.entry.clone(),
                very_weak,
                reason,
            })
        })
        .collect();
    weak.sort_by_key(|w| !w.very_weak);

    let mut same: HashMap<&str, Vec<&CheckupEntry>> = HashMap::new();
    let mut seen = HashSet::new();
    for c in &all {
        // 一个条目里几个字段相同（新旧密码、确认密码）不算重复使用
        if seen.insert((c.value.expose(), c.entry.item_id)) {
            same.entry(c.value.expose()).or_default().push(&c.entry);
        }
    }
    let mut reused: Vec<ReusedPassword> = same
        .into_values()
        .filter(|v| v.len() > 1)
        .map(|v| ReusedPassword {
            entries: v.into_iter().cloned().collect(),
        })
        .collect();
    reused.sort_by(|a, b| {
        b.entries
            .len()
            .cmp(&a.entries.len())
            .then_with(|| a.entries[0].title.cmp(&b.entries[0].title))
            .then_with(|| a.entries[0].item_id.cmp(&b.entries[0].item_id))
    });
    PasswordCheckup {
        checked: all.len() as u32,
        high_skipped: 0,
        weak,
        reused,
    }
}

/// 把标题、邮箱和主机名拆成单词加进去；`corp-demo` 这类再加连写的 `corpdemo`，密码常写成 `CorpDemo#99`。
fn add_words(hints: &mut Vec<String>) {
    let mut words = Vec::new();
    for part in hints
        .iter()
        .flat_map(|h| h.split(|c: char| c.is_whitespace() || matches!(c, '.' | '@')))
    {
        words.extend(part.split(|c: char| !c.is_alphanumeric()).map(String::from));
        words.push(part.chars().filter(|c| c.is_alphanumeric()).collect());
    }
    words.retain(|w: &String| w.chars().count() >= 4);
    hints.extend(words);
}

/// 只看开头这么多字符就够强的，不用再算整串：长密钥里能换成字母的符号一多，算整串要几百毫秒。
const HEAD_CHARS: usize = 32;

/// 弱密码返回（是不是几乎一猜就中，原因），够强返回 `None`。
pub(crate) fn weakness(password: &str, hints: &[String]) -> Option<(bool, WeakReason)> {
    let hints: Vec<&str> = hints.iter().map(String::as_str).collect();
    if let Some((end, _)) = password.char_indices().nth(HEAD_CHARS) {
        if zxcvbn::zxcvbn(&password[..end], &hints).score() >= Score::Three {
            return None;
        }
    }
    let e = zxcvbn::zxcvbn(password, &hints);
    if e.score() >= Score::Three {
        return None;
    }
    let lower = password.to_lowercase();
    let personal = hints
        .iter()
        .any(|h| h.chars().count() >= 3 && lower.contains(&h.to_lowercase()));
    let reason = match e.feedback().and_then(|f| f.warning()) {
        _ if personal => WeakReason::Personal,
        Some(
            Warning::ThisIsATop10Password
            | Warning::ThisIsATop100Password
            | Warning::ThisIsACommonPassword
            | Warning::ThisIsSimilarToACommonlyUsedPassword,
        ) => WeakReason::Common,
        Some(
            Warning::StraightRowsOfKeysAreEasyToGuess
            | Warning::ShortKeyboardPatternsAreEasyToGuess,
        ) => WeakReason::Keyboard,
        Some(
            Warning::RepeatsLikeAaaAreEasyToGuess
            | Warning::RepeatsLikeAbcAbcAreOnlySlightlyHarderToGuess,
        ) => WeakReason::Repeated,
        Some(Warning::SequencesLikeAbcAreEasyToGuess) => WeakReason::Sequence,
        Some(Warning::RecentYearsAreEasyToGuess | Warning::DatesAreOftenEasyToGuess) => {
            WeakReason::Date
        }
        Some(
            Warning::AWordByItselfIsEasyToGuess
            | Warning::NamesAndSurnamesByThemselvesAreEasyToGuess
            | Warning::CommonNamesAndSurnamesAreEasyToGuess,
        ) => WeakReason::Word,
        None => WeakReason::Simple,
    };
    Some((e.score() <= Score::One, reason))
}
