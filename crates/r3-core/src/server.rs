use std::{collections::HashMap, path::PathBuf, sync::Arc, time::SystemTime};

use axum::{
    extract::{Path as AxPath, Query, Request, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use serde::{Deserialize, Serialize};
use tower::ServiceExt;
use tower_http::services::ServeFile;
use uuid::Uuid;

use crate::{
    safe_path::{self, PathError},
    share::{Share, ShareInfo},
};

#[derive(Clone, Default)]
pub struct AppState {
    shares: Arc<HashMap<Uuid, Share>>,
}

impl AppState {
    pub fn new(shares: Vec<Share>) -> Self {
        Self {
            shares: Arc::new(shares.into_iter().map(|s| (s.id, s)).collect()),
        }
    }
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/shares", get(list_shares))
        .route("/api/shares/{id}/list", get(list_dir))
        .route("/api/shares/{id}/file/{*path}", get(get_file))
        .with_state(state)
}

pub async fn serve(listener: tokio::net::TcpListener, state: AppState) -> std::io::Result<()> {
    axum::serve(listener, router(state)).await
}

// ---------- errors ----------

#[derive(Debug)]
pub enum ApiError {
    NotFound,
    BadRequest,
    Internal,
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (code, msg) = match self {
            ApiError::NotFound => (StatusCode::NOT_FOUND, "not found"),
            ApiError::BadRequest => (StatusCode::BAD_REQUEST, "bad request"),
            ApiError::Internal => (StatusCode::INTERNAL_SERVER_ERROR, "internal error"),
        };
        (code, Json(serde_json::json!({ "error": msg }))).into_response()
    }
}

impl From<PathError> for ApiError {
    fn from(e: PathError) -> Self {
        match e {
            PathError::Invalid => ApiError::BadRequest,
            // Escaping the root looks identical to "missing" so clients
            // can't probe what exists outside the share.
            PathError::NotFound | PathError::OutsideRoot => ApiError::NotFound,
        }
    }
}

// ---------- handlers ----------

async fn list_shares(State(st): State<AppState>) -> Json<Vec<ShareInfo>> {
    let mut out: Vec<ShareInfo> = st
        .shares
        .values()
        .map(|s| ShareInfo { id: s.id, name: s.name.clone() })
        .collect();
    out.sort_by_key(|s| s.name.to_lowercase());
    Json(out)
}

#[derive(Deserialize)]
struct ListQuery {
    #[serde(default)]
    path: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Entry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    /// Seconds since the Unix epoch.
    pub modified: Option<u64>,
}

async fn list_dir(
    State(st): State<AppState>,
    AxPath(id): AxPath<Uuid>,
    Query(q): Query<ListQuery>,
) -> Result<Json<Vec<Entry>>, ApiError> {
    let share = st.shares.get(&id).ok_or(ApiError::NotFound)?.clone();
    let entries = tokio::task::spawn_blocking(move || read_entries(&share, &q.path))
        .await
        .map_err(|_| ApiError::Internal)??;
    Ok(Json(entries))
}

fn read_entries(share: &Share, rel: &str) -> Result<Vec<Entry>, ApiError> {
    let dir = safe_path::resolve(share.root(), rel)?;
    if !dir.is_dir() {
        return Err(ApiError::BadRequest);
    }

    let mut out = Vec::new();
    for item in std::fs::read_dir(&dir).map_err(|_| ApiError::Internal)? {
        let Ok(item) = item else { continue };
        // Hide links that point outside the share.
        let Ok(real) = std::fs::canonicalize(item.path()) else { continue };
        if !real.starts_with(share.root()) {
            continue;
        }
        let Ok(meta) = std::fs::metadata(&real) else { continue };
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
            .map(|d| d.as_secs());
        out.push(Entry {
            name: item.file_name().to_string_lossy().into_owned(),
            is_dir: meta.is_dir(),
            size: if meta.is_dir() { 0 } else { meta.len() },
            modified,
        });
    }

    // Folders first, then case-insensitive by name.
    out.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(out)
}

async fn get_file(
    State(st): State<AppState>,
    AxPath((id, rel)): AxPath<(Uuid, String)>,
    req: Request,
) -> Result<Response, ApiError> {
    let share = st.shares.get(&id).ok_or(ApiError::NotFound)?.clone();
    let path = tokio::task::spawn_blocking(move || -> Result<PathBuf, ApiError> {
        let p = safe_path::resolve(share.root(), &rel)?;
        if p.is_file() {
            Ok(p)
        } else {
            Err(ApiError::NotFound)
        }
    })
    .await
    .map_err(|_| ApiError::Internal)??;

    // ServeFile handles Range (seeking/resume), ETag and Content-Type.
    let res = ServeFile::new(path)
        .oneshot(req)
        .await
        .map_err(|_| ApiError::Internal)?;
    Ok(res.into_response())
}
