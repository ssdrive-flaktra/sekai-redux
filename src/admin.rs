use crate::{
    Indexed, PublishedAssets, Shared, Versions, assets, card_portraits, client_data, master, music,
    store, tips,
};
use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
    body::{Body, to_bytes},
    extract::{DefaultBodyLimit, Path as Route, Query, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post, put},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    path::Path,
    sync::Arc,
    time::Duration,
};
use subtle::ConstantTimeEq;
use tokio::sync::Mutex;
use tower_http::services::ServeFile;

pub type References = BTreeMap<String, BTreeSet<String>>;
type Reply = Result<Json<Value>, Error>;

struct Error(StatusCode, anyhow::Error);

impl From<anyhow::Error> for Error {
    fn from(error: anyhow::Error) -> Self {
        Self(StatusCode::BAD_REQUEST, error)
    }
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error":format!("{:#}", self.1)}))).into_response()
    }
}

pub fn token_hash(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

async fn authorized(State(app): State<Shared>, request: Request, next: Next) -> Response {
    let token = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|header| header.to_str().ok())
        .and_then(|header| header.strip_prefix("Bearer "));
    if !token.is_some_and(|token| bool::from(token_hash(token).ct_eq(&app.token))) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error":"Admin token required"})),
        )
            .into_response();
    }
    next.run(request).await
}

async fn headers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(
        "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' blob:; connect-src 'self'; form-action 'none'; base-uri 'none'; frame-ancestors 'none'"
    ));
    response
}

pub fn router(app: Shared) -> Router<Shared> {
    let api = Router::new()
        .route("/overview", get(overview))
        .route("/dashboard", get(crate::dashboard::admin_snapshot))
        .route(
            "/dashboard/cards/{card}/{style}",
            get(crate::dashboard::admin_image),
        )
        .route("/versions", post(bump_versions))
        .route("/client-data", get(client_data_overview))
        .route(
            "/client-data/{section}",
            get(client_data_rows).patch(edit_client_data),
        )
        .route("/client-data/import/{kind}", put(import_client_data))
        .route("/client-data/export/{kind}", get(export_client_data))
        .route("/collectibles/gachas/{id}/metadata", get(gacha_metadata_status).post(gacha_metadata_register))
        .route("/master/tables", get(tables))
        .route(
            "/master/table/{split}/{table}",
            get(rows)
                .post(add_record)
                .put(edit)
                .patch(edit_fields)
                .delete(delete_record),
        )
        .route("/master/table/{split}/{table}/record/{target}", get(record))
        .route("/master/music", get(song_templates).post(add_song))
        .route(
            "/music-import",
            get(song_import_status)
                .post(song_import_create)
                .delete(song_import_discard),
        )
        .route("/music-import/{id}/source/{kind}", put(song_import_upload))
        .route("/music-import/{id}/start", post(song_import_start))
        .route("/units", get(unit_profiles))
        .route("/units/{unit}/assets", get(unit_assets))
        .route("/characters", get(characters))
        .route("/characters/{id}", get(character))
        .route("/characters/{id}/repair", post(repair_character))
        .route("/characters/{id}/voice", put(edit_character_voice))
        .route(
            "/collectibles/{kind}",
            get(collectible_list).post(create_collectible),
        )
        .route(
            "/collectibles/{kind}/{id}",
            get(collectible).put(edit_collectible),
        )
        .route("/music", get(music_list))
        .route("/music/{id}", get(music_details))
        .route("/music/{id}/{section}", put(music_edit))
        .route("/tips", get(tip_settings).put(edit_tips))
        .route(
            "/public-content",
            get(public_content).put(edit_public_content),
        )
        .route("/players", get(players))
        .route("/players/{id}", get(player).patch(edit_player))
        .route(
            "/players/{id}/cards",
            get(player_cards).patch(edit_player_cards),
        )
        .route("/players/{id}/music-gift", post(gift_music))
        .route("/assets/{platform}", get(list_bundles))
        .route(
            "/assets/{platform}/index",
            put(import_index).post(pull_index),
        )
        .route("/assets/{platform}/fetch", post(fetch_bundles))
        .route(
            "/assets/{platform}/bulk",
            get(bulk_status).post(start_bulk).delete(stop_bulk),
        )
        .route("/assets/{platform}/upload", put(upload))
        .route(
            "/assets/{platform}/card-portraits",
            get(scan_card_portraits).post(regenerate_card_portraits),
        )
        .route(
            "/assets/{platform}/card-portraits/{asset}",
            put(upload_card_portrait).delete(remove_card_portrait),
        )
        .route("/assets/{platform}/object/{*name}", get(download_bundle))
        .layer(DefaultBodyLimit::max(1024 * 1024))
        .route_layer(middleware::from_fn_with_state(app, authorized));
    Router::new()
        .route(
            "/admin",
            get(|| async { Html(include_str!("../web/index.html")) }),
        )
        .route(
            "/admin/",
            get(|| async { Html(include_str!("../web/index.html")) }),
        )
        .route(
            "/admin/app.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../web/app.js"),
                )
            }),
        )
        .route(
            "/admin/collectibles.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../web/collectibles.js"),
                )
            }),
        )
        .route(
            "/admin/style.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    include_str!("../web/style.css"),
                )
            }),
        )
        .route(
            "/admin/music.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../web/music.js"),
                )
            }),
        )
        .route(
            "/admin/units.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../web/units.js"),
                )
            }),
        )
        .route(
            "/admin/characters.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../web/characters.js"),
                )
            }),
        )
        .nest("/admin/api", api)
        .layer(middleware::from_fn(headers))
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .context("storage worker stopped")?
}

async fn client_data_overview(State(app): State<Shared>) -> Reply {
    Ok(Json(app.client_data().overview()))
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ClientDataQuery {
    query: String,
    offset: usize,
}

async fn client_data_rows(
    State(app): State<Shared>,
    Route(section): Route<client_data::Section>,
    Query(query): Query<ClientDataQuery>,
) -> Reply {
    Ok(Json(app.client_data().rows(
        section,
        &query.query,
        query.offset,
    )))
}

async fn modify_client_data(
    app: Shared,
    change: impl FnOnce(&client_data::Snapshot, &Path) -> Result<client_data::Snapshot> + Send + 'static,
) -> Reply {
    Ok(Json(
        commit(async move {
            let _guard = app.mutations.lock().await;
            let current = app.client_data();
            let directory = app.data().to_owned();
            let next = blocking(move || change(&current, &directory)).await?;
            let overview = next.overview();
            *app.client_data.write().unwrap() = Arc::new(next);
            Ok(overview)
        })
        .await?,
    ))
}

async fn edit_client_data(
    State(app): State<Shared>,
    Route(section): Route<client_data::Section>,
    Json(edit): Json<client_data::Edit>,
) -> Reply {
    modify_client_data(app, move |current, directory| {
        current.edit(directory, section, edit)
    })
    .await
}

async fn import_client_data(
    State(app): State<Shared>,
    Route(kind): Route<client_data::Kind>,
    request: Request,
) -> Reply {
    let revision = request
        .headers()
        .get(header::IF_MATCH)
        .and_then(|value| value.to_str().ok())
        .context("client data revision required")?
        .trim_matches('"')
        .to_owned();
    let body = to_bytes(request.into_body(), client_data::UPLOAD_LIMIT)
        .await
        .context("could not read file or it exceeds 32 MiB")?;
    modify_client_data(app, move |current, directory| {
        let value = serde_json::from_slice(&body).context("upload a prepared JSON file")?;
        current.replace(directory, kind, value, &revision)
    })
    .await
}

async fn export_client_data(
    State(app): State<Shared>,
    Route(kind): Route<client_data::Kind>,
) -> Result<Response, Error> {
    let current = app.client_data();
    let bytes = blocking(move || current.export(kind)).await?;
    Ok((
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            ),
            (
                header::CONTENT_DISPOSITION,
                HeaderValue::from_str(&format!("attachment; filename=\"{}\"", kind.filename()))
                    .unwrap(),
            ),
        ],
        bytes,
    )
        .into_response())
}

async fn commit<T: Send + 'static>(
    work: impl Future<Output = Result<T>> + Send + 'static,
) -> Result<T> {
    tokio::spawn(work)
        .await
        .context("mutation worker stopped")?
}

async fn modify_master<T: Send + 'static>(
    app: Shared,
    action: impl FnOnce(&Path) -> Result<T> + Send + 'static,
) -> Result<T> {
    commit(async move {
        let _guard = app.mutations.lock().await;
        let mut refs = app.references.lock().await;
        let directory = app.master();
        let result = blocking(move || action(&directory)).await?;
        *refs = None;
        *app.catalog.lock().await = None;
        app.tips.lock().await.invalidate();
        Ok(result)
    })
    .await
}

async fn overview(State(app): State<Shared>) -> Reply {
    let master = app.master();
    let files = blocking(move || master::files(&master)).await?;
    let versions = app.versions().await;
    let mut platforms = BTreeMap::new();
    for platform in ["ios", "android"] {
        let count = app
            .index(platform)
            .await
            .map(|index| index.catalog.bundles.len());
        let upstream = app.config.upstream.get(platform);
        platforms.insert(
            platform,
            json!({"indexed":count, "can_pull":upstream.is_some_and(|u| u.index_url.is_some()),
            "can_fetch":upstream.is_some_and(|u| u.bundle_base_url.is_some())}),
        );
    }
    Ok(Json(
        json!({"master_files":files,"data_version":versions.data_version,"asset_version":versions.asset_version,"platforms":platforms}),
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum VersionTarget {
    Data,
    Asset,
}

#[derive(Deserialize)]
struct VersionBump {
    target: VersionTarget,
    expected: Versions,
}

pub(crate) fn increment_version(value: &str) -> Result<String> {
    let (prefix, last) = value
        .rsplit_once('.')
        .context("expected a dotted numeric version")?;
    let next = last
        .parse::<u64>()
        .ok()
        .and_then(|n| n.checked_add(1))
        .context("expected a numeric last component with room to increment")?;
    ensure!(
        prefix
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|c| c.is_ascii_digit())),
        "expected a dotted numeric version"
    );
    let version = format!("{prefix}.{next:0width$}", width = last.len());
    ensure!(store::segment(&version), "incremented version is too long");
    Ok(version)
}

async fn bump_versions(State(app): State<Shared>, Json(input): Json<VersionBump>) -> Reply {
    let versions = commit(async move {
        let _guard = app.mutations.lock().await;
        let (mut versions, mut indexes) = {
            let current = app.published.read().await;
            ensure!(
                current.versions == input.expected,
                "versions changed. Reload and try again"
            );
            (current.versions.clone(), current.indexes.clone())
        };
        let directory = app.data().to_owned();
        let next = blocking(move || {
            match input.target {
                VersionTarget::Data => {
                    versions.data_version = increment_version(&versions.data_version)?
                }
                VersionTarget::Asset => {
                    versions.asset_version = increment_version(&versions.asset_version)?;
                    for index in indexes.values_mut() {
                        *index = Arc::new(Indexed::new(
                            index.catalog.clone(),
                            &versions.asset_version,
                        )?);
                    }
                }
            }
            store::write(
                &directory.join(Versions::FILE),
                &serde_json::to_vec(&versions)?,
            )?;
            Ok(PublishedAssets { versions, indexes })
        })
        .await?;
        let result = serde_json::to_value(&next.versions)?;
        *app.published.write().await = next;
        Ok(result)
    })
    .await?;
    Ok(Json(versions))
}

async fn tables(State(app): State<Shared>) -> Reply {
    let directory = app.master();
    let tables = blocking(move || master::tables(&directory)).await?;
    Ok(Json(json!(tables)))
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Page {
    q: String,
    offset: usize,
    limit: Option<usize>,
    source: Option<String>,
}

impl Page {
    fn limit(&self) -> usize {
        self.limit.unwrap_or(30).clamp(1, 100)
    }
}

async fn rows(
    State(app): State<Shared>,
    Route((split, table)): Route<(String, String)>,
    Query(page): Query<Page>,
) -> Reply {
    let directory = app.master();
    Ok(Json(
        blocking(move || {
            master::page(
                &directory,
                &split,
                &table,
                &page.q,
                page.offset,
                page.limit(),
            )
        })
        .await?,
    ))
}

async fn edit(
    State(app): State<Shared>,
    Route((split, table)): Route<(String, String)>,
    Json(edit): Json<master::Edit>,
) -> Reply {
    modify_master(app, move |directory| {
        master::edit(directory, &split, &table, edit)
    })
    .await?;
    Ok(Json(json!({"saved": true})))
}

async fn add_record(
    State(app): State<Shared>,
    Route((split, table)): Route<(String, String)>,
    Json(edit): Json<master::NewRecord>,
) -> Reply {
    let record = modify_master(app, move |directory| {
        master::add_record(directory, &split, &table, edit)
    })
    .await?;
    Ok(Json(record))
}

async fn delete_record(
    State(app): State<Shared>,
    Route((split, table)): Route<(String, String)>,
    Json(edit): Json<master::DeleteRecord>,
) -> Reply {
    modify_master(app, move |directory| {
        master::delete_record(directory, &split, &table, edit)
    })
    .await?;
    Ok(Json(json!({"deleted":true})))
}

#[derive(Deserialize)]
struct RecordTemplate {
    template: Option<usize>,
}

async fn record(
    State(app): State<Shared>,
    Route((split, table, target)): Route<(String, String, String)>,
    Query(query): Query<RecordTemplate>,
) -> Reply {
    let directory = app.master();
    if target == "new" {
        return Ok(Json(
            blocking(move || master::new_record(&directory, &split, &table, query.template))
                .await?,
        ));
    }
    let row = if target == "value" {
        None
    } else {
        Some(target.parse::<usize>().context("invalid row number")?)
    };
    Ok(Json(
        blocking(move || master::record(&directory, &split, &table, row)).await?,
    ))
}

async fn edit_fields(
    State(app): State<Shared>,
    Route((split, table)): Route<(String, String)>,
    Json(edit): Json<master::FieldEdit>,
) -> Reply {
    modify_master(app, move |directory| {
        master::edit_fields(directory, &split, &table, edit)
    })
    .await?;
    Ok(Json(json!({"saved":true})))
}

async fn add_song(State(app): State<Shared>, Json(song): Json<master::Song>) -> Reply {
    let result = modify_master(app, move |directory| master::add_song(directory, song)).await?;
    Ok(Json(result))
}

async fn song_import_status(State(app): State<Shared>) -> Reply {
    Ok(Json(crate::song_import::status(&app).await))
}

async fn song_import_create(
    State(app): State<Shared>,
    Json(input): Json<crate::song_import::Input>,
) -> Reply {
    Ok(Json(
        json!({"job":crate::song_import::create(&app,input).await?}),
    ))
}

async fn song_import_discard(State(app): State<Shared>) -> Reply {
    crate::song_import::discard(&app).await?;
    Ok(Json(json!({"discarded":true})))
}

async fn song_import_upload(
    State(app): State<Shared>,
    Route((id, kind)): Route<(String, String)>,
    headers: HeaderMap,
    body: Body,
) -> Reply {
    Ok(Json(
        json!({"job":crate::song_import::upload(&app,&id,&kind,headers,body).await?}),
    ))
}

async fn song_import_start(State(app): State<Shared>, Route(id): Route<String>) -> Reply {
    Ok(Json(
        json!({"job":crate::song_import::start(app,id).await?}),
    ))
}

async fn song_templates(State(app): State<Shared>) -> Reply {
    let directory = app.master();
    Ok(Json(blocking(move || master::templates(&directory)).await?))
}

async fn unit_profiles(State(app): State<Shared>) -> Reply {
    let directory = app.master();
    Ok(Json(
        blocking(move || crate::units::profiles(&directory)).await?,
    ))
}

async fn characters(State(app): State<Shared>) -> Reply {
    let _guard = app.mutations.lock().await;
    let directory = app.master();
    Ok(Json(
        blocking(move || crate::characters::list(&directory)).await?,
    ))
}

async fn character(
    State(app): State<Shared>,
    Route(id): Route<u64>,
    Query(query): Query<PlatformQuery>,
) -> Reply {
    store::validate_platform(&query.platform)?;
    let _guard = app.mutations.lock().await;
    let directory = app.master();
    let index = app.index(&query.platform).await;
    Ok(Json(
        blocking(move || {
            crate::characters::detail(&directory, id, index.as_ref().map(|index| &*index.catalog))
        })
        .await?,
    ))
}

#[derive(Deserialize)]
struct CharacterRepair {
    revision: String,
}

async fn repair_character(
    State(app): State<Shared>,
    Route(id): Route<u64>,
    Json(request): Json<CharacterRepair>,
) -> Reply {
    Ok(Json(
        modify_master(app, move |directory| {
            crate::characters::repair(directory, id, &request.revision)
        })
        .await?,
    ))
}

async fn edit_character_voice(
    State(app): State<Shared>,
    Route(id): Route<u64>,
    Json(request): Json<crate::characters::VoiceEdit>,
) -> Reply {
    Ok(Json(
        modify_master(app, move |directory| {
            crate::characters::edit_voice(directory, id, request)
        })
        .await?,
    ))
}

async fn unit_assets(
    State(app): State<Shared>,
    Route(unit): Route<String>,
    Query(query): Query<PlatformQuery>,
) -> Reply {
    let platform = query.platform;
    store::validate_platform(&platform)?;
    let index = app.index(&platform).await;
    let data = app.data().to_owned();
    Ok(Json(
        blocking(move || {
            crate::units::bundle_slots(
                &data,
                &platform,
                &unit,
                index.as_ref().map(|index| &*index.catalog),
            )
        })
        .await?,
    ))
}

async fn collectible_list(
    State(app): State<Shared>,
    Route(kind): Route<String>,
    Query(page): Query<Page>,
) -> Reply {
    let catalog = crate::account::catalog(&app).await.map_err(player_error)?;
    Ok(Json(crate::collectibles::list(
        &catalog,
        &kind,
        &page.q,
        page.offset,
    )?))
}

#[derive(Deserialize)]
struct CollectibleQuery {
    platform: String,
    template: Option<u64>,
}

async fn collectible(
    State(app): State<Shared>,
    Route((kind, id)): Route<(String, u64)>,
    Query(query): Query<CollectibleQuery>,
) -> Reply {
    store::validate_platform(&query.platform)?;
    let index = app.index(&query.platform).await;
    let data = app.data().to_owned();
    Ok(Json(
        blocking(move || {
            crate::collectibles::inspect(
                &data,
                &kind,
                id,
                &query.platform,
                index.as_ref().map(|index| &*index.catalog),
                query.template,
            )
        })
        .await?,
    ))
}

async fn create_collectible(
    State(app): State<Shared>,
    Route(kind): Route<String>,
    Json(request): Json<Value>,
) -> Reply {
    use crate::collectibles;
    let id = match kind.as_str() {
        "cards" => {
            let edit = serde_json::from_value(request).context("invalid new card")?;
            modify_master(app, move |directory| {
                collectibles::add_card(directory, edit)
            })
            .await?
        }
        "gachas" => {
            let edit = serde_json::from_value(request).context("invalid new gacha")?;
            return Ok(Json(commit(crate::gacha_metadata::create(app, edit)).await?));
        }
        _ => return Err(anyhow::anyhow!("unknown master editor").into()),
    };
    Ok(Json(json!({"id":id})))
}

async fn edit_collectible(
    State(app): State<Shared>,
    Route((kind, id)): Route<(String, u64)>,
    Json(request): Json<Value>,
) -> Reply {
    use crate::collectibles;
    match kind.as_str() {
        "cards" => {
            let edit = serde_json::from_value(request).context("invalid card fields")?;
            modify_master(app, move |directory| {
                collectibles::edit_card(directory, id, edit)
            })
            .await?;
        }
        "gachas" => {
            let edit = serde_json::from_value(request).context("invalid gacha fields")?;
            let catalog = crate::account::catalog(&app).await.map_err(player_error)?;
            modify_master(app, move |directory| {
                collectibles::edit_banner(directory, &catalog, id, edit)
            })
            .await?;
        }
        _ => return Err(anyhow::anyhow!("unknown master editor").into()),
    }
    Ok(Json(json!({"id":id})))
}

async fn music_list(State(app): State<Shared>) -> Reply {
    let directory = app.master();
    Ok(Json(blocking(move || music::list(&directory)).await?))
}

#[derive(Deserialize)]
struct PlatformQuery {
    platform: String,
}

async fn music_details(
    State(app): State<Shared>,
    Route(id): Route<u64>,
    Query(query): Query<PlatformQuery>,
) -> Reply {
    store::validate_platform(&query.platform)?;
    let index = app.index(&query.platform).await;
    Ok(Json(
        blocking(move || {
            music::inspect(
                app.data(),
                &query.platform,
                index.as_deref().map(|index| &*index.catalog),
                id,
            )
        })
        .await?,
    ))
}

async fn music_edit(
    State(app): State<Shared>,
    Route((id, section)): Route<(u64, String)>,
    Json(edit): Json<music::Edit>,
) -> Reply {
    modify_master(app, move |directory| {
        music::edit(directory, id, &section, edit)
    })
    .await?;
    Ok(Json(json!({"saved":true})))
}

async fn public_content(State(app): State<Shared>) -> Reply {
    let settings = app.public_content.lock().await;
    Ok(Json(settings.inspect(
        app.config.game.diarkis_ticket_url.is_some(),
        &app.seed().informations(),
    )?))
}

async fn edit_public_content(
    State(app): State<Shared>,
    Json(edit): Json<crate::public_content::Edit>,
) -> Reply {
    Ok(Json(
        commit(async move {
            let _guard = app.mutations.lock().await;
            let directory = app.data().to_owned();
            let issuer = app.config.game.diarkis_ticket_url.is_some();
            let notices = app.seed().informations();
            let mut settings = app.public_content.lock().await;
            let next = settings.edit(&directory, edit)?;
            let response = next.inspect(issuer, &notices)?;
            *settings = next;
            Ok(response)
        })
        .await?,
    ))
}

async fn tip_settings(State(app): State<Shared>) -> Reply {
    Ok(Json(app.tips.lock().await.inspect()?))
}

async fn edit_tips(State(app): State<Shared>, Json(edit): Json<tips::Edit>) -> Reply {
    Ok(Json(
        commit(async move {
            let _guard = app.mutations.lock().await;
            let directory = app.data().to_owned();
            let mut tips = app.tips.clone().lock_owned().await;
            blocking(move || {
                let next = tips.edit(&directory, edit)?;
                let response = next.inspect()?;
                *tips = next;
                Ok(response)
            })
            .await
        })
        .await?,
    ))
}

async fn gift_music(
    State(app): State<Shared>,
    Route(id): Route<u64>,
    Json(input): Json<MusicGift>,
) -> Reply {
    let present = crate::account::gift_music(&app, id, input.music_id)
        .await
        .map_err(|error| {
            let (status, code) = error.status_and_code();
            Error(
                status,
                anyhow::anyhow!(match code {
                    "session_error" => "No local player with this ID",
                    "invalid_request" => "Music ID must identify a catalog song with a vocal",
                    "music_already_owned" => "This player already owns that song",
                    _ => "Could not queue the music gift",
                }),
            )
        })?;
    Ok(Json(json!({"presentId":present})))
}

#[derive(Deserialize)]
struct MusicGift {
    music_id: u64,
}

async fn players(State(app): State<Shared>, Query(page): Query<Page>) -> Reply {
    let value = blocking(move || {
        crate::account::list_players(
            &app,
            &page.q,
            page.source.as_deref(),
            page.offset,
            page.limit(),
        )
    })
    .await?;
    Ok(Json(value))
}

fn player_error(error: crate::account::GameError) -> Error {
    let (status, code) = error.status_and_code();
    let (status, message) = match code {
        "session_error" => (StatusCode::NOT_FOUND, "No local player with this ID"),
        "player_changed" => (
            status,
            "Player changed since you opened the editor. Reopen the player and retry.",
        ),
        "invalid_request" => (
            status,
            "Invalid name, currency amount, boost, or ban reason",
        ),
        "live_active" => (
            status,
            "Finish the player's active show before removing cards.",
        ),
        "deck_needs_replacement" => (
            status,
            "Grant an available card that can replace the equipped card before removing it.",
        ),
        _ => (status, "Could not update player data"),
    };
    Error(status, anyhow::anyhow!(message))
}

async fn player(State(app): State<Shared>, Route(id): Route<u64>) -> Reply {
    let value = tokio::task::spawn_blocking(move || crate::account::inspect_player(&app, id))
        .await
        .context("player worker stopped")?
        .map_err(player_error)?;
    Ok(Json(value))
}

async fn edit_player(
    State(app): State<Shared>,
    Route(id): Route<u64>,
    Json(input): Json<crate::account::AdminEdit>,
) -> Reply {
    Ok(Json(
        crate::account::edit_player(&app, id, input)
            .await
            .map_err(player_error)?,
    ))
}

async fn player_cards(
    State(app): State<Shared>,
    Route(id): Route<u64>,
    Query(page): Query<Page>,
) -> Reply {
    Ok(Json(
        crate::account::player_cards(
            &app,
            id,
            &page.q,
            page.source.as_deref(),
            page.offset,
            page.limit(),
        )
        .await
        .map_err(player_error)?,
    ))
}

async fn edit_player_cards(
    State(app): State<Shared>,
    Route(id): Route<u64>,
    Json(input): Json<crate::account::CardEdit>,
) -> Reply {
    Ok(Json(
        crate::account::edit_player_cards(&app, id, input)
            .await
            .map_err(|error| {
                let (status, code) = error.status_and_code();
                if code == "invalid_request" {
                    Error(status, anyhow::anyhow!("Invalid card grant or removal"))
                } else {
                    player_error(error)
                }
            })?,
    ))
}

async fn references(app: &Shared) -> Result<Arc<References>> {
    let mut refs = app.references.lock().await;
    if let Some(existing) = &*refs {
        return Ok(existing.clone());
    }
    let directory = app.master();
    let discovered = Arc::new(blocking(move || master::references(&directory)).await?);
    *refs = Some(discovered.clone());
    Ok(discovered)
}

async fn list_bundles(
    State(app): State<Shared>,
    Route(platform): Route<String>,
    Query(page): Query<Page>,
) -> Reply {
    store::validate_platform(&platform)?;
    let indexed = app
        .index(&platform)
        .await
        .context("import an index for this platform first")?;
    let master = if page.source.as_deref() == Some("master") {
        Some(references(&app).await?)
    } else {
        None
    };
    let query = page.q.to_ascii_lowercase();
    let mut rows = Vec::new();
    let mut count = 0usize;
    let master_count = master.as_ref().map(|refs| {
        indexed
            .catalog
            .bundles
            .keys()
            .filter(|name| refs.contains_key(*name))
            .count()
    });
    for (name, entry) in &indexed.catalog.bundles {
        if master.as_ref().is_some_and(|refs| !refs.contains_key(name))
            || (!query.is_empty() && !name.to_ascii_lowercase().contains(&query))
        {
            continue;
        }
        if count >= page.offset && rows.len() < page.limit() {
            let path = assets::object_path(app.data(), &platform, entry)?;
            rows.push(json!({"entry":entry,"cached":assets::is_cached(&path),
                "tables":master.as_ref().and_then(|refs| refs.get(name))}));
        }
        count += 1;
    }
    Ok(Json(
        json!({"rows":rows,"total":count,"master_count":master_count}),
    ))
}

#[derive(Deserialize)]
struct IndexOptions {
    #[serde(default)]
    replace: bool,
}

async fn save_index(app: Shared, platform: String, bytes: Vec<u8>, options: IndexOptions) -> Reply {
    let count = commit(async move {
        let _guard = app.mutations.lock().await;
        let published = app.versions().await;
        let worker = app.clone();
        let target = platform.clone();
        let index = blocking(move || {
            let index = assets::parse_import(
                worker.data(),
                &target,
                bytes,
                &worker.config.game.asset_version,
                options.replace,
            )?;
            let index = Indexed::new(index, &published.asset_version)?;
            assets::save(worker.data(), &target, &index.catalog)?;
            Ok(index)
        })
        .await?;
        let count = index.catalog.bundles.len();
        app.replace_index(platform, index).await;
        Ok(count)
    })
    .await?;
    Ok(Json(json!({"imported":count})))
}

async fn import_index(
    State(app): State<Shared>,
    Route(platform): Route<String>,
    Query(options): Query<IndexOptions>,
    body: Body,
) -> Reply {
    store::validate_platform(&platform)?;
    let bytes = to_bytes(body, assets::INDEX_LIMIT)
        .await
        .context("index exceeds 128 MiB or connection ended early")?;
    save_index(app, platform, bytes.to_vec(), options).await
}

async fn pull_index(
    State(app): State<Shared>,
    Route(platform): Route<String>,
    Query(options): Query<IndexOptions>,
) -> Reply {
    use crate::PrivateError;
    store::validate_platform(&platform)?;
    let upstream = app
        .config
        .upstream
        .get(&platform)
        .and_then(|u| u.index_url.as_ref())
        .context("configure index_url for this platform")?;
    let _permit = app
        .downloads
        .acquire()
        .await
        .context("download queue closed")?;
    let bytes = assets::upstream_index(&app.client, upstream)
        .await
        .map_err(PrivateError::without_upstream_url)?;
    drop(_permit);
    save_index(app, platform, bytes, options).await
}

#[derive(Deserialize)]
struct Fetch {
    names: Vec<String>,
    #[serde(default)]
    dependencies: bool,
}

async fn fetch_bundles(
    State(app): State<Shared>,
    Route(platform): Route<String>,
    Json(request): Json<Fetch>,
) -> Reply {
    store::validate_platform(&platform)?;
    let index = app
        .index(&platform)
        .await
        .context("import the platform index first")?;
    valid_selection(&index.catalog, &request.names)?;
    let names = if request.dependencies {
        index.catalog.closure(request.names)
    } else {
        request.names.into_iter().collect()
    };
    if names.len() > 100 {
        return Err(anyhow::anyhow!(
            "selection expands to {} bundles; maximum is 100 per request",
            names.len()
        )
        .into());
    }
    let mut results = Vec::new();
    let mut jobs = tokio::task::JoinSet::new();
    for name in names {
        jobs.spawn(fetch_one(
            app.clone(),
            index.clone(),
            platform.clone(),
            name,
        ));
    }
    while let Some(job) = jobs.join_next().await {
        results.push(job.context("fetch worker stopped")?);
    }
    Ok(Json(json!({"results":results})))
}

#[derive(Serialize, Deserialize)]
struct FetchResult {
    name: String,
    status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    warning: Option<String>,
}

async fn fetch_one(
    app: Shared,
    index: Arc<Indexed>,
    platform: String,
    name: String,
) -> FetchResult {
    use crate::PrivateError;
    let entry = &index.catalog.bundles[&name];
    let result = async {
        let path = assets::object_path(app.data(), &platform, entry)?;
        if assets::is_cached(&path) {
            return Ok(assets::FetchOutcome::Cached);
        }
        app.fetch(&platform, entry, &path).await
    }
    .await;
    match result {
        Ok(assets::FetchOutcome::Cached) => FetchResult {
            name,
            status: "cached".into(),
            error: None,
            warning: None,
        },
        Ok(assets::FetchOutcome::Fetched { warning }) => FetchResult {
            name,
            status: "fetched".into(),
            error: None,
            warning,
        },
        Err(err) => FetchResult {
            name,
            status: "failed".into(),
            error: Some(err.without_upstream_url().to_string()),
            warning: None,
        },
    }
}

#[derive(Serialize, Deserialize)]
pub struct BulkProgress {
    id: String,
    query: String,
    dependencies: bool,
    phase: String,
    started_at: u64,
    finished_at: Option<u64>,
    message: Option<String>,
    total: usize,
    fetched: usize,
    cached: usize,
    failed: usize,
    active: bool,
    stopping: bool,
    errors: Vec<FetchResult>,
    #[serde(default)]
    warned: usize,
    #[serde(default)]
    warnings: Vec<FetchResult>,
}

#[derive(Deserialize)]
struct BulkRequest {
    q: String,
    dependencies: bool,
}

impl BulkProgress {
    fn save(&self, app: &Shared, platform: &str) -> Result<()> {
        store::write(
            &app.data()
                .join("bundle-jobs")
                .join(format!("{platform}.json")),
            &serde_json::to_vec(self)?,
        )
    }

    fn checkpoint(&self, app: &Shared, platform: &str) {
        if let Err(error) = self.save(app, platform) {
            tracing::error!(%platform,%error,"could not save bundle job progress");
        }
    }
}

pub fn restore_jobs(data: &Path) -> Result<BTreeMap<String, Arc<Mutex<BulkProgress>>>> {
    let mut jobs = BTreeMap::new();
    for platform in ["ios", "android"] {
        let path = data.join("bundle-jobs").join(format!("{platform}.json"));
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        let mut job: BulkProgress = serde_json::from_slice(&bytes)
            .with_context(|| format!("load bundle job for {platform}"))?;
        if job.active {
            job.active = false;
            job.phase = "interrupted".into();
            job.finished_at = Some(crate::account::now());
            job.message = Some(
                "The server stopped. Start the same import again to reuse saved bundles.".into(),
            );
            store::write(&path, &serde_json::to_vec(&job)?)?;
        }
        jobs.insert(platform.into(), Arc::new(Mutex::new(job)));
    }
    Ok(jobs)
}

async fn bulk_status(State(app): State<Shared>, Route(platform): Route<String>) -> Reply {
    store::validate_platform(&platform)?;
    let job = app.jobs.lock().await.get(&platform).cloned();
    if let Some(job) = job {
        return Ok(Json(json!(*job.lock().await)));
    }
    Ok(Json(Value::Null))
}

async fn start_bulk(
    State(app): State<Shared>,
    Route(platform): Route<String>,
    Json(request): Json<BulkRequest>,
) -> Reply {
    store::validate_platform(&platform)?;
    app.config
        .upstream
        .get(&platform)
        .and_then(|upstream| upstream.bundle_base_url.as_ref())
        .context("configure bundle_base_url for this platform")?;
    let job_id = commit(async move {
        let mut jobs = app.jobs.lock().await;
        if let Some(existing) = jobs.get(&platform)
            && existing.lock().await.active
        {
            anyhow::bail!("a bundle import is already active for this platform");
        }
        let id = uuid::Uuid::new_v4().to_string();
        let progress = BulkProgress {
            id: id.clone(),
            query: request.q.trim().to_owned(),
            dependencies: request.dependencies,
            phase: "queued".into(),
            started_at: crate::account::now(),
            finished_at: None,
            message: None,
            total: 0,
            fetched: 0,
            cached: 0,
            failed: 0,
            active: true,
            stopping: false,
            errors: Vec::new(),
            warned: 0,
            warnings: Vec::new(),
        };
        progress.save(&app, &platform)?;
        let progress = Arc::new(Mutex::new(progress));
        jobs.insert(platform.clone(), progress.clone());
        drop(jobs);
        tokio::spawn(import_master_bundles(app, platform, request, progress));
        Ok(id)
    })
    .await?;
    Ok(Json(json!({"id":job_id})))
}

async fn prepare_import(
    app: &Shared,
    platform: &str,
    request: BulkRequest,
    progress: &Mutex<BulkProgress>,
) -> Result<(Arc<Indexed>, BTreeSet<String>)> {
    use crate::PrivateError;
    let index = if let Some(index) = app.index(platform).await {
        index
    } else {
        let url = app
            .config
            .upstream
            .get(platform)
            .and_then(|upstream| upstream.index_url.as_ref())
            .context("import the platform index first or configure index_url")?;
        {
            let mut job = progress.lock().await;
            job.phase = "importing_index".into();
            job.checkpoint(app, platform);
        }
        let permit = app
            .downloads
            .acquire()
            .await
            .context("download queue closed")?;
        let bytes = assets::upstream_index(&app.client, url)
            .await
            .map_err(PrivateError::without_upstream_url)?;
        drop(permit);
        if progress.lock().await.stopping {
            anyhow::bail!("Import stopped");
        }
        if let Err(error) = save_index(
            app.clone(),
            platform.into(),
            bytes,
            IndexOptions { replace: false },
        )
        .await
            && app.index(platform).await.is_none()
        {
            return Err(error.1);
        }
        app.index(platform)
            .await
            .context("index import did not publish an index")?
    };
    {
        let mut job = progress.lock().await;
        job.phase = "matching_master".into();
        job.checkpoint(app, platform);
    }
    let references = references(app).await?;
    let query = request.q.trim().to_ascii_lowercase();
    let names = index
        .catalog
        .bundles
        .keys()
        .filter(|name| {
            references.contains_key(*name)
                && (query.is_empty() || name.to_ascii_lowercase().contains(&query))
        })
        .cloned();
    let names: BTreeSet<_> = if request.dependencies {
        index.catalog.closure(names)
    } else {
        names.collect()
    };
    ensure!(
        !names.is_empty(),
        "no indexed master references match this search"
    );
    Ok((index, names))
}

async fn import_master_bundles(
    app: Shared,
    platform: String,
    request: BulkRequest,
    progress: Arc<Mutex<BulkProgress>>,
) {
    let outcome = prepare_import(&app, &platform, request, &progress).await;
    match outcome {
        Ok((index, names)) => {
            {
                let mut job = progress.lock().await;
                job.total = names.len();
                job.phase = "downloading".into();
                job.checkpoint(&app, &platform);
            }
            run_bulk(
                app.clone(),
                index,
                platform.clone(),
                progress.clone(),
                names,
            )
            .await;
        }
        Err(error) => {
            progress.lock().await.message = Some(format!("{error:#}"));
        }
    }
    let mut job = progress.lock().await;
    job.active = false;
    job.finished_at = Some(crate::account::now());
    job.phase = if job.stopping {
        "stopped"
    } else if job.message.is_some() {
        "failed"
    } else {
        "finished"
    }
    .into();
    job.checkpoint(&app, &platform);
}

async fn run_bulk(
    app: Shared,
    index: Arc<Indexed>,
    platform: String,
    progress: Arc<Mutex<BulkProgress>>,
    names: BTreeSet<String>,
) {
    let mut names = names.into_iter();
    let mut workers = tokio::task::JoinSet::new();
    let mut checkpoint = std::time::Instant::now();
    loop {
        if !progress.lock().await.stopping {
            while workers.len() < 4 {
                let Some(name) = names.next() else {
                    break;
                };
                workers.spawn(fetch_one(
                    app.clone(),
                    index.clone(),
                    platform.clone(),
                    name,
                ));
            }
        }
        let Some(result) = workers.join_next().await else {
            break;
        };
        let mut job = progress.lock().await;
        match result {
            Ok(result) if result.status == "cached" => job.cached += 1,
            Ok(result) if result.status == "fetched" => {
                job.fetched += 1;
                if result.warning.is_some() {
                    job.warned += 1;
                    if job.warnings.len() < 15 {
                        job.warnings.push(result);
                    }
                }
            }
            Ok(result) => {
                job.failed += 1;
                if job.errors.len() < 15 {
                    job.errors.push(result);
                }
            }
            Err(error) => {
                job.failed += 1;
                tracing::warn!(%error, "bulk fetch worker stopped");
            }
        }
        if checkpoint.elapsed() >= Duration::from_secs(2) {
            job.checkpoint(&app, &platform);
            checkpoint = std::time::Instant::now();
        }
    }
}

async fn stop_bulk(State(app): State<Shared>, Route(platform): Route<String>) -> Reply {
    store::validate_platform(&platform)?;
    let job = app
        .jobs
        .lock()
        .await
        .get(&platform)
        .cloned()
        .context("no bulk fetch for this platform")?;
    let mut job = job.lock().await;
    if job.active {
        job.stopping = true;
        job.checkpoint(&app, &platform);
    }
    Ok(Json(json!(*job)))
}

fn valid_selection(index: &assets::Index, names: &[String]) -> Result<()> {
    ensure!(
        !names.is_empty() && names.len() <= 25,
        "select between 1 and 25 bundles"
    );
    ensure!(
        names.iter().all(|name| index.bundles.contains_key(name)),
        "selection contains an unindexed bundle"
    );
    Ok(())
}

async fn upload(
    State(app): State<Shared>,
    Route(platform): Route<String>,
    headers: HeaderMap,
    body: Body,
) -> Reply {
    store::validate_platform(&platform)?;
    let value = headers
        .get("x-bundle-entry")
        .context("x-bundle-entry header is required")?;
    ensure_short_metadata(value)?;
    let entry: assets::Entry =
        serde_json::from_slice(value.as_bytes()).context("invalid bundle entry JSON")?;
    commit(async move {
        let _guard = app.mutations.lock().await;
        install_bundle(&app, platform, entry, body).await
    })
    .await?;
    Ok(Json(json!({"uploaded":true})))
}

pub(crate) async fn install_bundle(
    app: &Shared,
    platform: String,
    entry: assets::Entry,
    body: Body,
) -> Result<()> {
    let size = entry.file_size;
    let published = app.versions().await;
    let worker = app.clone();
    let target = platform.clone();
    let (index, path) = blocking(move || {
        assets::prepare_upload(
            worker.data(),
            &target,
            &worker.config.game.asset_version,
            &entry,
        )
    })
    .await?;
    tokio::time::timeout(Duration::from_secs(300), assets::upload(body, size, &path))
        .await
        .context("upload timed out")??;
    let worker = app.clone();
    let target = platform.clone();
    let index = blocking(move || {
        let index = Indexed::new(index, &published.asset_version)?;
        assets::save(worker.data(), &target, &index.catalog)?;
        Ok(index)
    })
    .await?;
    app.replace_index(platform, index).await;
    Ok(())
}

async fn scan_card_portraits(State(app): State<Shared>, Route(platform): Route<String>) -> Reply {
    Ok(Json(
        json!({"rows": card_portraits::scan(&app, &platform).await?}),
    ))
}

async fn regenerate_card_portraits(
    State(app): State<Shared>,
    Route(platform): Route<String>,
) -> Reply {
    let added = commit(card_portraits::regenerate(app, platform)).await?;
    Ok(Json(json!({"added": added})))
}

async fn upload_card_portrait(
    State(app): State<Shared>,
    Route((platform, asset)): Route<(String, String)>,
    body: Body,
) -> Reply {
    let image = to_bytes(body, card_portraits::IMAGE_LIMIT)
        .await
        .context("portrait image exceeds 1 MiB or was not fully uploaded")?;
    card_portraits::save_override(&app, &platform, &asset, &image).await?;
    Ok(Json(json!({"custom": true})))
}

async fn remove_card_portrait(
    State(app): State<Shared>,
    Route((platform, asset)): Route<(String, String)>,
) -> Reply {
    card_portraits::remove_override(&app, &platform, &asset).await?;
    Ok(Json(json!({"custom": false})))
}

async fn download_bundle(
    State(app): State<Shared>,
    Route((platform, name)): Route<(String, String)>,
    request: Request,
) -> Result<Response, Error> {
    store::validate_platform(&platform)?;
    if !store::bundle_path(&name) {
        return Err(anyhow::anyhow!("invalid bundle path").into());
    }
    let index = app
        .index(&platform)
        .await
        .context("asset index unavailable")?;
    let entry = index
        .catalog
        .bundles
        .get(&name)
        .context("bundle is not indexed")?;
    let path = assets::object_path(app.data(), &platform, entry)?;
    if !assets::is_cached(&path) {
        return Err(Error(
            StatusCode::NOT_FOUND,
            anyhow::anyhow!("fetch this bundle before downloading"),
        ));
    }
    let mut response = ServeFile::new(path)
        .try_call(request)
        .await
        .context("read cached bundle")?
        .into_response();
    response.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&format!(
            "attachment; filename=\"{}.bundle\"",
            name.rsplit('/').next().unwrap()
        ))
        .context("invalid bundle filename")?,
    );
    Ok(response)
}

fn ensure_short_metadata(value: &HeaderValue) -> Result<()> {
    ensure!(
        value.as_bytes().len() <= 8192,
        "bundle metadata exceeds 8 KiB"
    );
    Ok(())
}

#[derive(Deserialize)]
struct GachaMetadataTemplate { template_id: Option<u64> }
async fn gacha_metadata_status(State(app): State<Shared>, Route(id): Route<u64>, Query(query): Query<GachaMetadataTemplate>) -> Reply {
    Ok(Json(crate::gacha_metadata::inspect(app, id, query.template_id).await?))
}
async fn gacha_metadata_register(State(app): State<Shared>, Route(id): Route<u64>, Json(input): Json<GachaMetadataTemplate>) -> Reply {
    Ok(Json(commit(crate::gacha_metadata::register(app, id, input.template_id)).await?))
}