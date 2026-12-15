//! `pw mcp`：MCP 服务（stdio 或本机 HTTP），渠道 `mcp`。
//!
//! 工具：`list`、`search`、`get_ref`、`run`、`create`、`update`、`get`、`totp`。**没有删除。**
//! `list` / `search` / `get_ref` 只返回元数据和引用，不返回任何字段值；`get` / `totp` 只对打开了“AI 可读”的条目
//! 返回明文（agent 也会按渠道再检查一遍）；`run` 把输出里的密钥值遮成 `***`。

use crate::client::{connect_or_spawn, AgentClient};
use crate::error::{CliError, Result as CliResult};
use crate::expect;
use crate::lookup::{self, Requester, Scope};
use crate::runner;
use pw_core::model::{FieldChange, FieldKind, ItemPatch, SecretString, Sensitivity};
use pw_proto::local::*;
use rmcp::handler::server::{router::tool::ToolRouter, wrapper::Parameters};
use rmcp::model::{CallToolResult, ContentBlock, ServerCapabilities, ServerConfig};
use rmcp::{schemars, tool, tool_handler, tool_router, ServerHandler, ServiceExt};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

/// `run` 默认超时（秒）。
pub const DEFAULT_RUN_TIMEOUT: u64 = 120;
/// `run` 最长超时（秒）。
pub const MAX_RUN_TIMEOUT: u64 = 1800;
/// `run` 两路输出合计最多返回的 UTF-8 字节数。
pub const MAX_RUN_OUTPUT: usize = 64 * 1024;

mod http;

tokio::task_local! {
    pub(crate) static HTTP_CLIENT: String;
}

/// MCP 服务。
#[derive(Clone)]
pub struct PwMcp {
    client: Arc<AgentClient>,
    stop_runs: CancellationToken,
    runs: TaskTracker,
    http: Option<Arc<tokio::sync::Semaphore>>,
    tool_router: ToolRouter<Self>,
}

/// `list` 参数。
#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct ListArgs {
    /// 只列这个分组（名称或编号）
    #[serde(default)]
    pub group: Option<String>,
    /// 只列这个模板（login / api_key / database / server / ssh_key / secure_note …）
    #[serde(default)]
    pub template: Option<String>,
    /// 只列带这个标签的
    #[serde(default)]
    pub tag: Option<String>,
}

/// `search` 参数。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SearchArgs {
    /// 关键词（在标题、网址、标签、字段名里搜，不搜备注和值）
    pub query: String,
    /// 只搜这个分组
    #[serde(default)]
    pub group: Option<String>,
    /// 最多返回几条
    #[serde(default)]
    pub limit: Option<u32>,
}

/// `get_ref` 参数。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetRefArgs {
    /// 条目：条目编号、`分组/标题` 或唯一的标题
    pub item: String,
    /// 字段显示名（如“密码”“密钥”）或字段编号
    pub field: String,
}

/// `run` 参数。
#[derive(Deserialize, schemars::JsonSchema)]
pub struct RunArgs {
    /// 命令和参数（不经过 shell），如 ["npm", "test"]；要用 shell 请写 ["sh", "-c", "…"]
    pub command: Vec<String>,
    /// 工作目录（会从这里往上找 .pw.toml）；不填 = pw mcp 的当前目录
    #[serde(default)]
    pub cwd: Option<String>,
    /// 额外环境变量：名字 → pw:// 引用（或普通值）
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// 超时秒数（默认 120，最多 1800）
    #[serde(default)]
    pub timeout_secs: Option<u64>,
}

/// 一个字段。
#[derive(Deserialize, schemars::JsonSchema)]
pub struct FieldArg {
    /// 显示名
    pub label: String,
    /// 值
    pub value: String,
    /// 类型：text / password / totp / url / email / multiline / date / ssh_private_key（不填：模板里有同名字段就用它的类型，否则 text）
    #[serde(default)]
    pub kind: Option<String>,
}

/// `create` 参数。
#[derive(Deserialize, schemars::JsonSchema)]
pub struct CreateArgs {
    /// 分组（名称或编号）
    pub group: String,
    /// 标题
    pub title: String,
    /// 模板（默认 login）
    #[serde(default)]
    pub template: Option<String>,
    /// 网址
    #[serde(default)]
    pub urls: Vec<String>,
    /// 字段（和模板同名的会填进模板字段）
    #[serde(default)]
    pub fields: Vec<FieldArg>,
    /// 备注
    #[serde(default)]
    pub notes: Option<String>,
    /// 标签
    #[serde(default)]
    pub tags: Vec<String>,
}

/// `update` 参数。
#[derive(Deserialize, schemars::JsonSchema)]
pub struct UpdateArgs {
    /// 条目：条目编号、`分组/标题` 或唯一的标题
    pub item: String,
    /// 新标题
    #[serde(default)]
    pub title: Option<String>,
    /// 新网址列表（整体替换）
    #[serde(default)]
    pub urls: Option<Vec<String>>,
    /// 新备注
    #[serde(default)]
    pub notes: Option<String>,
    /// 新标签（整体替换）
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    /// 设字段值：同名字段存在就改，否则新增
    #[serde(default)]
    pub set_fields: Vec<FieldArg>,
    /// 删除这些显示名的字段
    #[serde(default)]
    pub remove_fields: Vec<String>,
}

/// `get` 参数。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetArgs {
    /// `pw://` 引用，或条目（编号、`分组/标题`、唯一标题）
    pub target: String,
    /// target 是条目时，只取这个字段（显示名或编号）；不填 = 全部字段
    #[serde(default)]
    pub field: Option<String>,
}

/// `totp` 参数。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct TotpArgs {
    /// `pw://` 引用，或条目（取第一个验证码字段）
    pub target: String,
}

/// 列表里的条目（只有元数据）。
#[derive(Debug, Serialize)]
struct ItemOut {
    id: pw_core::uuid::Uuid,
    group: String,
    title: String,
    template: String,
    fields: Vec<FieldOut>,
    sensitivity: Sensitivity,
    ai_readable: bool,
    has_totp: bool,
    attachment_count: u32,
    trashed: bool,
}

#[derive(Debug, Serialize)]
struct FieldOut {
    label: String,
    kind: FieldKind,
}

impl From<&ItemSummary> for ItemOut {
    fn from(s: &ItemSummary) -> Self {
        Self {
            id: s.id,
            group: s.group_name.clone(),
            title: s.title.clone(),
            template: s.template.clone(),
            fields: s
                .fields
                .iter()
                .map(|f| FieldOut {
                    label: f.label.clone(),
                    kind: f.kind.clone(),
                })
                .collect(),
            sensitivity: s.sensitivity,
            ai_readable: s.ai_readable,
            has_totp: s.has_totp,
            attachment_count: s.attachment_count,
            trashed: s.trashed,
        }
    }
}

fn ok_json(v: serde_json::Value) -> CallToolResult {
    CallToolResult::success(vec![ContentBlock::text(
        serde_json::to_string_pretty(&v).expect("JSON"),
    )])
}

fn fail(e: CliError) -> CallToolResult {
    let msg = match &e {
        CliError::Agent(le) if le.code == LocalErrorCode::Locked => {
            "pw 已锁定：请让用户在终端运行 pw unlock 后重试".to_string()
        }
        _ => e.to_string(),
    };
    CallToolResult::error(vec![ContentBlock::text(msg)])
}

fn finish(r: CliResult<serde_json::Value>) -> CallToolResult {
    match r {
        Ok(v) => ok_json(v),
        Err(e) => fail(e),
    }
}

fn not_ai_readable(item: &ItemSummary) -> CliError {
    CliError::Denied(Denied {
        reason: DeniedReason::NotAiReadable,
        message: format!(
            "「{}」没有打开“AI 可读”，不返回明文。需要用这个值时请用 get_ref 拿引用、再用 run 注入环境变量",
            item.title
        ),
    })
}

fn is_ref_like(s: &str) -> bool {
    pw_core::reference::is_reference(s) || s.matches('/').count() >= 2
}

impl PwMcp {
    /// 用已有连接建服务。
    pub fn new(client: AgentClient) -> Self {
        Self {
            client: Arc::new(client),
            stop_runs: CancellationToken::new(),
            runs: TaskTracker::new(),
            http: None,
            tool_router: Self::tool_router(),
        }
    }

    async fn do_list(&self, a: ListArgs) -> CliResult<serde_json::Value> {
        let c = &*self.client;
        let group_id = match a.group {
            Some(g) => Some(lookup::find_group(c, &g).await?.id),
            None => None,
        };
        let items = lookup::list_items(
            c,
            ListRequest {
                group_id,
                trashed: false,
                template: a.template,
                tag: a.tag,
            },
        )
        .await?;
        let out: Vec<ItemOut> = items.iter().map(ItemOut::from).collect();
        Ok(json!({ "items": out }))
    }

    async fn do_search(&self, a: SearchArgs) -> CliResult<serde_json::Value> {
        let c = &*self.client;
        let group_id = match a.group {
            Some(g) => Some(lookup::find_group(c, &g).await?.id),
            None => None,
        };
        let items = expect!(
            c.call(Request::Search(SearchRequest {
                query: a.query,
                group_id,
                limit: a.limit
            }))
            .await?,
            Response::Items
        )?
        .items;
        let out: Vec<ItemOut> = items.iter().map(ItemOut::from).collect();
        Ok(json!({ "items": out }))
    }

    async fn do_get_ref(&self, a: GetRefArgs) -> CliResult<serde_json::Value> {
        let c = &*self.client;
        let groups = lookup::list_groups(c).await?;
        let items = lookup::list_items(c, ListRequest::default()).await?;
        let item =
            match pw_core::uuid::Uuid::parse_str(a.item.strip_prefix("id:").unwrap_or(&a.item)) {
                Ok(id) => items
                    .iter()
                    .find(|i| i.id == id)
                    .cloned()
                    .ok_or_else(|| CliError::Other(format!("找不到条目 {id}")))?,
                Err(_) => lookup::pick_item(&items, &a.item)?,
            };
        let field = pick_field(&item, &a.field)?;
        let reference = lookup::reference_for(&groups, &items, &item, &field);
        Ok(json!({
            "reference": reference,
            "item": item.title,
            "group": item.group_name,
            "field": field.label,
            "kind": field.kind,
            "sensitivity": item.sensitivity,
        }))
    }

    async fn do_run(&self, a: RunArgs) -> CliResult<serde_json::Value> {
        let c = &*self.client;
        if a.command.is_empty() {
            return Err(CliError::Usage("command 不能为空".into()));
        }
        let cwd = match &a.cwd {
            Some(d) => PathBuf::from(d),
            None => std::env::current_dir()?,
        };
        let mut plan = runner::plan_env(&cwd, runner::environment(), true)?;
        for (k, v) in a.env {
            #[cfg(windows)]
            plan.vars.retain(|name, _| !name.eq_ignore_ascii_case(&k));
            plan.vars.insert(k, v);
        }
        let env = runner::resolve_env(c, &plan, RevealPurpose::Inject, Channel::Mcp).await?;
        let timeout = a
            .timeout_secs
            .unwrap_or(DEFAULT_RUN_TIMEOUT)
            .clamp(1, MAX_RUN_TIMEOUT);
        let injected: Vec<_> = env.vars.iter().map(|(k, _)| k.clone()).collect();
        let stop = self.stop_runs.child_token();
        let _cancel_on_drop = stop.clone().drop_guard();
        // 子进程清理独立于 rmcp 请求的生命周期。
        let outcome = self
            .runs
            .spawn(async move {
                runner::run_masked_until(
                    runner::RunSpec {
                        argv: &a.command,
                        cwd: Some(&cwd),
                        env: &env.vars,
                        secrets: &env.secrets,
                        output: runner::OutputMode::Capture(MAX_RUN_OUTPUT),
                        timeout: Some(Duration::from_secs(timeout)),
                        inherit_stdin: false,
                    },
                    stop,
                )
                .await
            })
            .await
            .map_err(|_| CliError::Other("MCP 子进程任务异常".into()))??;
        let mut truncated = outcome.truncated;
        let mut remaining = MAX_RUN_OUTPUT;
        let mut output = |bytes: &[u8]| {
            let mut s = String::from_utf8_lossy(bytes).into_owned();
            if s.len() > remaining {
                s.truncate(s.floor_char_boundary(remaining));
                truncated = true;
            }
            remaining -= s.len();
            s
        };
        let stdout = output(&outcome.stdout);
        let stderr = output(&outcome.stderr);
        Ok(json!({
            "exit_code": outcome.exit_code,
            "timed_out": outcome.timed_out,
            "stdout": stdout,
            "stderr": stderr,
            "truncated": truncated,
            "injected": injected,
        }))
    }

    async fn do_create(&self, a: CreateArgs) -> CliResult<serde_json::Value> {
        let c = &*self.client;
        let group = lookup::find_group(c, &a.group).await?;
        let template_id = a.template.unwrap_or_else(|| "login".into());
        let templates = expect!(c.call(Request::Templates).await?, Response::Templates)?.templates;
        let template = pw_core::template::find_template(&templates, &template_id)
            .ok_or_else(|| CliError::Usage(format!("没有模板「{template_id}」")))?;
        let mut fields: Vec<DraftField> = template
            .fields
            .iter()
            .map(|f| DraftField {
                label: f.label.clone(),
                kind: f.kind.clone(),
                value: SecretString::default(),
            })
            .collect();
        for f in a.fields {
            let kind = f.kind.as_deref().map(FieldKind::parse);
            if let Some(slot) = fields.iter_mut().find(|d| d.label == f.label) {
                slot.value = SecretString::new(f.value);
                if let Some(k) = kind {
                    slot.kind = k;
                }
            } else {
                fields.push(DraftField {
                    label: f.label,
                    kind: kind.unwrap_or(FieldKind::Text),
                    value: SecretString::new(f.value),
                });
            }
        }
        let saved = expect!(
            c.call(Request::CreateItem(CreateItemRequest {
                group_id: group.id,
                item: ItemDraft {
                    template: template.id.clone(),
                    title: a.title.clone(),
                    urls: a.urls,
                    fields,
                    notes: a.notes.unwrap_or_default(),
                    tags: a.tags,
                    sensitivity: None,
                    ai_readable: false,
                }
            }))
            .await?,
            Response::ItemSaved
        )?;
        Ok(
            json!({"item_id": saved.item_id, "group": group.name, "title": a.title, "version": saved.version}),
        )
    }

    async fn do_update(&self, a: UpdateArgs) -> CliResult<serde_json::Value> {
        let c = &*self.client;
        let item = lookup::find_item(c, &a.item, Scope::Active).await?;
        let mut patch = ItemPatch {
            title: a.title,
            urls: a.urls,
            notes: a.notes,
            tags: a.tags,
            ..Default::default()
        };
        for f in a.set_fields {
            let kind = f.kind.as_deref().map(FieldKind::parse);
            let hits: Vec<_> = item.fields.iter().filter(|m| m.label == f.label).collect();
            match hits.len() {
                0 => patch.fields.push(FieldChange::Add {
                    id: None,
                    label: f.label,
                    kind: kind.unwrap_or(FieldKind::Text),
                    value: SecretString::new(f.value),
                }),
                1 => patch.fields.push(FieldChange::Set {
                    id: hits[0].id.clone(),
                    label: None,
                    kind,
                    value: Some(SecretString::new(f.value)),
                }),
                n => {
                    return Err(CliError::Usage(format!(
                        "条目里有 {n} 个字段叫「{}」",
                        f.label
                    )))
                }
            }
        }
        for label in a.remove_fields {
            let m = item
                .fields
                .iter()
                .find(|m| m.label == label)
                .ok_or_else(|| CliError::Usage(format!("条目里没有字段「{label}」")))?;
            patch.fields.push(FieldChange::Remove { id: m.id.clone() });
        }
        if patch.is_empty() {
            return Err(CliError::Usage("没有要改的内容".into()));
        }
        let saved = expect!(
            c.call(Request::UpdateItem(UpdateItemRequest {
                item_id: item.id,
                base_version: Some(item.version),
                patch,
                move_to_group: None
            }))
            .await?,
            Response::ItemSaved
        )?;
        Ok(json!({"item_id": saved.item_id, "title": item.title, "version": saved.version}))
    }

    async fn do_get(&self, a: GetArgs) -> CliResult<serde_json::Value> {
        let c = &*self.client;
        let (item, field_ids) = if is_ref_like(&a.target) {
            let (item, field) = lookup::locate_ref(c, &a.target).await?;
            (item, vec![field.id])
        } else {
            let item = lookup::find_item(c, &a.target, Scope::Active).await?;
            let ids = match &a.field {
                Some(f) => vec![pick_field(&item, f)?.id],
                None => Vec::new(),
            };
            (item, ids)
        };
        if !item.ai_readable {
            return Err(not_ai_readable(&item));
        }
        let v = expect!(
            c.call(Request::Reveal(RevealRequest {
                item_id: item.id,
                field_ids,
                version: None,
                purpose: RevealPurpose::Display
            }))
            .await?,
            Response::Revealed
        )?;
        if v.item_id != item.id || v.version != item.version {
            return Err(CliError::Refused("条目已变更，请重新读取".into()));
        }
        let fields: Vec<_> = v
            .fields
            .iter()
            .map(|f| json!({"label": f.label, "kind": f.kind, "value": f.value.expose()}))
            .collect();
        Ok(json!({"item": item.title, "fields": fields}))
    }

    async fn do_totp(&self, a: TotpArgs) -> CliResult<serde_json::Value> {
        let c = &*self.client;
        let (item, target) = if is_ref_like(&a.target) {
            let (item, field) = lookup::locate_ref(c, &a.target).await?;
            let id = item.id;
            (
                item,
                FieldTarget::Id {
                    item_id: id,
                    field_id: Some(field.id),
                },
            )
        } else {
            let item = lookup::find_item(c, &a.target, Scope::Active).await?;
            let id = item.id;
            (
                item,
                FieldTarget::Id {
                    item_id: id,
                    field_id: None,
                },
            )
        };
        if !item.ai_readable {
            return Err(not_ai_readable(&item));
        }
        let v = expect!(
            c.call(Request::Totp(TotpRequest { target })).await?,
            Response::Totp
        )?;
        lookup::check_ai_version(c, &item).await?;
        Ok(json!({"code": v.code.expose(), "remaining_secs": v.remaining_secs, "period": v.period}))
    }
}

fn pick_field(item: &ItemSummary, spec: &str) -> CliResult<FieldMeta> {
    let spec = spec.strip_prefix("id:").unwrap_or(spec);
    let hits: Vec<_> = item.fields.iter().filter(|f| f.label == spec).collect();
    match hits.len() {
        1 => Ok(hits[0].clone()),
        0 => item
            .fields
            .iter()
            .find(|f| f.id == spec)
            .cloned()
            .ok_or_else(|| CliError::Usage(format!("「{}」里没有字段「{spec}」", item.title))),
        n => Err(CliError::Usage(format!(
            "「{}」里有 {n} 个字段叫「{spec}」，请用字段编号",
            item.title
        ))),
    }
}

#[tool_router]
impl PwMcp {
    /// 列出条目。
    #[tool(
        description = "列出密码库里的条目。只返回标题、分组、模板、字段名和类型、敏感度、是否 AI 可读；**不返回任何字段值（密码、密钥等明文一律不返回）**。"
    )]
    async fn list(&self, Parameters(a): Parameters<ListArgs>) -> CallToolResult {
        finish(self.do_list(a).await)
    }

    /// 搜索条目。
    #[tool(
        description = "按关键词搜索条目（在标题、网址、标签、字段名里搜，不搜备注和值）。返回内容同 list：**不返回任何字段值**。"
    )]
    async fn search(&self, Parameters(a): Parameters<SearchArgs>) -> CallToolResult {
        finish(self.do_search(a).await)
    }

    /// 取引用。
    #[tool(
        description = "返回某个字段的 pw:// 引用（如 pw://个人/OpenAI/密钥），**不返回值**。引用可以写进 .pw.toml 的 [env]，或传给 run 工具的 env 参数注入环境变量。"
    )]
    async fn get_ref(&self, Parameters(a): Parameters<GetRefArgs>) -> CallToolResult {
        finish(self.do_get_ref(a).await)
    }

    /// 带密钥执行命令。
    #[tool(
        description = "带密钥执行命令：把 cwd（往上找）的 .pw.toml [env] 和 env 参数里的 pw:// 引用换成真实值注入环境变量后执行，返回退出码和输出。直接输出的密钥（至少 4 字符）替换成 ***，不返回原值。编码和跨流拆分无法遮盖。高敏感条目需要用户在本机确认。使用参数数组，无标准输入，默认 120 秒、最多 1800 秒，输出合计最多 64 KiB。"
    )]
    async fn run(&self, Parameters(a): Parameters<RunArgs>) -> CallToolResult {
        finish(self.do_run(a).await)
    }

    /// 新建条目。
    #[tool(
        description = "新建条目（例如保存刚申请到的 API Key）。不能设置敏感度和“AI 可读”（由用户决定）。返回新条目编号，**不回显字段值**。"
    )]
    async fn create(&self, Parameters(a): Parameters<CreateArgs>) -> CallToolResult {
        finish(self.do_create(a).await)
    }

    /// 修改条目。
    #[tool(
        description = "修改条目的标题、网址、备注、标签、字段值（按字段显示名）。不能删除条目，不能改敏感度和“AI 可读”；修改高敏感条目需要用户在本机确认。**不回显字段值**。"
    )]
    async fn update(&self, Parameters(a): Parameters<UpdateArgs>) -> CallToolResult {
        finish(self.do_update(a).await)
    }

    /// 取明文（仅 AI 可读条目）。
    #[tool(
        description = "取字段明文。**只对用户打开了“AI 可读”的条目返回值**，其他条目一律拒绝（请改用 get_ref + run）。"
    )]
    async fn get(&self, Parameters(a): Parameters<GetArgs>) -> CallToolResult {
        finish(self.do_get(a).await)
    }

    /// 一次性验证码（仅 AI 可读条目）。
    #[tool(
        description = "取当前一次性验证码。**只对用户打开了“AI 可读”的条目返回**，其他条目一律拒绝。"
    )]
    async fn totp(&self, Parameters(a): Parameters<TotpArgs>) -> CallToolResult {
        finish(self.do_totp(a).await)
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for PwMcp {
    async fn call_tool(
        &self,
        request: rmcp::model::CallToolRequestParams,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<rmcp::model::CallToolResponse, rmcp::ErrorData> {
        let error = |message: &'static str| {
            rmcp::model::CallToolResponse::Complete(CallToolResult::error(vec![
                ContentBlock::text(message),
            ]))
        };
        if request.name == "run" && self.tool_router.is_disabled("run") {
            return Ok(error(
                "HTTP 方式未开启 run，请在 设置 → AI 接入 → HTTP 服务 里打开",
            ));
        }
        // 每个 HTTP 会话最多 2 个调用同时进行，多出的排队（取消请求时随 future 一起放弃排队）。
        let _permit = match &self.http {
            Some(limit) => match limit.acquire().await {
                Ok(permit) => Some(permit),
                Err(_) => return Ok(error("HTTP 服务正在关闭")),
            },
            None => None,
        };
        let name = self.http.as_ref().map(|_| {
            context
                .peer
                .peer_info()
                .map(|info| mcp_client_name(&info.client_info.name))
                .unwrap_or_default()
        });
        let call = rmcp::handler::server::tool::ToolCallContext::new(self, request, context);
        let result = self.tool_router.call(call);
        match name {
            Some(name) => HTTP_CLIENT.scope(name, result).await,
            None => result.await,
        }
    }

    fn get_info(&self) -> ServerConfig {
        let config = ServerConfig::new(ServerCapabilities::builder().enable_tools().build());
        if self.tool_router.is_disabled("run") {
            return config.with_instructions("本机密码库。HTTP 方式未开启 run。用 list / search 找条目，用 get_ref 拿引用。只有标为“AI 可读”的条目才能通过 get / totp 返回明文。高敏感读取前先告知用户，被拒或超时不要重试。请勿索要主密码。");
        }
        config.with_instructions(
            "1e9-PassWord 密码库（本机）。默认不向 AI 返回任何密钥值：用 list / search 找条目，用 get_ref 拿 pw:// 引用，\
             用 run 把引用注入环境变量执行命令（输出里的密钥会被遮成 ***）。项目要长期用的密钥，把引用写进项目根目录 \
             .pw.toml 的 [env]（只有引用、没有明文，可以提交），run 和命令行 pw run -- <命令> 都会读它。\
             只有用户打开了“AI 可读”的条目，get / totp 才返回明文。不能删除条目，不能改敏感度和 AI 可读开关。\
             报“已锁定”时请用户在桌面程序里解锁，不要索要主密码；高敏感条目每次读取都会在本机弹确认框，\
             读之前先告诉用户读哪个、为什么，被拒或超时就如实告诉用户，不要重试或绕过。",
        )
    }
}

/// 运行 MCP 服务（stdio 或本机 HTTP）。
///
/// MCP 在桌面程序里被关掉时：启动时直接退出；运行中收到 agent 的通知（或请求被以“已关闭”拒绝）立即退出，
/// 释放内存。另外每 60 秒查一次状态：agent 会断开空闲 120 秒的连接，断开后收不到通知，靠这次查询补上。
/// 退出用 `process::exit`：rmcp 的 stdio 读是阻塞读，父进程一直不关 stdin 时运行时没法正常收尾。
pub async fn run(port: Option<u16>) -> CliResult<()> {
    let closed = CancellationToken::new();
    let (client, http) = if let Some(port) = port {
        let mut input = tokio::io::stdin();
        let McpHttpStartup {
            credential,
            token,
            allow_run,
        } = http::read_startup(&mut input).await?;
        let client = AgentClient::managed_http(credential, closed.clone()).await?;
        (client, Some((port, input, token, allow_run)))
    } else {
        (connect_or_spawn(Channel::Mcp).await?, None)
    };
    let initial = client.request(Request::Status).await;
    // 通知可能先于首个 status 回复到达，随后 agent 会直接断开。
    if client.disabled() {
        return Err(CliError::Refused(MCP_DISABLED.into()));
    }
    match initial? {
        Response::Status(_) => {}
        other => return Err(CliError::Agent(crate::client::unexpected(other))),
    }
    let server = PwMcp::new(client);
    let client = server.client.clone();
    let accept = CancellationToken::new();
    let stop_runs = server.stop_runs.clone();
    let runs = server.runs.clone();
    let serve = async {
        if let Some((port, input, token, allow_run)) = http {
            return http::serve(server, port, accept.clone(), input, token, allow_run).await;
        }
        let service = server
            .serve_with_ct(rmcp::transport::stdio(), accept.clone())
            .await
            .map_err(|e| CliError::Other(format!("MCP 启动失败：{e}")))?;
        service
            .waiting()
            .await
            .map_err(|e| CliError::Other(format!("MCP 出错：{e}")))?;
        Ok(())
    };
    let result = tokio::select! {
        biased;
        _ = wait_for_disabled(&client) => None,
        _ = closed.cancelled() => None,
        r = serve => Some(r),
    };
    accept.cancel();
    stop_runs.cancel();
    runs.close();
    let _ = tokio::time::timeout(Duration::from_secs(2), runs.wait()).await;
    match result {
        Some(result) => result,
        None if client.disabled() => exit_disabled(),
        // 本机连接断开时标准输入可能仍在阻塞。
        None => std::process::exit(crate::error::EXIT_NO_AGENT),
    }
}

/// 掉线时可能漏掉通知。轮询过程中收到通知也要立即结束等待。
pub(crate) async fn wait_for_disabled(client: &AgentClient) {
    let poll = async {
        while !client.disabled() {
            tokio::time::sleep(MCP_STATUS_INTERVAL).await;
            let _ = client.request(Request::Status).await;
        }
    };
    tokio::select! {
        _ = client.channel_disabled() => {}
        _ = poll => {}
    }
}

/// 查 MCP 开关的间隔（要比 agent 的空闲断开 120 秒短）。
const MCP_STATUS_INTERVAL: Duration = Duration::from_secs(60);

/// MCP 被关掉：写明原因后立即结束进程。
fn exit_disabled() -> ! {
    eprintln!("{MCP_DISABLED}");
    std::process::exit(crate::error::EXIT_DENIED)
}

/// MCP 被关掉时的退出说明（写到标准错误，MCP 客户端的日志里能看到）。
const MCP_DISABLED: &str =
    "MCP 已在 1e9-PassWord 桌面程序里关闭（设置 → AI 接入），pw mcp 退出；重新打开后在 AI 客户端里重连 MCP";
