//! Batch rendering of messages with attachments and reactions.

use crate::convert::{grouped_reactions, message_dto};
use crate::error::Result;
use crate::state::AppState;
use messenger_api::{FileDto, MessageDto};
use messenger_domain::MessageStatus;
use messenger_store::{MessageRow, ReactionRow, ReceiptCounts};
use std::collections::HashMap;

/// Turns aggregate receipt counts into the sender-visible status. An empty
/// summary (no recipients) is already `sent`.
pub fn status_from_counts(counts: Option<&ReceiptCounts>) -> MessageStatus {
    let Some(counts) = counts else {
        return MessageStatus::Sent;
    };
    if counts.recipients > 0 && counts.read >= counts.recipients {
        MessageStatus::Read
    } else if counts.recipients > 0 && counts.delivered >= counts.recipients {
        MessageStatus::Delivered
    } else {
        MessageStatus::Sent
    }
}

/// Loads attachments and reactions for a batch of messages and maps rows to DTOs.
///
/// `device_pk` selects the caller's ciphertext: every message stores one
/// envelope per recipient device. `viewer_user_id` decides which messages get
/// an aggregate `status` (only the ones the viewer sent).
pub async fn render_messages(
    state: &AppState,
    rows: Vec<MessageRow>,
    device_pk: i64,
    viewer_user_id: i64,
) -> Result<Vec<MessageDto>> {
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<i64> = rows.iter().map(|row| row.id).collect();

    // Per-device ciphertexts live in `message_envelopes`; the message row
    // carries no ciphertext of its own.
    let envelopes = state.store.envelope_ciphertexts(device_pk, &ids).await?;
    let sender_devices = state.store.sender_device_ids(&ids).await?;

    let attachments = state.store.attachments_for_messages(&ids).await?;
    let reactions = state.store.reactions_for_messages(&ids).await?;
    let replies = state.store.replies_for_messages(&ids).await?;
    let comment_counts = state.store.comment_counts_for_posts(&ids).await?;
    let status_ids: Vec<i64> = rows
        .iter()
        .filter(|row| row.sender_id == viewer_user_id && !row.is_deleted())
        .map(|row| row.id)
        .collect();
    let receipt_counts = state.store.receipt_counts(&status_ids).await?;

    let mut files_by_message: HashMap<i64, Vec<FileDto>> = HashMap::new();
    for attachment in attachments {
        files_by_message
            .entry(attachment.message_id)
            .or_default()
            .push(FileDto {
                id: attachment.file_id,
                kind: attachment.kind,
                content_type: attachment.content_type,
                size: attachment.size,
                original_name: attachment.original_name,
                url: format!("/v1/files/{}", attachment.file_id),
                created_at: attachment.created_at,
            });
    }

    let mut reactions_by_message: HashMap<i64, Vec<ReactionRow>> = HashMap::new();
    for reaction in reactions {
        reactions_by_message
            .entry(reaction.message_id)
            .or_default()
            .push(reaction);
    }

    let mut replies_by_message: HashMap<i64, Vec<i64>> = HashMap::new();
    for reply in replies {
        replies_by_message
            .entry(reply.message_id)
            .or_default()
            .push(reply.reply_to_message_id);
    }

    Ok(rows
        .into_iter()
        .map(|row| {
            let ciphertext = envelopes
                .get(&row.id)
                .map(String::as_str)
                .unwrap_or_default();
            // Tombstones carry no decryptable body, so do not expose which
            // device wrote them.
            let sender_device_id = if row.is_deleted() {
                None
            } else {
                sender_devices.get(&row.id).cloned()
            };
            let attachments = files_by_message.remove(&row.id).unwrap_or_default();
            let reactions =
                grouped_reactions(&reactions_by_message.remove(&row.id).unwrap_or_default());
            let reply_to_ids = replies_by_message.remove(&row.id).unwrap_or_default();
            let comment_count = comment_counts.get(&row.id).copied().unwrap_or(0);
            let status = if row.sender_id == viewer_user_id && !row.is_deleted() {
                Some(status_from_counts(receipt_counts.get(&row.id)))
            } else {
                None
            };
            message_dto(
                &row,
                sender_device_id,
                ciphertext,
                attachments,
                reactions,
                reply_to_ids,
                comment_count,
                status,
            )
        })
        .collect())
}

pub async fn render_message(
    state: &AppState,
    row: MessageRow,
    device_pk: i64,
    viewer_user_id: i64,
) -> Result<MessageDto> {
    let mut messages = render_messages(state, vec![row], device_pk, viewer_user_id).await?;
    Ok(messages.remove(0))
}

pub async fn render_last_message(
    state: &AppState,
    chat_id: i64,
    since: Option<i64>,
    device_pk: i64,
    viewer_user_id: i64,
) -> Result<Option<MessageDto>> {
    let rows = state
        .store
        .messages_page(chat_id, 1, None, None, since, device_pk)
        .await?;
    let mut messages = render_messages(state, rows, device_pk, viewer_user_id).await?;
    Ok(messages.pop())
}
