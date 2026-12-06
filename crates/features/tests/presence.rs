use messenger_domain::ChatRole;
use messenger_features::{AppState, Settings, presence};
use messenger_realtime::Outgoing;
use messenger_store::Store;
use serde_json::{Value, json};
use tokio::sync::mpsc;

async fn test_state() -> (AppState, tempfile::TempDir) {
    let directory = tempfile::tempdir().unwrap();
    let settings = Settings {
        secret_key: "test-secret".to_string(),
        database_url: "sqlite::memory:".to_string(),
        upload_dir: directory.path().join("uploads"),
        cert_dir: directory.path().join("certs"),
        ..Settings::default()
    };
    let store = Store::connect(&settings.database_url, 1).await.unwrap();
    store.migrate().await.unwrap();
    (AppState::new(store, settings), directory)
}

async fn user(state: &AppState, name: &str) -> i64 {
    state
        .store
        .create_user(name, name, "hash", name, false)
        .await
        .unwrap()
}

/// Registers a fake connection for `user_id` and returns its receiver.
fn connect(state: &AppState, user_id: i64) -> mpsc::Receiver<Outgoing> {
    let (tx, rx) = mpsc::channel(8);
    state.hub.register(user_id, 1, 0, tx).unwrap();
    rx
}

fn next_json(rx: &mut mpsc::Receiver<Outgoing>) -> Option<Value> {
    match rx.try_recv().ok()? {
        Outgoing::Json(value) => Some(value),
        Outgoing::Close { .. } => None,
    }
}

#[tokio::test]
async fn announces_transitions_to_shared_chat_members_only() {
    let (state, _dir) = test_state().await;
    let alice = user(&state, "alice").await;
    let bob = user(&state, "bob").await;
    let carol = user(&state, "carol").await;
    state
        .store
        .create_chat("direct", "dm", alice, &[bob], None, false)
        .await
        .unwrap();

    let mut bob_rx = connect(&state, bob);
    let mut carol_rx = connect(&state, carol);

    presence::announce(&state, alice, true).await;
    assert_eq!(
        next_json(&mut bob_rx),
        Some(json!({"type": "presence.updated", "user_id": alice, "online": true}))
    );
    // Carol shares nothing with Alice, so she must not learn about her state.
    assert_eq!(next_json(&mut carol_rx), None);

    presence::announce(&state, alice, false).await;
    assert_eq!(
        next_json(&mut bob_rx),
        Some(json!({"type": "presence.updated", "user_id": alice, "online": false}))
    );
    assert_eq!(next_json(&mut carol_rx), None);
}

#[tokio::test]
async fn announces_to_shared_guild_members() {
    let (state, _dir) = test_state().await;
    let alice = user(&state, "alice").await;
    let bob = user(&state, "bob").await;
    let guild = state.store.create_guild("team", alice).await.unwrap();
    state
        .store
        .add_guild_member(guild, bob, ChatRole::Member)
        .await
        .unwrap();

    let mut bob_rx = connect(&state, bob);

    presence::announce(&state, alice, true).await;
    assert_eq!(
        next_json(&mut bob_rx),
        Some(json!({"type": "presence.updated", "user_id": alice, "online": true}))
    );
}

#[tokio::test]
async fn presence_privacy_off_suppresses_announcements() {
    let (state, _dir) = test_state().await;
    let alice = user(&state, "alice").await;
    let bob = user(&state, "bob").await;
    state
        .store
        .create_chat("direct", "dm", alice, &[bob], None, false)
        .await
        .unwrap();
    state
        .store
        .update_privacy(alice, None, None, Some(false), None, None, None)
        .await
        .unwrap();

    let mut bob_rx = connect(&state, bob);

    presence::announce(&state, alice, true).await;
    assert_eq!(next_json(&mut bob_rx), None);
}
