//! File uploads/downloads and the avatar gallery.
//!
//! Attachments are opaque bytes; access control is by chat membership.
//! Avatars are normalised to 512×512 JPEG.

pub(crate) mod avatars;
mod upload;

use crate::auth::Auth;
use crate::error::{AppError, Result};
use crate::state::AppState;
use axum::Router;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::HeaderValue;
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_TYPE};
use axum::response::Response;
use axum::routing::{delete, get, post, put};
use messenger_store::FileRow;
use tokio_util::io::ReaderStream;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/files", post(upload::upload))
        .route("/v1/files/{id}", get(download))
        .route(
            "/v1/users/me/avatars",
            get(avatars::list_avatars).post(avatars::upload_avatar),
        )
        .route("/v1/users/{id}/avatars", get(avatars::list_user_avatars))
        .route("/v1/users/me/avatars/{id}", delete(avatars::delete_avatar))
        .route("/v1/users/me/avatar", put(avatars::set_avatar))
        .route("/v1/users/{id}/avatar", get(avatars::serve_avatar))
}

async fn can_access(state: &AppState, auth: &Auth, file: &FileRow) -> Result<bool> {
    if file.owner_id == auth.user.id {
        return Ok(true);
    }
    match file.kind.as_str() {
        "avatar" => {
            if state
                .store
                .is_blocked_either(auth.user.id, file.owner_id)
                .await?
            {
                return Ok(false);
            }
            let owner = state.store.user_by_id(file.owner_id).await?;
            Ok(owner
                .map(|user| !user.is_deleted() && user.privacy().avatar)
                .unwrap_or(false))
        }
        _ => match file.chat_id {
            Some(chat_id) => Ok(state.store.member(chat_id, auth.user.id).await?.is_some()),
            None => Ok(false),
        },
    }
}

async fn download(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
) -> Result<Response> {
    let file = state
        .store
        .file_by_id(id)
        .await?
        .ok_or_else(|| AppError::NotFound("file not found".to_string()))?;
    if !can_access(&state, &auth, &file).await? {
        return Err(AppError::NotFound("file not found".to_string()));
    }
    stream_file(&state, &file).await
}

pub(super) async fn stream_file(state: &AppState, file: &FileRow) -> Result<Response> {
    let path = state.settings.upload_dir.join(&file.storage_name);
    let metadata = tokio::fs::metadata(&path)
        .await
        .map_err(|_| AppError::NotFound("file not found".to_string()))?;
    let handle = tokio::fs::File::open(&path)
        .await
        .map_err(|_| AppError::NotFound("file not found".to_string()))?;
    let stream = ReaderStream::new(handle);
    let mut response = Response::new(Body::from_stream(stream));
    let headers = response.headers_mut();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_str(&file.content_type)
            .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
    );
    headers.insert(CONTENT_LENGTH, HeaderValue::from(metadata.len()));
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        "cache-control",
        HeaderValue::from_static("private, max-age=0"),
    );
    if file.kind == "attachment" {
        let safe_name = file.original_name.replace(['"', '\r', '\n'], "_");
        if let Ok(value) = HeaderValue::from_str(&format!("attachment; filename=\"{safe_name}\"")) {
            headers.insert(CONTENT_DISPOSITION, value);
        }
    }
    Ok(response)
}
