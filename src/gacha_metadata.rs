use crate::{Indexed, Shared, assets, collectibles, master, store};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Component, Path},
    process::Stdio,
    sync::Arc,
    time::Duration,
};

const BUNDLE: &str = "gacha/meta_data";

#[derive(Serialize, Deserialize)]
struct Backup {
    target: String,
    backup: Option<String>,
}

pub fn recover(data: &Path) -> Result<()> {
    let directory = data.join("gacha-metadata/transaction");
    let journal = directory.join("journal.json");
    if !journal.exists() {
        return Ok(());
    }
    let entries: Vec<Backup> = serde_json::from_slice(&fs::read(&journal)?)?;
    for entry in entries {
        ensure!(
            Path::new(&entry.target)
                .components()
                .all(|part| matches!(part, Component::Normal(_))),
            "invalid gacha recovery path"
        );
        let target = data.join(entry.target);
        if let Some(backup) = entry.backup {
            ensure!(store::segment(&backup), "invalid gacha backup filename");
            store::write(&target, &fs::read(directory.join(backup))?)?;
        } else if target.exists() {
            fs::remove_file(target)?;
        }
    }
    fs::remove_file(journal)?;
    Ok(())
}

fn publish(data: &Path, files: Vec<(String, Vec<u8>)>) -> Result<()> {
    let directory = data.join("gacha-metadata/transaction");
    ensure!(
        !directory.join("journal.json").exists(),
        "restart the server to recover the previous gacha update"
    );
    let mut backups = Vec::new();
    for (position, (target, _)) in files.iter().enumerate() {
        let backup = match fs::read(data.join(target)) {
            Ok(bytes) => {
                let name = format!("{position}.bin");
                store::write(&directory.join(&name), &bytes)?;
                Some(name)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        backups.push(Backup {
            target: target.clone(),
            backup,
        });
    }
    store::write(
        &directory.join("journal.json"),
        &serde_json::to_vec(&backups)?,
    )?;
    let result = (|| -> Result<()> {
        for (target, bytes) in files {
            store::write(&data.join(target), &bytes)?;
        }
        fs::remove_file(directory.join("journal.json"))?;
        Ok(())
    })();
    if let Err(error) = result {
        recover(data).context("roll back gacha registration")?;
        return Err(error);
    }
    Ok(())
}

fn template_map(data: &Path) -> Result<BTreeMap<String, u64>> {
    match fs::read(data.join("gacha-metadata/templates.json")) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(error) => Err(error.into()),
    }
}

pub async fn create(app: Shared, edit: collectibles::NewBanner) -> Result<Value> {
    let _guard = app.mutations.lock().await;
    let template = edit
        .template_id
        .context("select the gacha being duplicated as template_id")?;
    let id = edit.id;
    let target = edit.asset_name().to_owned();
    let donor = collectibles::banner_asset(&app.master(), template)?;
    let catalog = crate::account::catalog(&app)
        .await
        .map_err(|_| anyhow::anyhow!("could not load the card catalog"))?;
    let temporary = tempfile::tempdir()?;
    let split = master::numbered_split(&app.master(), "04")?;
    let original = fs::read(app.master().join(&split))?;
    store::write(&temporary.path().join(&split), &original)?;
    let directory = temporary.path().to_owned();
    tokio::task::spawn_blocking(move || collectibles::add_banner(&directory, &catalog, edit))
        .await??;
    let master_bytes = fs::read(temporary.path().join(&split))?;
    apply(
        &app,
        id,
        &target,
        Some((template, donor)),
        true,
        Some((split, master_bytes)),
    )
    .await
}

pub async fn inspect(app: Shared, id: u64, template: Option<u64>) -> Result<Value> {
    let _guard = app.mutations.lock().await;
    let target = collectibles::banner_asset(&app.master(), id)?;
    let template = template.or(template_map(app.data())?.get(&id.to_string()).copied());
    let donor = template
        .map(|id| -> Result<_> { Ok((id, collectibles::banner_asset(&app.master(), id)?)) })
        .transpose()?;
    apply(&app, id, &target, donor, false, None).await
}

pub async fn register(app: Shared, id: u64, template: Option<u64>) -> Result<Value> {
    let _guard = app.mutations.lock().await;
    let target = collectibles::banner_asset(&app.master(), id)?;
    let template = template
        .or(template_map(app.data())?.get(&id.to_string()).copied())
        .context("choose a template gacha ID")?;
    let donor = collectibles::banner_asset(&app.master(), template)?;
    apply(&app, id, &target, Some((template, donor)), true, None).await
}

async fn apply(
    app: &Shared,
    id: u64,
    target: &str,
    template: Option<(u64, String)>,
    register: bool,
    master_update: Option<(String, Vec<u8>)>,
) -> Result<Value> {
    let temporary = tempfile::tempdir()?;
    let root = temporary.path();
    for platform in ["ios", "android"] {
        let index = app
            .index(platform)
            .await
            .with_context(|| format!("import the {platform} asset index first"))?;
        let entry = index
            .catalog
            .bundles
            .get(BUNDLE)
            .with_context(|| format!("{platform} index is missing gacha/meta_data"))?;
        let path = assets::object_path(app.data(), platform, entry)?;
        if !assets::is_cached_async(&path).await {
            let base = app
                .config
                .upstream
                .get(platform)
                .and_then(|upstream| upstream.bundle_base_url.as_ref())
                .with_context(|| {
                    format!("fetch {platform} gacha/meta_data or configure its upstream URL")
                })?;
            assets::fetch(&app.client, base, BUNDLE, entry.file_size, &path).await?;
        }
        ensure!(
            fs::metadata(&path)?.len() <= 64 * 1024 * 1024,
            "gacha metadata bundle exceeds 64 MiB"
        );
        tokio::fs::create_dir_all(root.join(platform)).await?;
        tokio::fs::copy(&path, root.join(platform).join("input.bundle")).await?;
        store::write(
            &root.join(platform).join("input.json"),
            &serde_json::to_vec(entry)?,
        )?;
    }
    for (name, source) in [
        (
            "gacha_metadata.py",
            include_str!("../tools/gacha_metadata.py"),
        ),
        (
            "bundles.py",
            include_str!("../tools/bundle_editor/bundles.py"),
        ),
        (
            "cri_audio.py",
            include_str!("../tools/bundle_editor/cri_audio.py"),
        ),
    ] {
        store::write(&root.join(name), source.as_bytes())?;
    }
    store::write(
        &root.join("plan.json"),
        &serde_json::to_vec(
            &json!({"mode":if register {"register"} else {"inspect"},"target":target,"template":template.as_ref().map(|(_,name)|name)}),
        )?,
    )?;
    let python = std::env::var_os("SEKAI_REDUX_GACHA_PYTHON")
        .or_else(|| std::env::var_os("SEKAI_REDUX_SONG_PYTHON"))
        .or_else(|| std::env::var_os("SEKAI_REDUX_THUMBNAIL_PYTHON"))
        .unwrap_or_else(|| "python3".into());
    let output = tokio::time::timeout(
        Duration::from_secs(90),
        tokio::process::Command::new(python)
            .arg("-B")
            .arg(root.join("gacha_metadata.py"))
            .arg(root)
            .stdin(Stdio::null())
            .env_remove("SEKAI_REDUX_ADMIN_TOKEN")
            .env_remove("SEKAI_REDUX_DIARKIS_TOKEN")
            .kill_on_drop(true)
            .output(),
    )
    .await
    .context("gacha metadata worker timed out")?
    .context("configure SEKAI_REDUX_GACHA_PYTHON with the bundle editor dependencies")?;
    ensure!(
        output.status.success(),
        "gacha metadata: {}",
        String::from_utf8_lossy(&output.stderr)
            .lines()
            .last()
            .unwrap_or("worker failed")
    );
    let mut result: Value = serde_json::from_slice(&fs::read(root.join("result.json"))?)?;
    result["id"] = json!(id);
    result["template_id"] = json!(template.as_ref().map(|(id, _)| id));
    if !register {
        return Ok(result);
    }
    let versions = app.versions().await;
    let mut indexes = app.published.read().await.indexes.clone();
    let mut files = Vec::new();
    for item in result["platforms"]
        .as_array()
        .context("worker omitted platform status")?
    {
        if item["changed"] != true {
            continue;
        }
        let platform = item["platform"]
            .as_str()
            .context("invalid worker platform")?;
        store::validate_platform(platform)?;
        let entry: assets::Entry = serde_json::from_value(item["entry"].clone())?;
        ensure!(
            entry.bundle_name == BUNDLE,
            "worker returned a different bundle"
        );
        let bytes = fs::read(root.join(platform).join("output.bundle"))?;
        ensure!(
            entry.file_size == bytes.len() as u64,
            "gacha metadata upload size mismatch"
        );
        let (index, path) =
            assets::prepare_upload(app.data(), platform, &app.config.game.asset_version, &entry)?;
        store::write(&path, &bytes)?;
        files.push((
            format!("assets/{platform}/index.json"),
            serde_json::to_vec(&index)?,
        ));
        indexes.insert(
            platform.to_owned(),
            Arc::new(Indexed::new(index, &versions.asset_version)?),
        );
    }
    let mut templates = template_map(app.data())?;
    if let Some((template, _)) = template {
        templates.insert(id.to_string(), template);
    }
    files.push((
        "gacha-metadata/templates.json".into(),
        serde_json::to_vec(&templates)?,
    ));
    if let Some((split, bytes)) = master_update {
        files.push((format!("master/{split}"), bytes));
    }
    let mut published = app.published.write().await;
    publish(app.data(), files)?;
    published.indexes = indexes;
    drop(published);
    *app.references.lock().await = None;
    *app.catalog.lock().await = None;
    app.tips.lock().await.invalidate();
    Ok(result)
}