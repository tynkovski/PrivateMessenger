use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use messenger_features::{AppState, Settings};
use messenger_store::{NewMessageRecord, Store};
use serde_json::{Value, json};
use tower::ServiceExt;

async fn test_app_with(mut settings: Settings) -> (axum::Router, AppState, tempfile::TempDir) {
    let directory = tempfile::tempdir().unwrap();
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

async fn test_app() -> (axum::Router, tempfile::TempDir) {
    let settings = Settings {
        secret_key: "test-secret".to_string(),
        ..Settings::default()
    };
    let (router, _state, directory) = test_app_with(settings).await;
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

fn bearer(method: &str, uri: String, token: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap()
}

/// Builds an `envelopes` array addressed to the given (user_id, device_id) pairs.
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

#[tokio::test]
async fn health_and_capabilities_are_public() {
    let (router, _dir) = test_app().await;
    let (status, body) = call(
        &router,
        Request::builder()
            .uri("/health")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "ok");
    assert_eq!(body["database"], "sqlite");

    let (status, body) = call(
        &router,
        Request::builder()
            .uri("/.well-known/messenger")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["limits"]["upload_bytes"], 50_331_648);
    assert_eq!(body["reactions"].as_array().unwrap().len(), 16);
}

#[tokio::test]
async fn register_login_and_me() {
    let (router, _dir) = test_app().await;
    let (token, user_id) = register(&router, "alice").await;

    let (status, body) = call(
        &router,
        json_request("GET", "/v1/users/me", Some(&token), Value::Null),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["id"], user_id);
    assert_eq!(body["username"], "alice");

    let request = json_request(
        "POST",
        "/v1/auth/login",
        None,
        json!({
            "username": "ALICE",
            "password": "correct horse battery",
            "device_id": "alice-device",
        }),
    );
    let (status, body) = call(&router, request).await;
    assert_eq!(status, StatusCode::OK, "login failed: {body}");
    assert!(body["access_token"].as_str().is_some());

    let request = json_request(
        "POST",
        "/v1/auth/login",
        None,
        json!({"username": "alice", "password": "wrong-password"}),
    );
    let (status, _) = call(&router, request).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn direct_chats_are_not_unique_per_pair() {
    let (router, _dir) = test_app().await;
    let (alice, _) = register(&router, "alice").await;
    let (_, bob_id) = register(&router, "bob").await;

    let mut chat_ids = Vec::new();
    for _ in 0..2 {
        let request = json_request(
            "POST",
            "/v1/chats",
            Some(&alice),
            json!({"kind": "direct", "member_ids": [bob_id]}),
        );
        let (status, body) = call(&router, request).await;
        assert_eq!(status, StatusCode::CREATED, "create chat failed: {body}");
        chat_ids.push(body["id"].as_i64().unwrap());
    }
    assert_ne!(chat_ids[0], chat_ids[1]);
}

#[tokio::test]
async fn message_reaction_pin_flow() {
    let (router, _dir) = test_app().await;
    let (alice, alice_id) = register(&router, "alice").await;
    let (bob, bob_id) = register(&router, "bob").await;

    let request = json_request(
        "POST",
        "/v1/chats",
        Some(&alice),
        json!({"kind": "direct", "member_ids": [bob_id]}),
    );
    let (status, chat) = call(&router, request).await;
    assert_eq!(status, StatusCode::CREATED);
    let chat_id = chat["id"].as_i64().unwrap();

    let request = json_request(
        "POST",
        &format!("/v1/chats/{chat_id}/messages"),
        Some(&alice),
        json!({"messages": [
            {"client_id": "m1", "envelopes": envelopes(&[(alice_id, "alice-device"), (bob_id, "bob-device")], "Zmlyc3Q=")},
            {"client_id": "m2", "envelopes": envelopes(&[(alice_id, "alice-device"), (bob_id, "bob-device")], "c2Vjb25k")}
        ]}),
    );
    let (status, body) = call(&router, request).await;
    assert_eq!(status, StatusCode::OK, "send failed: {body}");
    let messages = body["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 2);
    let first_id = messages[0]["id"].as_i64().unwrap();

    let (status, body) = call(
        &router,
        json_request(
            "GET",
            &format!("/v1/chats/{chat_id}/messages"),
            Some(&bob),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["messages"].as_array().unwrap().len(), 2);

    let request = Request::builder()
        .method("PUT")
        .uri(format!(
            "/v1/messages/{first_id}/reactions/%E2%9D%A4%EF%B8%8F"
        ))
        .header("authorization", format!("Bearer {bob}"))
        .body(Body::empty())
        .unwrap();
    let (status, body) = call(&router, request).await;
    assert_eq!(status, StatusCode::OK, "reaction failed: {body}");
    assert_eq!(body["reactions"][0]["emoji"], "❤");

    let request = Request::builder()
        .method("PUT")
        .uri(format!("/v1/messages/{first_id}/reactions/%F0%9F%8D%95"))
        .header("authorization", format!("Bearer {bob}"))
        .body(Body::empty())
        .unwrap();
    let (status, _) = call(&router, request).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _) = call(
        &router,
        bearer("POST", format!("/v1/messages/{first_id}/pin"), &alice),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, body) = call(
        &router,
        json_request(
            "GET",
            &format!("/v1/chats/{chat_id}/pins"),
            Some(&bob),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["messages"].as_array().unwrap().len(), 1);

    let request = json_request(
        "PATCH",
        &format!("/v1/messages/{first_id}"),
        Some(&alice),
        json!({"envelopes": envelopes(&[(alice_id, "alice-device"), (bob_id, "bob-device")], "ZWRpdGVk")}),
    );
    let (status, body) = call(&router, request).await;
    assert_eq!(status, StatusCode::OK, "edit failed: {body}");
    assert_eq!(body["ciphertext"], "ZWRpdGVk");
    assert!(body["edited_at"].as_i64().is_some());

    let (status, _) = call(
        &router,
        bearer("DELETE", format!("/v1/messages/{first_id}"), &alice),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, body) = call(
        &router,
        json_request(
            "GET",
            &format!("/v1/chats/{chat_id}/messages"),
            Some(&bob),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let first = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["id"] == first_id)
        .unwrap()
        .clone();
    assert!(first["deleted_at"].as_i64().is_some());
    assert_eq!(first["ciphertext"], "");
}

#[tokio::test]
async fn outsiders_cannot_read_a_chat() {
    let (router, _dir) = test_app().await;
    let (alice, _) = register(&router, "alice").await;
    let (_, bob_id) = register(&router, "bob").await;
    let (mallory, _) = register(&router, "mallory").await;

    let (_, chat) = call(
        &router,
        json_request(
            "POST",
            "/v1/chats",
            Some(&alice),
            json!({"kind": "direct", "member_ids": [bob_id]}),
        ),
    )
    .await;
    let chat_id = chat["id"].as_i64().unwrap();

    let (status, _) = call(
        &router,
        json_request(
            "GET",
            &format!("/v1/chats/{chat_id}/messages"),
            Some(&mallory),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn direct_chat_members_carry_peer_profile() {
    let (router, _dir) = test_app().await;
    let (alice, alice_id) = register(&router, "alice").await;
    let (bob, bob_id) = register(&router, "bob").await;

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
    assert_eq!(status, StatusCode::CREATED);
    let chat_id = chat["id"].as_i64().unwrap();

    // The recipient must see both participants with a usable profile; the
    // client resolves the direct-chat title from the other member's username.
    for token in [&alice, &bob] {
        let (status, members) = call(
            &router,
            json_request(
                "GET",
                &format!("/v1/chats/{chat_id}/members"),
                Some(token),
                Value::Null,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let members = members.as_array().unwrap();
        assert_eq!(members.len(), 2);
        for member in members {
            assert!(
                member["username"]
                    .as_str()
                    .is_some_and(|name| !name.is_empty()),
                "member username must be non-empty: {member}"
            );
        }
        let peer_id = if **token == alice { bob_id } else { alice_id };
        let peer = members
            .iter()
            .find(|member| member["user_id"].as_i64() == Some(peer_id))
            .expect("peer membership missing");
        assert!(
            peer["display_name"]
                .as_str()
                .is_some_and(|name| !name.is_empty())
        );
    }
}

#[tokio::test]
async fn privacy_hides_users_from_search() {
    let (router, _dir) = test_app().await;
    let (alice, _) = register(&router, "alice").await;
    let (bob, _) = register(&router, "bob").await;

    let (status, body) = call(
        &router,
        json_request("GET", "/v1/users/search?q=bob", Some(&alice), Value::Null),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body.as_array().unwrap().len(), 1);

    let (status, _) = call(
        &router,
        json_request(
            "PUT",
            "/v1/users/me/privacy",
            Some(&bob),
            json!({"search": false}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = call(
        &router,
        json_request("GET", "/v1/users/search?q=bob", Some(&alice), Value::Null),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.as_array().unwrap().is_empty());
}

#[tokio::test]
async fn group_roles_and_ownership_transfer() {
    let (router, _dir) = test_app().await;
    let (alice, alice_id) = register(&router, "alice").await;
    let (bob, bob_id) = register(&router, "bob").await;

    let (_, chat) = call(
        &router,
        json_request(
            "POST",
            "/v1/chats",
            Some(&alice),
            json!({"kind": "group", "title": "Team", "member_ids": [bob_id]}),
        ),
    )
    .await;
    let chat_id = chat["id"].as_i64().unwrap();
    assert_eq!(chat["role"], "owner");

    // Owner cannot leave without transferring ownership.
    let (status, _) = call(
        &router,
        bearer("POST", format!("/v1/chats/{chat_id}/leave"), &alice),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    let (status, _) = call(
        &router,
        json_request(
            "PUT",
            &format!("/v1/chats/{chat_id}/members/{bob_id}/role"),
            Some(&alice),
            json!({"role": "moderator"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, _) = call(
        &router,
        json_request(
            "POST",
            &format!("/v1/chats/{chat_id}/transfer"),
            Some(&alice),
            json!({"user_id": bob_id}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (_, detail) = call(
        &router,
        json_request(
            "GET",
            &format!("/v1/chats/{chat_id}"),
            Some(&bob),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(detail["owner_id"], bob_id);
    assert_eq!(detail["role"], "owner");
    assert_ne!(alice_id, bob_id);
}

#[tokio::test]
async fn e2ee_bundle_consumes_one_time_prekey() {
    let (router, _dir) = test_app().await;
    let (alice, alice_id) = register(&router, "alice").await;
    let _ = register(&router, "bob").await;

    let request = json_request(
        "PUT",
        "/v1/e2ee/keys",
        Some(&alice),
        json!({
            "identity_key": base64_of(33, 3),
            "registration_id": 42,
            "signed_prekey_id": 7,
            "signed_prekey": base64_of(32, 1),
            "signed_prekey_signature": base64_of(64, 2),
            "one_time_prekeys": [
                {"id": 1, "public_key": base64_of(32, 4)},
            ],
        }),
    );
    let (status, body) = call(&router, request).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "key upload failed: {body}");

    let (status, body) = call(
        &router,
        json_request(
            "GET",
            &format!("/v1/e2ee/devices/{alice_id}?device_id=alice-device"),
            Some(&alice),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body.as_array().unwrap().len(), 1);
    assert_eq!(body[0]["registration_id"], 42);

    let uri = format!("/v1/e2ee/bundle/{alice_id}?device_id=alice-device");
    let (status, body) = call(
        &router,
        json_request("GET", &uri, Some(&alice), Value::Null),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["one_time_prekey"].is_object());

    let (status, body) = call(
        &router,
        json_request("GET", &uri, Some(&alice), Value::Null),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["one_time_prekey"].is_null());
}

fn base64_of(length: usize, fill: u8) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(vec![fill; length])
}

#[tokio::test]
async fn ws_ticket_is_issued() {
    let (router, _dir) = test_app().await;
    let (token, _) = register(&router, "alice").await;
    let (status, body) = call(
        &router,
        json_request("POST", "/v1/ws/ticket", Some(&token), Value::Null),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "ticket failed: {body}");
    assert!(
        body["ticket"]
            .as_str()
            .map(|value| value.len() >= 32)
            .unwrap_or(false)
    );
    assert_eq!(body["expires_in"], 60);
}

#[tokio::test]
async fn new_group_members_do_not_see_old_history() {
    let (router, _dir) = test_app().await;
    let (alice, alice_id) = register(&router, "alice").await;
    let (bob, bob_id) = register(&router, "bob").await;

    let (_, chat) = call(
        &router,
        json_request(
            "POST",
            "/v1/chats",
            Some(&alice),
            json!({"kind": "group", "title": "History", "member_ids": []}),
        ),
    )
    .await;
    let chat_id = chat["id"].as_i64().unwrap();

    let (status, _) = call(
        &router,
        json_request(
            "POST",
            &format!("/v1/chats/{chat_id}/messages"),
            Some(&alice),
            json!({"messages": [{"client_id": "old", "envelopes": envelopes(&[(alice_id, "alice-device")], "b2xk")}]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Make sure the message timestamp is strictly before the join timestamp.
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;

    let (status, _) = call(
        &router,
        json_request(
            "POST",
            &format!("/v1/chats/{chat_id}/members"),
            Some(&alice),
            json!({"user_id": bob_id}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, body) = call(
        &router,
        json_request(
            "GET",
            &format!("/v1/chats/{chat_id}/messages"),
            Some(&bob),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["messages"].as_array().unwrap().is_empty());

    let (status, body) = call(
        &router,
        json_request(
            "GET",
            &format!("/v1/chats/{chat_id}/messages"),
            Some(&alice),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["messages"].as_array().unwrap().len(), 1);

    let (status, body) = call(
        &router,
        json_request("GET", "/v1/e2ee/pending", Some(&bob), Value::Null),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["messages"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn new_group_members_cannot_act_on_old_messages() {
    let (router, _dir) = test_app().await;
    let (alice, alice_id) = register(&router, "alice").await;
    let (bob, bob_id) = register(&router, "bob").await;

    let (_, chat) = call(
        &router,
        json_request(
            "POST",
            "/v1/chats",
            Some(&alice),
            json!({"kind": "group", "title": "Actions", "member_ids": []}),
        ),
    )
    .await;
    let chat_id = chat["id"].as_i64().unwrap();

    let (status, body) = call(
        &router,
        json_request(
            "POST",
            &format!("/v1/chats/{chat_id}/messages"),
            Some(&alice),
            json!({"messages": [{"client_id": "old", "envelopes": envelopes(&[(alice_id, "alice-device")], "b2xk")}]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let old_id = body["messages"][0]["id"].as_i64().unwrap();

    // Make sure the target predates bob's join timestamp.
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;

    let (status, _) = call(
        &router,
        json_request(
            "POST",
            &format!("/v1/chats/{chat_id}/members"),
            Some(&alice),
            json!({"user_id": bob_id}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // A reaction on a message from before the join is reported as missing.
    let request = Request::builder()
        .method("PUT")
        .uri(format!(
            "/v1/messages/{old_id}/reactions/%E2%9D%A4%EF%B8%8F"
        ))
        .header("authorization", format!("Bearer {bob}"))
        .body(Body::empty())
        .unwrap();
    let (status, _) = call(&router, request).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Listing reactions on it is hidden too.
    let (status, _) = call(
        &router,
        json_request(
            "GET",
            &format!("/v1/messages/{old_id}/reactions"),
            Some(&bob),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Replying to an invisible message is rejected as a bad request.
    let (status, _) = call(
        &router,
        json_request(
            "POST",
            &format!("/v1/chats/{chat_id}/messages"),
            Some(&bob),
            json!({"messages": [{"client_id": "reply", "envelopes": envelopes(&[(alice_id, "alice-device"), (bob_id, "bob-device")], "cmVwbHk="), "reply_to": [old_id]}]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Even a privileged new member cannot pin pre-join history.
    let (status, _) = call(
        &router,
        json_request(
            "PUT",
            &format!("/v1/chats/{chat_id}/members/{bob_id}/role"),
            Some(&alice),
            json!({"role": "admin"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, _) = call(
        &router,
        bearer("POST", format!("/v1/messages/{old_id}/pin"), &bob),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // A message sent after the join remains fully usable.
    let (status, body) = call(
        &router,
        json_request(
            "POST",
            &format!("/v1/chats/{chat_id}/messages"),
            Some(&alice),
            json!({"messages": [{"client_id": "new", "envelopes": envelopes(&[(alice_id, "alice-device"), (bob_id, "bob-device")], "bmV3")}]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let new_id = body["messages"][0]["id"].as_i64().unwrap();

    let request = Request::builder()
        .method("PUT")
        .uri(format!(
            "/v1/messages/{new_id}/reactions/%E2%9D%A4%EF%B8%8F"
        ))
        .header("authorization", format!("Bearer {bob}"))
        .body(Body::empty())
        .unwrap();
    let (status, body) = call(&router, request).await;
    assert_eq!(status, StatusCode::OK, "reaction failed: {body}");
    assert_eq!(body["reactions"][0]["emoji"], "❤");
}

// ---------------------------------------------------------------------------
// Regression tests for the security fixes.
// ---------------------------------------------------------------------------

fn multipart_request(
    uri: &str,
    token: &str,
    chat_id: i64,
    file_name: &str,
    content: &[u8],
) -> Request<Body> {
    let boundary = "messenger-test-boundary";
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"chat_id\"\r\n\r\n{chat_id}\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{file_name}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(content);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    Request::builder()
        .method("POST")
        .uri(uri)
        .header("authorization", format!("Bearer {token}"))
        .header(
            "content-type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(Body::from(body))
        .unwrap()
}

/// A valid 1×1 PNG; avatar uploads are decoded and re-encoded, so the bytes
/// must be a real image.
const TINY_PNG: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0,
    0, 0, 144, 119, 83, 222, 0, 0, 0, 13, 73, 68, 65, 84, 120, 156, 99, 248, 207, 192, 240, 31, 0,
    5, 0, 1, 255, 137, 153, 61, 29, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];

fn avatar_upload_request(uri: &str, token: &str, content: &[u8]) -> Request<Body> {
    let boundary = "messenger-test-boundary";
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"avatar.png\"\r\nContent-Type: image/png\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(content);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    Request::builder()
        .method("POST")
        .uri(uri)
        .header("authorization", format!("Bearer {token}"))
        .header(
            "content-type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(Body::from(body))
        .unwrap()
}

async fn group_of(router: &axum::Router, owner: &str, mate_id: i64) -> i64 {
    let (status, body) = call(
        router,
        json_request(
            "POST",
            "/v1/chats",
            Some(owner),
            json!({"kind": "group", "title": "Design", "member_ids": [mate_id]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "body: {body}");
    body["id"].as_i64().unwrap()
}

#[tokio::test]
async fn a_gallery_upload_never_becomes_the_profile_photo() {
    let (router, _dir) = test_app().await;
    let (alice, _) = register(&router, "alice").await;

    let (status, body) = call(
        &router,
        avatar_upload_request("/v1/users/me/avatars", &alice, TINY_PNG),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");

    let (status, body) = call(&router, bearer("GET", "/v1/users/me".to_string(), &alice)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body["avatar_id"].is_null(),
        "an uploaded file must not silently become the profile photo: {body}"
    );

    let (_, body) = call(
        &router,
        bearer("GET", "/v1/users/me/avatars".to_string(), &alice),
    )
    .await;
    assert_eq!(body.as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn a_chat_avatar_stays_out_of_the_personal_gallery() {
    let (router, state, _dir) = test_app_with(Settings {
        secret_key: "test-secret".to_string(),
        ..Settings::default()
    })
    .await;
    let (alice, _) = register(&router, "alice").await;
    let (bob, bob_id) = register(&router, "bob").await;
    let chat_id = group_of(&router, &alice, bob_id).await;
    let alice_id = state
        .store
        .user_by_login("alice")
        .await
        .unwrap()
        .unwrap()
        .id;

    let (status, body) = call(
        &router,
        avatar_upload_request(&format!("/v1/chats/{chat_id}/avatar"), &alice, TINY_PNG),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    let file_id = body["avatar_id"]
        .as_i64()
        .expect("the chat keeps the photo");

    let file = state.store.file_by_id(file_id).await.unwrap().unwrap();
    assert_eq!(file.kind, "chat_avatar");
    assert_eq!(file.chat_id, Some(chat_id));

    let (_, body) = call(&router, bearer("GET", "/v1/users/me".to_string(), &alice)).await;
    assert!(
        body["avatar_id"].is_null(),
        "a group photo must not become the uploader's portrait: {body}"
    );
    let (_, body) = call(
        &router,
        bearer("GET", "/v1/users/me/avatars".to_string(), &alice),
    )
    .await;
    assert!(
        body.as_array().unwrap().is_empty(),
        "a group photo must not enter the avatar gallery: {body}"
    );
    let (status, _) = call(
        &router,
        bearer("GET", format!("/v1/users/{alice_id}/avatars"), &bob),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, body) = call(
        &router,
        bearer("GET", format!("/v1/users/{alice_id}/avatars"), &alice),
    )
    .await;
    assert!(body.as_array().unwrap().is_empty());

    // Every member can read the photo even though it is not a gallery item.
    let (status, _) = call(&router, bearer("GET", format!("/v1/files/{file_id}"), &bob)).await;
    assert_eq!(status, StatusCode::OK);

    let (_, body) = call(&router, bearer("GET", format!("/v1/chats/{chat_id}"), &bob)).await;
    assert_eq!(body["avatar_id"].as_i64(), Some(file_id));
}

#[tokio::test]
async fn gallery_uploads_survive_gc_until_the_account_is_deleted() {
    let (router, state, _dir) = test_app_with(Settings {
        secret_key: "test-secret".to_string(),
        ..Settings::default()
    })
    .await;
    let (alice, alice_id) = register(&router, "alice").await;

    let (status, body) = call(
        &router,
        avatar_upload_request("/v1/users/me/avatars", &alice, TINY_PNG),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    let file_id = body["id"].as_i64().unwrap();

    let orphans = state.store.orphan_files().await.unwrap();
    assert!(
        orphans.iter().all(|file| file.id != file_id),
        "an unselected gallery photo must not be garbage collected"
    );

    state.store.soft_delete_user(alice_id).await.unwrap();
    let orphans = state.store.orphan_files().await.unwrap();
    assert!(
        orphans.iter().any(|file| file.id == file_id),
        "a deleted account's gallery must be reclaimed"
    );
}

#[tokio::test]
async fn replacing_a_chat_avatar_orphans_the_old_file() {
    let (router, state, _dir) = test_app_with(Settings {
        secret_key: "test-secret".to_string(),
        ..Settings::default()
    })
    .await;
    let (alice, _) = register(&router, "alice").await;
    let (_, bob_id) = register(&router, "bob").await;
    let chat_id = group_of(&router, &alice, bob_id).await;

    let (_, body) = call(
        &router,
        avatar_upload_request(&format!("/v1/chats/{chat_id}/avatar"), &alice, TINY_PNG),
    )
    .await;
    let old_id = body["avatar_id"].as_i64().unwrap();
    let (_, body) = call(
        &router,
        avatar_upload_request(&format!("/v1/chats/{chat_id}/avatar"), &alice, TINY_PNG),
    )
    .await;
    let new_id = body["avatar_id"].as_i64().unwrap();
    assert_ne!(old_id, new_id);

    let orphans = state.store.orphan_files().await.unwrap();
    assert!(
        orphans.iter().any(|file| file.id == old_id),
        "the replaced photo is no longer referenced"
    );
    assert!(
        orphans.iter().all(|file| file.id != new_id),
        "the current chat photo is still referenced"
    );
}

#[tokio::test]
async fn a_chat_avatar_requires_edit_rights() {
    let (router, _dir) = test_app().await;
    let (alice, _) = register(&router, "alice").await;
    let (bob, bob_id) = register(&router, "bob").await;
    let chat_id = group_of(&router, &alice, bob_id).await;

    let (status, body) = call(
        &router,
        avatar_upload_request(&format!("/v1/chats/{chat_id}/avatar"), &bob, TINY_PNG),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "a plain member cannot change the photo: {body}"
    );
}

#[tokio::test]
async fn a_direct_chat_has_no_avatar() {
    let (router, _dir) = test_app().await;
    let (alice, _) = register(&router, "alice").await;
    let (_, bob_id) = register(&router, "bob").await;
    let (status, body) = call(
        &router,
        json_request(
            "POST",
            "/v1/chats",
            Some(&alice),
            json!({"kind": "direct", "member_ids": [bob_id]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "body: {body}");
    let chat_id = body["id"].as_i64().unwrap();

    let (status, _) = call(
        &router,
        avatar_upload_request(&format!("/v1/chats/{chat_id}/avatar"), &alice, TINY_PNG),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn bootstrap_creates_admin_when_absent() {
    let settings = Settings {
        secret_key: "test-secret".to_string(),
        default_admin_username: Some("root".to_string()),
        default_admin_password: Some("correct horse battery".to_string()),
        ..Settings::default()
    };
    let (_router, state, _dir) = test_app_with(settings).await;
    messenger_features::bootstrap_admin(&state).await.unwrap();
    let user = state.store.user_by_login("root").await.unwrap().unwrap();
    assert!(user.is_admin());
}

#[tokio::test]
async fn bootstrap_does_not_promote_existing_user_and_keeps_login_reserved() {
    let settings = Settings {
        secret_key: "test-secret".to_string(),
        default_admin_username: Some("admin".to_string()),
        default_admin_password: Some("correct horse battery".to_string()),
        ..Settings::default()
    };
    let (_router, state, _dir) = test_app_with(settings).await;
    // A regular account already owns the bootstrap name.
    state
        .store
        .create_user("admin", "admin", "hash", "Admin", false)
        .await
        .unwrap();

    messenger_features::bootstrap_admin(&state).await.unwrap();
    let user = state.store.user_by_login("admin").await.unwrap().unwrap();
    assert!(!user.is_admin(), "existing user must not be promoted");

    // Deleting the account keeps the login reserved so it can't be re-registered.
    state.store.soft_delete_user(user.id).await.unwrap();
    assert!(state.store.user_by_login("admin").await.unwrap().is_some());
    assert!(
        state
            .store
            .create_user("admin", "admin", "hash", "Admin", false)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn blocked_user_cannot_be_added_to_group() {
    let (router, _dir) = test_app().await;
    let (alice, _) = register(&router, "alice").await;
    let (_, bob_id) = register(&router, "bob").await;

    let (status, _) = call(
        &router,
        json_request(
            "POST",
            &format!("/v1/users/{bob_id}/block"),
            Some(&alice),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, body) = call(
        &router,
        json_request(
            "POST",
            "/v1/chats",
            Some(&alice),
            json!({"kind": "group", "title": "Blocked", "member_ids": [bob_id]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "body: {body}");
}

#[tokio::test]
async fn group_member_limit_is_enforced() {
    let settings = Settings {
        secret_key: "test-secret".to_string(),
        max_group_members: 2,
        ..Settings::default()
    };
    let (router, _state, _dir) = test_app_with(settings).await;
    let (alice, _) = register(&router, "alice").await;
    let (_, bob_id) = register(&router, "bob").await;
    let (_, carol_id) = register(&router, "carol").await;

    let (status, body) = call(
        &router,
        json_request(
            "POST",
            "/v1/chats",
            Some(&alice),
            json!({"kind": "group", "title": "Too big", "member_ids": [bob_id, carol_id]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "body: {body}");

    // A group exactly at the limit is still allowed.
    let (status, body) = call(
        &router,
        json_request(
            "POST",
            "/v1/chats",
            Some(&alice),
            json!({"kind": "group", "title": "At limit", "member_ids": [bob_id]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "body: {body}");
}

#[tokio::test]
async fn refresh_token_reuse_revokes_session() {
    let (router, _dir) = test_app().await;
    let (status, body) = call(
        &router,
        json_request(
            "POST",
            "/v1/auth/register",
            None,
            json!({"username": "alice", "password": "correct horse battery", "device_id": "alice-device"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "register failed: {body}");
    let refresh0 = body["refresh_token"].as_str().unwrap().to_string();

    // A single rotation succeeds and yields a new access token.
    let (status, body) = call(
        &router,
        json_request(
            "POST",
            "/v1/auth/refresh",
            None,
            json!({"refresh_token": refresh0.clone()}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "refresh failed: {body}");
    let access1 = body["access_token"].as_str().unwrap().to_string();

    // Replaying the rotated-away token is detected and revokes the session.
    let (status, _) = call(
        &router,
        json_request(
            "POST",
            "/v1/auth/refresh",
            None,
            json!({"refresh_token": refresh0}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // The previously valid access token no longer works.
    let (status, _) = call(
        &router,
        json_request("GET", "/v1/users/me", Some(&access1), Value::Null),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn rejected_upload_requires_membership_and_leaves_no_file() {
    let (router, dir) = test_app().await;
    let (alice, _) = register(&router, "alice").await;
    let (bob, _) = register(&router, "bob").await;
    let (_, carol_id) = register(&router, "carol").await;

    // bob <-> carol chat; alice is not a member of it.
    let (status, body) = call(
        &router,
        json_request(
            "POST",
            "/v1/chats",
            Some(&bob),
            json!({"kind": "direct", "member_ids": [carol_id]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "body: {body}");
    let chat_id = body["id"].as_i64().unwrap();

    let (status, body) = call(
        &router,
        multipart_request("/v1/files", &alice, chat_id, "x.bin", b"hello"),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "body: {body}");
    let uploads = dir.path().join("uploads");
    assert_eq!(
        std::fs::read_dir(&uploads).unwrap().count(),
        0,
        "a rejected upload must not leave a file behind"
    );
}

#[tokio::test]
async fn upload_succeeds_for_member() {
    let (router, dir) = test_app().await;
    let (alice, _) = register(&router, "alice").await;
    let (_, bob_id) = register(&router, "bob").await;
    let (status, body) = call(
        &router,
        json_request(
            "POST",
            "/v1/chats",
            Some(&alice),
            json!({"kind": "direct", "member_ids": [bob_id]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "body: {body}");
    let chat_id = body["id"].as_i64().unwrap();

    let (status, body) = call(
        &router,
        multipart_request("/v1/files", &alice, chat_id, "x.bin", b"hello world"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["size"], 11);
    assert_eq!(
        std::fs::read_dir(dir.path().join("uploads"))
            .unwrap()
            .count(),
        1
    );
}

#[tokio::test]
async fn avatar_gallery_of_another_user_respects_privacy() {
    let settings = Settings {
        secret_key: "test-secret".to_string(),
        ..Settings::default()
    };
    let (router, state, _dir) = test_app_with(settings).await;
    let (alice, _) = register(&router, "alice").await;
    let (bob, bob_id) = register(&router, "bob").await;

    let file_id = state
        .store
        .insert_file(
            bob_id,
            "avatar",
            "bob.jpg",
            "avatar.jpg",
            "image/jpeg",
            3,
            None,
        )
        .await
        .unwrap();

    // Another user can list bob's gallery while `privacy.avatar` is on.
    let (status, body) = call(
        &router,
        bearer("GET", format!("/v1/users/{bob_id}/avatars"), &alice),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    let ids: Vec<i64> = body
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["id"].as_i64().unwrap())
        .collect();
    assert_eq!(ids, vec![file_id]);
    assert!(
        body[0]["created_at"].as_i64().unwrap() > 0,
        "the gallery must report when the avatar was uploaded"
    );

    // A hidden gallery is indistinguishable from a missing one.
    state
        .store
        .update_privacy(bob_id, Some(false), None, None, None, None, None)
        .await
        .unwrap();
    let (status, _) = call(
        &router,
        bearer("GET", format!("/v1/users/{bob_id}/avatars"), &alice),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(
        &router,
        bearer("GET", "/v1/users/999999/avatars".to_string(), &alice),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // The owner still sees their own gallery, even when it is private.
    let (status, body) = call(
        &router,
        bearer("GET", format!("/v1/users/{bob_id}/avatars"), &bob),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body.as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn blocked_users_cannot_fetch_avatar_photos() {
    let settings = Settings {
        secret_key: "test-secret".to_string(),
        ..Settings::default()
    };
    let (router, state, _dir) = test_app_with(settings).await;
    let (alice, alice_id) = register(&router, "alice").await;
    let (bob, bob_id) = register(&router, "bob").await;

    let file_id = state
        .store
        .insert_file(
            bob_id,
            "avatar",
            "bob.jpg",
            "avatar.jpg",
            "image/jpeg",
            3,
            None,
        )
        .await
        .unwrap();
    state.store.set_avatar(bob_id, Some(file_id)).await.unwrap();
    std::fs::write(state.settings.upload_dir.join("bob.jpg"), b"abc").unwrap();

    // Before blocking, alice can see bob's gallery, current avatar and file.
    let (status, _) = call(
        &router,
        bearer("GET", format!("/v1/users/{bob_id}/avatars"), &alice),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(
        &router,
        bearer("GET", format!("/v1/users/{bob_id}/avatar"), &alice),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(
        &router,
        bearer("GET", format!("/v1/files/{file_id}"), &alice),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // bob blocks alice.
    let (status, _) = call(
        &router,
        bearer("POST", format!("/v1/users/{alice_id}/block"), &bob),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // Every avatar photo path is hidden from the blocked user.
    let (status, _) = call(
        &router,
        bearer("GET", format!("/v1/users/{bob_id}/avatars"), &alice),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(
        &router,
        bearer("GET", format!("/v1/users/{bob_id}/avatar"), &alice),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(
        &router,
        bearer("GET", format!("/v1/files/{file_id}"), &alice),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // The blocker still sees their own photos.
    let (status, _) = call(
        &router,
        bearer("GET", format!("/v1/users/{bob_id}/avatars"), &bob),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(&router, bearer("GET", format!("/v1/files/{file_id}"), &bob)).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn bulk_insert_rolls_back_on_failure() {
    let settings = Settings {
        secret_key: "test-secret".to_string(),
        ..Settings::default()
    };
    let (_router, state, _dir) = test_app_with(settings).await;
    let user_id = state
        .store
        .create_user("alice", "alice", "hash", "Alice", false)
        .await
        .unwrap();
    let chat_id = state
        .store
        .create_chat("group", "G", user_id, &[], None, false)
        .await
        .unwrap();
    let device_pk = state
        .store
        .upsert_device(user_id, "alice-device", "Alice device")
        .await
        .unwrap();

    let messages = vec![
        NewMessageRecord {
            sender_device_pk: device_pk,
            client_id: Some("a".to_string()),
            content_type: "text".to_string(),
            sender_key_id: None,
            reply_to: vec![],
            comment_on: None,
            attachment_ids: vec![],
            envelopes: vec![],
        },
        NewMessageRecord {
            sender_device_pk: device_pk,
            client_id: Some("b".to_string()),
            content_type: "text".to_string(),
            sender_key_id: None,
            reply_to: vec![],
            comment_on: None,
            // A missing file makes the bind step fail mid-batch.
            attachment_ids: vec![999_999],
            envelopes: vec![],
        },
    ];
    assert!(
        state
            .store
            .insert_messages_batch(chat_id, user_id, 0, &messages)
            .await
            .is_err()
    );

    let page = state
        .store
        .messages_page(chat_id, 10, None, None, None, 0)
        .await
        .unwrap();
    assert!(
        page.is_empty(),
        "a failed batch must not leave partial inserts"
    );
}

#[tokio::test]
async fn e2ee_sender_keys_are_bound_to_the_session_device() {
    let (router, _dir) = test_app().await;
    let (alice, _) = register(&router, "alice").await;
    let (_, bob_id) = register(&router, "bob").await;
    let (status, body) = call(
        &router,
        json_request(
            "POST",
            "/v1/chats",
            Some(&alice),
            json!({"kind": "direct", "member_ids": [bob_id]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "body: {body}");
    let chat_id = body["id"].as_i64().unwrap();

    // The session's device is `alice-device`; asking for another device's keys
    // is rejected.
    let (status, _) = call(
        &router,
        bearer(
            "GET",
            format!("/v1/e2ee/chats/{chat_id}/sender-keys?device_id=bob-device"),
            &alice,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, _) = call(
        &router,
        bearer(
            "GET",
            format!("/v1/e2ee/chats/{chat_id}/sender-keys?device_id=alice-device"),
            &alice,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn e2ee_device_keys_require_a_shared_chat() {
    let (router, _dir) = test_app().await;
    let (alice, alice_id) = register(&router, "alice").await;
    let (bob, bob_id) = register(&router, "bob").await;
    let (carol, _) = register(&router, "carol").await;

    // alice <-> bob share a chat; carol shares nothing.
    let (status, _) = call(
        &router,
        json_request(
            "POST",
            "/v1/chats",
            Some(&alice),
            json!({"kind": "direct", "member_ids": [bob_id]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    // Bob shares a chat with alice: allowed (an empty key list is fine).
    let (status, _) = call(
        &router,
        bearer("GET", format!("/v1/e2ee/devices/{alice_id}"), &bob),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Carol shares nothing with alice: forbidden.
    let (status, _) = call(
        &router,
        bearer("GET", format!("/v1/e2ee/devices/{alice_id}"), &carol),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn my_devices_lists_all_devices_and_flags_current() {
    let (router, _dir) = test_app().await;
    let (alice, _alice_id) = register(&router, "alice").await;

    // The first device publishes E2EE keys.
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

    // A second device logs in.
    let (status, body) = call(
        &router,
        json_request(
            "POST",
            "/v1/auth/login",
            None,
            json!({
                "username": "alice",
                "password": "correct horse battery",
                "device_id": "alice-tablet",
                "device_name": "tablet",
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "login: {body}");
    let tablet = body["access_token"].as_str().unwrap().to_string();

    let (status, body) = call(&router, bearer("GET", "/v1/me/devices".to_string(), &alice)).await;
    assert_eq!(status, StatusCode::OK, "devices: {body}");
    let devices = body.as_array().unwrap();
    assert_eq!(devices.len(), 2);
    let phone = devices
        .iter()
        .find(|device| device["device_id"] == "alice-device")
        .unwrap();
    assert_eq!(phone["current"], true);
    assert_eq!(phone["has_keys"], true);
    let tablet_entry = devices
        .iter()
        .find(|device| device["device_id"] == "alice-tablet")
        .unwrap();
    assert_eq!(tablet_entry["current"], false);
    assert_eq!(tablet_entry["has_keys"], false);

    // The tablet's own view flips `current`.
    let (status, body) = call(
        &router,
        bearer("GET", "/v1/me/devices".to_string(), &tablet),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let tablet_entry = body
        .as_array()
        .unwrap()
        .iter()
        .find(|device| device["device_id"] == "alice-tablet")
        .unwrap()
        .clone();
    assert_eq!(tablet_entry["current"], true);
}

#[tokio::test]
async fn prekey_count_tracks_remaining_one_time_prekeys() {
    let (router, _dir) = test_app().await;
    let (alice, alice_id) = register(&router, "alice").await;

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
                "one_time_prekeys": [
                    {"id": 1, "public_key": base64_of(32, 1)},
                    {"id": 2, "public_key": base64_of(32, 2)},
                    {"id": 3, "public_key": base64_of(32, 3)},
                ],
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "publish keys: {body}");

    let (status, body) = call(
        &router,
        bearer("GET", "/v1/e2ee/prekeys/count".to_string(), &alice),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "count: {body}");
    assert_eq!(body["count"], 3);
    assert_eq!(body["device_id"], "alice-device");

    // Consuming a bundle spends one one-time prekey.
    let (status, _) = call(
        &router,
        json_request(
            "GET",
            &format!("/v1/e2ee/bundle/{alice_id}?device_id=alice-device"),
            Some(&alice),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (_, body) = call(
        &router,
        bearer("GET", "/v1/e2ee/prekeys/count".to_string(), &alice),
    )
    .await;
    assert_eq!(body["count"], 2);
}

#[tokio::test]
async fn channel_posts_comments_reactions_and_roles() {
    let (router, _dir) = test_app().await;
    let (alice, alice_id) = register(&router, "alice").await;
    let (bob, bob_id) = register(&router, "bob").await;
    let (carol, carol_id) = register(&router, "carol").await;

    let (status, channel) = call(
        &router,
        json_request(
            "POST",
            "/v1/chats",
            Some(&alice),
            json!({"kind": "channel", "title": "News", "username": "news", "member_ids": [bob_id]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create channel: {channel}");
    let chat_id = channel["id"].as_i64().unwrap();
    assert_eq!(channel["kind"], "channel");
    assert_eq!(channel["username"], "news");
    assert_eq!(channel["comments_enabled"], json!(true));

    let targets = [(alice_id, "alice-device"), (bob_id, "bob-device")];

    // Subscribers cannot create top-level posts.
    let (status, _) = call(
        &router,
        json_request(
            "POST",
            &format!("/v1/chats/{chat_id}/messages"),
            Some(&bob),
            json!({"messages": [{"client_id": "b1", "envelopes": envelopes(&targets, "Ym9i")}]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Owner posts.
    let (status, body) = call(
        &router,
        json_request(
            "POST",
            &format!("/v1/chats/{chat_id}/messages"),
            Some(&alice),
            json!({"messages": [{"client_id": "p1", "envelopes": envelopes(&targets, "cG9zdA==")}]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "post: {body}");
    let post_id = body["messages"][0]["id"].as_i64().unwrap();

    // Subscriber comments on the post.
    let (status, body) = call(
        &router,
        json_request(
            "POST",
            &format!("/v1/chats/{chat_id}/messages/{post_id}/comments"),
            Some(&bob),
            json!({"client_id": "c1", "envelopes": envelopes(&targets, "Y29tbWVudA==")}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "comment: {body}");
    let comment_id = body["messages"][0]["id"].as_i64().unwrap();
    assert_eq!(body["messages"][0]["comment_on"], post_id);

    // A comment cannot be the target of another comment thread.
    let (status, _) = call(
        &router,
        json_request(
            "POST",
            &format!("/v1/chats/{chat_id}/messages/{comment_id}/comments"),
            Some(&alice),
            json!({"client_id": "bad", "envelopes": envelopes(&targets, "YmFk")}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Reply to the comment and the post at once (multi-reply, same thread).
    let (status, body) = call(
        &router,
        json_request(
            "POST",
            &format!("/v1/chats/{chat_id}/messages/{post_id}/comments"),
            Some(&alice),
            json!({"client_id": "c2", "reply_to": [comment_id, post_id], "envelopes": envelopes(&targets, "cmVwbHk=")}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "comment reply: {body}");
    assert_eq!(body["messages"][0]["comment_on"], post_id);
    assert_eq!(
        body["messages"][0]["reply_to"],
        json!([comment_id, post_id])
    );

    // Reactions work on comments too.
    let (status, body) = call(
        &router,
        Request::builder()
            .method("PUT")
            .uri(format!("/v1/messages/{comment_id}/reactions/%F0%9F%91%8D"))
            .header("authorization", format!("Bearer {bob}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "reaction: {body}");
    assert_eq!(body["reactions"][0]["emoji"], "👍");

    // Posts can reply to posts.
    let (status, body) = call(
        &router,
        json_request(
            "POST",
            &format!("/v1/chats/{chat_id}/messages"),
            Some(&alice),
            json!({"messages": [{"client_id": "p2", "reply_to": [post_id], "envelopes": envelopes(&targets, "cG9zdDI=")}]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "post reply: {body}");

    // The post feed excludes comments and exposes the comment count.
    let (status, body) = call(
        &router,
        json_request(
            "GET",
            &format!("/v1/chats/{chat_id}/messages"),
            Some(&bob),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let posts = body["messages"].as_array().unwrap();
    assert_eq!(posts.len(), 2, "comments must not appear as posts: {body}");
    let post = posts.iter().find(|m| m["id"] == post_id).unwrap();
    assert_eq!(post["comment_count"], 2);

    // Comments listing.
    let (status, body) = call(
        &router,
        json_request(
            "GET",
            &format!("/v1/chats/{chat_id}/messages/{post_id}/comments"),
            Some(&bob),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["messages"].as_array().unwrap().len(), 2);

    // Public discovery + join.
    let (status, info) = call(
        &router,
        json_request("GET", "/v1/channels/news", Some(&carol), Value::Null),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(info["is_member"], json!(false));
    assert_eq!(info["member_count"], 2);
    let (status, _) = call(
        &router,
        json_request("POST", "/v1/channels/news/join", Some(&carol), Value::Null),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, _) = call(
        &router,
        json_request(
            "PUT",
            &format!("/v1/chats/{chat_id}/members/{carol_id}/role"),
            Some(&alice),
            json!({"role": "moderator"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let all = [
        (alice_id, "alice-device"),
        (bob_id, "bob-device"),
        (carol_id, "carol-device"),
    ];

    // A moderator cannot post but can moderate comments.
    let (status, _) = call(
        &router,
        json_request(
            "POST",
            &format!("/v1/chats/{chat_id}/messages"),
            Some(&carol),
            json!({"messages": [{"client_id": "c4", "envelopes": envelopes(&all, "bW9k")}]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Promoting Bob to admin lets him post.
    let (status, _) = call(
        &router,
        json_request(
            "PUT",
            &format!("/v1/chats/{chat_id}/members/{bob_id}/role"),
            Some(&alice),
            json!({"role": "admin"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, body) = call(
        &router,
        json_request(
            "POST",
            &format!("/v1/chats/{chat_id}/messages"),
            Some(&bob),
            json!({"messages": [{"client_id": "admin-post", "envelopes": envelopes(&all, "YWRtaW4=")}]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "admin post: {body}");
    let admin_post = body["messages"][0]["id"].as_i64().unwrap();

    // Carol (moderator) can remove Bob's comment.
    let (status, body) = call(
        &router,
        json_request(
            "POST",
            &format!("/v1/chats/{chat_id}/messages/{admin_post}/comments"),
            Some(&bob),
            json!({"client_id": "c3", "envelopes": envelopes(&all, "bW9kY29tbWVudA==")}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "comment: {body}");
    let moderated = body["messages"][0]["id"].as_i64().unwrap();
    let (status, _) = call(
        &router,
        bearer("DELETE", format!("/v1/messages/{moderated}"), &carol),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "moderator delete");
}

#[tokio::test]
async fn public_channel_join_and_settings() {
    let (router, _dir) = test_app().await;
    let (alice, alice_id) = register(&router, "alice").await;
    let (bob, bob_id) = register(&router, "bob").await;

    let (status, channel) = call(
        &router,
        json_request(
            "POST",
            "/v1/chats",
            Some(&alice),
            json!({"kind": "channel", "title": "Daily", "username": "daily"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create channel: {channel}");
    let chat_id = channel["id"].as_i64().unwrap();

    // Usernames are unique.
    let (status, _) = call(
        &router,
        json_request(
            "POST",
            "/v1/chats",
            Some(&bob),
            json!({"kind": "channel", "title": "Copy", "username": "daily"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // Join is idempotent.
    for _ in 0..2 {
        let (status, _) = call(
            &router,
            json_request("POST", "/v1/channels/daily/join", Some(&bob), Value::Null),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }
    let (_, detail) = call(
        &router,
        json_request(
            "GET",
            &format!("/v1/chats/{chat_id}"),
            Some(&bob),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(detail["member_count"], 2);

    // Owner posts; the new subscriber can read the feed.
    let targets = [(alice_id, "alice-device"), (bob_id, "bob-device")];
    let (status, body) = call(
        &router,
        json_request(
            "POST",
            &format!("/v1/chats/{chat_id}/messages"),
            Some(&alice),
            json!({"messages": [{"client_id": "d1", "envelopes": envelopes(&targets, "ZGFpbHk=")}]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "post: {body}");
    let post_id = body["messages"][0]["id"].as_i64().unwrap();

    let (status, body) = call(
        &router,
        json_request(
            "GET",
            &format!("/v1/chats/{chat_id}/messages"),
            Some(&bob),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["messages"].as_array().unwrap().len(), 1);

    // Disabling comments blocks new comments but keeps the feed readable.
    let (status, body) = call(
        &router,
        json_request(
            "PATCH",
            &format!("/v1/chats/{chat_id}"),
            Some(&alice),
            json!({"comments_enabled": false}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "update channel: {body}");
    assert_eq!(body["comments_enabled"], json!(false));

    let (status, _) = call(
        &router,
        json_request(
            "POST",
            &format!("/v1/chats/{chat_id}/messages/{post_id}/comments"),
            Some(&bob),
            json!({"client_id": "c1", "envelopes": envelopes(&targets, "bm8=")}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Changing and clearing the public username.
    let (status, body) = call(
        &router,
        json_request(
            "PATCH",
            &format!("/v1/chats/{chat_id}"),
            Some(&alice),
            json!({"username": "daily2"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "rename channel: {body}");
    assert_eq!(body["username"], "daily2");

    let (status, _) = call(
        &router,
        json_request("GET", "/v1/channels/daily", Some(&bob), Value::Null),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(
        &router,
        json_request("GET", "/v1/channels/daily2", Some(&bob), Value::Null),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = call(
        &router,
        json_request(
            "PATCH",
            &format!("/v1/chats/{chat_id}"),
            Some(&alice),
            json!({"clear_username": true}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "clear username: {body}");
    assert_eq!(body["username"], Value::Null);
    let (status, _) = call(
        &router,
        json_request("GET", "/v1/channels/daily2", Some(&bob), Value::Null),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn channel_member_list_is_visible_only_to_moderators() {
    let (router, _dir) = test_app().await;
    let (alice, _alice_id) = register(&router, "alice").await;
    let (bob, bob_id) = register(&router, "bob").await;
    let (carol, carol_id) = register(&router, "carol").await;

    // Alice (owner) creates a channel with Bob subscribed from the start.
    let (status, channel) = call(
        &router,
        json_request(
            "POST",
            "/v1/chats",
            Some(&alice),
            json!({"kind": "channel", "title": "News", "member_ids": [bob_id]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create channel: {channel}");
    let chat_id = channel["id"].as_i64().unwrap();
    assert_eq!(
        channel["members"].as_array().unwrap().len(),
        2,
        "the owner sees the roster"
    );

    // A subscriber cannot list the members...
    let (status, body) = call(
        &router,
        json_request(
            "GET",
            &format!("/v1/chats/{chat_id}/members"),
            Some(&bob),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "subscriber members: {body}");

    // ...and the chat detail carries the count but not the roster.
    let (status, detail) = call(
        &router,
        json_request(
            "GET",
            &format!("/v1/chats/{chat_id}"),
            Some(&bob),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "subscriber detail: {detail}");
    assert_eq!(detail["member_count"], 2);
    assert!(
        detail["members"].as_array().unwrap().is_empty(),
        "subscriber detail must not include members: {detail}"
    );

    // The owner sees the full roster.
    let (status, members) = call(
        &router,
        json_request(
            "GET",
            &format!("/v1/chats/{chat_id}/members"),
            Some(&alice),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(members.as_array().unwrap().len(), 2);

    // A moderator sees it as well.
    let (status, _) = call(
        &router,
        json_request(
            "POST",
            &format!("/v1/chats/{chat_id}/members"),
            Some(&alice),
            json!({"user_id": carol_id}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = call(
        &router,
        json_request(
            "PUT",
            &format!("/v1/chats/{chat_id}/members/{carol_id}/role"),
            Some(&alice),
            json!({"role": "moderator"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, members) = call(
        &router,
        json_request(
            "GET",
            &format!("/v1/chats/{chat_id}/members"),
            Some(&carol),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(members.as_array().unwrap().len(), 3);

    // Groups are unaffected: ordinary members still see each other.
    let (status, group) = call(
        &router,
        json_request(
            "POST",
            "/v1/chats",
            Some(&alice),
            json!({"kind": "group", "title": "Team", "member_ids": [bob_id]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create group: {group}");
    let group_id = group["id"].as_i64().unwrap();
    let (status, members) = call(
        &router,
        json_request(
            "GET",
            &format!("/v1/chats/{group_id}/members"),
            Some(&bob),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(members.as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn comments_are_channel_only() {
    let (router, _dir) = test_app().await;
    let (alice, alice_id) = register(&router, "alice").await;
    let (bob, bob_id) = register(&router, "bob").await;

    let (_, chat) = call(
        &router,
        json_request(
            "POST",
            "/v1/chats",
            Some(&alice),
            json!({"kind": "direct", "member_ids": [bob_id]}),
        ),
    )
    .await;
    let chat_id = chat["id"].as_i64().unwrap();
    let targets = [(alice_id, "alice-device"), (bob_id, "bob-device")];

    let (_, body) = call(
        &router,
        json_request(
            "POST",
            &format!("/v1/chats/{chat_id}/messages"),
            Some(&alice),
            json!({"messages": [{"client_id": "m1", "envelopes": envelopes(&targets, "b25l")}]}),
        ),
    )
    .await;
    let message_id = body["messages"][0]["id"].as_i64().unwrap();

    let (status, _) = call(
        &router,
        json_request(
            "POST",
            &format!("/v1/chats/{chat_id}/messages/{message_id}/comments"),
            Some(&bob),
            json!({"client_id": "c1", "envelopes": envelopes(&targets, "dHdv")}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _) = call(
        &router,
        json_request(
            "POST",
            &format!("/v1/chats/{chat_id}/messages"),
            Some(&bob),
            json!({"messages": [{"client_id": "m2", "comment_on": message_id, "envelopes": envelopes(&targets, "dGhyZWU=")}]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _) = call(
        &router,
        json_request(
            "GET",
            &format!("/v1/chats/{chat_id}/messages/{message_id}/comments"),
            Some(&bob),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn refresh_rotation_is_compare_and_swap() {
    let settings = Settings {
        secret_key: "test-secret".to_string(),
        ..Settings::default()
    };
    let (_router, state, _dir) = test_app_with(settings).await;
    let user_id = state
        .store
        .create_user("alice", "alice", "hash", "Alice", false)
        .await
        .unwrap();
    let device_pk = state
        .store
        .upsert_device(user_id, "dev", "dev")
        .await
        .unwrap();
    let session_id = state
        .store
        .create_session(user_id, device_pk, "h0", i64::MAX)
        .await
        .unwrap();

    // First rotation from the current token succeeds.
    assert!(
        state
            .store
            .rotate_session(session_id, "h0", "h1", i64::MAX)
            .await
            .unwrap()
    );
    // A second rotation still presenting h0 must lose the race.
    assert!(
        !state
            .store
            .rotate_session(session_id, "h0", "h2", i64::MAX)
            .await
            .unwrap()
    );
    // The winner's token (h1) can still be rotated forward.
    assert!(
        state
            .store
            .rotate_session(session_id, "h1", "h3", i64::MAX)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn one_time_prekey_is_consumed_once() {
    let settings = Settings {
        secret_key: "test-secret".to_string(),
        ..Settings::default()
    };
    let (_router, state, _dir) = test_app_with(settings).await;
    let user_id = state
        .store
        .create_user("alice", "alice", "hash", "Alice", false)
        .await
        .unwrap();
    let device_pk = state
        .store
        .upsert_device(user_id, "dev", "dev")
        .await
        .unwrap();
    state
        .store
        .add_one_time_prekeys(user_id, device_pk, &[(1, "pk1".to_string())])
        .await
        .unwrap();

    assert!(
        state
            .store
            .consume_one_time_prekey(user_id, device_pk)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        state
            .store
            .consume_one_time_prekey(user_id, device_pk)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn admin_usernames_are_reserved() {
    let settings = Settings {
        secret_key: "test-secret".to_string(),
        admin_usernames: vec!["root".to_string()],
        ..Settings::default()
    };
    let (router, _state, _dir) = test_app_with(settings).await;

    let (status, body) = call(
        &router,
        json_request(
            "POST",
            "/v1/auth/register",
            None,
            json!({
                "username": "root",
                "password": "correct horse battery",
                "device_id": "root-device",
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "reserved name: {body}");

    // A regular, non-reserved name still registers.
    let _ = register(&router, "alice").await;
}

#[tokio::test]
async fn login_is_rate_limited_per_account() {
    let settings = Settings {
        secret_key: "test-secret".to_string(),
        rate_auth_per_5min: 100,
        rate_auth_account_per_5min: 2,
        ..Settings::default()
    };
    let (router, _state, _dir) = test_app_with(settings).await;
    let _ = register(&router, "alice").await;

    // The account bucket (capacity 2) is shared by register + logins, so
    // repeated guesses against one username are eventually throttled.
    let mut last = StatusCode::OK;
    for _ in 0..4 {
        let (status, _) = call(
            &router,
            json_request(
                "POST",
                "/v1/auth/login",
                None,
                json!({"username": "alice", "password": "wrong password"}),
            ),
        )
        .await;
        last = status;
    }
    assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn soft_delete_purges_reactions_and_blocks() {
    let settings = Settings {
        secret_key: "test-secret".to_string(),
        ..Settings::default()
    };
    let (_router, state, _dir) = test_app_with(settings).await;
    let alice = state
        .store
        .create_user("alice", "alice", "hash", "Alice", false)
        .await
        .unwrap();
    let bob = state
        .store
        .create_user("bob", "bob", "hash", "Bob", false)
        .await
        .unwrap();

    state.store.add_reaction(999, alice, "❤").await.unwrap();
    state.store.block(alice, bob).await.unwrap();
    state.store.block(bob, alice).await.unwrap();
    state.store.soft_delete_user(alice).await.unwrap();

    assert!(
        state
            .store
            .reactions_for_message(999)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(!state.store.is_blocked_either(alice, bob).await.unwrap());
}
