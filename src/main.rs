mod account;
mod admin;
mod assets;
mod bootstrap;
mod card_portraits;
mod cards;
mod challenge;
mod characters;
mod client_data;
mod codec;
mod collectibles;
mod dashboard;
mod delivery;
mod gacha;
mod live;
mod master;
mod music;
mod onboarding;
mod progression;
mod public_content;
mod request_log;
mod seed;
mod show_progress;
mod song_import;
mod gacha_metadata;
mod store;
mod tips;
mod units;
mod web;

use anyhow::{Context, Result, ensure};
use axum::{
    Router,
    body::Body,
    extract::{Path as Route, Request, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env,
    fs::{self, File, OpenOptions},
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, Weak},
    time::Duration,
};
use tokio::sync::{Mutex, RwLock, Semaphore};
use tower_http::services::ServeFile;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    bind: SocketAddr,
    data_dir: PathBuf,
    game: Game,
    #[serde(default)]
    upstream: BTreeMap<String, assets::Upstream>,
    request_log: Option<request_log::Settings>,
    #[serde(default)]
    asset_delivery: delivery::Settings,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Game {
    api_domain: String,
    app_version: String,
    app_hash: String,
    profile: String,
    multiplayer_version: String,
    asset_version: String,
    asset_host_hash: String,
    asset_revision: String,
    data_version: String,
    diarkis_ticket_url: Option<url::Url>,
}

struct Indexed {
    catalog: Arc<assets::Index>,
    wire: axum::body::Bytes,
}

impl Indexed {
    fn new(catalog: impl Into<Arc<assets::Index>>, version: &str) -> Result<Self> {
        let catalog = catalog.into();
        let mut document = serde_json::to_value(&*catalog)?;
        document["version"] = json!(version);
        let wire = codec::encode(&document)?.into();
        Ok(Self { catalog, wire })
    }
}

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
struct Versions {
    data_version: String,
    asset_version: String,
}

impl Versions {
    const FILE: &'static str = "versions.json";

    fn load(config: &Config) -> Result<Self> {
        match fs::read(config.data_dir.join(Self::FILE)) {
            Ok(bytes) => {
                let versions: Self =
                    serde_json::from_slice(&bytes).context("read saved versions")?;
                ensure!(
                    store::segment(&versions.data_version)
                        && store::segment(&versions.asset_version),
                    "invalid saved versions"
                );
                Ok(versions)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self {
                data_version: config.game.data_version.clone(),
                asset_version: config.game.asset_version.clone(),
            }),
            Err(error) => Err(error).context("read saved versions"),
        }
    }
}

struct PublishedAssets {
    versions: Versions,
    indexes: BTreeMap<String, Arc<Indexed>>,
}

struct App {
    config: Config,
    token: [u8; 32],
    client: reqwest::Client,
    mutations: Mutex<()>,
    published: RwLock<PublishedAssets>,
    references: Mutex<Option<Arc<admin::References>>>,
    jobs: Mutex<BTreeMap<String, Arc<Mutex<admin::BulkProgress>>>>,
    song_import: Mutex<Option<song_import::Job>>,
    players: Mutex<()>,
    dashboard: dashboard::Dashboard,
    catalog: Mutex<Option<Arc<account::Catalog>>>,
    tips: Arc<Mutex<tips::State>>,
    public_content: Mutex<public_content::Settings>,
    client_data: std::sync::RwLock<Arc<client_data::Snapshot>>,
    downloads: Semaphore,
    asset_fetches: Mutex<BTreeMap<PathBuf, Weak<Mutex<()>>>>,
    _lock: File,
}

type Shared = Arc<App>;

impl App {
    fn client_data(&self) -> Arc<client_data::Snapshot> {
        self.client_data.read().unwrap().clone()
    }

    fn seed(&self) -> Arc<seed::Seed> {
        self.client_data().seed.clone()
    }

    fn data(&self) -> &Path {
        &self.config.data_dir
    }
    fn master(&self) -> PathBuf {
        self.data().join("master")
    }

    async fn index(&self, platform: &str) -> Option<Arc<Indexed>> {
        self.published.read().await.indexes.get(platform).cloned()
    }

    async fn versions(&self) -> Versions {
        self.published.read().await.versions.clone()
    }

    async fn replace_index(&self, platform: String, index: Indexed) {
        self.published
            .write()
            .await
            .indexes
            .insert(platform, Arc::new(index));
    }

    async fn fetch(
        &self,
        platform: &str,
        entry: &assets::Entry,
        path: &Path,
    ) -> Result<assets::FetchOutcome> {
        let lock = {
            let mut fetches = self.asset_fetches.lock().await;
            fetches.retain(|_, lock| lock.strong_count() > 0);
            match fetches.get(path).and_then(Weak::upgrade) {
                Some(lock) => lock,
                None => {
                    let lock = Arc::new(Mutex::new(()));
                    fetches.insert(path.to_owned(), Arc::downgrade(&lock));
                    lock
                }
            }
        };
        let _object_guard = lock.lock().await;
        if assets::is_cached_async(path).await {
            return Ok(assets::FetchOutcome::Cached);
        }
        let base = self
            .config
            .upstream
            .get(platform)
            .and_then(|u| u.bundle_base_url.as_ref())
            .context("configure bundle_base_url for this platform")?;
        let _permit = self.downloads.acquire().await?;
        assets::fetch(
            &self.client,
            base,
            &entry.bundle_name,
            entry.file_size,
            path,
        )
        .await
    }
}

const USAGE: &str = "Usage:\n  sekai-redux serve CONFIG\n  sekai-redux import-master CONFIG DIRECTORY\n  sekai-redux import-en-seed CONFIG SEKAI_LOG\n  sekai-redux import-en-bootstrap CONFIG SEKAI_LOG\n  sekai-redux import-en-information CONFIG SEKAI_LOG\n  sekai-redux import-index CONFIG {ios|android} FILE [--replace]";

fn config(path: &Path) -> Result<Config> {
    let mut config: Config = serde_json::from_slice(
        &fs::read(path).with_context(|| format!("read {}", path.display()))?,
    )?;
    config.asset_delivery.validate()?;
    if config.data_dir.is_relative() {
        config.data_dir = path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(&config.data_dir);
    }
    for value in [
        &config.game.app_version,
        &config.game.app_hash,
        &config.game.profile,
        &config.game.asset_version,
        &config.game.asset_host_hash,
        &config.game.asset_revision,
        &config.game.data_version,
    ] {
        ensure!(
            store::segment(value),
            "invalid game version or identifier in config"
        );
    }
    if let Some(url) = &config.game.diarkis_ticket_url {
        ensure!(
            public_content::valid_http_url(url),
            "invalid diarkis_ticket_url"
        );
    }
    let domain = config
        .game
        .api_domain
        .parse::<axum::http::uri::Authority>()
        .context("api_domain must be a hostname")?;
    ensure!(
        store::segment(domain.host()) && !config.game.api_domain.contains('@'),
        "invalid api_domain"
    );
    for (platform, upstream) in &config.upstream {
        store::validate_platform(platform)?;
        for url in upstream
            .index_url
            .iter()
            .chain(upstream.bundle_base_url.iter())
        {
            ensure!(
                matches!(url.scheme(), "http" | "https")
                    && url.host_str().is_some()
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.fragment().is_none(),
                "invalid upstream URL for {platform}"
            );
        }
    }
    Ok(config)
}

fn lock(directory: &Path) -> Result<File> {
    fs::create_dir_all(directory)?;
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(directory.join(".lock"))?;
    FileExt::try_lock_exclusive(&file)
        .context("another sekai-redux process is using this data directory")?;
    Ok(file)
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt::init();
    let args: Vec<_> = env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["serve", path] => serve(config(Path::new(path))?).await,
        ["import-master", path, source] => {
            let config = config(Path::new(path))?;
            let _lock = lock(&config.data_dir)?;
            let (splits, tables) = master::import(Path::new(source), &config.data_dir)?;
            println!("Imported {splits} splits and {tables} tables with source text preserved");
            Ok(())
        }
        ["import-en-seed", path, source] => {
            let config = config(Path::new(path))?;
            let _lock = lock(&config.data_dir)?;
            seed::import(Path::new(source), &config.data_dir)?;
            client_data::update_after_cli_import(&config.data_dir, client_data::Kind::Seed)
        }
        ["import-en-bootstrap", path, source] => {
            let config = config(Path::new(path))?;
            let _lock = lock(&config.data_dir)?;
            bootstrap::import(Path::new(source), &config.data_dir)?;
            client_data::update_after_cli_import(&config.data_dir, client_data::Kind::Bootstrap)
        }
        ["import-en-information", path, source] => {
            let config = config(Path::new(path))?;
            let _lock = lock(&config.data_dir)?;
            let count = public_content::import_information(Path::new(source), &config.data_dir)?;
            println!("Imported {count} public information entries");
            Ok(())
        }
        ["import-index", path, platform, source]
        | ["import-index", path, platform, source, "--replace"] => {
            let config = config(Path::new(path))?;
            let _lock = lock(&config.data_dir)?;
            ensure!(
                fs::metadata(source)?.len() <= assets::INDEX_LIMIT as u64,
                "index exceeds 128 MiB"
            );
            let count = assets::import(
                &config.data_dir,
                platform,
                fs::read(source)?,
                &config.game.asset_version,
                args.len() == 5,
            )?;
            println!("Imported {count} {platform} bundle entries");
            Ok(())
        }
        [] | ["--help" | "-h" | "help"] => {
            println!("{USAGE}");
            Ok(())
        }
        _ => anyhow::bail!("{USAGE}"),
    }
}

async fn serve(config: Config) -> Result<()> {
    let token = env::var("SEKAI_REDUX_ADMIN_TOKEN")
        .context("set SEKAI_REDUX_ADMIN_TOKEN to a random value of 32 or more ASCII characters")?;
    ensure!(
        token.len() >= 32 && token.bytes().all(|byte| byte.is_ascii_graphic()),
        "invalid admin token"
    );
    let token = admin::token_hash(&token);
    let lock = lock(&config.data_dir)?;
    gacha_metadata::recover(&config.data_dir)?;
    let song_import = song_import::restore(&config.data_dir)?;
    let versions = Versions::load(&config)?;
    let mut indexes = BTreeMap::new();
    for platform in ["ios", "android"] {
        if config
            .data_dir
            .join("assets")
            .join(platform)
            .join("index.json")
            .exists()
        {
            indexes.insert(
                platform.to_owned(),
                Arc::new(Indexed::new(
                    assets::load(&config.data_dir, platform, &config.game.asset_version)?,
                    &versions.asset_version,
                )?),
            );
        }
    }
    let bind = config.bind;
    let request_log = config.request_log;
    let upstream_concurrency = config.asset_delivery.upstream_concurrency;
    let jobs = admin::restore_jobs(&config.data_dir)?;
    let client_data = client_data::Snapshot::load(&config.data_dir)?;
    let tips = tips::State::load(&config.data_dir)?;
    let app = Arc::new(App {
        public_content: Mutex::new(public_content::Settings::load(&config.data_dir)?),
        dashboard: dashboard::Dashboard::load(&config.data_dir),
        config,
        token,
        _lock: lock,
        mutations: Mutex::new(()),
        published: RwLock::new(PublishedAssets { versions, indexes }),
        references: Mutex::new(None),
        jobs: Mutex::new(jobs),
        song_import: Mutex::new(song_import),
        players: Mutex::new(()),
        catalog: Mutex::new(None),
        tips: Arc::new(Mutex::new(tips)),
        client_data: std::sync::RwLock::new(Arc::new(client_data)),
        downloads: Semaphore::new(upstream_concurrency),
        asset_fetches: Mutex::new(BTreeMap::new()),
        client: reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(300))
            .build()?,
    });
    let routes = Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/api/system", get(system))
        .route(
            "/api/information",
            get(|State(app): State<Shared>| async move {
                let content = app.public_content.lock().await;
                encrypted(&json!({"informations": content.informations(app.seed().informations())}))
            }),
        )
        .route("/api/suitemasterfile/{version}/{file}", get(suite))
        .route("/api/version/{version}/os/{platform}", get(asset_index))
        .route(
            "/api/version/{version}/{revision}/os/{platform}",
            get(asset_index_revision),
        )
        .route("/{version}/{revision}/{platform}/{*name}", get(bundle))
        .route("/{version}/{hash}", get(version))
        .merge(admin::router(app.clone()))
        .merge(account::router())
        .merge(dashboard::router())
        .merge(cards::router())
        .merge(progression::router())
        .merge(challenge::router())
        .merge(gacha::router())
        .merge(live::router())
        .merge(onboarding::router())
        .merge(web::router())
        .with_state(app);
    let routes = if let Some(settings) = request_log {
        routes.layer(axum::middleware::from_fn_with_state(
            settings,
            request_log::exchange,
        ))
    } else {
        routes
    };
    let listener = tokio::net::TcpListener::bind(bind).await?;
    tracing::info!(address = %listener.local_addr()?, "sekai-redux ready");
    axum::serve(listener, routes)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}

fn wire(bytes: impl Into<Body>) -> Response {
    (
        [
            (header::CONTENT_TYPE, "application/octet-stream"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        bytes.into(),
    )
        .into_response()
}

fn encrypted(value: &Value) -> Response {
    match codec::encode(value) {
        Ok(bytes) => wire(bytes),
        Err(err) => {
            tracing::error!(%err, "encode game response");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

fn game_error(status: StatusCode, code: &str) -> Response {
    let mut response =
        encrypted(&json!({"httpStatus":status.as_u16(),"errorCode":code,"errorMessage":""}));
    *response.status_mut() = status;
    response
}

async fn system(State(app): State<Shared>) -> Response {
    let game = &app.config.game;
    let published = app.versions().await;
    let current = json!({"systemProfile":game.profile,"appVersion":game.app_version,"multiPlayVersion":game.multiplayer_version,
                         "assetVersion":published.asset_version,"appVersionStatus":"available"});
    let mut versions = app.seed().app_versions().unwrap_or_default();
    if let Some(row) = versions
        .iter_mut()
        .find(|row| row["appVersion"] == game.app_version)
    {
        row.as_object_mut()
            .unwrap()
            .extend(current.as_object().unwrap().clone());
    } else {
        versions.push(current);
    }
    encrypted(
        &json!({"serverDate":account::now(),"timezone":"UTC","profile":game.profile,"maintenanceStatus":"maintenance_out",
        "appVersions":versions}),
    )
}

async fn version(
    State(app): State<Shared>,
    Route((ver, hash)): Route<(String, String)>,
) -> Response {
    let game = &app.config.game;
    if ver != game.app_version || hash != game.app_hash {
        return game_error(StatusCode::NOT_FOUND, "not_found");
    }
    encrypted(
        &json!({"profile":game.profile,"assetbundleHostHash":game.asset_host_hash,"domain":game.api_domain}),
    )
}

async fn suite(
    State(app): State<Shared>,
    Route((version, file)): Route<(String, String)>,
    request: Request,
) -> Response {
    let master = app.master();
    if version != app.versions().await.data_version
        || !store::segment(&file)
        || !master::files(&master).is_ok_and(|names| names.contains(&file))
    {
        return game_error(StatusCode::NOT_FOUND, "not_found");
    }
    let snapshot = if file.split(['_', '.']).next() == Some("04") {
        let mut tips = app.tips.clone().lock_owned().await;
        if tips.enabled() {
            let directory = app.data().to_owned();
            let name = file.clone();
            match tokio::task::spawn_blocking(move || tips.snapshot(&directory, &name)).await {
                Ok(Ok(snapshot)) => Some(snapshot),
                failure => {
                    tracing::error!(?failure, "prepare loading tips");
                    return game_error(StatusCode::INTERNAL_SERVER_ERROR, "internal_server_error");
                }
            }
        } else {
            None
        }
    } else {
        None
    };
    let path = snapshot
        .as_ref()
        .map_or_else(|| master.join(file), |path| path.to_path_buf());
    let mut result = ServeFile::new_with_mime(path, &"application/octet-stream".parse().unwrap())
        .try_call(request)
        .await
        .map(IntoResponse::into_response)
        .unwrap_or_else(|_| game_error(StatusCode::INTERNAL_SERVER_ERROR, "internal_server_error"));
    drop(snapshot);
    result.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    result
}

async fn index_response(app: &App, version: &str, platform: &str) -> Response {
    let published = app.published.read().await;
    if version == published.versions.asset_version
        && let Some(index) = published.indexes.get(platform)
    {
        return wire(index.wire.clone());
    }
    game_error(StatusCode::NOT_FOUND, "not_found")
}

async fn asset_index(
    State(app): State<Shared>,
    Route((version, platform)): Route<(String, String)>,
) -> Response {
    index_response(&app, &version, &platform).await
}

async fn asset_index_revision(
    State(app): State<Shared>,
    Route((version, revision, platform)): Route<(String, String, String)>,
) -> Response {
    if revision != app.config.game.asset_revision {
        return game_error(StatusCode::NOT_FOUND, "not_found");
    }
    if version == account::RETIRED_ASSET_VERSION
        && version != app.versions().await.asset_version
        && store::validate_platform(&platform).is_ok()
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    index_response(&app, &version, &platform).await
}

async fn bundle(
    State(app): State<Shared>,
    Route((version, revision, platform, name)): Route<(String, String, String, String)>,
    request: Request,
) -> Response {
    let game = &app.config.game;
    if revision != game.asset_revision || !store::bundle_path(&name) {
        return game_error(StatusCode::NOT_FOUND, "not_found");
    }
    let index = {
        let published = app.published.read().await;
        if version != published.versions.asset_version {
            return game_error(StatusCode::NOT_FOUND, "not_found");
        }
        published.indexes.get(&platform).cloned()
    };
    let Some(index) = index else {
        return game_error(StatusCode::NOT_FOUND, "not_found");
    };
    let Some(entry) = index.catalog.bundles.get(&name) else {
        return game_error(StatusCode::NOT_FOUND, "not_found");
    };
    let Ok(path) = assets::object_path(app.data(), &platform, entry) else {
        return game_error(StatusCode::NOT_FOUND, "not_found");
    };
    if !assets::is_cached_async(&path).await {
        if !app
            .config
            .upstream
            .get(&platform)
            .is_some_and(|upstream| upstream.fetch_on_miss)
        {
            return game_error(StatusCode::NOT_FOUND, "bundle_not_cached");
        }
        if let Err(err) = app.fetch(&platform, entry, &path).await {
            tracing::warn!(%platform, %name, error = %err.without_upstream_url(), "asset fetch failed");
            return game_error(StatusCode::BAD_GATEWAY, "upstream_asset_unavailable");
        }
    }
    let mut response = ServeFile::new_with_mime(path, &"application/octet-stream".parse().unwrap())
        .with_buf_chunk_size(app.config.asset_delivery.read_chunk_bytes)
        .try_call(request)
        .await
        .map(IntoResponse::into_response)
        .unwrap_or_else(|_| game_error(StatusCode::INTERNAL_SERVER_ERROR, "internal_server_error"));
    let cache_control =
        if response.status().is_success() || response.status() == StatusCode::NOT_MODIFIED {
            app.config.asset_delivery.cache_control()
        } else {
            header::HeaderValue::from_static("no-store")
        };
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, cache_control);
    response
}

trait PrivateError {
    fn without_upstream_url(self) -> anyhow::Error;
}

impl PrivateError for anyhow::Error {
    fn without_upstream_url(self) -> anyhow::Error {
        match self.downcast::<reqwest::Error>() {
            Ok(err) => err.without_url().into(),
            Err(err) => err,
        }
    }
}
