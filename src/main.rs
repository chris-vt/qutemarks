use askama::Template;
use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{Html, IntoResponse, Redirect},
    routing::{get, post},
    Json, Form, Router,
};
use serde::Deserialize;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

mod db;
mod settings;

#[derive(Template)]
#[template(path = "index.html")]
struct IndexTemplate {
    bookmarks: Vec<db::Bookmark>,
    has_untagged: bool,
    untagged_count: i64,
    normal_tags: Vec<db::TagCount>,
}

#[derive(Template)]
#[template(path = "edit.html")]
struct EditTemplate {
    bookmark: db::Bookmark,
}

#[derive(Deserialize)]
struct CreateBookmark {
    url: String,
    title: String,
    notes: Option<String>,
}

#[derive(Deserialize)]
struct EditBookmarkForm {
    title: String,
    tags: String,
    notes: String,
}

#[derive(Deserialize)]
struct BulkTagsRequest {
    bookmark_ids: Vec<i64>,
    tags: String,
}

#[derive(Deserialize)]
struct BulkDeleteRequest {
    bookmark_ids: Vec<i64>,
}

#[derive(Template)]
#[template(path = "start.html")]
struct StartTemplate {
    pins: Vec<db::PinnedUrl>,
}

#[derive(Deserialize)]
struct AddPinForm {
    url: String,
    title: String,
}

fn resolve_db_path() -> std::path::PathBuf {
    if let Ok(path) = std::env::var("QUTEMARKS_DB") {
        return std::path::PathBuf::from(path);
    }
    if let Ok(home) = std::env::var("HOME") {
        return std::path::PathBuf::from(home).join(".qutemarks").join("bookmarks.db");
    }
    std::path::PathBuf::from(".qutemarks").join("bookmarks.db")
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt::init();

    let db_path = resolve_db_path();
    if let Some(parent) = db_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let options = SqliteConnectOptions::new()
        .filename(&db_path)
        .create_if_missing(true);
    let pool = SqlitePoolOptions::new().connect_with(options).await?;

    db::init_db(&pool).await?;

    let app = Router::new()
        .route("/", get(index))
        .route("/api/bookmarks", post(create_bookmark))
        .route("/api/bookmarks/bulk-tags", post(bulk_update_tags))
        .route("/api/bookmarks/bulk-delete", post(bulk_delete_bookmarks))
        .route("/edit/{id}", get(edit_page))
        .route("/edit/{id}", post(update_bookmark))
        .route("/delete/{id}", post(delete_bookmark))
        .route("/start", get(start_page))
        .route("/start/add", post(add_pin))
        .route("/start/delete/{id}", post(delete_pin))
        .route("/settings", get(settings::settings_page))
        .route("/settings/export/csv", get(settings::export_csv))
        .route("/settings/export/html", get(settings::export_html))
        .route("/settings/backup", get(settings::backup_qutemarks))
        .route("/settings/restore", post(settings::restore_qutemarks))
        .route("/settings/import", post(settings::import_html))
        .route("/settings/delete-all", post(settings::delete_all))
        .with_state(pool);

    let port: u16 = std::env::var("QUTEMARKS_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(8338);

    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    tracing::info!("listening on {}", listener.local_addr().unwrap());
    axum::serve(listener, app).await?;

    Ok(())
}

async fn index(State(pool): State<sqlx::SqlitePool>) -> impl IntoResponse {
    let bookmarks = db::get_all_bookmarks(&pool).await.unwrap_or_default();
    let all_tags = db::get_all_tags_with_counts(&pool).await.unwrap_or_default();
    
    let untagged_count = all_tags.iter().find(|t| t.name == "untagged").map(|t| t.count).unwrap_or(0);
    let has_untagged = untagged_count > 0;
    let normal_tags = all_tags.into_iter().filter(|t| t.name != "untagged").collect();
    
    let template = IndexTemplate { bookmarks, has_untagged, untagged_count, normal_tags };
    match template.render() {
        Ok(html) => Html(html).into_response(),
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, format!("Template error: {}", err)).into_response(),
    }
}

async fn bulk_update_tags(
    State(pool): State<sqlx::SqlitePool>,
    Json(payload): Json<BulkTagsRequest>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let tags: Vec<String> = payload.tags
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    match db::bulk_update_tags(&pool, &payload.bookmark_ids, &tags).await {
        Ok(_) => Ok(StatusCode::OK),
        Err(e) => Err((StatusCode::INTERNAL_SERVER_ERROR, e.to_string())),
    }
}

async fn bulk_delete_bookmarks(
    State(pool): State<sqlx::SqlitePool>,
    Json(payload): Json<BulkDeleteRequest>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    match db::bulk_delete_bookmarks(&pool, &payload.bookmark_ids).await {
        Ok(_) => Ok(StatusCode::OK),
        Err(e) => Err((StatusCode::INTERNAL_SERVER_ERROR, e.to_string())),
    }
}

async fn create_bookmark(
    State(pool): State<sqlx::SqlitePool>,
    Json(payload): Json<CreateBookmark>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    match db::add_bookmark(&pool, &payload.url, &payload.title, payload.notes.as_deref()).await {
        Ok(_) => Ok(StatusCode::CREATED),
        Err(e) => Err((StatusCode::INTERNAL_SERVER_ERROR, e.to_string())),
    }
}

async fn edit_page(
    State(pool): State<sqlx::SqlitePool>,
    Path(id): Path<i64>,
) -> impl IntoResponse {
    if let Ok(Some(bookmark)) = db::get_bookmark(&pool, id).await {
        let template = EditTemplate { bookmark };
        match template.render() {
            Ok(html) => Html(html).into_response(),
            Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, format!("Template error: {}", err)).into_response(),
        }
    } else {
        (StatusCode::NOT_FOUND, "Bookmark not found").into_response()
    }
}

async fn update_bookmark(
    State(pool): State<sqlx::SqlitePool>,
    Path(id): Path<i64>,
    Form(form): Form<EditBookmarkForm>,
) -> impl IntoResponse {
    let tags: Vec<String> = form.tags.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
    let notes = if form.notes.trim().is_empty() { None } else { Some(form.notes.as_str()) };
    
    match db::update_bookmark(&pool, id, &form.title, notes, tags).await {
        Ok(_) => Redirect::to("/").into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

async fn delete_bookmark(
    State(pool): State<sqlx::SqlitePool>,
    Path(id): Path<i64>,
) -> impl IntoResponse {
    match db::delete_bookmark(&pool, id).await {
        Ok(_) => Redirect::to("/").into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

async fn start_page(State(pool): State<sqlx::SqlitePool>) -> impl IntoResponse {
    let pins = db::get_all_pins(&pool).await.unwrap_or_default();
    let template = StartTemplate { pins };
    match template.render() {
        Ok(html) => Html(html).into_response(),
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, format!("Template error: {}", err)).into_response(),
    }
}

async fn add_pin(
    State(pool): State<sqlx::SqlitePool>,
    Form(form): Form<AddPinForm>,
) -> impl IntoResponse {
    match db::add_pin(&pool, &form.url, &form.title).await {
        Ok(_) => Redirect::to("/start").into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

async fn delete_pin(
    State(pool): State<sqlx::SqlitePool>,
    Path(id): Path<i64>,
) -> impl IntoResponse {
    match db::delete_pin(&pool, id).await {
        Ok(_) => Redirect::to("/start").into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}
