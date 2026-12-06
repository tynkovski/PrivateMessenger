//! Sealed-sender integration tests.
//!
//! Covers the anonymous delivery path end-to-end plus sender-certificate
//! verification against the pinned root key.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use messenger_features::{AppState, Settings};
use messenger_store::Store;
use serde_json::{Value, json};
use tower::ServiceExt;

async fn test_app_with(mut settings: Settings) -> (axum::Router, tempfile::TempDir) {
    let directory = tempfile::tempdir().unwrap();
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

async fn test_app() -> (axum::Router, tempfile::TempDir) {
    test_app_with(Settings {
        secret_key: "test-secret".to_string(),
        ..Settings::default()
    })
    .await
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

fn base64_of(length: usize, fill: u8) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(vec![fill; length])
}

fn decode(value: &str) -> Vec<u8> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD
        .decode(value)
        .unwrap()
}

#[tokio::test]
async fn sealed_round_trip_is_idempotent_and_ackable() {
    let (router, _dir) = test_app().await;
    let (_alice, _alice_id) = register(&router, "alice").await;
    let (bob, bob_id) = register(&router, "bob").await;

    let access_key = base64_of(32, 7);
    let (status, body) = call(
        &router,
        json_request(
            "PUT",
            "/v1/sealed/access-key",
            Some(&bob),
            json!({"access_key": access_key}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "publish access key: {body}");

    let envelope = base64_of(64, 9);
    let payload = json!({
        "recipient_user_id": bob_id,
        "access_key": access_key,
        "envelopes": [{"device_id": "bob-device", "client_id": "c1", "ciphertext": envelope}],
    });
    let (status, body) = call(
        &router,
        json_request("POST", "/v1/sealed/messages", None, payload.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "sealed send: {body}");

    // A retry with the same client_id must not duplicate the envelope.
    let (status, _) = call(
        &router,
        json_request("POST", "/v1/sealed/messages", None, payload),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);

    let (status, body) = call(
        &router,
        bearer("GET", "/v1/sealed/messages/pending".to_string(), &bob),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "pending: {body}");
    let messages = body["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 1, "expected exactly one envelope");
    assert_eq!(messages[0]["ciphertext"], envelope);
    assert_eq!(messages[0]["device_id"], "bob-device");
    let id = messages[0]["id"].as_i64().unwrap();

    let (status, _) = call(
        &router,
        bearer("POST", format!("/v1/sealed/messages/{id}/ack"), &bob),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, body) = call(
        &router,
        bearer("GET", "/v1/sealed/messages/pending".to_string(), &bob),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["messages"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn sealed_send_requires_the_right_access_key() {
    let (router, _dir) = test_app().await;
    let (_alice, _alice_id) = register(&router, "alice").await;
    let (bob, bob_id) = register(&router, "bob").await;

    // No access key published yet: sealed delivery is refused.
    let (status, _) = call(
        &router,
        json_request(
            "POST",
            "/v1/sealed/messages",
            None,
            json!({
                "recipient_user_id": bob_id,
                "access_key": base64_of(32, 7),
                "envelopes": [{"device_id": "bob-device", "client_id": "c1", "ciphertext": base64_of(8, 1)}],
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, _) = call(
        &router,
        json_request(
            "PUT",
            "/v1/sealed/access-key",
            Some(&bob),
            json!({"access_key": base64_of(32, 7)}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // Wrong key (right length) is rejected.
    let (status, _) = call(
        &router,
        json_request(
            "POST",
            "/v1/sealed/messages",
            None,
            json!({
                "recipient_user_id": bob_id,
                "access_key": base64_of(32, 8),
                "envelopes": [{"device_id": "bob-device", "client_id": "c2", "ciphertext": base64_of(8, 1)}],
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Unknown device for the recipient is a 404.
    let (status, _) = call(
        &router,
        json_request(
            "POST",
            "/v1/sealed/messages",
            None,
            json!({
                "recipient_user_id": bob_id,
                "access_key": base64_of(32, 7),
                "envelopes": [{"device_id": "ghost-device", "client_id": "c3", "ciphertext": base64_of(8, 1)}],
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn sender_certificate_verifies_against_root_key() {
    let (router, _dir) = test_app().await;
    let (alice, _alice_id) = register(&router, "alice").await;

    let (status, body) = call(
        &router,
        json_request(
            "PUT",
            "/v1/e2ee/keys",
            Some(&alice),
            json!({
                "identity_key": base64_of(33, 3),
                "registration_id": 1,
                "signed_prekey_id": 2,
                "signed_prekey": base64_of(32, 1),
                "signed_prekey_signature": base64_of(64, 2),
                "one_time_prekeys": [],
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "publish keys: {body}");

    let (status, body) = call(
        &router,
        bearer("GET", "/v1/sealed/sender-certificate".to_string(), &alice),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "sender certificate: {body}");

    let certificate = decode(body["certificate"].as_str().unwrap());
    let root = decode(body["root_public_key"].as_str().unwrap());
    let verified = messenger_crypto::verify_sender_certificate(
        &root,
        &certificate,
        messenger_domain::now_ms(),
    )
    .expect("sender certificate should verify against the advertised root key");
    assert_eq!(verified.device_id, "alice-device");
    assert_eq!(verified.identity_key, vec![3u8; 33]);

    // The public root-key endpoint must agree with the certificate response.
    let (status, body) = call(
        &router,
        bearer("GET", "/v1/sealed/root-key".to_string(), &alice),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(decode(body["root_public_key"].as_str().unwrap()), root);
}

#[tokio::test]
async fn sealed_queue_is_bounded_per_device() {
    let settings = Settings {
        secret_key: "test-secret".to_string(),
        max_sealed_pending_per_device: 1,
        ..Settings::default()
    };
    let (router, _dir) = test_app_with(settings).await;
    let (_alice, _alice_id) = register(&router, "alice").await;
    let (bob, bob_id) = register(&router, "bob").await;

    let access_key = base64_of(32, 7);
    let (status, _) = call(
        &router,
        json_request(
            "PUT",
            "/v1/sealed/access-key",
            Some(&bob),
            json!({"access_key": access_key}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let send = |client_id: &str| {
        json_request(
            "POST",
            "/v1/sealed/messages",
            None,
            json!({
                "recipient_user_id": bob_id,
                "access_key": access_key.clone(),
                "envelopes": [{"device_id": "bob-device", "client_id": client_id, "ciphertext": base64_of(8, 1)}],
            }),
        )
    };

    let (status, body) = call(&router, send("c1")).await;
    assert_eq!(status, StatusCode::ACCEPTED, "first envelope: {body}");

    let (status, body) = call(&router, send("c2")).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "queue full: {body}");
}
