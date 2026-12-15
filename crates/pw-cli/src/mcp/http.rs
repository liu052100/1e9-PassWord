use super::{CliError, CliResult, PwMcp};
use axum::{
    extract::{Request, State},
    http::{
        header::{AUTHORIZATION, HOST, ORIGIN},
        StatusCode,
    },
    middleware::{self, Next},
    response::Response,
    Router,
};
use pw_core::model::SecretString;
use rmcp::transport::streamable_http_server::{
    session::local::LocalSessionManager, StreamableHttpServerConfig, StreamableHttpService,
};
use std::sync::Arc;
use subtle::ConstantTimeEq;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

struct Access {
    hosts: [String; 2],
    origins: [String; 2],
    token: SecretString,
    cancel: CancellationToken,
}

async fn authorize(
    State(access): State<Arc<Access>>,
    mut req: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    let headers = req.headers();
    let mut hosts = headers.get_all(HOST).iter();
    if !hosts
        .next()
        .is_some_and(|h| access.hosts.iter().any(|v| h == v))
        || hosts.next().is_some()
    {
        return Err(StatusCode::FORBIDDEN);
    }
    let mut origins = headers.get_all(ORIGIN).iter();
    if origins
        .next()
        .is_some_and(|h| !access.origins.iter().any(|v| h == v))
        || origins.next().is_some()
    {
        return Err(StatusCode::FORBIDDEN);
    }
    let mut auth = headers.get_all(AUTHORIZATION).iter();
    let token = auth
        .next()
        .and_then(|h| h.as_bytes().strip_prefix(b"Bearer "))
        .ok_or(StatusCode::UNAUTHORIZED)?;
    if auth.next().is_some() || !bool::from(token.ct_eq(access.token.expose().as_bytes())) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    if access.cancel.is_cancelled() {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    }
    req.headers_mut().remove(AUTHORIZATION);
    Ok(next.run(req).await)
}

pub(super) async fn serve(
    mut server: PwMcp,
    port: u16,
    cancel: CancellationToken,
) -> CliResult<()> {
    // 第一行是令牌，后续 EOF 表示 agent 要求停止或已经退出。
    let mut input = BufReader::new(tokio::io::stdin());
    let mut line = Zeroizing::new(String::new());
    let invalid = || CliError::Other("MCP HTTP 缺少有效的本机令牌".into());
    (&mut input)
        .take(128)
        .read_line(&mut line)
        .await
        .map_err(|_| invalid())?;
    let token = line
        .strip_suffix('\n')
        .ok_or_else(invalid)?
        .trim_end_matches('\r');
    if !pw_core::encoding::decode_b64(token).is_ok_and(|v| v.len() == 32) {
        return Err(invalid());
    }
    let hosts = [format!("127.0.0.1:{port}"), format!("localhost:{port}")];
    let access = Arc::new(Access {
        origins: hosts.each_ref().map(|h| format!("http://{h}")),
        hosts,
        token: token.into(),
        cancel: cancel.clone(),
    });
    drop(line);
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port))
        .await
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::AddrInUse {
                println!("IN_USE");
                CliError::Other("MCP HTTP 端口已被占用".into())
            } else {
                CliError::Other("MCP HTTP 无法监听本机端口".into())
            }
        })?;
    server.http = true;
    let mut config = StreamableHttpServerConfig::default();
    config.cancellation_token = cancel;
    config.max_request_body_bytes = 1024 * 1024;
    let service = StreamableHttpService::new(
        move || Ok(server.clone()),
        Arc::new(LocalSessionManager::default()),
        config,
    );
    let app = Router::new()
        .route_service("/mcp", service)
        .layer(middleware::from_fn_with_state(access, authorize));
    println!("READY");
    tokio::select! {
        signal = input.read_u8() => match signal {
            Ok(3) => Err(CliError::Refused(super::MCP_DISABLED.into())),
            _ => Ok(()),
        },
        result = axum::serve(listener,app) => result.map_err(|_| CliError::Other("MCP HTTP 服务中断".into())),
    }
}
