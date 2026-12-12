//! Catalog explorer web UI (port of `explorer/app.py`, FastAPI -> axum).
//!
//! Differences from the original: user-supplied text is HTML-escaped (the Python
//! interpolated it raw, an XSS hole), and an unparsable `limit` yields HTTP 422 with a
//! FastAPI-shaped `{"detail": ...}` body.

use crate::database::{CourseDatabase, jstr};
use axum::{
    Router,
    extract::{Query, State},
    http::{StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Clone)]
struct AppState {
    db_path: Arc<String>,
}

#[derive(Deserialize, Default)]
struct SearchParams {
    q: Option<String>,
    university: Option<String>,
    limit: Option<String>,
}

pub fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#x27;")
}

fn json_response(v: &Value) -> Response {
    (
        [(header::CONTENT_TYPE, "application/json")],
        serde_json::to_string(v).unwrap(),
    )
        .into_response()
}

fn error(status: StatusCode, msg: impl ToString) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "application/json")],
        json!({"detail": msg.to_string()}).to_string(),
    )
        .into_response()
}

fn parse_limit(p: &SearchParams) -> Result<i64, Response> {
    match p.limit.as_deref() {
        None => Ok(25),
        Some(s) => s.trim().parse::<i64>().map_err(|_| {
            error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Input should be a valid integer, unable to parse string as an integer",
            )
        }),
    }
}

async fn home(State(st): State<AppState>) -> Response {
    let stats = match CourseDatabase::open(&*st.db_path).and_then(|db| db.get_statistics()) {
        Ok(s) => s,
        Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    let unis: BTreeMap<String, i64> = stats["by_university"]
        .as_object()
        .map(|m| {
            m.iter()
                .map(|(k, v)| (k.clone(), v.as_i64().unwrap_or(0)))
                .collect()
        })
        .unwrap_or_default();
    let rows: String = unis
        .iter()
        .map(|(u, n)| format!("<tr><td>{}</td><td>{n}</td></tr>", esc(u)))
        .collect();
    Html(format!(
        r#"<!doctype html>
<html><head><title>Course Crusader</title>
<style>body{{font-family:system-ui;margin:2rem}} table{{border-collapse:collapse}}
td,th{{border:1px solid #ccc;padding:.4rem .8rem}}</style></head>
<body>
<h1>Course Crusader</h1>
<p>Total courses: <b>{}</b></p>
<form action="/search" method="get">
  <input name="q" placeholder="search…" size="40"/>
  <button type="submit">Search</button>
</form>
<h2>Universities</h2>
<table><tr><th>University</th><th>Courses</th></tr>{rows}</table>
</body></html>"#,
        stats["total_courses"]
    ))
    .into_response()
}

async fn search_page(State(st): State<AppState>, Query(p): Query<SearchParams>) -> Response {
    let limit = match parse_limit(&p) {
        Ok(l) => l,
        Err(r) => return r,
    };
    let q = p.q.clone().unwrap_or_default();
    let result = match CourseDatabase::open(&*st.db_path)
        .and_then(|db| db.search_courses(&q, p.university.as_deref(), limit, 0))
    {
        Ok(r) => r,
        Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    let items: String = result
        .rows
        .iter()
        .map(|r| {
            format!(
                "<li><b>{} {}</b> — {}</li>",
                esc(&jstr(r, "university")),
                esc(&jstr(r, "course_id")),
                esc(&jstr(r, "title"))
            )
        })
        .collect();
    let items = if items.is_empty() {
        "<li>none</li>".to_string()
    } else {
        items
    };
    Html(format!(
        r#"<!doctype html>
<html><head><title>Search</title></head><body style="font-family:system-ui;margin:2rem">
<p><a href="/">← home</a></p>
<h1>Results for {}</h1>
<p>{} hits (engine={})</p>
<ul>{items}</ul>
</body></html>"#,
        esc(&q),
        result.total,
        result.engine
    ))
    .into_response()
}

async fn api_stats(State(st): State<AppState>) -> Response {
    match CourseDatabase::open(&*st.db_path).and_then(|db| db.get_statistics()) {
        Ok(s) => json_response(&s),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

async fn api_search(State(st): State<AppState>, Query(p): Query<SearchParams>) -> Response {
    let limit = match parse_limit(&p) {
        Ok(l) => l,
        Err(r) => return r,
    };
    let q = p.q.clone().unwrap_or_default();
    match CourseDatabase::open(&*st.db_path)
        .and_then(|db| db.search_courses(&q, p.university.as_deref(), limit, 0))
    {
        Ok(r) => json_response(&r.to_value()),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

pub fn create_app(db_path: &str) -> Router {
    Router::new()
        .route("/", get(home))
        .route("/search", get(search_page))
        .route("/api/stats", get(api_stats))
        .route("/api/search", get(api_search))
        .with_state(AppState {
            db_path: Arc::new(db_path.to_string()),
        })
}

/// Serve the explorer until Ctrl-C.
pub fn serve(db_path: &str, host: &str, port: u16) -> anyhow::Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    rt.block_on(async {
        let listener = tokio::net::TcpListener::bind((host, port)).await?;
        axum::serve(listener, create_app(db_path))
            .with_graceful_shutdown(async {
                let _ = tokio::signal::ctrl_c().await;
            })
            .await?;
        Ok(())
    })
}
