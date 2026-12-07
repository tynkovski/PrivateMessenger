//! Delivery/read receipt aggregation surfaced to message authors.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use messenger_features::{AppState, Settings};
use messenger_store::Store;
use serde_json::{Value, json};
use tower::ServiceExt;

async fn test_app() -> (axum::Router, tempfile::TempDir) {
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
    let router = messenger_features::build(state);
    (router, directory)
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
    let request = json_request(
        "POST",
        "/v1/auth/register",
        None,
        json!({
            "username": username,
            "password": "correct horse battery",
            "device_id": format!("{username}-device"),
            "device_name": "test device",
        }),
    );
    let (status, body) = call(router, request).await;
    assert_eq!(status, StatusCode::OK, "register failed: {body}");
    (
        body["access_token"].as_str().unwrap().to_string(),
        body["user"]["id"].as_i64().unwrap(),
    )
}

fn envelopes(targets: &[(i64, &str)], ciphertext: &str) -> Value {
    Value::Array(
        targets
            .iter()
            .map(|(user_id, device)| {
                json!({
                    "recipient_user_id": user_id,
                    "device_id": device,
                    "ciphertext": ciphertext,
                })
            })
            .collect(),
    )
}

async fn create_chat(router: &axum::Router, token: &str, kind: &str, members: &[i64]) -> i64 {
    let mut body = json!({"kind": kind, "member_ids": members});
    if kind == "group" {
        body["title"] = json!("Team");
    }
    let (status, chat) = call(router, json_request("POST", "/v1/chats", Some(token), body)).await;
    assert_eq!(status, StatusCode::CREATED, "create chat: {chat}");
    chat["id"].as_i64().unwrap()
}

async fn send(router: &axum::Router, token: &str, chat_id: i64, targets: &[(i64, &str)]) -> i64 {
    let request = json_request(
        "POST",
        &format!("/v1/chats/{chat_id}/messages"),
        Some(token),
        json!({"messages": [{
            "client_id": "receipt-message",
            "envelopes": envelopes(targets, "Y2lwaGVy"),
        }]}),
    );
    let (status, body) = call(router, request).await;
    assert_eq!(status, StatusCode::OK, "send failed: {body}");
    let message = &body["messages"][0];
    assert_eq!(message["status"], "sent");
    message["id"].as_i64().unwrap()
}

async fn status_of(router: &axum::Router, token: &str, chat_id: i64, message_id: i64) -> Value {
    let (status, body) = call(
        router,
        json_request(
            "GET",
            &format!("/v1/chats/{chat_id}/messages"),
            Some(token),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "list failed: {body}");
    body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["id"] == message_id)
        .expect("message in list")["status"]
        .clone()
}

async fn receipts(router: &axum::Router, token: &str, delivered: &[i64], read: &[i64]) {
    let (status, body) = call(
        router,
        json_request(
            "POST",
            "/v1/messages/receipts",
            Some(token),
            json!({"delivered": delivered, "read": read}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "receipts failed: {body}");
}

#[tokio::test]
async fn direct_message_moves_sent_delivered_read() {
    let (router, _dir) = test_app().await;
    let (alice, alice_id) = register(&router, "alice").await;
    let (bob, bob_id) = register(&router, "bob").await;
    let chat_id = create_chat(&router, &alice, "direct", &[bob_id]).await;
    let message_id = send(
        &router,
        &alice,
        chat_id,
        &[(alice_id, "alice-device"), (bob_id, "bob-device")],
    )
    .await;

    assert_eq!(
        status_of(&router, &alice, chat_id, message_id).await,
        "sent"
    );
    // Only the author sees a status.
    assert!(
        status_of(&router, &bob, chat_id, message_id)
            .await
            .is_null()
    );

    receipts(&router, &bob, &[message_id], &[]).await;
    assert_eq!(
        status_of(&router, &alice, chat_id, message_id).await,
        "delivered"
    );

    receipts(&router, &bob, &[], &[message_id]).await;
    assert_eq!(
        status_of(&router, &alice, chat_id, message_id).await,
        "read"
    );
}

#[tokio::test]
async fn group_status_is_the_minimum_across_recipients() {
    let (router, _dir) = test_app().await;
    let (alice, alice_id) = register(&router, "alice").await;
    let (bob, bob_id) = register(&router, "bob").await;
    let (carol, carol_id) = register(&router, "carol").await;
    let chat_id = create_chat(&router, &alice, "group", &[bob_id, carol_id]).await;
    let message_id = send(
        &router,
        &alice,
        chat_id,
        &[
            (alice_id, "alice-device"),
            (bob_id, "bob-device"),
            (carol_id, "carol-device"),
        ],
    )
    .await;

    receipts(&router, &bob, &[message_id], &[]).await;
    assert_eq!(
        status_of(&router, &alice, chat_id, message_id).await,
        "sent",
        "one recipient is still outstanding"
    );

    receipts(&router, &carol, &[message_id], &[]).await;
    assert_eq!(
        status_of(&router, &alice, chat_id, message_id).await,
        "delivered"
    );

    receipts(&router, &bob, &[], &[message_id]).await;
    assert_eq!(
        status_of(&router, &alice, chat_id, message_id).await,
        "delivered",
        "not everyone has read yet"
    );

    receipts(&router, &carol, &[], &[message_id]).await;
    assert_eq!(
        status_of(&router, &alice, chat_id, message_id).await,
        "read"
    );
}

#[tokio::test]
async fn read_receipts_privacy_hides_read_status() {
    let (router, _dir) = test_app().await;
    let (alice, alice_id) = register(&router, "alice").await;
    let (bob, bob_id) = register(&router, "bob").await;
    let chat_id = create_chat(&router, &alice, "direct", &[bob_id]).await;
    let message_id = send(
        &router,
        &alice,
        chat_id,
        &[(alice_id, "alice-device"), (bob_id, "bob-device")],
    )
    .await;

    let (status, body) = call(
        &router,
        json_request(
            "PUT",
            "/v1/users/me/privacy",
            Some(&bob),
            json!({"read_receipts": false}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "privacy failed: {body}");

    receipts(&router, &bob, &[], &[message_id]).await;
    // The read ack still counts as delivery, but never as read.
    assert_eq!(
        status_of(&router, &alice, chat_id, message_id).await,
        "delivered"
    );
}

#[tokio::test]
async fn unknown_receipt_id_rejects_the_batch() {
    let (router, _dir) = test_app().await;
    let (alice, alice_id) = register(&router, "alice").await;
    let (bob, bob_id) = register(&router, "bob").await;
    let chat_id = create_chat(&router, &alice, "direct", &[bob_id]).await;
    let message_id = send(
        &router,
        &alice,
        chat_id,
        &[(alice_id, "alice-device"), (bob_id, "bob-device")],
    )
    .await;

    let (status, _) = call(
        &router,
        json_request(
            "POST",
            "/v1/messages/receipts",
            Some(&bob),
            json!({"delivered": [message_id, 999_999]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // The valid id must not have been applied.
    assert_eq!(
        status_of(&router, &alice, chat_id, message_id).await,
        "sent"
    );
}
