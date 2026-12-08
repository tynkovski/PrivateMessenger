//! Realtime notification when a chat is created.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use messenger_features::{AppState, Settings};
use messenger_realtime::Outgoing;
use messenger_store::Store;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tower::ServiceExt;

async fn test_app() -> (axum::Router, AppState, tempfile::TempDir) {
    let directory = tempfile::tempdir().unwrap();
    let mut settings = Settings {
        secret_key: "test-secret".to_string(),
        ..Settings::default()
    };
    settings.database_url = "sqlite::memory:".to_string();
    settings.upload_dir = directory.path().join("uploads");
    settings.cert_dir = directory.path().join("certs");
    std::fs::create_dir_all(&settings.upload_dir).unwrap();
    let store = Store::connect(&settings.database_url, 1).await.unwrap();
    store.migrate().await.unwrap();
    let state = AppState::new(store, settings);
    let router = messenger_features::build(state.clone());
    (router, state, directory)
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

fn connect(state: &AppState, user_id: i64) -> mpsc::Receiver<Outgoing> {
    let (tx, rx) = mpsc::channel(16);
    state.hub.register(user_id, user_id, 0, tx).unwrap();
    rx
}

fn next_json(rx: &mut mpsc::Receiver<Outgoing>) -> Option<Value> {
    match rx.try_recv().ok()? {
        Outgoing::Json(value) => Some(value),
        Outgoing::Close { .. } => None,
    }
}

#[tokio::test]
async fn creating_a_chat_notifies_the_other_member_only() {
    let (router, state, _dir) = test_app().await;
    let (alice, alice_id) = register(&router, "alice").await;
    let (_bob, bob_id) = register(&router, "bob").await;
    let (_carol, carol_id) = register(&router, "carol").await;

    let mut alice_rx = connect(&state, alice_id);
    let mut bob_rx = connect(&state, bob_id);
    let mut carol_rx = connect(&state, carol_id);

    let (status, chat) = call(
        &router,
        json_request(
            "POST",
            "/v1/chats",
            Some(&alice),
            json!({"kind": "direct", "member_ids": [bob_id]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create failed: {chat}");
    let chat_id = chat["id"].as_i64().unwrap();

    let frame = next_json(&mut bob_rx).expect("bob receives chat.created");
    assert_eq!(frame["type"], "chat.created");
    let event_chat = &frame["chat"];
    assert_eq!(event_chat["id"], chat_id);
    assert_eq!(event_chat["kind"], "direct");
    assert_eq!(event_chat["title"], "");
    assert_eq!(event_chat["owner_id"], alice_id);
    assert_eq!(event_chat["role"], "member");
    assert_eq!(event_chat["member_count"], 2);
    assert_eq!(
        event_chat["members"].as_array().unwrap().len(),
        2,
        "members are included: {event_chat}"
    );
    let member_ids: Vec<i64> = event_chat["members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|member| member["user_id"].as_i64().unwrap())
        .collect();
    assert!(member_ids.contains(&alice_id));
    assert!(member_ids.contains(&bob_id));

    // The creator already receives the HTTP response, and a third user must not
    // learn about the chat.
    assert_eq!(next_json(&mut alice_rx), None);
    assert_eq!(next_json(&mut carol_rx), None);
}
