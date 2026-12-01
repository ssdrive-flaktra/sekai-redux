use crate::account::{self, Catalog, Player};
use crate::{Shared, store};
use axum::{
    Json, Router,
    extract::{Path as Route, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware,
    response::{Html, IntoResponse, Response},
    routing::get,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    fs,
    path::Path,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};
use tokio::sync::Semaphore;

const ACTIVE_MS: u64 = 10 * 60 * 1000;
const SESSION_MS: u64 = 8 * 60 * 60 * 1000;
const COOKIE: &str = "redux_player";
const RECENT_LIMIT: usize = 20;
const MAX_PORTAL_SESSIONS: usize = 4096;

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ShowMode {
    Solo,
    Challenge,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Show {
    pub music_id: u64,
    pub difficulty: String,
    pub mode: ShowMode,
    pub score: u64,
    pub score_rank: String,
    pub cleared: bool,
    pub auto: bool,
    pub completed_at: u64,
}

impl Show {
    fn view(&self, catalog: &Catalog) -> Value {
        let mut row = json!(self);
        row["title"] = catalog
            .songs
            .get(&self.music_id)
            .map(|song| song["title"].clone())
            .unwrap_or_else(|| json!(format!("Song #{}", self.music_id)));
        row
    }
}

#[derive(Clone)]
struct PortalSession {
    player: u64,
    transfer_id: String,
    expires: u64,
}

#[derive(Default)]
struct Activity {
    transfers: BTreeMap<String, u64>,
    game_seen: BTreeMap<u64, u64>,
    sessions: BTreeMap<String, PortalSession>,
    recent: Vec<(u64, Show)>,
    attempts: BTreeMap<String, (u64, u8)>,
}

pub struct Dashboard {
    activity: Mutex<Activity>,
    verify_slots: Arc<Semaphore>,
    thumbnail_slots: Semaphore,
    started: Instant,
}

impl Dashboard {
    pub fn load(data: &Path) -> Self {
        let activity = Mutex::new(Activity::default());
        let dashboard = Self {
            activity,
            verify_slots: Arc::new(Semaphore::new(2)),
            thumbnail_slots: Semaphore::new(2),
            started: Instant::now(),
        };
        let Ok(entries) = fs::read_dir(data.join("players")) else {
            return dashboard;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(player_id) = path
                .file_stem()
                .and_then(|name| name.to_str())
                .and_then(|name| name.parse::<u64>().ok())
            else {
                continue;
            };
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            let result = fs::read(&path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Player>(&bytes).ok());
            let Some(player) = result.filter(|player| player.id == player_id && !player.banned())
            else {
                continue;
            };
            if let Some(id) = player.progression.transfer_id() {
                dashboard.transfer_changed(player_id, id);
            }
            if player.has_game_session()
                && account::now().saturating_sub(player.last_login()) < ACTIVE_MS
            {
                dashboard
                    .activity()
                    .game_seen
                    .insert(player_id, player.last_login());
            }
            for show in player.recent_shows.iter().take(RECENT_LIMIT) {
                dashboard.finished(player_id, show.clone());
            }
        }
        dashboard
    }

    fn activity(&self) -> MutexGuard<'_, Activity> {
        self.activity
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn seen(&self, player: u64) {
        self.activity().game_seen.insert(player, account::now());
    }

    pub fn transfer_changed(&self, player: u64, id: &str) {
        let mut activity = self.activity();
        activity.transfers.retain(|_, existing| *existing != player);
        activity.transfers.insert(id.to_ascii_lowercase(), player);
        activity
            .sessions
            .retain(|_, session| session.player != player);
    }

    pub fn finished(&self, player: u64, show: Show) {
        let mut activity = self.activity();
        activity.recent.push((player, show));
        activity
            .recent
            .sort_by_key(|(_, show)| std::cmp::Reverse(show.completed_at));
        activity.recent.truncate(RECENT_LIMIT);
    }

    fn login_attempt(&self, id: &str, now: u64) -> Result<Option<u64>, StatusCode> {
        let mut activity = self.activity();
        let player = activity.transfers.get(id).copied();
        let key = if player.is_some() { id } else { "" };
        activity
            .attempts
            .retain(|_, (started, _)| now.saturating_sub(*started) < 60_000);
        let attempt = activity.attempts.entry(key.to_owned()).or_insert((now, 0));
        if attempt.1 >= 8 {
            return Err(StatusCode::TOO_MANY_REQUESTS);
        }
        attempt.1 += 1;
        Ok(player)
    }

    fn create_session(
        &self,
        player: u64,
        transfer_id: String,
        now: u64,
    ) -> Result<String, StatusCode> {
        let mut random = [0; 32];
        getrandom::fill(&mut random).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        let token = hex::encode(random);
        let mut activity = self.activity();
        activity.sessions.retain(|_, session| session.expires > now);
        activity.attempts.remove(&transfer_id);
        if activity.sessions.len() >= MAX_PORTAL_SESSIONS {
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        }
        activity.sessions.insert(
            store::revision(token.as_bytes()),
            PortalSession {
                player,
                transfer_id,
                expires: now + SESSION_MS,
            },
        );
        Ok(token)
    }
}

pub fn remember(history: &mut VecDeque<Show>, show: Show) {
    history.push_front(show);
    history.truncate(RECENT_LIMIT);
}

fn cookie_digest(headers: &HeaderMap) -> Option<String> {
    let token = headers
        .get(header::COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .filter_map(|entry| entry.trim().split_once('='))
        .find_map(|(key, value)| (key == COOKIE).then_some(value))?;
    (token.len() == 64 && token.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then(|| store::revision(token.as_bytes()))
}

fn cookie(token: &str, ttl: u64, headers: &HeaderMap) -> HeaderValue {
    let secure = if headers
        .get("x-forwarded-proto")
        .is_some_and(|value| value == "https")
    {
        "; Secure"
    } else {
        ""
    };
    HeaderValue::from_str(&format!(
        "{COOKIE}={token}; Path=/player; HttpOnly; SameSite=Strict; Max-Age={ttl}{secure}"
    ))
    .expect("dashboard cookie is ASCII")
}

fn portal_error(status: StatusCode) -> Response {
    let text = match status {
        StatusCode::UNAUTHORIZED => "Check your transfer ID and password.",
        StatusCode::TOO_MANY_REQUESTS => "Too many attempts. Try again in a minute.",
        StatusCode::SERVICE_UNAVAILABLE => "Player sign-in is busy. Try again shortly.",
        _ => "Player dashboard is unavailable.",
    };
    (status, Json(json!({"error":text}))).into_response()
}

fn portal_player(app: &Shared, headers: &HeaderMap) -> Result<Player, StatusCode> {
    let digest = cookie_digest(headers).ok_or(StatusCode::UNAUTHORIZED)?;
    let session = app
        .dashboard
        .activity()
        .sessions
        .get(&digest)
        .cloned()
        .filter(|session| session.expires > account::now())
        .ok_or(StatusCode::UNAUTHORIZED)?;
    Player::load(app, session.player)
        .ok()
        .filter(|player| {
            !player.banned()
                && player.progression.transfer_id() == Some(session.transfer_id.as_str())
        })
        .ok_or(StatusCode::UNAUTHORIZED)
}

async fn headers(request: Request, next: middleware::Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    for (name, value) in [
        (header::CACHE_CONTROL, "no-store"),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; connect-src 'self'; form-action 'none'; base-uri 'none'; frame-ancestors 'none'",
        ),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    response
}

pub fn router() -> Router<Shared> {
    Router::new()
        .route(
            "/",
            get(|| async { Html(include_str!("../web/player.html")) }),
        )
        .route(
            "/player/view.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../web/player.js"),
                )
            }),
        )
        .route(
            "/player/banner-list.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../web/banner-list.js"),
                )
            }),
        )
        .route(
            "/player/style.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    include_str!("../web/player.css"),
                )
            }),
        )
        .route(
            "/player/api/session",
            get(current).post(sign_in).delete(sign_out),
        )
        .route("/player/api/cards/{card}/{style}", get(player_image))
        .layer(axum::extract::DefaultBodyLimit::max(4096))
        .layer(middleware::from_fn(headers))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SignIn {
    transfer_id: String,
    password: String,
}

async fn sign_in(
    State(app): State<Shared>,
    headers: HeaderMap,
    Json(input): Json<SignIn>,
) -> Response {
    let id = input.transfer_id.trim().to_ascii_lowercase();
    if id.len() != 16
        || !id.bytes().all(|byte| byte.is_ascii_hexdigit())
        || !(4..=128).contains(&input.password.len())
    {
        return portal_error(StatusCode::UNAUTHORIZED);
    }
    let now = account::now();
    let player_id = match app.dashboard.login_attempt(&id, now) {
        Ok(Some(player)) => player,
        Ok(None) => return portal_error(StatusCode::UNAUTHORIZED),
        Err(status) => return portal_error(status),
    };
    let Ok(permit) = app.dashboard.verify_slots.clone().try_acquire_owned() else {
        return portal_error(StatusCode::SERVICE_UNAVAILABLE);
    };
    let Ok(player) = Player::load(&app, player_id) else {
        return portal_error(StatusCode::UNAUTHORIZED);
    };
    if player.banned() || player.progression.transfer_id() != Some(id.as_str()) {
        return portal_error(StatusCode::UNAUTHORIZED);
    }
    let snapshot = player.progression.transfer_for_verification();
    let validated = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        snapshot.is_some_and(|credential| credential.verifies(&input.password))
    })
    .await
    .unwrap_or(false);
    if !validated {
        return portal_error(StatusCode::UNAUTHORIZED);
    }
    let _guard = app.players.lock().await;
    let Ok(mut player) = Player::load(&app, player_id) else {
        return portal_error(StatusCode::UNAUTHORIZED);
    };
    if player.banned() || player.progression.transfer_id() != Some(id.as_str()) {
        return portal_error(StatusCode::UNAUTHORIZED);
    }
    let token = match app.dashboard.create_session(player_id, id, account::now()) {
        Ok(token) => token,
        Err(status) => return portal_error(status),
    };
    drop(_guard);
    let Ok(catalog) = account::catalog(&app).await else {
        return portal_error(StatusCode::SERVICE_UNAVAILABLE);
    };
    if let Some(old) = cookie_digest(&headers) {
        app.dashboard.activity().sessions.remove(&old);
    }
    player.restore_boost(account::now());
    (
        [(
            header::SET_COOKIE,
            cookie(&token, SESSION_MS / 1000, &headers),
        )],
        Json(player.dashboard_details(&catalog, &app.seed(), "/player/api/cards")),
    )
        .into_response()
}

async fn current(State(app): State<Shared>, headers: HeaderMap) -> Response {
    let mut player = match portal_player(&app, &headers) {
        Ok(player) => player,
        Err(status) => return portal_error(status),
    };
    let Ok(catalog) = account::catalog(&app).await else {
        return portal_error(StatusCode::SERVICE_UNAVAILABLE);
    };
    player.restore_boost(account::now());
    Json(player.dashboard_details(&catalog, &app.seed(), "/player/api/cards")).into_response()
}

async fn sign_out(State(app): State<Shared>, headers: HeaderMap) -> Response {
    if let Some(key) = cookie_digest(&headers) {
        app.dashboard.activity().sessions.remove(&key);
    }
    (
        StatusCode::NO_CONTENT,
        [(header::SET_COOKIE, cookie("", 0, &headers))],
    )
        .into_response()
}

async fn player_image(
    State(app): State<Shared>,
    Route((card, style)): Route<(u64, String)>,
    headers: HeaderMap,
) -> Response {
    let Ok(player) = portal_player(&app, &headers) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    if !player.cards.contains(&card) {
        return StatusCode::NOT_FOUND.into_response();
    }
    card_image(&app, card, &style).await
}

pub async fn admin_image(
    State(app): State<Shared>,
    Route((card, style)): Route<(u64, String)>,
) -> Response {
    card_image(&app, card, &style).await
}

async fn card_image(app: &Shared, card: u64, style: &str) -> Response {
    if !matches!(style, "original" | "trained") {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Ok(catalog) = account::catalog(app).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(name) = catalog
        .card_master
        .get(&card)
        .and_then(|row| row["assetbundleName"].as_str())
        .filter(|name| store::segment(name))
    else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let key = format!("character/member_small/{name}");
    for platform in ["ios", "android"] {
        let Some(index) = app.index(platform).await else {
            continue;
        };
        let Some(entry) = index.catalog.bundles.get(&key) else {
            continue;
        };
        if entry.file_size > 8 * 1024 * 1024 {
            continue;
        }
        let Ok(bundle) = crate::assets::object_path(app.data(), platform, entry) else {
            continue;
        };
        let Some(filename) = bundle.file_name().and_then(|filename| filename.to_str()) else {
            continue;
        };
        let cache = app
            .data()
            .join("card-thumbnails")
            .join(format!("{filename}-{style}.png"));
        if let Ok(png) = tokio::fs::read(&cache).await {
            return ([(header::CONTENT_TYPE, "image/png")], png).into_response();
        }
        let Ok(_permit) = tokio::time::timeout(
            Duration::from_secs(15),
            app.dashboard.thumbnail_slots.acquire(),
        )
        .await
        else {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        };
        if let Ok(png) = tokio::fs::read(&cache).await {
            return ([(header::CONTENT_TYPE, "image/png")], png).into_response();
        }
        if !crate::assets::is_cached(&bundle) {
            let enabled = app
                .config
                .upstream
                .get(platform)
                .is_some_and(|u| u.bundle_base_url.is_some());
            if !enabled
                || !tokio::time::timeout(
                    Duration::from_secs(8),
                    app.fetch(platform, entry, &bundle),
                )
                .await
                .is_ok_and(|result| result.is_ok())
            {
                continue;
            }
        }
        if !fs::metadata(&bundle).is_ok_and(|metadata| metadata.len() <= 8 * 1024 * 1024) {
            continue;
        }
        let python =
            std::env::var_os("SEKAI_REDUX_THUMBNAIL_PYTHON").unwrap_or_else(|| "python3".into());
        let mut worker = tokio::process::Command::new(python);
        worker
            .kill_on_drop(true)
            .env_remove("SEKAI_REDUX_ADMIN_TOKEN")
            .env_remove("SEKAI_REDUX_DIARKIS_TOKEN")
            .arg("-B")
            .arg("-c")
            .arg(include_str!("../tools/card_thumbnail.py"))
            .arg(&bundle)
            .arg(style);
        if let Ok(Ok(output)) = tokio::time::timeout(Duration::from_secs(10), worker.output()).await
            && output.status.success()
            && output.stdout.starts_with(b"\x89PNG\r\n\x1a\n")
            && output.stdout.len() <= 256 * 1024
        {
            let png = output.stdout;
            let cached = png.clone();
            let _ = tokio::task::spawn_blocking(move || store::write(&cache, &cached)).await;
            return ([(header::CONTENT_TYPE, "image/png")], png).into_response();
        }
    }
    StatusCode::NOT_FOUND.into_response()
}

pub fn show_rows(history: &VecDeque<Show>, catalog: &Catalog) -> Vec<Value> {
    history.iter().map(|show| show.view(catalog)).collect()
}

pub async fn admin_snapshot(State(app): State<Shared>) -> Response {
    let Ok(catalog) = account::catalog(&app).await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let now = account::now();
    let (mut game, portal, history) = {
        let mut activity = app.dashboard.activity();
        activity
            .game_seen
            .retain(|_, seen| now.saturating_sub(*seen) <= ACTIVE_MS);
        activity.sessions.retain(|_, session| session.expires > now);
        (
            activity
                .game_seen
                .iter()
                .map(|(&id, &seen)| (id, seen))
                .collect::<Vec<_>>(),
            activity.sessions.values().cloned().collect::<Vec<_>>(),
            activity.recent.clone(),
        )
    };
    game.sort_by_key(|(_, seen)| std::cmp::Reverse(*seen));
    let work = app.clone();
    let snapshots = tokio::task::spawn_blocking(move || {
        let seed = work.seed();
        let mut active_count = 0;
        let mut portal_count = 0;
        let mut accounts = BTreeMap::new();
        for id in game
            .iter()
            .map(|(id, _)| *id)
            .chain(portal.iter().map(|session| session.player))
            .chain(history.iter().map(|(id, _)| *id))
        {
            accounts
                .entry(id)
                .or_insert_with(|| Player::load(&work, id).ok());
        }
        let active: Vec<_> = game
            .into_iter()
            .filter_map(|(id, seen)| {
                let player = accounts
                    .get(&id)?
                    .as_ref()
                    .filter(|player| !player.banned() && player.has_game_session())?;
                active_count += 1;
                if active_count > 50 {
                    return None;
                }
                Some(player.dashboard_activity(&catalog, &seed, "/admin/api/dashboard/cards", seen))
            })
            .collect();
        for session in portal {
            if accounts
                .get(&session.player)
                .and_then(Option::as_ref)
                .is_some_and(|player| {
                    !player.banned()
                        && player.progression.transfer_id() == Some(session.transfer_id.as_str())
                })
            {
                portal_count += 1;
            }
        }
        let shows: Vec<_> = history
            .iter()
            .filter_map(|(id, show)| {
                let player = accounts.get(id)?.as_ref()?;
                let mut row = show.view(&catalog);
                row["player_name"] = json!(player.display_name());
                Some(row)
            })
            .collect();
        json!({"active_sessions":active_count,"player_dashboard_sessions":portal_count,
            "active_window_minutes":ACTIVE_MS/60_000,"players":active,"recent_shows":shows,
            "resources":process_metrics(&work),"sampled_at":now,
            "gachas":crate::gacha::dashboard_rows(&catalog,now,None)})
    })
    .await;
    match snapshots {
        Ok(snapshot) => Json(snapshot).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

fn process_metrics(app: &Shared) -> Value {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    let (cpu_seconds, peak_memory) =
        if unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) } == 0 {
            let usage = unsafe { usage.assume_init() };
            let cpu = |time: libc::timeval| time.tv_sec as f64 + time.tv_usec as f64 / 1_000_000.0;
            let peak = (usage.ru_maxrss as u64) * if cfg!(target_os = "macos") { 1 } else { 1024 };
            (Some(cpu(usage.ru_utime) + cpu(usage.ru_stime)), Some(peak))
        } else {
            (None, None)
        };
    json!({"uptime_seconds":app.dashboard.started.elapsed().as_secs(),"cpu_seconds":cpu_seconds,
        "peak_resident_bytes":peak_memory,"disk_available_bytes":fs2::available_space(app.data()).ok(),
        "disk_total_bytes":fs2::total_space(app.data()).ok(),"logical_cpus":std::thread::available_parallelism().ok().map(|value| value.get())})
}
