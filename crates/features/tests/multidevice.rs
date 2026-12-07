//! Multi-device delivery tests.
//!
//! A single logical message can carry one ciphertext per recipient device
//! (`envelopes`). Each device must see only its own ciphertext, and pending
//! acknowledgements must be independent per device.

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

fn bearer(method: &str, uri: String, token: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap()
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

/// Logs an existing user in from an additional device.
async fn login(router: &axum::Router, username: &str, device_id: &str) -> (String, i64) {
    let request = json_request(
        "POST",
        "/v1/auth/login",
        None,
        json!({
            "username": username,
            "password": "correct horse battery",
            "device_id": device_id,
            "device_name": "second device",
        }),
    );
    let (status, body) = call(router, request).await;
    assert_eq!(status, StatusCode::OK, "login failed: {body}");
    (
        body["access_token"].as_str().unwrap().to_string(),
        body["user"]["id"].as_i64().unwrap(),
    )
}

async fn direct_chat(router: &axum::Router, token: &str, peer_id: i64) -> i64 {
    let (status, body) = call(
        router,
        json_request(
            "POST",
            "/v1/chats",
            Some(token),
            json!({"kind": "direct", "member_ids": [peer_id]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create chat: {body}");
    body["id"].as_i64().unwrap()
}

#[tokio::test]
async fn envelopes_are_delivered_to_each_device_independently() {
    let (router, _dir) = test_app().await;
    let (alice, _) = register(&router, "alice").await;
    let (bob_phone, bob_id) = register(&router, "bob").await;
    let (bob_tablet, tablet_user_id) = login(&router, "bob", "bob-tablet").await;
    assert_eq!(bob_id, tablet_user_id, "same user, second device");
    let chat_id = direct_chat(&router, &alice, bob_id).await;

    // Alice encrypts separately for each of Bob's devices.
    let send = json!({"messages": [{
        "client_id": "md-1",
        "ciphertext": "",
        "envelopes": [
            {"recipient_user_id": bob_id, "device_id": "bob-device", "ciphertext": "cGhvbmU="},
            {"recipient_user_id": bob_id, "device_id": "bob-tablet", "ciphertext": "dGFibGV0"}
        ]
    }]});
    let (status, body) = call(
        &router,
        json_request(
            "POST",
            &format!("/v1/chats/{chat_id}/messages"),
            Some(&alice),
            send,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "send envelopes: {body}");

    // Each device sees only its own ciphertext in history.
    let uri = format!("/v1/chats/{chat_id}/messages");
    let (status, body) = call(
        &router,
        json_request("GET", &uri, Some(&bob_phone), Value::Null),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "phone history: {body}");
    let phone_messages = body["messages"].as_array().unwrap();
    assert_eq!(phone_messages.len(), 1);
    assert_eq!(phone_messages[0]["ciphertext"], "cGhvbmU=");

    let (status, body) = call(
        &router,
        json_request("GET", &uri, Some(&bob_tablet), Value::Null),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "tablet history: {body}");
    let tablet_messages = body["messages"].as_array().unwrap();
    assert_eq!(tablet_messages.len(), 1);
    assert_eq!(tablet_messages[0]["ciphertext"], "dGFibGV0");

    // Pending queues are per device.
    let (_, phone_pending) = call(
        &router,
        json_request(
            "GET",
            "/v1/e2ee/pending?limit=100",
            Some(&bob_phone),
            Value::Null,
        ),
    )
    .await;
    let phone_pending_messages = phone_pending["messages"].as_array().unwrap();
    assert_eq!(phone_pending_messages.len(), 1);
    assert_eq!(phone_pending_messages[0]["ciphertext"], "cGhvbmU=");
    let phone_message_id = phone_pending_messages[0]["id"].as_i64().unwrap();

    let (_, tablet_pending) = call(
        &router,
        json_request(
            "GET",
            "/v1/e2ee/pending?limit=100",
            Some(&bob_tablet),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(tablet_pending["messages"].as_array().unwrap().len(), 1);
    assert_eq!(tablet_pending["messages"][0]["ciphertext"], "dGFibGV0");

    // Acking on one device must not drain the other device's queue.
    let (status, _) = call(
        &router,
        bearer(
            "POST",
            format!("/v1/messages/{phone_message_id}/ack"),
            &bob_phone,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (_, phone_pending) = call(
        &router,
        json_request(
            "GET",
            "/v1/e2ee/pending?limit=100",
            Some(&bob_phone),
            Value::Null,
        ),
    )
    .await;
    assert!(phone_pending["messages"].as_array().unwrap().is_empty());
    let (_, tablet_pending) = call(
        &router,
        json_request(
            "GET",
            "/v1/e2ee/pending?limit=100",
            Some(&bob_tablet),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(tablet_pending["messages"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn chunked_envelopes_append_to_the_same_message() {
    let (router, _dir) = test_app().await;
    let (alice, _) = register(&router, "alice").await;
    let (_bob_phone, bob_id) = register(&router, "bob").await;
    let (bob_tablet, _) = login(&router, "bob", "bob-tablet").await;
    let chat_id = direct_chat(&router, &alice, bob_id).await;
    let uri = format!("/v1/chats/{chat_id}/messages");

    // First chunk addresses only the phone.
    let (status, first) = call(
        &router,
        json_request(
            "POST",
            &uri,
            Some(&alice),
            json!({"messages": [{
                "client_id": "grp",
                "envelopes": [
                    {"recipient_user_id": bob_id, "device_id": "bob-device", "ciphertext": "cGhvbmU="}
                ]
            }]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "chunk 1: {first}");
    let message_id = first["messages"][0]["id"].as_i64().unwrap();

    // Second chunk reuses the client_id and appends the tablet.
    let (status, second) = call(
        &router,
        json_request(
            "POST",
            &uri,
            Some(&alice),
            json!({"messages": [{
                "client_id": "grp",
                "envelopes": [
                    {"recipient_user_id": bob_id, "device_id": "bob-tablet", "ciphertext": "dGFibGV0"}
                ]
            }]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "chunk 2: {second}");
    assert_eq!(second["messages"][0]["id"], message_id);

    let (_, tablet) = call(
        &router,
        json_request("GET", &uri, Some(&bob_tablet), Value::Null),
    )
    .await;
    let messages = tablet["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["ciphertext"], "dGFibGV0");

    // A retried chunk is idempotent and does not duplicate the message.
    let (status, _) = call(
        &router,
        json_request(
            "POST",
            &uri,
            Some(&alice),
            json!({"messages": [{
                "client_id": "grp",
                "envelopes": [
                    {"recipient_user_id": bob_id, "device_id": "bob-tablet", "ciphertext": "dGFibGV0"}
                ]
            }]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, tablet) = call(
        &router,
        json_request("GET", &uri, Some(&bob_tablet), Value::Null),
    )
    .await;
    assert_eq!(tablet["messages"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn message_reports_the_sending_device() {
    let (router, _dir) = test_app().await;
    let (alice_phone, _) = register(&router, "alice").await;
    let (alice_tablet, _) = login(&router, "alice", "alice-tablet").await;
    let (bob, bob_id) = register(&router, "bob").await;
    let chat_id = direct_chat(&router, &alice_phone, bob_id).await;
    let uri = format!("/v1/chats/{chat_id}/messages");

    let (status, first) = call(
        &router,
        json_request(
            "POST",
            &uri,
            Some(&alice_phone),
            json!({"messages": [{
                "client_id": "device-1",
                "envelopes": [
                    {"recipient_user_id": bob_id, "device_id": "bob-device", "ciphertext": "cGhvbmU="}
                ]
            }]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "send: {first}");
    let message_id = first["messages"][0]["id"].as_i64().unwrap();
    assert_eq!(first["messages"][0]["sender_device_id"], "alice-device");

    // Recipients see the same device id in history and the pending queue.
    let (_, history) = call(&router, json_request("GET", &uri, Some(&bob), Value::Null)).await;
    assert_eq!(history["messages"][0]["sender_device_id"], "alice-device");
    let (_, pending) = call(
        &router,
        json_request("GET", "/v1/e2ee/pending?limit=100", Some(&bob), Value::Null),
    )
    .await;
    let pending_message = pending["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["id"] == message_id)
        .expect("message in pending queue");
    assert_eq!(pending_message["sender_device_id"], "alice-device");

    // A chunked retry from another device of the same author must not rewrite
    // the original sender device.
    let (status, second) = call(
        &router,
        json_request(
            "POST",
            &uri,
            Some(&alice_tablet),
            json!({"messages": [{
                "client_id": "device-1",
                "envelopes": [
                    {"recipient_user_id": bob_id, "device_id": "bob-device", "ciphertext": "cGhvbmU="}
                ]
            }]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "retry: {second}");
    assert_eq!(second["messages"][0]["id"], message_id);
    assert_eq!(second["messages"][0]["sender_device_id"], "alice-device");

    // Once the authoring device is deleted the id can no longer be resolved.
    let (status, _) = call(
        &router,
        bearer(
            "DELETE",
            "/v1/me/devices/alice-device".to_string(),
            &alice_tablet,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, history) = call(&router, json_request("GET", &uri, Some(&bob), Value::Null)).await;
    assert!(history["messages"][0]["sender_device_id"].is_null());
}

#[tokio::test]
async fn deleting_a_device_removes_it_and_revokes_its_session() {
    let (router, _dir) = test_app().await;
    let (alice, _) = register(&router, "alice").await;
    let (tablet, _) = login(&router, "alice", "alice-tablet").await;

    let (_, devices) = call(
        &router,
        json_request("GET", "/v1/me/devices", Some(&alice), Value::Null),
    )
    .await;
    assert_eq!(devices.as_array().unwrap().len(), 2);

    // The current device cannot be deleted.
    let (status, _) = call(
        &router,
        bearer("DELETE", "/v1/me/devices/alice-device".to_string(), &alice),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _) = call(
        &router,
        bearer("DELETE", "/v1/me/devices/alice-tablet".to_string(), &alice),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (_, devices) = call(
        &router,
        json_request("GET", "/v1/me/devices", Some(&alice), Value::Null),
    )
    .await;
    let devices = devices.as_array().unwrap();
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0]["device_id"], "alice-device");

    // The removed device's session no longer authenticates.
    let (status, _) = call(
        &router,
        json_request("GET", "/v1/users/me", Some(&tablet), Value::Null),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Unknown device is a 404.
    let (status, _) = call(
        &router,
        bearer("DELETE", "/v1/me/devices/ghost".to_string(), &alice),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}
