use crate::{Indexed, PrivateError, Shared, account, admin, assets, store};
use anyhow::{Context, Result, ensure};
use axum::body::Body;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    io::ErrorKind,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};

const ATLAS: &str = "thumbnail/chara";
pub const IMAGE_LIMIT: usize = 1024 * 1024;

#[derive(Serialize)]
pub struct MissingPortrait {
    asset_name: String,
    cards: Vec<Card>,
    custom: bool,
    artwork_cached: bool,
    #[serde(skip)]
    source: Option<PathBuf>,
}

#[derive(Serialize)]
struct Card {
    id: u64,
    name: String,
}

#[derive(Serialize)]
struct Source<'a> {
    name: &'a str,
    path: &'a Path,
    custom: bool,
}

#[derive(Deserialize)]
struct Rebuilt {
    crc: u32,
    file_size: u64,
}

async fn run(action: &str, paths: &[&Path]) -> Result<Vec<u8>> {
    let python =
        std::env::var_os("SEKAI_REDUX_THUMBNAIL_PYTHON").unwrap_or_else(|| "python3".into());
    let mut worker = tokio::process::Command::new(python);
    worker
        .env_remove("SEKAI_REDUX_ADMIN_TOKEN")
        .env_remove("SEKAI_REDUX_DIARKIS_TOKEN")
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .arg("-B")
        .arg("-c")
        .arg(include_str!("../tools/card_portraits.py"))
        .arg(action)
        .args(paths);
    let output = tokio::time::timeout(Duration::from_secs(120), worker.output())
        .await
        .context("card portrait worker timed out")?
        .context("start Python with UnityPy using SEKAI_REDUX_THUMBNAIL_PYTHON")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let message = stderr
            .lines()
            .last()
            .unwrap_or("Python exited without details");
        ensure!(
            !message.starts_with("ModuleNotFoundError"),
            "install UnityPy in the server's thumbnail Python environment ({message})"
        );
        anyhow::bail!("thumbnail/chara: {message}");
    }
    Ok(output.stdout)
}

fn override_path(app: &Shared, platform: &str, asset: &str) -> PathBuf {
    app.data()
        .join("card-portrait-overrides")
        .join(platform)
        .join(format!("{asset}.png"))
}

async fn atlas(app: &Shared, platform: &str) -> Result<(Arc<Indexed>, PathBuf)> {
    store::validate_platform(platform)?;
    let index = app
        .index(platform)
        .await
        .context("import this platform's asset index first")?;
    let entry = index
        .catalog
        .bundles
        .get(ATLAS)
        .context("thumbnail/chara is missing from the asset index")?;
    let path = assets::object_path(app.data(), platform, entry)?;
    if !assets::is_cached(&path) {
        let can_fetch = app
            .config
            .upstream
            .get(platform)
            .is_some_and(|u| u.bundle_base_url.is_some());
        ensure!(
            can_fetch,
            "cache thumbnail/chara in Assets or configure its upstream URL first"
        );
        tokio::time::timeout(Duration::from_secs(30), app.fetch(platform, entry, &path))
            .await
            .context("fetch thumbnail/chara timed out")?
            .map_err(PrivateError::without_upstream_url)
            .context("fetch thumbnail/chara")?;
    }
    Ok((index, path))
}

async fn missing(
    app: &Shared,
    platform: &str,
    index: &assets::Index,
    path: &Path,
) -> Result<Vec<MissingPortrait>> {
    let present: BTreeSet<String> = serde_json::from_slice(&run("scan", &[path]).await?)
        .context("read the shared thumbnail manifest")?;
    let catalog = account::catalog(app)
        .await
        .map_err(|_| anyhow::anyhow!("load the card master catalog"))?;
    let mut missing = BTreeMap::<&str, MissingPortrait>::new();
    for (&id, row) in &catalog.card_master {
        let Some(asset) = row["assetbundleName"]
            .as_str()
            .filter(|name| store::segment(name))
        else {
            continue;
        };
        if present.contains(asset) {
            continue;
        }
        let Some(entry) = index.bundles.get(&format!("character/member/{asset}")) else {
            continue;
        };
        let portrait = match missing.entry(asset) {
            Entry::Occupied(row) => row.into_mut(),
            Entry::Vacant(row) => {
                let artwork = assets::object_path(app.data(), platform, entry)?;
                let custom_path = override_path(app, platform, asset);
                let artwork_cached = assets::is_cached(&artwork);
                let custom = custom_path.is_file();
                let source = if custom {
                    Some(custom_path)
                } else {
                    artwork_cached.then_some(artwork)
                };
                row.insert(MissingPortrait {
                    asset_name: asset.into(),
                    cards: Vec::new(),
                    custom,
                    artwork_cached,
                    source,
                })
            }
        };
        portrait.cards.push(Card {
            id,
            name: row["prefix"].as_str().unwrap_or_default().into(),
        });
    }
    let mut missing: Vec<_> = missing.into_values().collect();
    missing.sort_by_key(|item| item.cards[0].id);
    Ok(missing)
}

pub async fn scan(app: &Shared, platform: &str) -> Result<Vec<MissingPortrait>> {
    let (index, path) = atlas(app, platform).await?;
    missing(app, platform, &index.catalog, &path).await
}

fn validate_override(platform: &str, asset: &str) -> Result<()> {
    store::validate_platform(platform)?;
    ensure!(store::segment(asset), "invalid card artwork name");
    Ok(())
}

pub async fn save_override(app: &Shared, platform: &str, asset: &str, image: &[u8]) -> Result<()> {
    validate_override(platform, asset)?;
    let _guard = app.mutations.lock().await;
    let index = app
        .index(platform)
        .await
        .context("asset index unavailable")?;
    ensure!(
        index
            .catalog
            .bundles
            .contains_key(&format!("character/member/{asset}")),
        "index this card's full artwork bundle first"
    );
    let input = tempfile::NamedTempFile::new()?;
    tokio::fs::write(input.path(), image).await?;
    let png = run("normalize", &[input.path()]).await?;
    store::write(&override_path(app, platform, asset), &png)
}

pub async fn remove_override(app: &Shared, platform: &str, asset: &str) -> Result<()> {
    validate_override(platform, asset)?;
    let _guard = app.mutations.lock().await;
    match tokio::fs::remove_file(override_path(app, platform, asset)).await {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

pub async fn regenerate(app: Shared, platform: String) -> Result<Vec<String>> {
    let _guard = app.mutations.lock().await;
    let (index, path) = atlas(&app, &platform).await?;
    let candidates = missing(&app, &platform, &index.catalog, &path).await?;
    let sources: Vec<_> = candidates
        .iter()
        .filter_map(|item| {
            Some(Source {
                name: &item.asset_name,
                path: item.source.as_deref()?,
                custom: item.custom,
            })
        })
        .collect();
    if sources.is_empty() {
        return Ok(Vec::new());
    }
    let work = tempfile::tempdir()?;
    let plan = work.path().join("portraits.json");
    let output = work.path().join("chara.bundle");
    tokio::fs::write(&plan, serde_json::to_vec(&sources)?).await?;
    let result: Rebuilt = serde_json::from_slice(&run("build", &[&path, &output, &plan]).await?)
        .context("read rebuilt thumbnail metadata")?;
    ensure!(
        result.file_size <= assets::BUNDLE_LIMIT as u64,
        "rebuilt atlas exceeds the bundle limit"
    );
    let bytes = tokio::fs::read(output).await?;
    let identity = store::revision(&bytes)[..32].to_owned();
    let mut entry = index.catalog.bundles[ATLAS].clone();
    entry.hash = identity.clone();
    entry.cache_file_name = identity;
    entry.file_size = result.file_size;
    entry.crc = result.crc;
    entry.is_builtin = false;
    admin::install_bundle(&app, platform, entry, Body::from(bytes)).await?;
    Ok(sources.iter().map(|item| item.name.to_owned()).collect())
}
