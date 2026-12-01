use crate::Shared;
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::get,
};
use serde_json::json;

const PRIVACY_PATH: &str = "/legal/privacy";
const TERMS_PATH: &str = "/legal/terms";

pub fn router() -> Router<Shared> {
    Router::new()
        .route("/json/legals_version.json", get(legals_version))
        .route("/json/agegate.json", get(agegate))
        .route("/json/{file}", get(legals))
        .route("/images/information/{file}", get(banner))
        .route("/information/index.html", get(information))
        .route(
            PRIVACY_PATH,
            get(|| async { example_page("Privacy policy") }),
        )
        .route(TERMS_PATH, get(|| async { example_page("Terms of use") }))
}

async fn legals_version(State(app): State<Shared>) -> impl IntoResponse {
    let seed = app.seed();
    Json(
        seed.bootstrap
            .web
            .get("/json/legals_version.json")
            .cloned()
            .unwrap_or_else(|| json!({"L": 1, "C": 4})),
    )
}

async fn agegate(State(app): State<Shared>) -> Response {
    let seed = app.seed();
    if let Some(value) = seed.bootstrap.web.get("/json/agegate.json") {
        return Json(value).into_response();
    }
    (
        [(header::CONTENT_TYPE, "application/json")],
        include_str!("../web/agegate.json"),
    )
        .into_response()
}

async fn legals(State(app): State<Shared>, Path(file): Path<String>) -> Response {
    let region = file
        .strip_prefix("legals_")
        .and_then(|name| name.strip_suffix(".json"));
    if !region.is_some_and(|code| code.len() == 2 && code.bytes().all(|c| c.is_ascii_lowercase())) {
        return (StatusCode::NOT_FOUND, Json(json!({"error": "not found"}))).into_response();
    }

    let host = &app.config.game.api_domain;
    Json(json!({
        "PP": format!("https://{host}{PRIVACY_PATH}"),
        "TOU": format!("https://{host}{TERMS_PATH}"),
    }))
    .into_response()
}

fn example_page(title: &str) -> Html<String> {
    Html(format!(
        "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\">\
         <title>{title}</title><h1>{title}</h1>\
         <p>This is an example page for a private sekai-redux test server.</p></html>"
    ))
}

async fn banner(State(app): State<Shared>, Path(file): Path<String>) -> Response {
    let Some(name) = file.strip_suffix(".png") else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !crate::store::bundle_path(name) || name.contains('/') {
        return StatusCode::NOT_FOUND.into_response();
    }
    let local = app
        .data()
        .join("web")
        .join("images")
        .join("information")
        .join(&file);
    if let Ok(bytes) = tokio::fs::read(&local).await {
        return ([(header::CONTENT_TYPE, "image/png")], bytes).into_response();
    }
    let information = app
        .public_content
        .lock()
        .await
        .informations(app.seed().informations());
    let official = crate::public_content::captured_banner(name)
        || crate::progression::rows(&information).any(|row| row["bannerAssetbundleName"] == name);
    if !official {
        return StatusCode::NOT_FOUND.into_response();
    }
    let mut url =
        url::Url::parse("https://n-production-web.sekai-en.com/images/information/").unwrap();
    url.path_segments_mut().unwrap().pop_if_empty().push(&file);
    let Ok(mut upstream) = app
        .client
        .get(url)
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
    else {
        return StatusCode::BAD_GATEWAY.into_response();
    };
    if upstream.status() == StatusCode::NOT_FOUND || upstream.status() == StatusCode::FORBIDDEN {
        return StatusCode::NOT_FOUND.into_response();
    }
    if !upstream.status().is_success()
        || upstream
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|h| h.to_str().ok())
            != Some("image/png")
    {
        return StatusCode::BAD_GATEWAY.into_response();
    }
    let mut bytes = Vec::new();
    loop {
        match upstream.chunk().await {
            Ok(Some(chunk)) if chunk.len() <= 8 * 1024 * 1024 - bytes.len() => {
                bytes.extend_from_slice(&chunk)
            }
            Ok(None) => break,
            _ => return StatusCode::BAD_GATEWAY.into_response(),
        }
    }
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return StatusCode::BAD_GATEWAY.into_response();
    }
    let cache = bytes.clone();
    let _ = tokio::task::spawn_blocking(move || crate::store::write(&local, &cache)).await;
    ([(header::CONTENT_TYPE, "image/png")], bytes).into_response()
}

#[derive(serde::Deserialize)]
struct Information {
    id: Option<String>,
}

async fn information(State(app): State<Shared>, Query(query): Query<Information>) -> Response {
    let id = query.id.as_deref().filter(|id| crate::store::segment(id));
    let path = id.map(|id| format!("information/index.html?id={id}"));
    let seed = app.seed();
    let rows = app
        .public_content
        .lock()
        .await
        .informations(seed.informations());
    let title = path.as_deref().and_then(|path| {
        crate::progression::rows(&rows)
            .find(|entry| entry["path"] == path)
            .and_then(|entry| entry["title"].as_str())
            .or_else(|| seed.notice_title(path))
    });
    if let Some(title) = title {
        let title = title
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        example_page(&title).into_response()
    } else {
        StatusCode::NOT_FOUND.into_response()
    }
}
