//! Batch rendering of messages with attachments and reactions.

use crate::convert::{grouped_reactions, message_dto};
use crate::error::Result;
use crate::state::AppState;
use messenger_api::{FileDto, MessageDto};
use messenger_store::{MessageRow, ReactionRow};
use std::collections::HashMap;

/// Loads attachments and reactions for a batch of messages and maps rows to DTOs.
pub async fn render_messages(state: &AppState, rows: Vec<MessageRow>) -> Result<Vec<MessageDto>> {
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<i64> = rows.iter().map(|row| row.id).collect();
    let attachments = state.store.attachments_for_messages(&ids).await?;
    let reactions = state.store.reactions_for_messages(&ids).await?;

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
            });
    }

    let mut reactions_by_message: HashMap<i64, Vec<ReactionRow>> = HashMap::new();
    for reaction in reactions {
        reactions_by_message
            .entry(reaction.message_id)
            .or_default()
            .push(reaction);
    }

    Ok(rows
        .into_iter()
        .map(|row| {
            let attachments = files_by_message.remove(&row.id).unwrap_or_default();
            let reactions =
                grouped_reactions(&reactions_by_message.remove(&row.id).unwrap_or_default());
            message_dto(&row, attachments, reactions)
        })
        .collect())
}

pub async fn render_message(state: &AppState, row: MessageRow) -> Result<MessageDto> {
    let mut messages = render_messages(state, vec![row]).await?;
    Ok(messages.remove(0))
}

pub async fn render_last_message(
    state: &AppState,
    chat_id: i64,
    since: Option<i64>,
) -> Result<Option<MessageDto>> {
    let rows = state
        .store
        .messages_page(chat_id, 1, None, None, since)
        .await?;
    let mut messages = render_messages(state, rows).await?;
    Ok(messages.pop())
}
