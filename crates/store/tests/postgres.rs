//! Runs only when `TEST_DATABASE_URL` points at a PostgreSQL server.
//! CI provides one; locally the test is a no-op.

use messenger_store::{MessageEnvelopeRecord, NewMessageRecord, Store};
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
        .create_chat("group", "Postgres chat", user_id, &[], None, false)
        .await
        .expect("create chat");
    let device_pk = store
        .upsert_device(user_id, "pg-device", "PG device")
        .await
        .expect("create device");
    let messages = vec![NewMessageRecord {
        sender_device_pk: device_pk,
        client_id: Some("pg-client-id".to_string()),
        content_type: "text".to_string(),
        sender_key_id: None,
        reply_to_ids: vec![],
        comment_on: None,
        attachment_ids: vec![],
        envelopes: vec![MessageEnvelopeRecord {
            recipient_user_id: user_id,
            recipient_device_pk: device_pk,
            ciphertext: "Y2lwaGVy".to_string(),
        }],
    }];
    let outcomes = store
        .insert_messages_batch(chat_id, user_id, messenger_domain::now_ms(), &messages)
        .await
        .expect("insert message");
    assert!(outcomes[0].created);

    let page = store
        .messages_page(chat_id, 10, None, None, None, device_pk)
        .await
        .expect("list messages");
    assert_eq!(page.len(), 1);
    let ciphertexts = store
        .envelope_ciphertexts(device_pk, &[page[0].id])
        .await
        .expect("envelope ciphertexts");
    assert_eq!(
        ciphertexts.get(&page[0].id).map(String::as_str),
        Some("Y2lwaGVy")
    );

    store.soft_delete_user(user_id).await.expect("soft delete");
}
