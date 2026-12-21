//! WebSocket server for remote presentation control.
//!
//! Listens on `127.0.0.1` only. A plain HTTP request gets the embedded control
//! page; a WebSocket upgrade is checked (Origin, optional `--remote-token`) and
//! then carries JSON commands inbound and state broadcasts outbound. The server
//! runs its own Tokio runtime on a background thread so it never blocks the
//! render loop.

use std::net::Ipv4Addr;
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use anyhow::{ensure, Context, Result};
use futures_util::stream::SplitSink;
use futures_util::{SinkExt, StreamExt};
use subtle::ConstantTimeEq;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, watch, Semaphore};
use tokio_tungstenite::tungstenite::handshake::server::{
    Callback, ErrorResponse, Request, Response,
};
use tokio_tungstenite::tungstenite::http::header::{AUTHORIZATION, ORIGIN, SEC_WEBSOCKET_PROTOCOL};
use tokio_tungstenite::tungstenite::http::{HeaderMap, HeaderValue, StatusCode};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

use super::html::REMOTE_HTML;
use super::{RemoteCommand, RemoteCommandMsg};

const MAX_CONNECTIONS: usize = 8;

/// Every connection holds a slot from the moment it is accepted, so an idle
/// socket that never finishes its request must be dropped or a handful of
/// them would lock the remote out for good.
pub(super) const PRE_AUTH_TIMEOUT: Duration = Duration::from_secs(5);

const MAX_COMMAND_BYTES: usize = 4096;

/// Cookies count toward this: a browser sends those of every site on the
/// host, and on `localhost` that is each web app the presenter works on.
const MAX_HEAD_BYTES: usize = 32 * 1024;

/// Bind `127.0.0.1:port` and serve remote control on a background thread,
/// sending what clients ask for to `commands`.
///
/// Returns the sender the presenter broadcasts state JSON to all clients with.
///
/// # Errors
///
/// Fails when the port cannot be bound or `token` is empty or contains
/// characters outside `[A-Za-z0-9._~-]`. The browser page sends the token as a
/// WebSocket subprotocol, which must be an HTTP token, and reads it back from
/// the URL fragment, where `+` decodes to a space.
pub fn start(
    port: u16,
    token: Option<String>,
    commands: mpsc::Sender<RemoteCommand>,
) -> Result<broadcast::Sender<String>> {
    if let Some(token) = &token {
        ensure!(
            !token.is_empty()
                && token
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._~-".contains(&b)),
            "--remote-token may only contain A-Z a-z 0-9 . _ ~ -"
        );
    }
    let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port))
        .with_context(|| format!("cannot start remote control on 127.0.0.1:{port}"))?;
    spawn(listener, token, commands)
}

fn spawn(
    listener: std::net::TcpListener,
    token: Option<String>,
    commands: mpsc::Sender<RemoteCommand>,
) -> Result<broadcast::Sender<String>> {
    let (state_tx, states) = broadcast::channel(64);
    run_in_background(listener, move |listener| {
        accept_loop(listener, commands, states, token)
    })?;
    Ok(state_tx)
}

/// Serves `listener` with `serve` on a Tokio runtime of its own, on a thread
/// of its own, so the render loop never waits on the network.
pub(super) fn run_in_background<F>(
    listener: std::net::TcpListener,
    serve: impl FnOnce(TcpListener) -> F + Send + 'static,
) -> Result<()>
where
    F: std::future::Future<Output = ()>,
{
    listener.set_nonblocking(true)?;
    let runtime = tokio::runtime::Runtime::new()?;
    let listener = {
        let _guard = runtime.enter();
        TcpListener::from_std(listener)?
    };
    thread::spawn(move || runtime.block_on(serve(listener)));
    Ok(())
}

async fn accept_loop(
    listener: TcpListener,
    cmd_tx: mpsc::Sender<RemoteCommand>,
    states: broadcast::Receiver<String>,
    token: Option<String>,
) {
    let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let (latest, _) = watch::channel(String::new());
    tokio::spawn(keep_latest(states, latest.clone()));
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            continue;
        };
        let Ok(permit) = slots.clone().try_acquire_owned() else {
            continue;
        };
        let cmd_tx = cmd_tx.clone();
        let shown = latest.subscribe();
        let token = token.clone();
        tokio::spawn(async move {
            if let Ok(Some(ws)) =
                tokio::time::timeout(PRE_AUTH_TIMEOUT, accept(stream, token)).await
            {
                handle_websocket(ws, cmd_tx, shown).await;
            }
            drop(permit);
        });
    }
}

/// Serve the control page, or complete an authorized WebSocket handshake.
async fn accept(stream: TcpStream, token: Option<String>) -> Option<WebSocketStream<TcpStream>> {
    let head = peek_head(&stream).await;
    if !header(&head, "upgrade").is_some_and(|v| v.to_ascii_lowercase().contains("websocket")) {
        let csp = "default-src 'none'; script-src 'unsafe-inline'; \
                   connect-src ws://127.0.0.1:* ws://localhost:*; \
                   style-src 'unsafe-inline' https://fonts.googleapis.com; \
                   font-src https://fonts.gstatic.com; img-src data:";
        serve_page(stream, REMOTE_HTML, csp).await;
        return None;
    }
    tokio_tungstenite::accept_hdr_async_with_config(
        stream,
        Authorize { token },
        Some(super::audience::ws_limits(MAX_COMMAND_BYTES)),
    )
    .await
    .ok()
}

/// The request's headers, for routing only: the peeked bytes stay in the
/// socket for tungstenite, which parses the full request and enforces auth.
/// They may arrive in pieces; callers bound the wait by `PRE_AUTH_TIMEOUT`.
pub(super) async fn peek_head(stream: &TcpStream) -> String {
    let mut buf = vec![0u8; MAX_HEAD_BYTES];
    let mut seen = 0;
    loop {
        let n = stream.peek(&mut buf).await.unwrap_or(0);
        let complete = buf[..n].windows(4).any(|w| w == b"\r\n\r\n");
        if complete || n == 0 || n == buf.len() {
            return String::from_utf8_lossy(&buf[..n]).into_owned();
        }
        if n == seen {
            // A peek returns at once while any byte is waiting.
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        seen = n;
    }
}

pub(super) fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.trim().eq_ignore_ascii_case(name).then(|| value.trim())
    })
}

pub(super) async fn serve_page(mut stream: TcpStream, html: &str, csp: &str) {
    // Drain the request first: closing a socket with unread input sends a
    // reset, which can discard the response before the browser reads it.
    let mut request = vec![0u8; MAX_HEAD_BYTES];
    let _ = stream.read(&mut request).await;
    let response = format!(
        "HTTP/1.1 200 OK\r\n\
         Content-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\
         X-Content-Type-Options: nosniff\r\n\
         X-Frame-Options: DENY\r\n\
         Content-Security-Policy: {csp}\r\n\
         \r\n{html}",
        html.len(),
    );
    let _ = stream.write_all(response.as_bytes()).await;
}

/// Handshake gate: rejects foreign browser origins (403) and, when a token is
/// configured, requests that carry it neither as `Authorization: Bearer` nor
/// as an offered subprotocol (401).
struct Authorize {
    token: Option<String>,
}

impl Callback for Authorize {
    fn on_request(
        self,
        request: &Request,
        mut response: Response,
    ) -> Result<Response, ErrorResponse> {
        let headers = request.headers();
        if !origin_allowed(headers) {
            return Err(reject(StatusCode::FORBIDDEN));
        }
        let Some(token) = self.token else {
            return Ok(response);
        };
        if offered_subprotocols(headers).any(|p| secure_eq(p, &token)) {
            // Browsers can only send the token as a subprotocol and fail the
            // connection unless the server selects one of those offered.
            let selected =
                HeaderValue::from_str(&token).map_err(|_| reject(StatusCode::UNAUTHORIZED))?;
            response
                .headers_mut()
                .insert(SEC_WEBSOCKET_PROTOCOL, selected);
            return Ok(response);
        }
        if bearer_token(headers).is_some_and(|t| secure_eq(t, &token)) {
            return Ok(response);
        }
        Err(reject(StatusCode::UNAUTHORIZED))
    }
}

pub(super) fn reject(status: StatusCode) -> ErrorResponse {
    let mut response = ErrorResponse::new(None);
    *response.status_mut() = status;
    response
}

/// Blocks cross-site WebSocket hijacking from browser pages. Clients that send
/// no Origin are not browsers and are left to token auth.
fn origin_allowed(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(ORIGIN) else {
        return true;
    };
    let Ok(origin) = origin.to_str() else {
        return false;
    };
    origin.starts_with("file://")
        || url::Url::parse(origin)
            .is_ok_and(|url| matches!(url.host_str(), Some("127.0.0.1" | "localhost")))
}

fn offered_subprotocols(headers: &HeaderMap) -> impl Iterator<Item = &str> {
    headers
        .get_all(SEC_WEBSOCKET_PROTOCOL)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(',').map(str::trim))
}

fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let (scheme, token) = headers.get(AUTHORIZATION)?.to_str().ok()?.split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then(|| token.trim())
}

fn secure_eq(a: &str, b: &str) -> bool {
    a.as_bytes().ct_eq(b.as_bytes()).into()
}

/// Holds on to the last broadcast: the presenter sends only changes, so a
/// page that connects between two of them would otherwise have nothing to show.
async fn keep_latest(mut states: broadcast::Receiver<String>, latest: watch::Sender<String>) {
    loop {
        match states.recv().await {
            Ok(state) => {
                latest.send_replace(state);
            }
            Err(broadcast::error::RecvError::Lagged(_)) => {}
            Err(broadcast::error::RecvError::Closed) => return,
        }
    }
}

/// Sends a page the current message and each one that replaces it.
pub(super) async fn show_latest(
    mut sink: SplitSink<WebSocketStream<TcpStream>, Message>,
    mut shown: watch::Receiver<String>,
) {
    loop {
        let message = shown.borrow_and_update().clone();
        if !message.is_empty() && sink.send(Message::Text(message.into())).await.is_err() {
            return;
        }
        if shown.changed().await.is_err() {
            return;
        }
    }
}

/// Pump states out and commands in until the client disconnects.
async fn handle_websocket(
    ws: WebSocketStream<TcpStream>,
    cmd_tx: mpsc::Sender<RemoteCommand>,
    shown: watch::Receiver<String>,
) {
    let (sink, mut incoming) = ws.split();
    let forward = tokio::spawn(show_latest(sink, shown));

    while let Some(Ok(msg)) = incoming.next().await {
        match msg {
            Message::Text(text) if text.len() <= MAX_COMMAND_BYTES => {
                let command = serde_json::from_str::<RemoteCommandMsg>(&text)
                    .ok()
                    .and_then(RemoteCommandMsg::into_command);
                if let Some(command) = command {
                    let _ = cmd_tx.send(command);
                }
            }
            Message::Close(_) => break,
            _ => {}
        }
    }

    forward.abort();
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    use tokio_tungstenite::tungstenite::handshake::client::Response as ClientResponse;
    use tokio_tungstenite::tungstenite::Error as WsError;
    use tokio_tungstenite::MaybeTlsStream;

    const TOKEN: &str = "s3cret-token";

    fn serve(token: Option<&str>) -> (u16, mpsc::Receiver<RemoteCommand>) {
        let (port, commands, _states) = serve_states(token);
        (port, commands)
    }

    fn serve_states(
        token: Option<&str>,
    ) -> (
        u16,
        mpsc::Receiver<RemoteCommand>,
        broadcast::Sender<String>,
    ) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, commands) = mpsc::channel();
        let states = spawn(listener, token.map(String::from), tx).unwrap();
        (port, commands, states)
    }

    async fn connect(
        port: u16,
        headers: &[(&'static str, &str)],
    ) -> Result<(WebSocketStream<MaybeTlsStream<TcpStream>>, ClientResponse), WsError> {
        let mut request = format!("ws://127.0.0.1:{port}/")
            .into_client_request()
            .unwrap();
        for (name, value) in headers {
            request.headers_mut().insert(*name, value.parse().unwrap());
        }
        tokio_tungstenite::connect_async(request).await
    }

    fn status(result: Result<impl Sized, WsError>) -> Option<StatusCode> {
        match result {
            Err(WsError::Http(response)) => Some(response.status()),
            _ => None,
        }
    }

    #[test]
    fn start_rejects_tokens_the_browser_page_cannot_send() {
        for token in ["", "a+b", "a/b=", "a b"] {
            assert!(
                start(0, Some(token.to_string()), mpsc::channel().0).is_err(),
                "{token:?} accepted"
            );
        }
    }

    #[test]
    fn start_reports_a_port_that_is_in_use() {
        let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = taken.local_addr().unwrap().port();
        assert!(start(port, None, mpsc::channel().0).is_err());
    }

    #[tokio::test]
    async fn serves_control_page_over_plain_http() {
        let (port, _commands) = serve(Some(TOKEN));
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        stream
            .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await
            .unwrap();
        let mut body = String::new();
        stream.read_to_string(&mut body).await.unwrap();
        assert!(body.starts_with("HTTP/1.1 200 OK"));
        assert!(body.contains("<title>Ostendo Remote</title>"));
        // Controls must work while the venue's network leaves a font request
        // hanging, so nothing from another host may block the page.
        let blocking = body
            .lines()
            .filter(|l| l.contains("rel=\"stylesheet\"") && !l.contains("media=\"print\""));
        assert_eq!(blocking.count(), 0);
    }

    #[tokio::test]
    async fn a_page_that_reconnects_is_sent_the_unchanged_state() {
        let (port, _commands, states) = serve_states(None);
        let (mut first, _) = connect(port, &[]).await.unwrap();
        // The presenter sends a state once, and again only when it changes.
        states.send("state".to_string()).unwrap();
        let limit = Duration::from_secs(30);
        let message = tokio::time::timeout(limit, first.next()).await.unwrap();
        assert_eq!(message.unwrap().unwrap().to_text().unwrap(), "state");
        drop(first);

        let (mut second, _) = connect(port, &[]).await.unwrap();
        let message = tokio::time::timeout(limit, second.next()).await;
        let message = message.expect("the page stays on Connecting...");
        assert_eq!(message.unwrap().unwrap().to_text().unwrap(), "state");
    }

    #[tokio::test]
    async fn requests_may_be_large_or_arrive_in_pieces() {
        let (port, _commands) = serve(None);
        let cookie = "c".repeat(12_000);
        let upgrade = "Upgrade: websocket\r\nConnection: Upgrade\r\n\
                       Sec-WebSocket-Version: 13\r\n\
                       Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n";
        for (headers, expected) in [("", "HTTP/1.1 200 OK"), (upgrade, "HTTP/1.1 101 ")] {
            let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            let request = format!("Host: localhost\r\nCookie: a={cookie}\r\n{headers}\r\n");
            stream.write_all(b"GET / HTTP/1.1\r\n").await.unwrap();
            tokio::time::sleep(Duration::from_millis(200)).await;
            // The old server had answered by now, so this could fail.
            let _ = stream.write_all(request.as_bytes()).await;
            let mut start = [0u8; 15];
            stream.read_exact(&mut start).await.unwrap();
            let start = String::from_utf8_lossy(&start).into_owned();
            assert!(start.starts_with(expected.trim_end()), "{start}");
            if headers.is_empty() {
                let mut page = String::new();
                stream.read_to_string(&mut page).await.unwrap();
                assert!(page.ends_with("</html>"));
            }
        }
    }

    #[tokio::test]
    async fn token_is_required_when_configured() {
        let (port, _commands) = serve(Some(TOKEN));
        assert_eq!(
            status(connect(port, &[]).await),
            Some(StatusCode::UNAUTHORIZED)
        );
        let wrong = [("authorization", "Bearer wrong")];
        assert_eq!(
            status(connect(port, &wrong).await),
            Some(StatusCode::UNAUTHORIZED)
        );
    }

    #[tokio::test]
    async fn bearer_token_connects_without_selecting_a_subprotocol() {
        let (port, commands) = serve(Some(TOKEN));
        let bearer = format!("bearer {TOKEN}");
        let (mut ws, response) = connect(port, &[("authorization", &bearer)]).await.unwrap();
        assert!(response.headers().get(SEC_WEBSOCKET_PROTOCOL).is_none());

        let goto = r#"{"type":"command","action":"goto","slide":5}"#;
        ws.send(Message::Text(goto.into())).await.unwrap();
        let command =
            tokio::task::spawn_blocking(move || commands.recv_timeout(Duration::from_secs(5)))
                .await
                .unwrap();
        assert!(matches!(command, Ok(RemoteCommand::Goto(5))), "{command:?}");
    }

    #[tokio::test]
    async fn subprotocol_token_is_selected_for_browsers() {
        let (port, _commands) = serve(Some(TOKEN));
        let offered = format!("other, {TOKEN}");
        let (_ws, response) = connect(port, &[("sec-websocket-protocol", &offered)])
            .await
            .unwrap();
        assert_eq!(response.headers()[SEC_WEBSOCKET_PROTOCOL], TOKEN);
    }

    #[tokio::test]
    async fn rejects_foreign_browser_origin() {
        let (port, _commands) = serve(None);
        let foreign = [("origin", "http://evil.example")];
        assert_eq!(
            status(connect(port, &foreign).await),
            Some(StatusCode::FORBIDDEN)
        );
        assert!(connect(port, &[("origin", "http://localhost:8765")])
            .await
            .is_ok());
    }

    #[tokio::test]
    async fn idle_connections_cannot_hold_the_connection_cap() {
        let (port, _commands) = serve(None);
        let mut idle = Vec::new();
        for _ in 0..MAX_CONNECTIONS {
            idle.push(TcpStream::connect(("127.0.0.1", port)).await.unwrap());
        }
        assert!(
            connect(port, &[]).await.is_err(),
            "connection cap not enforced"
        );

        tokio::time::sleep(PRE_AUTH_TIMEOUT + Duration::from_millis(500)).await;
        assert!(
            connect(port, &[]).await.is_ok(),
            "idle sockets still hold every slot"
        );
    }
}
