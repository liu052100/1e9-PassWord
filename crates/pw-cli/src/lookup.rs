//! 按名称找分组、条目、引用——只用不含值的 `list` / `list_groups` / `get_item`，
//! 不触发任何明文读取（所以不会弹确认、不会记“读取”日志）。

use crate::client::AgentClient;
use crate::error::{CliError, Result};
use crate::expect;
use pw_core::model::{Field, Item};
use pw_core::reference::{GroupEntry, ItemEntry, Reference};
use pw_core::uuid::Uuid;
use pw_proto::local::{
    FieldMeta, GetItemRequest, GroupSummary, ItemDetail, ItemSummary, ListRequest, LocalError,
    LocalErrorCode, Request, Response,
};

/// 能发请求的东西（命令行会话、MCP、测试）。
#[allow(async_fn_in_trait)]
pub trait Requester {
    /// 发一个请求。
    async fn call(&self, req: Request) -> Result<Response>;
}

impl Requester for AgentClient {
    async fn call(&self, req: Request) -> Result<Response> {
        Ok(self.request(req).await?)
    }
}

fn not_found(msg: String) -> CliError {
    CliError::Agent(LocalError::new(LocalErrorCode::NotFound, msg))
}

fn ambiguous(msg: String) -> CliError {
    CliError::Agent(LocalError::new(LocalErrorCode::Ambiguous, msg))
}

/// 分组列表。
pub async fn list_groups<R: Requester>(r: &R) -> Result<Vec<GroupSummary>> {
    Ok(expect!(r.call(Request::ListGroups).await?, Response::Groups)?.groups)
}

/// 条目列表。
pub async fn list_items<R: Requester>(r: &R, req: ListRequest) -> Result<Vec<ItemSummary>> {
    Ok(expect!(r.call(Request::List(req)).await?, Response::Items)?.items)
}

/// 条目详情。
pub async fn get_item<R: Requester>(
    r: &R,
    item_id: Uuid,
    version: Option<u64>,
) -> Result<ItemDetail> {
    expect!(
        r.call(Request::GetItem(GetItemRequest { item_id, version }))
            .await?,
        Response::Item
    )
}

/// 按编号或名称找分组。
pub async fn find_group<R: Requester>(r: &R, spec: &str) -> Result<GroupSummary> {
    let groups = list_groups(r).await?;
    pick_group(&groups, spec)
}

/// 在列表里按编号或名称找分组。
pub fn pick_group(groups: &[GroupSummary], spec: &str) -> Result<GroupSummary> {
    let spec = spec.strip_prefix("id:").unwrap_or(spec);
    if let Ok(id) = Uuid::parse_str(spec) {
        if let Some(g) = groups.iter().find(|g| g.id == id) {
            return Ok(g.clone());
        }
    }
    let hits: Vec<_> = groups.iter().filter(|g| g.name == spec).collect();
    match hits.len() {
        0 => Err(not_found(format!("找不到分组「{spec}」"))),
        1 => Ok(hits[0].clone()),
        n => Err(ambiguous(format!(
            "有 {n} 个分组叫「{spec}」，请用分组编号"
        ))),
    }
}

/// 找条目时看哪里。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// 只看正常条目
    Active,
    /// 只看回收站
    Trash,
    /// 都看
    Both,
}

/// 按 编号 / `分组/标题` / 唯一标题 找条目。
pub async fn find_item<R: Requester>(r: &R, spec: &str, scope: Scope) -> Result<ItemSummary> {
    let id_spec = spec.strip_prefix("id:").unwrap_or(spec);
    if let Ok(id) = Uuid::parse_str(id_spec) {
        return Ok(get_item(r, id, None).await?.summary);
    }
    let mut items = Vec::new();
    if scope != Scope::Trash {
        items.extend(list_items(r, ListRequest::default()).await?);
    }
    if scope != Scope::Active {
        items.extend(
            list_items(
                r,
                ListRequest {
                    trashed: true,
                    ..Default::default()
                },
            )
            .await?,
        );
    }
    pick_item(&items, spec)
}

/// 在列表里按 `分组/标题` 或标题找条目。
pub fn pick_item(items: &[ItemSummary], spec: &str) -> Result<ItemSummary> {
    let exact: Vec<_> = items.iter().filter(|i| i.title == spec).collect();
    let hits = if !exact.is_empty() {
        exact
    } else if let Some((g, t)) = spec.split_once('/') {
        items
            .iter()
            .filter(|i| i.group_name == g && i.title == t)
            .collect()
    } else {
        Vec::new()
    };
    match hits.len() {
        0 => Err(not_found(format!("找不到条目「{spec}」"))),
        1 => Ok(hits[0].clone()),
        n => {
            let list: Vec<String> = hits
                .iter()
                .map(|i| format!("{}/{}（{}）", i.group_name, i.title, i.id))
                .collect();
            Err(ambiguous(format!(
                "有 {n} 个条目叫「{spec}」，请用 分组/标题 或编号：{}",
                list.join("、")
            )))
        }
    }
}

/// 补上 `pw://` 前缀。
pub fn normalize_ref(text: &str) -> String {
    if pw_core::reference::is_reference(text) {
        text.to_string()
    } else {
        format!("{}{text}", pw_core::reference::SCHEME)
    }
}

/// 用摘要拼一个不含值的条目骨架，给 `Reference::resolve` 用。
fn skeleton(s: &ItemSummary) -> Item {
    let mut item = Item::new(
        s.template.clone(),
        s.title.clone(),
        s.sensitivity,
        s.updated_at,
        Uuid::nil(),
    );
    item.trashed = s.trashed;
    let mut rng = pw_core::rng::os_rng();
    item.fields = s
        .fields
        .iter()
        .map(|m| {
            let mut f = Field::new(m.label.clone(), m.kind.clone(), "", &mut rng);
            f.id = m.id.clone();
            f
        })
        .collect();
    item
}

/// 在摘要里解析引用（不取值）。
pub fn resolve_in(
    groups: &[GroupSummary],
    items: &[ItemSummary],
    reference: &str,
) -> Result<(ItemSummary, FieldMeta)> {
    let parsed = Reference::parse(reference).map_err(|e| CliError::Agent(LocalError::from(&e)))?;
    let skeletons: Vec<Item> = items.iter().map(skeleton).collect();
    let g: Vec<GroupEntry> = groups
        .iter()
        .map(|g| GroupEntry {
            id: g.id,
            name: &g.name,
        })
        .collect();
    let e: Vec<ItemEntry> = items
        .iter()
        .zip(&skeletons)
        .map(|(s, item)| ItemEntry {
            id: s.id,
            group_id: s.group_id,
            item,
        })
        .collect();
    let resolved = parsed
        .resolve(&g, &e)
        .map_err(|e| CliError::Agent(LocalError::from(&e)))?;
    let summary = items
        .iter()
        .find(|s| s.id == resolved.item_id)
        .cloned()
        .expect("resolve 返回的条目一定在列表里");
    let field = summary
        .fields
        .iter()
        .find(|f| f.id == resolved.field.id)
        .cloned()
        .expect("resolve 返回的字段一定在条目里");
    Ok((summary, field))
}

/// 找引用指向的条目和字段（不取值）。
pub async fn locate_ref<R: Requester>(r: &R, reference: &str) -> Result<(ItemSummary, FieldMeta)> {
    let groups = list_groups(r).await?;
    let items = list_items(r, ListRequest::default()).await?;
    resolve_in(&groups, &items, &normalize_ref(reference))
}

/// 给字段生成引用：名称都能用且不重名时用名称，否则用编号。
pub fn reference_for(
    groups: &[GroupSummary],
    items: &[ItemSummary],
    item: &ItemSummary,
    field: &FieldMeta,
) -> String {
    let unique = groups.iter().filter(|g| g.name == item.group_name).count() == 1
        && items
            .iter()
            .filter(|i| i.group_id == item.group_id && i.title == item.title && !i.trashed)
            .count()
            == 1
        && item
            .fields
            .iter()
            .filter(|f| f.label == field.label)
            .count()
            == 1;
    let by_names = Reference::by_names(&item.group_name, &item.title, &field.label);
    match by_names {
        Ok(r) if unique => {
            // 名称形式必须能解析回同一个字段（例如字段名恰好是别的字段的编号时就不行）
            let text = r.to_string();
            match resolve_in(groups, items, &text) {
                Ok((i, f)) if i.id == item.id && f.id == field.id => text,
                _ => id_reference(item, field),
            }
        }
        _ => id_reference(item, field),
    }
}

/// 全部按编号的引用：`pw://id:<分组>/id:<条目>/id:<字段>`。
pub fn id_reference(item: &ItemSummary, field: &FieldMeta) -> String {
    use pw_core::reference::{FieldSelector, Selector};
    Reference {
        group: Selector::Id(item.group_id),
        item: Selector::Id(item.id),
        field: FieldSelector::Id(field.id.clone()),
    }
    .to_string()
}

// TOTP 响应没有版本，向非终端输出前再次核对最新授权。
pub(crate) async fn check_ai_version<R: Requester>(r: &R, item: &ItemSummary) -> Result<()> {
    let items = list_items(
        r,
        ListRequest {
            group_id: Some(item.group_id),
            ..Default::default()
        },
    )
    .await?;
    if !items
        .iter()
        .any(|i| i.id == item.id && i.version == item.version && i.ai_readable)
    {
        return Err(CliError::Refused("条目已变更，请重新读取".into()));
    }
    Ok(())
}
