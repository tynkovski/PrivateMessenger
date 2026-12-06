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
    (messenger_features::build(state), directory)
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

async fn create_guild(router: &axum::Router, token: &str, name: &str) -> i64 {
    let (status, body) = call(
        router,
        json_request("POST", "/v1/guilds", Some(token), json!({"name": name})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create guild: {body}");
    body["id"].as_i64().unwrap()
}

async fn create_channel(
    router: &axum::Router,
    token: &str,
    guild_id: i64,
    name: &str,
    kind: &str,
) -> Value {
    let (status, body) = call(
        router,
        json_request(
            "POST",
            &format!("/v1/guilds/{guild_id}/channels"),
            Some(token),
            json!({"name": name, "kind": kind}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create channel: {body}");
    body
}

#[tokio::test]
async fn guild_text_and_voice_channels() {
    let (router, _dir) = test_app().await;
    let (alice, alice_id) = register(&router, "alice").await;
    let (bob, bob_id) = register(&router, "bob").await;

    let guild_id = create_guild(&router, &alice, "Devs").await;

    let text = create_channel(&router, &alice, guild_id, "general", "text").await;
    assert_eq!(text["kind"], "text");
    let text_id = text["id"].as_i64().unwrap();
    let chat_id = text["chat_id"].as_i64().unwrap();

    let voice = create_channel(&router, &alice, guild_id, "Voice Lounge", "voice").await;
    assert_eq!(voice["kind"], "voice");
    let voice_id = voice["id"].as_i64().unwrap();
    assert_eq!(voice["chat_id"], Value::Null);

    // Outsiders cannot see the guild.
    let (status, _) = call(
        &router,
        json_request(
            "GET",
            &format!("/v1/guilds/{guild_id}"),
            Some(&bob),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Add Bob; his guild list and detail are populated.
    let (status, _) = call(
        &router,
        json_request(
            "POST",
            &format!("/v1/guilds/{guild_id}/members"),
            Some(&alice),
            json!({"user_id": bob_id}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, body) = call(
        &router,
        json_request("GET", "/v1/guilds", Some(&bob), Value::Null),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body.as_array().unwrap().len(), 1);
    assert_eq!(body[0]["role"], "member");
    assert_eq!(body[0]["member_count"], 2);
    assert_eq!(body[0]["channel_count"], 2);

    let (status, detail) = call(
        &router,
        json_request(
            "GET",
            &format!("/v1/guilds/{guild_id}"),
            Some(&bob),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "detail: {detail}");
    assert_eq!(detail["channels"].as_array().unwrap().len(), 2);
    assert_eq!(detail["members"].as_array().unwrap().len(), 2);
    assert_eq!(detail["voice"].as_array().unwrap().len(), 1);

    // Text channels reuse the normal message API through their chat_id.
    let targets = [(alice_id, "alice-device"), (bob_id, "bob-device")];
    let (status, body) = call(
        &router,
        json_request(
            "POST",
            &format!("/v1/chats/{chat_id}/messages"),
            Some(&bob),
            json!({"messages": [{"client_id": "g1", "envelopes": envelopes(&targets, "Z3VpbGQ=")}]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "send to text channel: {body}");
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

    // Voice join/leave and roster.
    let (status, body) = call(
        &router,
        json_request(
            "POST",
            &format!("/v1/guilds/{guild_id}/channels/{voice_id}/voice/join"),
            Some(&bob),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "voice join: {body}");
    assert_eq!(body["participants"].as_array().unwrap().len(), 1);
    assert_eq!(body["participants"][0]["user_id"], bob_id);
    assert_eq!(body["turn"], Value::Null);

    let (status, body) = call(
        &router,
        json_request(
            "GET",
            &format!("/v1/guilds/{guild_id}/channels/{voice_id}/voice"),
            Some(&alice),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["participants"].as_array().unwrap().len(), 1);

    let (status, body) = call(
        &router,
        json_request(
            "POST",
            &format!("/v1/guilds/{guild_id}/channels/{voice_id}/voice/join"),
            Some(&alice),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["participants"].as_array().unwrap().len(), 2);

    let (status, _) = call(
        &router,
        json_request(
            "POST",
            &format!("/v1/guilds/{guild_id}/channels/{voice_id}/voice/leave"),
            Some(&bob),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, body) = call(
        &router,
        json_request(
            "GET",
            &format!("/v1/guilds/{guild_id}/channels/{voice_id}/voice"),
            Some(&alice),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(body["participants"].as_array().unwrap().len(), 1);

    // Renaming a text channel renames its backing chat.
    let (status, body) = call(
        &router,
        json_request(
            "PATCH",
            &format!("/v1/guilds/{guild_id}/channels/{text_id}"),
            Some(&alice),
            json!({"name": "general-chat"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "rename channel: {body}");
    assert_eq!(body["name"], "general-chat");
    let (_, chat) = call(
        &router,
        json_request(
            "GET",
            &format!("/v1/chats/{chat_id}"),
            Some(&bob),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(chat["title"], "general-chat");

    // Members cannot manage channels.
    let (status, _) = call(
        &router,
        json_request(
            "POST",
            &format!("/v1/guilds/{guild_id}/channels"),
            Some(&bob),
            json!({"name": "nope", "kind": "voice"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Deleting a voice channel removes it from the detail.
    let (status, _) = call(
        &router,
        bearer(
            "DELETE",
            format!("/v1/guilds/{guild_id}/channels/{voice_id}"),
            &alice,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, detail) = call(
        &router,
        json_request(
            "GET",
            &format!("/v1/guilds/{guild_id}"),
            Some(&alice),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(detail["channels"].as_array().unwrap().len(), 1);
    assert_eq!(detail["voice"].as_array().unwrap().len(), 0);

    // Deleting the guild soft-deletes the backing text chat.
    let (status, _) = call(
        &router,
        bearer("DELETE", format!("/v1/guilds/{guild_id}"), &alice),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = call(
        &router,
        json_request(
            "GET",
            &format!("/v1/guilds/{guild_id}"),
            Some(&bob),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(
        &router,
        json_request(
            "GET",
            &format!("/v1/chats/{chat_id}/messages"),
            Some(&bob),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn guild_roles_and_managed_chat_guards() {
    let (router, _dir) = test_app().await;
    let (alice, alice_id) = register(&router, "alice").await;
    let (bob, bob_id) = register(&router, "bob").await;
    let (carol, carol_id) = register(&router, "carol").await;
    let (dave, dave_id) = register(&router, "dave").await;
    let (mallory, _) = register(&router, "mallory").await;

    let guild_id = create_guild(&router, &alice, "Team").await;
    for user_id in [bob_id, carol_id] {
        let (status, _) = call(
            &router,
            json_request(
                "POST",
                &format!("/v1/guilds/{guild_id}/members"),
                Some(&alice),
                json!({"user_id": user_id}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }
    let text = create_channel(&router, &alice, guild_id, "general", "text").await;
    let chat_id = text["chat_id"].as_i64().unwrap();

    // Guild text channels reject direct chat management.
    let (status, _) = call(
        &router,
        json_request(
            "POST",
            &format!("/v1/chats/{chat_id}/members"),
            Some(&alice),
            json!({"user_id": dave_id}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = call(
        &router,
        json_request(
            "PATCH",
            &format!("/v1/chats/{chat_id}"),
            Some(&alice),
            json!({"title": "hijacked"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Outsiders cannot read the guild.
    let (status, _) = call(
        &router,
        json_request(
            "GET",
            &format!("/v1/guilds/{guild_id}"),
            Some(&mallory),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Promote Bob to admin; he can create channels and add members.
    let (status, _) = call(
        &router,
        json_request(
            "PUT",
            &format!("/v1/guilds/{guild_id}/members/{bob_id}/role"),
            Some(&alice),
            json!({"role": "admin"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let second = create_channel(&router, &bob, guild_id, "random", "text").await;
    let second_chat_id = second["chat_id"].as_i64().unwrap();
    let (status, _) = call(
        &router,
        json_request(
            "GET",
            &format!("/v1/chats/{second_chat_id}/messages"),
            Some(&alice),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "existing members join new channels");

    let (status, _) = call(
        &router,
        json_request(
            "POST",
            &format!("/v1/guilds/{guild_id}/members"),
            Some(&bob),
            json!({"user_id": dave_id}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    // Dave is now in every existing text channel too.
    for id in [chat_id, second_chat_id] {
        let (status, _) = call(
            &router,
            json_request(
                "GET",
                &format!("/v1/chats/{id}/messages"),
                Some(&dave),
                Value::Null,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }

    // Members cannot manage the guild.
    let (status, _) = call(
        &router,
        json_request(
            "POST",
            &format!("/v1/guilds/{guild_id}/channels"),
            Some(&carol),
            json!({"name": "nope", "kind": "text"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = call(
        &router,
        json_request(
            "POST",
            &format!("/v1/guilds/{guild_id}/members"),
            Some(&carol),
            json!({"user_id": dave_id}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Only the owner changes roles; admins cannot remove the owner.
    let (status, _) = call(
        &router,
        json_request(
            "PUT",
            &format!("/v1/guilds/{guild_id}/members/{carol_id}/role"),
            Some(&bob),
            json!({"role": "moderator"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = call(
        &router,
        bearer(
            "DELETE",
            format!("/v1/guilds/{guild_id}/members/{alice_id}"),
            &bob,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Owner can remove an admin; the backing chat membership follows.
    let (status, _) = call(
        &router,
        bearer(
            "DELETE",
            format!("/v1/guilds/{guild_id}/members/{bob_id}"),
            &alice,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = call(
        &router,
        json_request(
            "GET",
            &format!("/v1/guilds/{guild_id}"),
            Some(&bob),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(
        &router,
        json_request(
            "GET",
            &format!("/v1/chats/{chat_id}/messages"),
            Some(&bob),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn guild_ownership_transfer_and_delete() {
    let (router, _dir) = test_app().await;
    let (alice, _) = register(&router, "alice").await;
    let (bob, bob_id) = register(&router, "bob").await;

    let guild_id = create_guild(&router, &alice, "Swap").await;
    let (status, _) = call(
        &router,
        json_request(
            "POST",
            &format!("/v1/guilds/{guild_id}/members"),
            Some(&alice),
            json!({"user_id": bob_id}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, _) = call(
        &router,
        json_request(
            "POST",
            &format!("/v1/guilds/{guild_id}/transfer"),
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
            &format!("/v1/guilds/{guild_id}"),
            Some(&alice),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(detail["owner_id"], bob_id);
    assert_eq!(detail["role"], "admin");

    // The old owner cannot delete; the new owner can.
    let (status, _) = call(
        &router,
        bearer("DELETE", format!("/v1/guilds/{guild_id}"), &alice),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = call(
        &router,
        bearer("DELETE", format!("/v1/guilds/{guild_id}"), &bob),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, _) = call(
        &router,
        json_request(
            "GET",
            &format!("/v1/guilds/{guild_id}"),
            Some(&alice),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}
