//! 单账户同步服务。数据库操作在阻塞线程上执行，命令行与 HTTP 共用事务。
mod devices;
mod records;
mod rotation;
mod sharing;

pub use devices::MAX_PENDING_ENROLLMENTS;

use axum::{
    extract::{ConnectInfo, Path, Query, Request, State},
    http::{header, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
    Extension, Json, Router,
};
use pw_core::{
    chrono::{DateTime, Duration, Utc},
    clock::Clock,
    rng::CryptoRng,
    uuid::Uuid,
};
use pw_proto::api::{limits::*, paths, ErrorCode::*, *};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use std::{
    fs,
    path::{Path as FsPath, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    time::Duration as StdDuration,
};
use tokio::net::TcpListener;

type Time = DateTime<Utc>;
type Random = dyn CryptoRng + Send;
type Result<T> = std::result::Result<T, Failure>;

#[derive(Debug)]
pub struct Failure(ErrorResponse);

impl From<ErrorCode> for Failure {
    fn from(code: ErrorCode) -> Self {
        let message = if code == ShareV1Required {
            "该账户已启用共享，请升级 pw 后重新配对".into()
        } else {
            code.to_string()
        };
        Self(ErrorResponse::new(code, message))
    }
}
impl From<rusqlite::Error> for Failure {
    fn from(_: rusqlite::Error) -> Self {
        Internal.into()
    }
}
impl From<std::io::Error> for Failure {
    fn from(_: std::io::Error) -> Self {
        Internal.into()
    }
}
impl From<serde_json::Error> for Failure {
    fn from(_: serde_json::Error) -> Self {
        Internal.into()
    }
}
impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        (
            StatusCode::from_u16(self.0.error.code.http_status()).unwrap(),
            Json(self.0),
        )
            .into_response()
    }
}

fn check_version(current: u64, base: u64, next: u64) -> Result<()> {
    if base > i64::MAX as u64 || next > i64::MAX as u64 {
        return Err(BadRequest.into());
    }
    if base != current || current.checked_add(1) != Some(next) {
        return Err(Failure(ErrorResponse::version_conflict(current)));
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Actor {
    Owner(Uuid),
    Member(Uuid),
}
impl Actor {
    fn id(self) -> Uuid {
        match self {
            Self::Owner(id) | Self::Member(id) => id,
        }
    }
    fn check(self, tx: &Transaction) -> Result<()> {
        let sql = match self {
            Self::Owner(_) => "SELECT 1 FROM devices WHERE id=?",
            Self::Member(_) => "SELECT 1 FROM members WHERE member_id=? AND token_hash IS NOT NULL",
        };
        if !tx.prepare(sql)?.exists([self.id()])? {
            return Err(Unauthorized.into());
        }
        Ok(())
    }
}

struct Database {
    connection: Connection,
    random: Box<Random>,
}

/// 服务端可调参数。默认值见 `docs/服务端接口.md` §1。
#[derive(Debug, Clone)]
pub struct Config {
    /// 附件总量上限（字节，含已标记待删、尚未删掉的文件）。超出时上传返回 507。
    pub blob_quota: u64,
    /// 普通请求从收到请求头到给出响应头的总时限（含读请求体）。超时返回 408。
    pub request_timeout: StdDuration,
    /// 附件上传、下载请求的总时限。
    pub blob_timeout: StdDuration,
    /// 附件上传时两段数据之间最长的空闲时间。
    pub body_idle_timeout: StdDuration,
    /// 读完请求头的时限（含长连接等待下一个请求），超时直接断开连接。
    pub header_read_timeout: StdDuration,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            blob_quota: DEFAULT_BLOB_QUOTA,
            request_timeout: StdDuration::from_secs(30),
            blob_timeout: StdDuration::from_secs(3600),
            body_idle_timeout: StdDuration::from_secs(60),
            header_read_timeout: StdDuration::from_secs(10),
        }
    }
}

#[derive(Clone)]
pub struct Server {
    db: Arc<Mutex<Database>>,
    clock: Arc<dyn Clock>,
    blobs: PathBuf,
    config: Arc<Config>,
    reservations: records::Reservations,
}

impl Server {
    pub fn open(
        dir: &FsPath,
        clock: Arc<dyn Clock>,
        rng: impl CryptoRng + Send + 'static,
    ) -> Result<Self> {
        Self::open_with(dir, Config::default(), clock, rng)
    }

    pub fn open_with(
        dir: &FsPath,
        config: Config,
        clock: Arc<dyn Clock>,
        rng: impl CryptoRng + Send + 'static,
    ) -> Result<Self> {
        let blobs = dir.join("blobs");
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.recursive(true).create(&blobs)?;
        let mut connection = Connection::open(dir.join("vault.db"))?;
        connection.execute_batch(include_str!("schema.sql"))?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // 逐版本回填附件索引，建表和回填必须一起提交，避免重启时误用不完整的索引。
        if !tx.table_exists(None, "event_blobs")? {
            tx.execute_batch(
                "CREATE TABLE event_blobs (
                    blob_id BLOB NOT NULL, seq INTEGER NOT NULL REFERENCES events(seq) ON DELETE CASCADE,
                    PRIMARY KEY(blob_id,seq)
                ) WITHOUT ROWID;
                CREATE INDEX blobs_by_event ON event_blobs(seq);
                INSERT INTO event_blobs(blob_id,seq)
                SELECT DISTINCT unhex(j.value,'-'), e.seq
                FROM events e, json_each(e.payload,'$.blob_ids') j;",
            )?;
        }
        for (table, column, definition) in [
            ("account", "owner_sign", "INTEGER NOT NULL DEFAULT 0"),
            ("devices", "features", "TEXT NOT NULL DEFAULT ''"),
            ("enrollments", "features", "TEXT NOT NULL DEFAULT ''"),
        ] {
            if !tx
                .prepare("SELECT 1 FROM pragma_table_info(?) WHERE name=?")?
                .exists([table, column])?
            {
                tx.execute_batch(&format!(
                    "ALTER TABLE {table} ADD COLUMN {column} {definition}"
                ))?;
                if table == "devices" {
                    tx.execute(
                        "INSERT OR IGNORE INTO retired_devices
                         SELECT DISTINCT device_id FROM events WHERE device_id IS NOT NULL
                         AND device_id NOT IN (SELECT member_id FROM members)
                         AND device_id NOT IN (SELECT id FROM devices)",
                        [],
                    )?;
                }
            }
        }
        tx.commit()?;
        Ok(Self {
            db: Arc::new(Mutex::new(Database {
                connection,
                random: Box::new(rng),
            })),
            clock,
            blobs,
            config: Arc::new(config),
            reservations: Default::default(),
        })
    }

    /// 在监听上提供服务，直到出错。和 `axum::serve` 不同，这里给 HTTP/1 连接装了计时器，
    /// 读请求头超时才会生效（`axum::serve` 不装计时器，hyper 的默认 30 秒不起作用）。
    pub async fn serve(&self, listener: TcpListener) -> std::io::Result<()> {
        use hyper_util::{
            rt::{TokioIo, TokioTimer},
            service::TowerToHyperService,
        };
        let app = self.router();
        let mut http = hyper::server::conn::http1::Builder::new();
        http.timer(TokioTimer::new())
            .header_read_timeout(self.config.header_read_timeout);
        loop {
            let (stream, peer) = match listener.accept().await {
                Ok(accepted) => accepted,
                // 文件描述符用尽等临时错误：稍等再接，不退出。
                Err(_) => {
                    tokio::time::sleep(StdDuration::from_millis(50)).await;
                    continue;
                }
            };
            let service = TowerToHyperService::new(app.clone().layer(Extension(ConnectInfo(peer))));
            let connection = http.serve_connection(TokioIo::new(stream), service);
            tokio::spawn(async move {
                let _ = connection.await;
            });
        }
    }

    async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Transaction<'_>, Time, &mut Random) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.with_database(move |db, clock| {
            let Database { connection, random } = db;
            let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let result = work(&tx, clock.now(), random.as_mut())?;
            tx.commit()?;
            Ok(result)
        })
        .await
    }

    async fn with_database<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut Database, &dyn Clock) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let server = self.clone();
        tokio::task::spawn_blocking(move || {
            // 闭包中途 panic 时事务随 drop 回滚，库状态完好，所以忽略中毒标记，
            // 否则一次 panic 会让之后所有请求都返回 500，直到重启。
            let mut db = server.db.lock().unwrap_or_else(PoisonError::into_inner);
            work(&mut db, server.clock.as_ref())
        })
        .await
        .map_err(|_| Internal)?
    }

    // 中间件与读取正文之间可能发生撤销，业务事务内重新确认。
    async fn authorized<T: Send + 'static>(
        &self,
        actor: Actor,
        work: impl FnOnce(&Transaction<'_>, Time, &mut Random) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.run(move |tx, now, rng| {
            sharing::expire(tx, now)?;
            actor.check(tx)?;
            work(tx, now, rng)
        })
        .await
    }

    pub fn router(&self) -> Router {
        let auth = || middleware::from_fn_with_state(self.clone(), devices::authenticate);
        let member = || middleware::from_fn_with_state(self.clone(), devices::authenticate_member);
        let blobs = Router::new()
            .route(
                "/v1/blobs/{id}",
                put(records::upload).get(records::download),
            )
            .route_layer(auth())
            .merge(
                Router::new()
                    .route(
                        "/v1/shared/blobs/{id}",
                        put(records::upload).get(records::download),
                    )
                    .route_layer(member()),
            )
            .layer(middleware::from_fn_with_state(
                self.config.blob_timeout,
                deadline,
            ));
        let public = Router::new()
            .route(
                "/s",
                get(async || "请复制整条链接，在 1e9-PassWord 里点『加入共享』"),
            )
            .route("/v1/shares/invites/{inv}", get(sharing::card))
            .route(
                "/v1/shares/invites/{inv}/claim",
                post(sharing::claim)
                    .layer(axum::extract::DefaultBodyLimit::max(MAX_CLAIM_BODY))
                    .route_layer(middleware::from_fn_with_state(
                        self.clone(),
                        devices::limit_claim,
                    )),
            )
            .route(paths::SETUP, post(devices::setup))
            .route(
                paths::ENROLLMENTS,
                post(devices::enroll).route_layer(middleware::from_fn_with_state(
                    self.clone(),
                    devices::limit_join,
                )),
            )
            // axum 默认用 GET 处理 HEAD，会消耗一次性令牌。
            .route(
                "/v1/enrollments/{id}",
                get(devices::poll).head(async || Failure::from(BadRequest)),
            )
            .route(
                paths::HEALTH,
                get(async || {
                    (
                        [(devices::FEATURES, "share-v1")],
                        Json(HealthResponse {
                            ok: true,
                            version: env!("CARGO_PKG_VERSION").into(),
                        }),
                    )
                }),
            )
            .route_layer(middleware::from_fn_with_state(
                self.clone(),
                devices::limit_anonymous,
            ));
        Router::new()
            .route(paths::ENROLLMENTS, get(devices::pending))
            .route("/v1/enrollments/{id}/approve", post(devices::approve))
            .route("/v1/enrollments/{id}/reject", post(devices::reject))
            .route(paths::DEVICES, get(devices::list))
            .route("/v1/devices/{id}", delete(devices::revoke))
            .route(paths::ACCOUNT, get(devices::account))
            .route(paths::ACCOUNT_KEYSET, put(devices::update_keyset))
            .route("/v1/records/{id}/versions", post(records::write))
            .route(paths::CHANGES, get(records::changes))
            .merge(sharing::owner_routes())
            .merge(rotation::routes())
            .route_layer(auth())
            .merge(
                Router::new()
                    .route(
                        "/v1/shares/claims/{inv}",
                        get(sharing::poll).delete(sharing::cancel),
                    )
                    .route("/v1/shares/me/{group}", delete(sharing::leave))
                    .route("/v1/shared/changes", get(records::shared_changes))
                    .route("/v1/shared/records/{id}/versions", post(records::write))
                    .route_layer(member()),
            )
            .merge(public)
            .layer(middleware::from_fn_with_state(
                self.config.request_timeout,
                deadline,
            ))
            .merge(blobs)
            .fallback(async || Failure::from(NotFound))
            .layer(middleware::map_response(normalize))
            .with_state(self.clone())
    }

    pub async fn stats(&self) -> Result<String> {
        self.run(|tx, _, _| {
            let (records, bytes, last): (u64, u64, Option<Time>) = tx.query_row(
                "SELECT count(DISTINCT record_id),
                 (SELECT coalesce(sum(size),0) FROM blobs WHERE removed=0),
                 (SELECT last_sync FROM account) FROM events WHERE payload IS NOT NULL",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
            let last = last
                .map(|t| t.to_rfc3339())
                .unwrap_or_else(|| "never".into());
            Ok(format!(
                "records={records} blob_bytes={bytes} last_sync={last}"
            ))
        })
        .await
    }
}

// 整个请求（含读请求体）的时限。超时后处理被取消；已经开始的数据库事务仍会完成，
// 所以客户端收到 408 后要按版本号核对再重试。
async fn deadline(State(limit): State<StdDuration>, req: Request, next: Next) -> Response {
    match tokio::time::timeout(limit, next.run(req)).await {
        Ok(response) => response,
        Err(_) => Failure::from(RequestTimeout).into_response(),
    }
}

// 不把 axum 的反序列化错误（可能包含请求内容）回显给调用者。
async fn normalize(mut response: Response) -> Response {
    if response.status().is_client_error()
        && response
            .headers()
            .get(header::CONTENT_TYPE)
            .is_none_or(|v| v != "application/json")
    {
        let code = match response.status() {
            StatusCode::PAYLOAD_TOO_LARGE => PayloadTooLarge,
            StatusCode::NOT_FOUND => NotFound,
            _ => BadRequest,
        };
        response = Failure::from(code).into_response();
    }
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    response
}
