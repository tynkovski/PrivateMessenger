//! Avatar gallery: upload, select, list, delete and serve.

use super::stream_file;
use crate::auth::Auth;
use crate::convert::{file_dto, me_dto};
use crate::error::{AppError, Result};
use crate::state::AppState;
use axum::Json;
use axum::extract::{Multipart, Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use messenger_api::{FileDto, MeDto, SetAvatarRequest};
use messenger_domain::MAX_AVATARS_PER_USER;
use std::time::Duration;

pub(super) async fn serve_avatar(
    State(state): State<AppState>,
    auth: Auth,
    Path(user_id): Path<i64>,
) -> Result<Response> {
    let user = state
        .store
        .user_by_id(user_id)
        .await?
        .filter(|user| !user.is_deleted())
        .ok_or_else(|| AppError::NotFound("avatar not found".to_string()))?;
    if user.id != auth.user.id {
        let blocked = state.store.is_blocked_either(auth.user.id, user.id).await?;
        if blocked || !user.privacy().avatar {
            return Err(AppError::NotFound("avatar not found".to_string()));
        }
    }
    let file_id = user
        .avatar_id
        .ok_or_else(|| AppError::NotFound("avatar not found".to_string()))?;
    let file = state
        .store
        .file_by_id(file_id)
        .await?
        .ok_or_else(|| AppError::NotFound("avatar not found".to_string()))?;
    stream_file(&state, &file).await
}

pub(super) async fn upload_avatar(
    State(state): State<AppState>,
    auth: Auth,
    multipart: Multipart,
) -> Result<Json<FileDto>> {
    if state.store.count_avatars(auth.user.id).await? >= MAX_AVATARS_PER_USER {
        return Err(AppError::Conflict(format!(
            "avatar gallery is full ({MAX_AVATARS_PER_USER} avatars)"
        )));
    }

    let file_id = store_avatar_upload(&state, auth.user.id, "avatar", None, multipart).await?;
    let row = state
        .store
        .file_by_id(file_id)
        .await?
        .ok_or_else(|| AppError::internal("avatar vanished right after creation"))?;
    Ok(Json(file_dto(&row)))
}

/// Reads a single `file` field, normalises it to a 512×512 JPEG and stores it as
/// a new avatar file. The caller owns the `kind` and the optional chat binding:
/// the personal gallery uses `avatar`, group and channel photos use
/// `chat_avatar` so they never show up among the user's own portraits.
pub(crate) async fn store_avatar_upload(
    state: &AppState,
    owner_id: i64,
    kind: &str,
    chat_id: Option<i64>,
    mut multipart: Multipart,
) -> Result<i64> {
    // Rate limits are scoped by kind so the personal gallery (`avatar`) and
    // group/channel photos (`chat_avatar`) have independent hourly budgets.
    state.check_rate(
        &format!("{kind}:{owner_id}"),
        state.settings.rate_avatar_per_hour,
        Duration::from_secs(3600),
    )?;

    let mut bytes: Option<Vec<u8>> = None;
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|error| AppError::BadRequest(format!("invalid multipart body: {error}")))?
    {
        if field.name() != Some("file") {
            continue;
        }
        if bytes.is_some() {
            return Err(AppError::BadRequest(
                "only one file per upload request is allowed".to_string(),
            ));
        }
        let mut data = Vec::new();
        let mut content_field = field;
        loop {
            match content_field.chunk().await {
                Ok(Some(chunk)) => {
                    data.extend_from_slice(&chunk);
                    if data.len() > state.settings.max_avatar_bytes {
                        return Err(AppError::PayloadTooLarge(format!(
                            "avatar exceeds the limit of {} bytes",
                            state.settings.max_avatar_bytes
                        )));
                    }
                }
                Ok(None) => break,
                Err(error) => {
                    return Err(AppError::BadRequest(format!(
                        "invalid multipart chunk: {error}"
                    )));
                }
            }
        }
        bytes = Some(data);
    }

    let bytes = bytes
        .ok_or_else(|| AppError::BadRequest("multipart field 'file' is required".to_string()))?;
    if bytes.is_empty() {
        return Err(AppError::BadRequest("file is empty".to_string()));
    }

    let jpeg = tokio::task::spawn_blocking(move || process_avatar(&bytes))
        .await
        .map_err(|error| AppError::internal(format!("avatar task failed: {error}")))??;
    let storage_name = format!("{}.jpg", uuid::Uuid::new_v4());
    let path = state.settings.upload_dir.join(&storage_name);
    tokio::fs::write(&path, &jpeg)
        .await
        .map_err(|error| AppError::internal(format!("cannot store avatar: {error}")))?;
    let size = jpeg.len() as i64;
    let file_id = state
        .store
        .insert_file(
            owner_id,
            kind,
            &storage_name,
            "avatar.jpg",
            "image/jpeg",
            size,
            chat_id,
        )
        .await?;
    Ok(file_id)
}

fn process_avatar(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| AppError::BadRequest("unsupported image format".to_string()))?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8_192);
    limits.max_image_height = Some(8_192);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let image = reader
        .decode()
        .map_err(|_| AppError::BadRequest("unsupported or too large image".to_string()))?;
    let resized = image.resize_to_fill(512, 512, image::imageops::FilterType::Lanczos3);
    let mut output = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut output, 85);
    encoder
        .encode_image(&resized)
        .map_err(|error| AppError::internal(format!("jpeg encoding failed: {error}")))?;
    Ok(output)
}

pub(super) async fn list_avatars(
    State(state): State<AppState>,
    auth: Auth,
) -> Result<Json<Vec<FileDto>>> {
    list_gallery(&state, &auth, auth.user.id).await
}

/// Lists another user's avatar gallery. Access follows the target's
/// `privacy.avatar` flag; a missing, deleted or hidden gallery is reported as
/// not found so the response does not reveal whether the user exists.
pub(super) async fn list_user_avatars(
    State(state): State<AppState>,
    auth: Auth,
    Path(user_id): Path<i64>,
) -> Result<Json<Vec<FileDto>>> {
    list_gallery(&state, &auth, user_id).await
}

async fn list_gallery(state: &AppState, auth: &Auth, user_id: i64) -> Result<Json<Vec<FileDto>>> {
    if user_id != auth.user.id {
        if state.store.is_blocked_either(auth.user.id, user_id).await? {
            return Err(AppError::NotFound("avatars not found".to_string()));
        }
        let user = state
            .store
            .user_by_id(user_id)
            .await?
            .filter(|user| !user.is_deleted())
            .ok_or_else(|| AppError::NotFound("avatars not found".to_string()))?;
        if !user.privacy().avatar {
            return Err(AppError::NotFound("avatars not found".to_string()));
        }
    }
    let files = state.store.list_avatars(user_id).await?;
    Ok(Json(files.iter().map(file_dto).collect()))
}

pub(super) async fn delete_avatar(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
) -> Result<StatusCode> {
    let file = state
        .store
        .file_by_id(id)
        .await?
        .filter(|file| file.owner_id == auth.user.id)
        .ok_or_else(|| AppError::NotFound("avatar not found".to_string()))?;
    if file.kind != "avatar" {
        return Err(AppError::BadRequest("not an avatar".to_string()));
    }
    // Detach the file from any user or chat that still points at it so no
    // dangling avatar references remain.
    state.store.clear_avatar_references(id).await?;
    state.store.delete_file(id, auth.user.id).await?;
    let _ = tokio::fs::remove_file(state.settings.upload_dir.join(&file.storage_name)).await;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn set_avatar(
    State(state): State<AppState>,
    auth: Auth,
    Json(request): Json<SetAvatarRequest>,
) -> Result<Json<MeDto>> {
    match request.file_id {
        None => state.store.set_avatar(auth.user.id, None).await?,
        Some(file_id) => {
            let file = state
                .store
                .file_by_id(file_id)
                .await?
                .ok_or_else(|| AppError::NotFound("avatar not found".to_string()))?;
            if file.owner_id != auth.user.id || file.kind != "avatar" {
                return Err(AppError::Forbidden(
                    "you can only use your own avatars".to_string(),
                ));
            }
            state.store.set_avatar(auth.user.id, Some(file_id)).await?;
        }
    }
    let user = state
        .store
        .user_by_id(auth.user.id)
        .await?
        .ok_or_else(|| AppError::NotFound("user not found".to_string()))?;
    Ok(Json(me_dto(&user, &auth.device_external_id, true)))
}
