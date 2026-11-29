use super::*;
use crate::model_dispatch::ModelDispatch;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

/// The source port of an established connection stays reserved and refuses incoming connections.
struct Routes {
    refused: TcpStream,
    ready: SocketAddr,
    refusals: usize,
    attempts: AtomicUsize,
}

impl Resolve for Routes {
    fn resolve(&self, name: Name) -> Resolving {
        assert_eq!(name.as_str(), "model.test");
        let attempt = self.attempts.fetch_add(1, Ordering::SeqCst);
        let addr = if attempt < self.refusals {
            self.refused.local_addr().unwrap()
        } else {
            self.ready
        };
        Box::pin(async move { Ok(Box::new(std::iter::once(addr)) as Addrs) })
    }
}

async fn fixture(refusals: usize) -> (CodexProvider, Arc<Routes>, TcpListener) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let refused = TcpStream::connect(listener.local_addr().unwrap())
        .await
        .unwrap();
    let _ = listener.accept().await.unwrap();
    let routes = Arc::new(Routes {
        refused,
        ready: listener.local_addr().unwrap(),
        refusals,
        attempts: AtomicUsize::new(0),
    });
    let mut provider = CodexProvider::with_client_builder(
        CodexTokens {
            access_token: "bearer-canary".into(),
            account_id: Some("account-canary".into()),
            ..Default::default()
        },
        reqwest::Client::builder()
            .no_proxy()
            .dns_resolver(routes.clone()),
    )
    .unwrap();
    provider.test_endpoints = Some((String::new(), "http://model.test/responses".into()));
    (provider, routes, listener)
}

fn request() -> ProviderRequest {
    serde_json::from_value(json!({"model":"loopback","messages":[],"max_tokens":16})).unwrap()
}

async fn read_request(listener: &TcpListener) -> TcpStream {
    let (stream, _) = listener.accept().await.unwrap();
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).await.unwrap();
    assert!(line.starts_with("POST /responses "));
    let mut len = None;
    loop {
        line.clear();
        assert!(reader.read_line(&mut line).await.unwrap() > 0);
        if line == "\r\n" {
            break;
        }
        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            len = Some(value.trim().parse::<usize>().unwrap());
        }
    }
    let mut body = vec![0; len.unwrap()];
    reader.read_exact(&mut body).await.unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap()["model"],
        "loopback"
    );
    reader.into_inner()
}

async fn respond(mut stream: TcpStream, body: &str) {
    let frame = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(frame.as_bytes()).await.unwrap();
}

#[tokio::test]
async fn refused_connection_recovers_once_for_both_send_paths() {
    for streaming in [false, true] {
        let (provider, routes, listener) = fixture(1).await;
        let server = tokio::spawn(async move {
            let socket = read_request(&listener).await;
            let body = if streaming {
                "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"ok\"}}\n\n"
            } else {
                r#"{"id":"ok","output":[]}"#
            };
            respond(socket, body).await;
        });
        let dispatch = ModelDispatch::default();
        dispatch
            .scope(async {
                if streaming {
                    let mut stream = provider.create_message_stream(request()).await.unwrap();
                    let mut stops = 0;
                    while let Some(event) = stream.next().await {
                        if matches!(event.unwrap(), StreamEvent::MessageStop) {
                            stops += 1;
                        }
                    }
                    assert_eq!(stops, 1);
                } else {
                    assert_eq!(provider.create_message(request()).await.unwrap().id, "ok");
                }
            })
            .await;
        server.await.unwrap();
        assert!(dispatch.was_attempted());
        assert_eq!(routes.attempts.load(Ordering::SeqCst), 2);
    }
}

#[tokio::test]
async fn disconnect_after_receiving_post_is_terminal() {
    for streaming in [false, true] {
        let (provider, routes, listener) = fixture(0).await;
        let server = tokio::spawn(async move { drop(read_request(&listener).await) });
        let dispatch = ModelDispatch::default();
        let error = dispatch
            .scope(async {
                if streaming {
                    provider
                        .create_message_stream(request())
                        .await
                        .err()
                        .unwrap()
                } else {
                    provider.create_message(request()).await.unwrap_err()
                }
            })
            .await;
        server.await.unwrap();
        let text = error.to_string();
        assert!(
            text.contains("connection closed") || text.contains("connection reset"),
            "{text}"
        );
        assert!(!text.contains("bearer-canary") && !text.contains("account-canary"));
        assert!(dispatch.was_attempted());
        assert_eq!(routes.attempts.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test]
async fn interrupted_stream_delivers_one_delta_and_one_terminal_error() {
    let (provider, routes, listener) = fixture(0).await;
    let server = tokio::spawn(async move {
        respond(
            read_request(&listener).await,
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"partial\"}\n\n",
        )
        .await;
    });
    let dispatch = ModelDispatch::default();
    let mut stream = dispatch
        .scope(provider.create_message_stream(request()))
        .await
        .unwrap();
    let mut deltas = Vec::new();
    let mut errors = Vec::new();
    while let Some(event) = stream.next().await {
        match event {
            Ok(StreamEvent::TextDelta { text, .. }) => deltas.push(text),
            Err(error) => errors.push(error.to_string()),
            Ok(StreamEvent::MessageStop) => panic!("incomplete stream reported success"),
            _ => {}
        }
    }
    server.await.unwrap();
    assert_eq!(deltas, ["partial"]);
    assert_eq!(errors.len(), 1);
    assert!(errors[0].contains("ended before response.completed"));
    assert!(dispatch.was_attempted());
    assert_eq!(routes.attempts.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn refusal_after_redirect_never_replays_original_post() {
    let (provider, routes, listener) = fixture(0).await;
    let target = routes.refused.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let mut stream = read_request(&listener).await;
        let redirect = format!("HTTP/1.1 307 Temporary Redirect\r\nLocation: http://{target}/other\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        stream.write_all(redirect.as_bytes()).await.unwrap();
    });
    let error = provider.create_message(request()).await.unwrap_err();
    server.await.unwrap();
    assert!(
        error.to_string().to_lowercase().contains("refused"),
        "{error}"
    );
    assert_eq!(routes.attempts.load(Ordering::SeqCst), 1);
}

struct BackoffObserver(Arc<tokio::sync::Notify>);

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for BackoffObserver {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        let meta = event.metadata();
        if meta.target() == "claurst_api::providers::codex"
            && meta.fields().field("retries").is_some()
        {
            self.0.notify_one();
        }
    }
}

#[tokio::test]
async fn cancellation_and_goal_exhaustion_during_backoff_prevent_second_send() {
    use claurst_core::goal::GoalStore;
    use tracing_subscriber::prelude::*;
    for cancel in [true, false] {
        let (provider, routes, listener) = fixture(1).await;
        let dir = tempfile::tempdir().unwrap();
        let store = GoalStore::open(&dir.path().join("goals.sqlite")).unwrap();
        store.set_goal("s", "fixture", Some(1)).unwrap();
        let turn = store.capture_active_goal("s").unwrap().unwrap();
        let observed = Arc::new(tokio::sync::Notify::new());
        let subscriber = tracing_subscriber::registry().with(BackoffObserver(observed.clone()));
        let _guard = tracing::subscriber::set_default(subscriber);
        let dispatch = ModelDispatch::default();
        {
            let send = dispatch.scope(provider.create_message_stream_for_goal(
                request(),
                Some(&turn),
                GoalTurnPermission::Work,
            ));
            tokio::pin!(send);
            tokio::select! {
                _ = &mut send => panic!("send ended before entering backoff"),
                _ = observed.notified() => {}
                _ = tokio::time::sleep(std::time::Duration::from_secs(5)) => panic!("never entered backoff"),
            }
            if !cancel {
                store.add_tokens("s", 1).unwrap();
                let err = send.await.err().unwrap();
                assert!(err.to_string().contains("Goal authority revoked"), "{err}");
            }
            // Stop drops the in-flight provider future, including the backoff timer.
        }
        assert!(turn.request_attempted() && dispatch.was_attempted());
        assert_eq!(store.get_goal("s").unwrap().tokens_used, u64::from(!cancel));
        // Observe past the first retry delay, including its maximum jitter.
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(1200), listener.accept())
                .await
                .is_err()
        );
        assert_eq!(routes.attempts.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test]
async fn persistent_refusal_exhausts_retry_allowance_and_retains_cause() {
    let (provider, routes, _listener) = fixture(usize::MAX).await;
    let dispatch = ModelDispatch::default();
    let error = dispatch
        .scope(provider.create_message(request()))
        .await
        .unwrap_err();
    let text = error.to_string().to_lowercase();
    assert!(text.contains("refused"), "{text}");
    assert!(!text.contains("bearer-canary") && !text.contains("account-canary"));
    assert!(dispatch.was_attempted());
    assert_eq!(routes.attempts.load(Ordering::SeqCst), 6);
}

#[tokio::test]
async fn truncated_http_body_reports_the_transport_cause_without_replay() {
    for streaming in [false, true] {
        let (provider, routes, listener) = fixture(0).await;
        let server = tokio::spawn(async move {
            let mut socket = read_request(&listener).await;
            let body = if streaming {
                "data: {\"type\":\"response.output_text.delta\",\"delta\":\"prefix\"}\n\n"
            } else {
                "{"
            };
            let headers = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len() + 1
            );
            socket.write_all(headers.as_bytes()).await.unwrap();
            socket.write_all(body.as_bytes()).await.unwrap();
        });
        let error = if streaming {
            let mut stream = provider.create_message_stream(request()).await.unwrap();
            let mut text = String::new();
            let error = loop {
                match stream.next().await.expect("expected stream error") {
                    Ok(StreamEvent::TextDelta { text: delta, .. }) => text.push_str(&delta),
                    Err(error) => break error,
                    _ => {}
                }
            };
            assert_eq!(text, "prefix");
            assert!(stream.next().await.is_none());
            error
        } else {
            provider.create_message(request()).await.unwrap_err()
        };
        server.await.unwrap();
        let text = error.to_string().to_lowercase();
        assert!(
            text.contains("end of file") || text.contains("unexpected eof"),
            "{text}"
        );
        assert!(!text.contains("bearer-canary") && !text.contains("account-canary"));
        assert_eq!(routes.attempts.load(Ordering::SeqCst), 1);
    }
}
