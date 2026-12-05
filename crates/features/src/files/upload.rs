//! Attachment upload: streamed to a temp file with a hard size limit.
//!
//! The bytes land in a `.tmp-*` file first. Membership, quota and metadata are
//! validated **before** the temp file is renamed to its final name, so a failed
//! upload never leaves a file behind.

use crate::auth::Auth;
use crate::convert::file_dto;
use crate::error::{AppError, Result};
use crate::state::AppState;
use axum::Json;
use axum::extract::{Multipart, State};
use messenger_api::FileDto;
use std::time::Duration;
use tokio::io::AsyncWriteExt;

/// Longest `original_name` we keep (characters).
const MAX_ORIGINAL_NAME_CHARS: usize = 255;
/// Longest accepted `content_type`.
const MAX_CONTENT_TYPE_LEN: usize = 255;

fn sanitize_original_name(raw: &str) -> String {
    let cleaned: String = raw.chars().filter(|c| !c.is_control()).collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "file".to_string()
    } else {
        trimmed.chars().take(MAX_ORIGINAL_NAME_CHARS).collect()
    }
}

fn sanitize_content_type(raw: &str) -> String {
    let trimmed = raw.trim();
    let valid = !trimmed.is_empty()
        && trimmed.len() <= MAX_CONTENT_TYPE_LEN
        && trimmed
            .chars()
            .all(|c| c.is_ascii_graphic() && c != '"' && c != '\\');
    if valid {
        trimmed.to_string()
    } else {
        "application/octet-stream".to_string()
    }
}

pub(super) async fn upload(
    State(state): State<AppState>,
    auth: Auth,
    mut multipart: Multipart,
) -> Result<Json<FileDto>> {
    state.check_rate(
        &format!("upload:{}", auth.user.id),
        state.settings.rate_upload_per_hour,
        Duration::from_secs(3600),
    )?;

    let quota = state.settings.max_storage_bytes_per_user;
    let used = state.store.total_storage_bytes(auth.user.id).await?;
    if quota > 0 && used >= quota {
        return Err(AppError::Conflict(
            "storage quota exceeded; delete some files first".to_string(),
        ));
    }

    let mut chat_id: Option<i64> = None;
    let mut saved: Option<(String, String, String, i64, std::path::PathBuf)> = None;

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|error| AppError::BadRequest(format!("invalid multipart body: {error}")))?
    {
        let field_name = field.name().unwrap_or_default().to_string();
        if field_name == "chat_id" {
            let text = field
                .text()
                .await
                .map_err(|error| AppError::BadRequest(format!("invalid chat_id field: {error}")))?;
            chat_id = text.trim().parse::<i64>().ok();
            continue;
        }
        if field_name != "file" {
            continue;
        }
        if saved.is_some() {
            return Err(AppError::BadRequest(
                "only one file per upload request is allowed".to_string(),
            ));
        }

        let original_name = sanitize_original_name(field.file_name().unwrap_or("file"));
        let content_type = sanitize_content_type(
            &field
                .content_type()
                .map(|value| value.to_string())
                .unwrap_or_else(|| "application/octet-stream".to_string()),
        );
        let storage_name = uuid::Uuid::new_v4().to_string();
        let tmp_path = state
            .settings
            .upload_dir
            .join(format!(".tmp-{storage_name}"));

        let mut file = tokio::fs::File::create(&tmp_path)
            .await
            .map_err(|error| AppError::internal(format!("cannot create upload file: {error}")))?;
        let mut size: i64 = 0;
        let mut content_field = field;
        loop {
            match content_field.chunk().await {
                Ok(Some(chunk)) => {
                    size += chunk.len() as i64;
                    if size > state.settings.max_upload_bytes {
                        drop(file);
                        let _ = tokio::fs::remove_file(&tmp_path).await;
                        return Err(AppError::PayloadTooLarge(format!(
                            "file exceeds the limit of {} bytes",
                            state.settings.max_upload_bytes
                        )));
                    }
                    file.write_all(&chunk).await.map_err(|error| {
                        AppError::internal(format!("upload write failed: {error}"))
                    })?;
                }
                Ok(None) => break,
                Err(error) => {
                    drop(file);
                    let _ = tokio::fs::remove_file(&tmp_path).await;
                    return Err(AppError::BadRequest(format!(
                        "invalid multipart chunk: {error}"
                    )));
                }
            }
        }
        file.flush()
            .await
            .map_err(|error| AppError::internal(format!("upload flush failed: {error}")))?;
        drop(file);

        if size == 0 {
            let _ = tokio::fs::remove_file(&tmp_path).await;
            return Err(AppError::BadRequest("file is empty".to_string()));
        }
        saved = Some((storage_name, original_name, content_type, size, tmp_path));
    }

    let (storage_name, original_name, content_type, size, tmp_path) = saved
        .ok_or_else(|| AppError::BadRequest("multipart field 'file' is required".to_string()))?;

    // Authorise *before* the temp file becomes a real attachment.
    if let Some(chat_id) = chat_id
        && let Err(error) = crate::chats::require_member(&state, chat_id, auth.user.id).await
    {
        let _ = tokio::fs::remove_file(&tmp_path).await;
        return Err(error);
    }

    // Enforce the per-user storage quota.
    if quota > 0 && used + size > quota {
        let _ = tokio::fs::remove_file(&tmp_path).await;
        return Err(AppError::Conflict(
            "storage quota exceeded; delete some files first".to_string(),
        ));
    }

    let final_path = state.settings.upload_dir.join(&storage_name);
    if let Err(error) = tokio::fs::rename(&tmp_path, &final_path).await {
        let _ = tokio::fs::remove_file(&tmp_path).await;
        return Err(AppError::internal(format!(
            "cannot finalise upload: {error}"
        )));
    }

    let file_id = match state
        .store
        .insert_file(
            auth.user.id,
            "attachment",
            &storage_name,
            &original_name,
            &content_type,
            size,
            chat_id,
        )
        .await
    {
        Ok(id) => id,
        Err(error) => {
            // Do not leave an orphan on disk if the row could not be written.
            let _ = tokio::fs::remove_file(&final_path).await;
            return Err(error.into());
        }
    };
    let row = state
        .store
        .file_by_id(file_id)
        .await?
        .ok_or_else(|| AppError::internal("file vanished right after creation"))?;
    Ok(Json(file_dto(&row)))
}
