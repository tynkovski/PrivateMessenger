use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use messenger_features::{AppState, PushProvider, Settings, build};
use messenger_store::Store;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tower::ServiceExt;

async fn test_app_with(settings: Settings) -> (axum::Router, AppState, tempfile::TempDir) {
    let directory = tempfile::tempdir().unwrap();
    let mut settings = settings;
    settings.database_url = "sqlite::memory:".to_string();
    settings.upload_dir = directory.path().join("uploads");
    settings.cert_dir = directory.path().join("certs");
    std::fs::create_dir_all(&settings.upload_dir).unwrap();
    let store = Store::connect(&settings.database_url, 1).await.unwrap();
    store.migrate().await.unwrap();
    let state = AppState::new(store, settings);
    (build(state.clone()), state, directory)
}

async fn test_app() -> (axum::Router, AppState, tempfile::TempDir) {
    test_app_with(Settings {
        secret_key: "test-secret".to_string(),
        ..Settings::default()
    })
    .await
}

fn fcm_settings() -> Settings {
    Settings {
        secret_key: "test-secret".to_string(),
        push_provider: PushProvider::Fcm,
        fcm_project_id: Some("test-project".to_string()),
        fcm_service_account_json: Some(
            json!({
                "type": "service_account",
                "project_id": "test-project",
                "client_email": "push@test-project.iam.gserviceaccount.com",
                "private_key": "dummy-test-key",
                "token_uri": "https://oauth2.googleapis.com/token",
            })
            .to_string(),
        ),
        ..Settings::default()
    }
}

fn ntfy_settings() -> Settings {
    Settings {
        secret_key: "test-secret".to_string(),
        push_provider: PushProvider::Ntfy,
        ntfy_url: Some("https://ntfy.example.com".to_string()),
        ..Settings::default()
    }
}

async fn call(router: &axum::Router, request: Request<Body>) -> (StatusCode, Value) {
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (status, value)
}

fn json_request(method: &str, uri: &str, token: Option<&str>, body: Value) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json");
    if let Some(token) = token {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
    builder.body(Body::from(body.to_string())).unwrap()
}

fn bearer(method: &str, uri: &str, token: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap()
}

async fn register(router: &axum::Router, username: &str) -> (String, i64) {
    let (status, body) = call(
        router,
        json_request(
            "POST",
            "/v1/auth/register",
            None,
            json!({
                "username": username,
                "password": "correct horse battery",
                "device_id": format!("{username}-device"),
                "device_name": "test device",
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "register failed: {body}");
    (
        body["access_token"].as_str().unwrap().to_string(),
        body["user"]["id"].as_i64().unwrap(),
    )
}

async fn device_pk(state: &AppState, user_id: i64, device_id: &str) -> i64 {
    state
        .store
        .device_pk(user_id, device_id)
        .await
        .unwrap()
        .unwrap()
}

async fn mock_server() -> (String, tokio::task::JoinHandle<Vec<u8>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let request = read_request(&mut socket).await;
        socket
            .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n")
            .await
            .unwrap();
        let _ = socket.shutdown().await;
        request
    });
    (format!("http://{address}"), handle)
}

async fn read_request(socket: &mut TcpStream) -> Vec<u8> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let read = socket.read(&mut chunk).await.unwrap();
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(headers_end) = find(&buffer, b"\r\n\r\n") {
            let headers = String::from_utf8_lossy(&buffer[..headers_end]);
            let content_length = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            if buffer.len() >= headers_end + 4 + content_length {
                break;
            }
        }
    }
    buffer
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

async fn create_direct_chat(router: &axum::Router, token: &str, other_user_id: i64) -> i64 {
    let (status, body) = call(
        router,
        json_request(
            "POST",
            "/v1/chats",
            Some(token),
            json!({"kind": "direct", "member_ids": [other_user_id]}),
        ),
    )
    .await;
    assert!(status.is_success(), "create chat failed: {body}");
    body["id"].as_i64().unwrap()
}

async fn send_message(
    router: &axum::Router,
    token: &str,
    chat_id: i64,
    recipient_user_id: i64,
    recipient_device: &str,
) {
    let (status, body) = call(
        router,
        json_request(
            "POST",
            &format!("/v1/chats/{chat_id}/messages"),
            Some(token),
            json!({
                "messages": [{
                    "client_id": "push-test-1",
                    "envelopes": [{
                        "recipient_user_id": recipient_user_id,
                        "device_id": recipient_device,
                        "ciphertext": "AAAA",
                    }],
                }],
            }),
        ),
    )
    .await;
    assert!(status.is_success(), "send failed: {body}");
}

async fn stored_token(state: &AppState, user_id: i64, device_pk: i64) -> Option<String> {
    state
        .store
        .push_tokens_for_devices(user_id, &[device_pk])
        .await
        .unwrap()
        .into_iter()
        .next()
        .map(|row| row.token)
}

#[tokio::test]
async fn registers_and_removes_a_push_token_for_the_current_device() {
    let (router, state, _dir) = test_app_with(fcm_settings()).await;
    let (token, user_id) = register(&router, "alice").await;
    let device_pk = device_pk(&state, user_id, "alice-device").await;

    let (status, body) = call(
        &router,
        json_request(
            "PUT",
            "/v1/me/push-token",
            Some(&token),
            json!({"provider": "fcm", "token": "fcm-token-alice"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert_eq!(
        stored_token(&state, user_id, device_pk).await.as_deref(),
        Some("fcm-token-alice")
    );

    let (status, _) = call(&router, bearer("DELETE", "/v1/me/push-token", &token)).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(stored_token(&state, user_id, device_pk).await.is_none());
}

#[tokio::test]
async fn rejects_invalid_push_registrations() {
    let (router, _state, _dir) = test_app_with(fcm_settings()).await;
    let (token, _) = register(&router, "alice").await;

    let (status, _) = call(
        &router,
        json_request(
            "PUT",
            "/v1/me/push-token",
            Some(&token),
            json!({"provider": "fcm", "token": ""}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _) = call(
        &router,
        json_request(
            "PUT",
            "/v1/me/push-token",
            Some(&token),
            json!({"provider": "ntfy", "token": "my-topic"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _) = call(
        &router,
        json_request(
            "PUT",
            "/v1/me/push-token",
            Some(&token),
            json!({"provider": "fcm", "token": "x".repeat(4097)}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _) = call(
        &router,
        json_request(
            "PUT",
            "/v1/me/push-token",
            None,
            json!({"provider": "fcm", "token": "some-token"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn ntfy_accepts_topics_and_same_origin_endpoints() {
    let (router, state, _dir) = test_app_with(ntfy_settings()).await;
    let (token, user_id) = register(&router, "alice").await;
    let device_pk = device_pk(&state, user_id, "alice-device").await;

    // Provider is optional and defaults to the active backend.
    let (status, body) = call(
        &router,
        json_request(
            "PUT",
            "/v1/me/push-token",
            Some(&token),
            json!({"token": "alice-topic_1"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert_eq!(
        stored_token(&state, user_id, device_pk).await.as_deref(),
        Some("alice-topic_1")
    );

    let endpoint = "https://ntfy.example.com/up/alice";
    let (status, body) = call(
        &router,
        json_request(
            "PUT",
            "/v1/me/push-token",
            Some(&token),
            json!({"provider": "ntfy", "token": endpoint}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert_eq!(
        stored_token(&state, user_id, device_pk).await.as_deref(),
        Some(endpoint)
    );

    // Endpoints on another origin are rejected (no SSRF).
    let (status, _) = call(
        &router,
        json_request(
            "PUT",
            "/v1/me/push-token",
            Some(&token),
            json!({"provider": "ntfy", "token": "https://evil.example.com/up/x"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _) = call(
        &router,
        json_request(
            "PUT",
            "/v1/me/push-token",
            Some(&token),
            json!({"provider": "ntfy", "token": "bad/topic"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _) = call(
        &router,
        json_request(
            "PUT",
            "/v1/me/push-token",
            Some(&token),
            json!({"provider": "fcm", "token": "fcm-token"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn push_disabled_rejects_registration() {
    let (router, _state, _dir) = test_app().await;
    let (token, _) = register(&router, "alice").await;
    let (status, _) = call(
        &router,
        json_request(
            "PUT",
            "/v1/me/push-token",
            Some(&token),
            json!({"provider": "fcm", "token": "fcm-token"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn logout_removes_the_push_token() {
    let (router, state, _dir) = test_app_with(fcm_settings()).await;
    let (token, user_id) = register(&router, "alice").await;
    let device_pk = device_pk(&state, user_id, "alice-device").await;

    let (status, _) = call(
        &router,
        json_request(
            "PUT",
            "/v1/me/push-token",
            Some(&token),
            json!({"provider": "fcm", "token": "fcm-token-alice"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, _) = call(&router, bearer("POST", "/v1/auth/logout", &token)).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(stored_token(&state, user_id, device_pk).await.is_none());
}

#[tokio::test]
async fn ntfy_topic_publishes_a_generic_notification() {
    let (base_url, server) = mock_server().await;
    let mut settings = ntfy_settings();
    settings.ntfy_url = Some(base_url);
    let (router, _state, _dir) = test_app_with(settings).await;
    let (alice, _) = register(&router, "alice").await;
    let (bob, bob_id) = register(&router, "bob").await;
    let chat_id = create_direct_chat(&router, &alice, bob_id).await;

    let (status, body) = call(
        &router,
        json_request(
            "PUT",
            "/v1/me/push-token",
            Some(&bob),
            json!({"provider": "ntfy", "token": "bob-topic"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");

    send_message(&router, &alice, chat_id, bob_id, "bob-device").await;
    let request = tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .expect("ntfy request was not sent")
        .unwrap();
    let text = String::from_utf8_lossy(&request);
    assert!(text.starts_with("POST /bob-topic HTTP/1.1\r\n"), "{text}");
    assert!(
        text.to_ascii_lowercase()
            .contains("\r\ntitle: privatemessenger\r\n"),
        "{text}"
    );
    assert!(text.ends_with("\r\n\r\nNew message"), "{text}");
}

#[tokio::test]
async fn ntfy_unifiedpush_endpoint_receives_json_data() {
    let (base_url, server) = mock_server().await;
    let mut settings = ntfy_settings();
    settings.ntfy_url = Some(base_url.clone());
    let (router, _state, _dir) = test_app_with(settings).await;
    let (alice, alice_id) = register(&router, "alice").await;
    let (bob, bob_id) = register(&router, "bob").await;
    let chat_id = create_direct_chat(&router, &alice, bob_id).await;

    let endpoint = format!("{base_url}/up/bob");
    let (status, body) = call(
        &router,
        json_request(
            "PUT",
            "/v1/me/push-token",
            Some(&bob),
            json!({"provider": "ntfy", "token": endpoint}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");

    send_message(&router, &alice, chat_id, bob_id, "bob-device").await;
    let request = tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .expect("ntfy request was not sent")
        .unwrap();
    let text = String::from_utf8_lossy(&request);
    assert!(text.starts_with("POST /up/bob HTTP/1.1\r\n"), "{text}");
    let lower = text.to_ascii_lowercase();
    assert!(lower.contains("\r\nx-unifiedpush: 1\r\n"), "{text}");
    assert!(
        lower.contains("\r\ncontent-type: application/json\r\n"),
        "{text}"
    );

    let body = text.split_once("\r\n\r\n").unwrap().1;
    let payload: Value = serde_json::from_str(body).unwrap();
    assert_eq!(payload["type"], "message.new");
    assert_eq!(payload["chat_id"], chat_id.to_string());
    assert_eq!(payload["sender_id"], alice_id.to_string());
    assert!(
        payload["message_id"]
            .as_str()
            .is_some_and(|value| !value.is_empty())
    );
}

#[tokio::test]
async fn capability_document_reports_push_disabled_by_default() {
    let (router, _state, _dir) = test_app().await;
    let (status, body) = call(
        &router,
        Request::builder()
            .uri("/.well-known/messenger")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["push"]["enabled"], false);
    assert_eq!(body["push"]["provider"], "none");
    assert_eq!(body["push"]["endpoint"], Value::Null);
    assert_eq!(body["push"]["data_only"], true);
}
