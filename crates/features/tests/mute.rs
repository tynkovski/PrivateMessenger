use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use messenger_domain::now_ms;
use messenger_features::{AppState, Settings};
use messenger_store::Store;
use serde_json::{Value, json};
use std::time::Duration;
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

async fn send_message(
    router: &axum::Router,
    token: &str,
    chat_id: i64,
    client_id: &str,
    targets: &[(i64, &str)],
    ciphertext: &str,
) -> (StatusCode, Value) {
    call(
        router,
        json_request(
            "POST",
            &format!("/v1/chats/{chat_id}/messages"),
            Some(token),
            json!({"messages": [{
                "client_id": client_id,
                "envelopes": envelopes(targets, ciphertext),
            }]}),
        ),
    )
    .await
}

async fn create_group(router: &axum::Router, token: &str, member_ids: &[i64]) -> i64 {
    let (status, body) = call(
        router,
        json_request(
            "POST",
            "/v1/chats",
            Some(token),
            json!({"kind": "group", "title": "G", "member_ids": member_ids}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create group: {body}");
    body["id"].as_i64().unwrap()
}

async fn mute_chat(
    router: &axum::Router,
    token: &str,
    chat_id: i64,
    user_id: i64,
    expires_at: Value,
) -> StatusCode {
    let (status, _) = call(
        router,
        json_request(
            "POST",
            &format!("/v1/chats/{chat_id}/members/{user_id}/mute"),
            Some(token),
            json!({"expires_at": expires_at}),
        ),
    )
    .await;
    status
}

async fn unmute_chat(router: &axum::Router, token: &str, chat_id: i64, user_id: i64) -> StatusCode {
    let (status, _) = call(
        router,
        bearer(
            "DELETE",
            format!("/v1/chats/{chat_id}/members/{user_id}/mute"),
            token,
        ),
    )
    .await;
    status
}

#[tokio::test]
async fn group_mute_blocks_writes_and_expires() {
    let (router, _dir) = test_app().await;
    let (alice, alice_id) = register(&router, "alice").await;
    let (bob, bob_id) = register(&router, "bob").await;

    let chat_id = create_group(&router, &alice, &[bob_id]).await;
    let targets = [(alice_id, "alice-device"), (bob_id, "bob-device")];

    // Bob writes a message before being muted (used to test edits).
    let (status, body) = send_message(&router, &bob, chat_id, "pre", &targets, "cHJl").await;
    assert_eq!(status, StatusCode::OK, "send before mute: {body}");
    let message_id = body["messages"][0]["id"].as_i64().unwrap();

    let expires = now_ms() + 3_600_000;
    assert_eq!(
        mute_chat(&router, &alice, chat_id, bob_id, json!(expires)).await,
        StatusCode::NO_CONTENT
    );

    // The member list exposes the deadline.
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
    let bob_member = members
        .as_array()
        .unwrap()
        .iter()
        .find(|member| member["user_id"] == bob_id)
        .unwrap();
    assert_eq!(bob_member["muted_until"], expires);
    assert_eq!(bob_member["muted"], json!(true));

    // Writes are blocked while muted.
    let (status, _) = send_message(&router, &bob, chat_id, "muted", &targets, "bXV0ZWQ=").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = call(
        &router,
        json_request(
            "PATCH",
            &format!("/v1/messages/{message_id}"),
            Some(&bob),
            json!({"envelopes": envelopes(&targets, "ZWRpdA==")}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = call(
        &router,
        Request::builder()
            .method("PUT")
            .uri(format!("/v1/messages/{message_id}/reactions/%F0%9F%91%8D"))
            .header("authorization", format!("Bearer {bob}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Unmute restores writes.
    assert_eq!(
        unmute_chat(&router, &alice, chat_id, bob_id).await,
        StatusCode::NO_CONTENT
    );
    let (status, _) = send_message(&router, &bob, chat_id, "after", &targets, "YWZ0ZXI=").await;
    assert_eq!(status, StatusCode::OK);

    // A `null` expiry is an indefinite mute.
    assert_eq!(
        mute_chat(&router, &alice, chat_id, bob_id, Value::Null).await,
        StatusCode::NO_CONTENT
    );
    let (status, _) =
        send_message(&router, &bob, chat_id, "forever", &targets, "Zm9yZXZlcg==").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (_, members) = call(
        &router,
        json_request(
            "GET",
            &format!("/v1/chats/{chat_id}/members"),
            Some(&alice),
            Value::Null,
        ),
    )
    .await;
    let bob_member = members
        .as_array()
        .unwrap()
        .iter()
        .find(|member| member["user_id"] == bob_id)
        .unwrap();
    assert_eq!(bob_member["muted"], json!(true));
    assert_eq!(bob_member["muted_until"], Value::Null);
    assert_eq!(
        unmute_chat(&router, &alice, chat_id, bob_id).await,
        StatusCode::NO_CONTENT
    );

    // A mute expires on its own.
    let short = now_ms() + 150;
    assert_eq!(
        mute_chat(&router, &alice, chat_id, bob_id, json!(short)).await,
        StatusCode::NO_CONTENT
    );
    let (status, _) = send_message(&router, &bob, chat_id, "soon", &targets, "c29vbg==").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (status, _) = send_message(&router, &bob, chat_id, "later", &targets, "bGF0ZXI=").await;
    assert_eq!(status, StatusCode::OK);

    // Validation and permissions.
    let (status, _) = send_message(&router, &bob, chat_id, "member", &targets, "bWVtYmVy").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        mute_chat(&router, &bob, chat_id, alice_id, Value::Null).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        mute_chat(&router, &alice, chat_id, alice_id, Value::Null).await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        mute_chat(&router, &alice, chat_id, bob_id, json!(now_ms() - 1_000)).await,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn chat_mute_respects_role_ordering() {
    let (router, _dir) = test_app().await;
    let (alice, alice_id) = register(&router, "alice").await;
    let (bob, bob_id) = register(&router, "bob").await;
    let (carol, carol_id) = register(&router, "carol").await;
    let (_dave_token, dave_id) = register(&router, "dave").await;

    let chat_id = create_group(&router, &alice, &[bob_id, carol_id, dave_id]).await;

    let set_role = |user_id: i64, role: &str| {
        json_request(
            "PUT",
            &format!("/v1/chats/{chat_id}/members/{user_id}/role"),
            Some(&alice),
            json!({"role": role}),
        )
    };
    for (user_id, role) in [(bob_id, "admin"), (carol_id, "moderator")] {
        let (status, body) = call(&router, set_role(user_id, role)).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "set role: {body}");
    }

    // Owner may mute an admin.
    assert_eq!(
        mute_chat(&router, &alice, chat_id, bob_id, Value::Null).await,
        StatusCode::NO_CONTENT
    );
    // Admin cannot mute the owner, but may mute a moderator.
    assert_eq!(
        mute_chat(&router, &bob, chat_id, alice_id, Value::Null).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        mute_chat(&router, &bob, chat_id, carol_id, Value::Null).await,
        StatusCode::NO_CONTENT
    );
    // Moderator may mute a member, but not an admin.
    assert_eq!(
        mute_chat(&router, &carol, chat_id, dave_id, Value::Null).await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        mute_chat(&router, &carol, chat_id, bob_id, Value::Null).await,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn channel_mute_blocks_comments_and_posts() {
    let (router, _dir) = test_app().await;
    let (alice, alice_id) = register(&router, "alice").await;
    let (bob, bob_id) = register(&router, "bob").await;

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
    assert_eq!(status, StatusCode::CREATED);
    let chat_id = channel["id"].as_i64().unwrap();
    let targets = [(alice_id, "alice-device"), (bob_id, "bob-device")];

    let (status, body) = send_message(&router, &alice, chat_id, "post", &targets, "cG9zdA==").await;
    assert_eq!(status, StatusCode::OK);
    let post_id = body["messages"][0]["id"].as_i64().unwrap();

    let comment = |token: &str, client_id: &str| {
        json_request(
            "POST",
            &format!("/v1/chats/{chat_id}/messages/{post_id}/comments"),
            Some(token),
            json!({"client_id": client_id, "envelopes": envelopes(&targets, "Y29tbWVudA==")}),
        )
    };
    let (status, _) = call(&router, comment(&bob, "c1")).await;
    assert_eq!(status, StatusCode::OK);

    let expires = now_ms() + 3_600_000;
    assert_eq!(
        mute_chat(&router, &alice, chat_id, bob_id, json!(expires)).await,
        StatusCode::NO_CONTENT
    );
    let (status, _) = call(&router, comment(&bob, "c2")).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = call(
        &router,
        Request::builder()
            .method("PUT")
            .uri(format!("/v1/messages/{post_id}/reactions/%F0%9F%91%8D"))
            .header("authorization", format!("Bearer {bob}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Promote Bob so he could post — but he is still muted.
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
    let (status, _) =
        send_message(&router, &bob, chat_id, "muted-post", &targets, "cG9zdA==").await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    assert_eq!(
        unmute_chat(&router, &alice, chat_id, bob_id).await,
        StatusCode::NO_CONTENT
    );
    let (status, _) = send_message(&router, &bob, chat_id, "free-post", &targets, "cG9zdA==").await;
    assert_eq!(status, StatusCode::OK);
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

async fn create_guild_channel(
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
async fn guild_mute_syncs_text_channels_and_voice_mute() {
    let (router, _dir) = test_app().await;
    let (alice, alice_id) = register(&router, "alice").await;
    let (bob, bob_id) = register(&router, "bob").await;

    let guild_id = create_guild(&router, &alice, "Devs").await;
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

    let text = create_guild_channel(&router, &alice, guild_id, "general", "text").await;
    let chat_id = text["chat_id"].as_i64().unwrap();
    let voice = create_guild_channel(&router, &alice, guild_id, "Voice", "voice").await;
    let voice_id = voice["id"].as_i64().unwrap();

    let targets = [(alice_id, "alice-device"), (bob_id, "bob-device")];
    let (status, _) = send_message(&router, &bob, chat_id, "before", &targets, "YmVmb3Jl").await;
    assert_eq!(status, StatusCode::OK);

    let expires = now_ms() + 3_600_000;
    let (status, _) = call(
        &router,
        json_request(
            "POST",
            &format!("/v1/guilds/{guild_id}/members/{bob_id}/mute"),
            Some(&alice),
            json!({"expires_at": expires}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // Synced to the existing text channel.
    let (status, _) = send_message(&router, &bob, chat_id, "muted", &targets, "bXV0ZWQ=").await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Guild detail exposes the deadline.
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
    let member = detail["members"]
        .as_array()
        .unwrap()
        .iter()
        .find(|member| member["user_id"] == bob_id)
        .unwrap();
    assert_eq!(member["muted_until"], expires);
    assert_eq!(member["muted"], json!(true));

    // A text channel created later copies the active mute.
    let later = create_guild_channel(&router, &alice, guild_id, "later", "text").await;
    let later_chat = later["chat_id"].as_i64().unwrap();
    let (status, _) = send_message(&router, &bob, later_chat, "later", &targets, "bGF0ZXI=").await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Members cannot mute.
    let (status, _) = call(
        &router,
        json_request(
            "POST",
            &format!("/v1/guilds/{guild_id}/members/{alice_id}/mute"),
            Some(&bob),
            json!({"expires_at": Value::Null}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Voice is controlled separately: Bob can join and self-mute.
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

    let voice_mute = |token: &str, target: i64, muted: bool| {
        json_request(
            "PUT",
            &format!("/v1/guilds/{guild_id}/channels/{voice_id}/voice/{target}/mute"),
            Some(token),
            json!({"muted": muted}),
        )
    };
    let (status, body) = call(&router, voice_mute(&bob, bob_id, true)).await;
    assert_eq!(status, StatusCode::OK, "self mute: {body}");
    assert_eq!(body["muted"], json!(true));
    assert_eq!(body["muted_by"], Value::Null);
    let (_, body) = call(&router, voice_mute(&bob, bob_id, false)).await;
    assert_eq!(body["muted"], json!(false));

    // Owner server-mutes Bob; he cannot lift it himself.
    let (status, body) = call(&router, voice_mute(&alice, bob_id, true)).await;
    assert_eq!(status, StatusCode::OK, "server mute: {body}");
    assert_eq!(body["muted"], json!(true));
    assert_eq!(body["muted_by"], alice_id);
    let (status, _) = call(&router, voice_mute(&bob, bob_id, false)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, body) = call(&router, voice_mute(&alice, bob_id, false)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["muted"], json!(false));

    // Deafen is independent from mute.
    let voice_deafen = |token: &str, target: i64, deafened: bool| {
        json_request(
            "PUT",
            &format!("/v1/guilds/{guild_id}/channels/{voice_id}/voice/{target}/deafen"),
            Some(token),
            json!({"deafened": deafened}),
        )
    };
    let (status, body) = call(&router, voice_deafen(&bob, bob_id, true)).await;
    assert_eq!(status, StatusCode::OK, "self deafen: {body}");
    assert_eq!(body["deafened"], json!(true));
    assert_eq!(body["deafened_by"], Value::Null);
    let (_, body) = call(&router, voice_deafen(&bob, bob_id, false)).await;
    assert_eq!(body["deafened"], json!(false));

    let (status, body) = call(&router, voice_deafen(&alice, bob_id, true)).await;
    assert_eq!(status, StatusCode::OK, "server deafen: {body}");
    assert_eq!(body["deafened"], json!(true));
    assert_eq!(body["deafened_by"], alice_id);
    let (status, _) = call(&router, voice_deafen(&bob, bob_id, false)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, body) = call(&router, voice_deafen(&alice, bob_id, false)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["deafened"], json!(false));

    // Guild unmute restores writes in all text channels.
    let (status, _) = call(
        &router,
        bearer(
            "DELETE",
            format!("/v1/guilds/{guild_id}/members/{bob_id}/mute"),
            &alice,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = send_message(&router, &bob, chat_id, "free", &targets, "ZnJlZQ==").await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = send_message(&router, &bob, later_chat, "free2", &targets, "ZnJlZTI=").await;
    assert_eq!(status, StatusCode::OK);
}

async fn add_guild_member(
    router: &axum::Router,
    token: &str,
    guild_id: i64,
    user_id: i64,
) -> StatusCode {
    call(
        router,
        json_request(
            "POST",
            &format!("/v1/guilds/{guild_id}/members"),
            Some(token),
            json!({"user_id": user_id}),
        ),
    )
    .await
    .0
}

async fn kick_guild_member(
    router: &axum::Router,
    token: &str,
    guild_id: i64,
    user_id: i64,
) -> StatusCode {
    call(
        router,
        json_request(
            "POST",
            &format!("/v1/guilds/{guild_id}/members/{user_id}/kick"),
            Some(token),
            Value::Null,
        ),
    )
    .await
    .0
}

async fn ban_guild_member(
    router: &axum::Router,
    token: &str,
    guild_id: i64,
    user_id: i64,
    expires_at: Value,
) -> StatusCode {
    call(
        router,
        json_request(
            "POST",
            &format!("/v1/guilds/{guild_id}/bans"),
            Some(token),
            json!({"user_id": user_id, "expires_at": expires_at, "reason": "testing"}),
        ),
    )
    .await
    .0
}

async fn unban_guild_member(
    router: &axum::Router,
    token: &str,
    guild_id: i64,
    user_id: i64,
) -> StatusCode {
    call(
        router,
        bearer(
            "DELETE",
            format!("/v1/guilds/{guild_id}/bans/{user_id}"),
            token,
        ),
    )
    .await
    .0
}

#[tokio::test]
async fn guild_kick_and_ban_block_reentry() {
    let (router, _dir) = test_app().await;
    let (alice, alice_id) = register(&router, "alice").await;
    let (bob, bob_id) = register(&router, "bob").await;
    let (carol, carol_id) = register(&router, "carol").await;
    let (_dave, dave_id) = register(&router, "dave").await;

    let guild_id = create_guild(&router, &alice, "Mods").await;
    assert_eq!(
        add_guild_member(&router, &alice, guild_id, bob_id).await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        add_guild_member(&router, &alice, guild_id, carol_id).await,
        StatusCode::NO_CONTENT
    );

    // Kick removes the member but does not ban: they can be re-added.
    assert_eq!(
        kick_guild_member(&router, &alice, guild_id, bob_id).await,
        StatusCode::NO_CONTENT
    );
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
    assert_eq!(
        add_guild_member(&router, &alice, guild_id, bob_id).await,
        StatusCode::NO_CONTENT
    );

    // Members cannot ban or list bans.
    assert_eq!(
        ban_guild_member(&router, &carol, guild_id, alice_id, Value::Null).await,
        StatusCode::FORBIDDEN
    );
    let (status, _) = call(
        &router,
        json_request(
            "GET",
            &format!("/v1/guilds/{guild_id}/bans"),
            Some(&carol),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Indefinite ban removes the member and blocks re-entry.
    assert_eq!(
        ban_guild_member(&router, &alice, guild_id, bob_id, Value::Null).await,
        StatusCode::NO_CONTENT
    );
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
    assert_eq!(
        add_guild_member(&router, &alice, guild_id, bob_id).await,
        StatusCode::FORBIDDEN
    );

    let (status, bans) = call(
        &router,
        json_request(
            "GET",
            &format!("/v1/guilds/{guild_id}/bans"),
            Some(&alice),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let ban = bans
        .as_array()
        .unwrap()
        .iter()
        .find(|ban| ban["user_id"] == bob_id)
        .unwrap();
    assert_eq!(ban["reason"], "testing");
    assert_eq!(ban["banned_by"], alice_id);
    assert_eq!(ban["expires_at"], Value::Null);

    // Unban permits re-entry.
    assert_eq!(
        unban_guild_member(&router, &alice, guild_id, bob_id).await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        add_guild_member(&router, &alice, guild_id, bob_id).await,
        StatusCode::NO_CONTENT
    );

    // A finite ban expires on its own.
    let short = now_ms() + 150;
    assert_eq!(
        ban_guild_member(&router, &alice, guild_id, carol_id, json!(short)).await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        add_guild_member(&router, &alice, guild_id, carol_id).await,
        StatusCode::FORBIDDEN
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        add_guild_member(&router, &alice, guild_id, carol_id).await,
        StatusCode::NO_CONTENT
    );

    // Admins cannot ban/kick admins; the owner can.
    for id in [bob_id, carol_id] {
        let (status, _) = call(
            &router,
            json_request(
                "PUT",
                &format!("/v1/guilds/{guild_id}/members/{id}/role"),
                Some(&alice),
                json!({"role": "admin"}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }
    assert_eq!(
        ban_guild_member(&router, &bob, guild_id, carol_id, Value::Null).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        kick_guild_member(&router, &carol, guild_id, bob_id).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        ban_guild_member(&router, &alice, guild_id, carol_id, Value::Null).await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        unban_guild_member(&router, &alice, guild_id, carol_id).await,
        StatusCode::NO_CONTENT
    );

    // Banning a non-member is allowed and blocks their first join.
    assert_eq!(
        ban_guild_member(&router, &alice, guild_id, dave_id, Value::Null).await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        add_guild_member(&router, &alice, guild_id, dave_id).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        unban_guild_member(&router, &alice, guild_id, dave_id).await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        add_guild_member(&router, &alice, guild_id, dave_id).await,
        StatusCode::NO_CONTENT
    );

    // The owner cannot be banned, and nobody can ban themselves.
    assert_eq!(
        ban_guild_member(&router, &alice, guild_id, alice_id, Value::Null).await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        ban_guild_member(&router, &bob, guild_id, alice_id, Value::Null).await,
        StatusCode::FORBIDDEN
    );
}
