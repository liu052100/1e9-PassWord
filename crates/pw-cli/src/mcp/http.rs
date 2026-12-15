use super::{CliError, CliResult, PwMcp};
use axum::{
    extract::{Request, State},
    http::{
        header::{AUTHORIZATION, HOST, ORIGIN, WWW_AUTHENTICATE},
        StatusCode,
    },
    middleware::{self, Next},
    response::{IntoResponse, Response},
    Router,
};
use pw_core::model::SecretString;
use pw_proto::local::McpHttpStartup;
use rmcp::transport::streamable_http_server::{
    session::local::LocalSessionManager, StreamableHttpServerConfig, StreamableHttpService,
};
use std::sync::Arc;
use subtle::ConstantTimeEq;
use tokio::io::{AsyncRead, AsyncReadExt};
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
        .and_then(|h| h.as_bytes().strip_prefix(b"Bearer "));
    if auth.next().is_some()
        || !token.is_some_and(|t| bool::from(t.ct_eq(access.token.expose().as_bytes())))
    {
        return Ok((StatusCode::UNAUTHORIZED, [(WWW_AUTHENTICATE, "Bearer")]).into_response());
    }
    if access.cancel.is_cancelled() {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    }
    req.headers_mut().remove(AUTHORIZATION);
    Ok(next.run(req).await)
}

pub(super) async fn read_startup(
    input: &mut (impl AsyncRead + Unpin),
) -> CliResult<McpHttpStartup> {
    let invalid = || CliError::Other("MCP HTTP 启动信息无效".into());
    // 帧编解码器在释放前清零原始 JSON，校验用的解码副本也必须擦除。
    let frame: McpHttpStartup = pw_proto::codec::read_frame_async(input)
        .await
        .map_err(|_| invalid())?
        .ok_or_else(invalid)?;
    for value in [&frame.token, &frame.credential] {
        let bytes =
            Zeroizing::new(pw_core::encoding::decode_b64(value.expose()).map_err(|_| invalid())?);
        if bytes.len() != 32 {
            return Err(invalid());
        }
    }
    Ok(frame)
}

fn session_limit() -> Arc<tokio::sync::Semaphore> {
    Arc::new(tokio::sync::Semaphore::new(2))
}

pub(super) async fn serve(
    mut server: PwMcp,
    port: u16,
    cancel: CancellationToken,
    mut input: tokio::io::Stdin,
    token: SecretString,
    allow_run: bool,
) -> CliResult<()> {
    let hosts = [format!("127.0.0.1:{port}"), format!("localhost:{port}")];
    let access = Arc::new(Access {
        origins: hosts.each_ref().map(|h| format!("http://{h}")),
        hosts,
        token,
        cancel: cancel.clone(),
    });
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
    if !allow_run {
        server.tool_router.disable_route("run");
    }
    let mut config = StreamableHttpServerConfig::default();
    config.cancellation_token = cancel;
    config.max_request_body_bytes = 1024 * 1024;
    let service = StreamableHttpService::new(
        move || {
            let mut session = server.clone();
            session.http = Some(session_limit());
            Ok(session)
        },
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn startup_rejects_malformed_secrets_without_echo() {
        let bytes = pw_proto::codec::encode_frame(&pw_proto::local::McpHttpStartup {
            token: "bad-test-token".into(),
            credential: "bad-test-proof".into(),
            allow_run: true,
        })
        .unwrap();
        let result = read_startup(&mut &bytes[..]).await;
        assert!(result.is_err());
        let message = result.err().unwrap().to_string();
        assert!(!message.contains("bad-test"));
    }

    #[tokio::test]
    async fn sessions_have_two_independent_permits() {
        let a = session_limit();
        let b = session_limit();
        let (_one, _two) = (a.acquire().await.unwrap(), a.acquire().await.unwrap());
        assert!(a.try_acquire().is_err());
        assert!(b.try_acquire().is_ok());
    }
}
