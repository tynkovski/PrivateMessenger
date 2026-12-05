//! Runs only when `TEST_DATABASE_URL` points at a PostgreSQL server.
//! CI provides one; locally the test is a no-op.

use messenger_store::Store;
use std::time::{SystemTime, UNIX_EPOCH};

#[tokio::test]
async fn postgres_round_trip() {
    let Ok(url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("TEST_DATABASE_URL is not set; skipping PostgreSQL test");
        return;
    };
    let store = Store::connect(&url, 4).await.expect("connect to Postgres");
    store.migrate().await.expect("run migrations");

    let suffix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let username = format!("pg_{suffix}");
    let user_id = store
        .create_user(&username, &username, "hash", "PG User", false)
        .await
        .expect("create user");
    assert!(user_id > 0);

    let chat_id = store
        .create_chat("group", "Postgres chat", user_id, &[])
        .await
        .expect("create chat");
    let outcome = store
        .insert_message(
            chat_id,
            user_id,
            Some("pg-client-id"),
            "Y2lwaGVy",
            "text",
            None,
            None,
            messenger_domain::now_ms(),
        )
        .await
        .expect("insert message");
    assert!(outcome.created);

    let page = store
        .messages_page(chat_id, 10, None, None, None)
        .await
        .expect("list messages");
    assert_eq!(page.len(), 1);
    assert_eq!(page[0].ciphertext, "Y2lwaGVy");

    store.soft_delete_user(user_id).await.expect("soft delete");
}
