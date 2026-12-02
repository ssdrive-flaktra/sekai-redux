use crate::{assets, codec, master, store, Indexed, Shared, Versions};
use anyhow::{ensure, Context, Result};
use axum::{body::Body, http::HeaderMap};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};
use uuid::Uuid;

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Difficulty {
    pub name: String,
    pub level: u64,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub music_id: u64,
    pub title: String,
    #[serde(default)]
    pub artist: String,
    pub template_id: u64,
    pub difficulties: Vec<Difficulty>,
    pub publish: bool,
    #[serde(default = "default_lead_in")]
    pub lead_in_seconds: f64,
    #[serde(default = "default_tail")]
    pub tail_silence_seconds: f64,
}

fn default_lead_in() -> f64 {
    9.0
}

fn default_tail() -> f64 {
    1.0
}

fn has_master(job: &Job) -> bool {
    job.files.contains("chart_master") || job.files.contains("chart")
}

fn source_file(kind: &str) -> Result<(String, u64)> {
    Ok(match kind {
        "audio" => ("audio.mp3".into(), 128 * 1024 * 1024),
        "jacket" => ("jacket.image".into(), 32 * 1024 * 1024),
        "chart" => ("chart.sus".into(), 16 * 1024 * 1024),
        _ => {
            let name = kind
                .strip_prefix("chart_")
                .context("unknown source file kind")?;
            ensure!(
                ["easy", "normal", "hard", "expert", "master", "append"].contains(&name),
                "unknown chart difficulty"
            );
            (format!("chart-{name}.sus"), 16 * 1024 * 1024)
        }
    })
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Job {
    pub id: String,
    pub input: Input,
    pub phase: String,
    pub message: String,
    pub files: BTreeSet<String>,
    pub result: Option<Value>,
    pub created_at: u64,
    pub updated_at: u64,
}

#[derive(Deserialize, Serialize)]
struct RecoveryFile {
    path: PathBuf,
    backup: Option<String>,
}

fn recover(data: &Path, directory: &Path, committed: bool) -> Result<()> {
    let journal = directory.join("transaction.json");
    let bytes = match fs::read(&journal) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let files: Vec<RecoveryFile> = serde_json::from_slice(&bytes)?;
    if !committed {
        for file in &files {
            ensure!(
                file.path
                    .components()
                    .all(|part| matches!(part, std::path::Component::Normal(_))),
                "invalid recovery path"
            );
            let target = data.join(&file.path);
            if let Some(backup) = &file.backup {
                ensure!(store::segment(backup), "invalid recovery backup");
                store::write(&target, &fs::read(directory.join(backup))?)?;
            } else {
                match fs::remove_file(target) {
                    Ok(()) => (),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
                    Err(error) => return Err(error.into()),
                }
            }
        }
    }
    fs::remove_file(journal)?;
    for file in files {
        if let Some(backup) = file.backup {
            let _ = fs::remove_file(directory.join(backup));
        }
    }
    Ok(())
}

impl Job {
    fn active(&self) -> bool {
        matches!(
            self.phase.as_str(),
            "templates" | "generating" | "publishing"
        )
    }
    fn directory(&self, app: &Shared) -> PathBuf {
        app.data().join("song-imports").join(&self.id)
    }
    fn save(&mut self, data: &Path) -> Result<()> {
        self.updated_at = crate::account::now();
        store::write(
            &data.join("song-imports/current.json"),
            &serde_json::to_vec(self)?,
        )
    }
}

pub fn restore(data: &Path) -> Result<Option<Job>> {
    let path = data.join("song-imports/current.json");
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut job: Job = serde_json::from_slice(&bytes)?;
    ensure!(
        Uuid::parse_str(&job.id).is_ok(),
        "invalid saved song import ID"
    );
    recover(
        data,
        &data.join("song-imports").join(&job.id),
        job.phase == "done",
    )?; 
    job = serde_json::from_slice(&fs::read(data.join("song-imports/current.json"))?)?;
    if job.active() {
        job.phase = "interrupted".into();
        job.message = "server stopped error".into();
        job.save(data)?;
    }
    Ok(Some(job))
}

pub async fn status(app: &Shared) -> Value {
    json!({"job":app.song_import.lock().await.clone()})
}

pub async fn create(app: &Shared, input: Input) -> Result<Job> {
    ensure!(
        input.tail_silence_seconds.is_finite()
            && (0.0..=30.0).contains(&input.tail_silence_seconds),
        "sil must be less than 30"
    );
    ensure!(
        input.lead_in_seconds.is_finite() && (0.0..=30.0).contains(&input.lead_in_seconds),
        "lead in must be less than 30"
    );
    ensure!(
        (1..=i32::MAX as u64).contains(&input.music_id),
        "enter a positive 32-bit song ID"
    );
    ensure!(
        !input.title.trim().is_empty() && input.title.chars().count() <= 160,
        "title cannot be under 1 or over 160"
    );
    ensure!(
        input.artist.chars().count() <= 160,
        "artist must be max 160 characters"
    );
    ensure!(
        (1..=6).contains(&input.difficulties.len()),
        "select one to six difficulties"
    );
    let mut names = BTreeSet::new();
    for difficulty in &input.difficulties {
        ensure!(
            matches!(
                difficulty.name.as_str(),
                "easy" | "normal" | "hard" | "expert" | "master" | "append"
            ) && names.insert(&difficulty.name)
                && (1..=99).contains(&difficulty.level),
            "select unique difficulties and valid level values"
        );
    }
    let mut current = app.song_import.lock().await;
    ensure!(
        current
            .as_ref()
            .is_none_or(|job| !job.active() && job.phase != "uploading"),
        "finish the current import first"
    );
    for platform in ["ios", "android"] {
        ensure!(
            app.index(platform).await.is_some(),
            "import {platform} asset index first"
        );
    }
    let catalog = crate::account::catalog(app)
        .await
        .map_err(|_| anyhow::anyhow!("load the song masters first"))?;
    ensure!(
        !catalog.songs.contains_key(&input.music_id),
        "song ID already exists"
    );
    ensure!(
        catalog
            .songs
            .get(&input.template_id)
            .is_some_and(|row| row["categories"]
                .as_array()
                .is_some_and(|modes| modes.iter().any(|mode| mode == "image"))),
        "select an image-capable song template"
    );
    let mut job = Job {
        id: Uuid::new_v4().to_string(),
        input,
        phase: "uploading".into(),
        message: "upload the files"
            .into(),
        files: BTreeSet::new(),
        result: None,
        created_at: crate::account::now(),
        updated_at: crate::account::now(),
    };
    fs::create_dir_all(job.directory(app))?;
    job.save(app.data())?;
    *current = Some(job.clone());
    Ok(job)
}

pub async fn discard(app: &Shared) -> Result<()> {
    let mut current = app.song_import.lock().await;
    ensure!(
        current.as_ref().is_none_or(|job| !job.active()),
        "wait for the running import to finish"
    );
    ensure!(
        current
            .as_ref()
            .is_none_or(|job| !job.directory(app).join("transaction.json").exists()),
        "restart the server to recover the interrupted publication first"
    );
    match fs::remove_file(app.data().join("song-imports/current.json")) {
        Ok(()) => (),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
        Err(error) => return Err(error.into()),
    }
    *current = None;
    Ok(())
}

pub async fn upload(
    app: &Shared,
    id: &str,
    kind: &str,
    headers: HeaderMap,
    body: Body,
) -> Result<Job> {
    let (filename, limit) = source_file(kind)?;
    let size = headers
        .get("content-length")
        .and_then(|h| h.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok())
        .context("Content-Length is required")?;
    ensure!(
        size > 0 && size <= limit,
        "{kind} must contain 1-{limit} bytes"
    );
    let mut current = app.song_import.lock().await;
    let job = current
        .as_mut()
        .filter(|job| job.id == id)
        .context("song import not found")?;
    ensure!(
        matches!(job.phase.as_str(), "uploading" | "failed" | "interrupted"),
        "this import is not accepting uploads"
    );
    assets::upload(body, size, &job.directory(app).join(filename)).await?;
    job.files.insert(kind.to_owned());
    job.phase = "uploading".into();
    job.message =
        format!("received {kind}");
    job.save(app.data())?;
    Ok(job.clone())
}

pub async fn start(app: Shared, id: String) -> Result<Job> {
    let job = {
        let mut current = app.song_import.lock().await;
        let job = current
            .as_mut()
            .filter(|job| job.id == id)
            .context("song import not found")?;
        ensure!(
            !job.active() && job.phase != "done",
            "this import is already running or complete"
        );
        ensure!(
            !job.directory(&app).join("transaction.json").exists(),
            "restart the server to recover the interrupted publication first"
        );
        ensure!(
            job.files.contains("audio") && job.files.contains("jacket") && has_master(job),
            "upload the files first"
        );
        job.phase = "templates".into();
        job.message = "preparing templates".into();
        job.save(app.data())?;
        job.clone()
    };
    let response = job.clone();
    tokio::spawn(async move {
        if let Err(error) = run(&app, job).await {
            tracing::warn!(error=%error, "custom song import failed");
            let mut current = app.song_import.lock().await;
            if let Some(job) = current.as_mut() {
                job.phase = "failed".into();
                job.message = format!("{error:#}");
                if let Err(error) = job.save(app.data()) {
                    tracing::error!(%error,"persist custom song failure");
                }
            }
        }
    });
    Ok(response)
}

async fn phase(app: &Shared, name: &str, message: &str) -> Result<()> {
    let mut current = app.song_import.lock().await;
    let job = current.as_mut().context("import disappeared")?;
    job.phase = name.into();
    job.message = message.into();
    job.save(app.data())
}

async fn run(app: &Shared, job: Job) -> Result<()> {
    let directory = job.directory(app);
    let _guard = app.mutations.lock().await;
    let split = master::numbered_split(&app.master(), "02")?;
    let bytes = fs::read(app.master().join(&split))?;
    let revision = store::revision(&bytes);
    store::write(&directory.join("master").join(&split), &bytes)?;
    drop(_guard);
    let templates = [
        ("long", "music/long/vs_0596_01"),
        ("short", "music/short/vs_0596_01"),
        ("jacket", "music/jacket/jacket_s_596"),
        ("score", "music/music_score/0001_01"),
    ];
    for platform in ["ios", "android"] {
        let index = app
            .index(platform)
            .await
            .context("platform index disappeared")?;
        for (role, name) in templates {
            phase(
                app,
                "templates",
                &format!("preparing {platform} {role} template"),
            )
            .await?;
            let entry = index
                .catalog
                .bundles
                .get(name)
                .with_context(|| format!("{platform} index is missing template {name}"))?;
            let path = assets::object_path(app.data(), platform, entry)?;
            if !assets::is_cached_async(&path).await {
                app.fetch(platform, entry, &path).await?;
            }
            let target = directory
                .join("templates")
                .join(platform)
                .join(format!("{role}.bundle"));
            tokio::fs::create_dir_all(target.parent().unwrap()).await?;
            tokio::fs::copy(path, &target).await?;
            store::write(&target.with_extension("json"), &serde_json::to_vec(entry)?)?;
        }
    }
    phase(
        app,
        "generating",
        "encoding audio and building bundles, this will take a bit",
    )
    .await?;
    store::write(
        &directory.join("plan.json"),
        &serde_json::to_vec(&job.input)?,
    )?;
    let worker_dir = directory.join("worker");
    for (name, text) in [
        ("song_import.py", include_str!("../tools/song_import.py")),
        (
            "bundles.py",
            include_str!("../tools/bundle_editor/bundles.py"),
        ),
        (
            "cri_audio.py",
            include_str!("../tools/bundle_editor/cri_audio.py"),
        ),
    ] {
        store::write(&worker_dir.join(name), text.as_bytes())?;
    }
    let python = std::env::var_os("SEKAI_REDUX_SONG_PYTHON")
        .or_else(|| std::env::var_os("SEKAI_REDUX_THUMBNAIL_PYTHON"))
        .unwrap_or_else(|| "python3".into());
    let output = tokio::time::timeout(
        Duration::from_secs(1200),
        tokio::process::Command::new(python)
            .arg("-B")
            .arg(worker_dir.join("song_import.py"))
            .arg(&directory)
            .env_remove("SEKAI_REDUX_ADMIN_TOKEN")
            .env_remove("SEKAI_REDUX_DIARKIS_TOKEN")
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .context("song generation timed out after 20 minutes")?
    .context("configure SEKAI_REDUX_SONG_PYTHON")?;
    ensure!(
        output.status.success(),
        "worker is {}",
        String::from_utf8_lossy(&output.stderr)
            .lines()
            .last()
            .unwrap_or("python exited without details")
    );
    let result: Value = serde_json::from_slice(&fs::read(directory.join("result.json"))?)?;
    phase(
        app,
        "publishing",
        "validating",
    )
    .await?;
    publish(app, job, &directory, &split, &revision, result).await
}

fn prepare_master(directory: &Path, input: &Input, result: &Value) -> Result<Vec<u64>> {
    let notes = result["notes"]
        .as_u64()
        .filter(|n| (1..=100000).contains(n))
        .context("worker returned an invalid note count")?;
    master::add_song(
        directory,
        master::Song {
            template_id: input.template_id,
            music_id: input.music_id,
            title: input.title.clone(),
            jacket: format!("jacket_s_{}", input.music_id),
            audio: format!("vs_{:04}_01", input.music_id),
            difficulties: ["easy", "normal", "hard", "expert", "master", "append"]
                .iter()
                .map(|name| {
                    let level = input
                        .difficulties
                        .iter()
                        .find(|d| d.name == *name)
                        .or_else(|| input.difficulties.iter().find(|d| d.name == "master"))
                        .or_else(|| input.difficulties.first())
                        .context("missing difficulty levels")?
                        .level;
                    let count = result["charts"][*name]["notes"].as_u64().unwrap_or(notes);
                    ensure!((1..=100000).contains(&count), "invalid {name} note count");
                    Ok(master::Difficulty {
                        name: (*name).into(),
                        level,
                        notes: count,
                    })
                })
                .collect::<Result<Vec<_>>>()?,
        },
    )?;
    let split = master::numbered_split(directory, "02")?;
    let (_, mut data) = master::read(directory, &split)?;
    let artist = if input.artist.trim().is_empty() {
        result["artist"].as_str().unwrap_or("")
    } else {
        input.artist.trim()
    };
    let artist = if artist.is_empty() {
        "Unknown artist"
    } else {
        artist
    };
    let artist_id = if artist.is_empty() {
        None
    } else {
        let rows = data["musicArtists"]
            .as_array_mut()
            .context("musicArtists table missing")?;
        match rows
            .iter()
            .find(|row| row["name"] == artist)
            .and_then(|r| r["id"].as_u64())
        {
            Some(id) => Some(id),
            None => {
                let id = rows
                    .iter()
                    .filter_map(|row| row["id"].as_u64())
                    .max()
                    .unwrap_or(0)
                    .checked_add(1)
                    .context("artist IDs finished")?;
                rows.push(json!({"id":id,"name":artist,"pronunciation":artist}));
                Some(id)
            }
        }
    };
    for row in data["musics"]
        .as_array_mut()
        .context("musics table missing")?
    {
        if row["id"] == input.music_id {
            row["fillerSec"] = json!(input.lead_in_seconds);
            if let Some(id) = artist_id {
                row["creatorArtistId"] = json!(id);
            }
            for field in ["lyricist", "composer", "arranger"] {
                row[field] = json!("");
            }
        }
    }
    for row in data["musicVocals"]
        .as_array_mut()
        .context("musicVocals table missing")?
    {
        if row["musicId"] == input.music_id {
            row["characters"] = json!([]);
            row["caption"] = json!("Original");
            row["musicVocalType"] = json!("original_song");
        }
    }
    let rows = data["playLevelScores"]
        .as_array_mut()
        .context("playLevelScores table missing")?;
    let max = rows
        .iter()
        .filter_map(|r| r["playLevel"].as_u64())
        .max()
        .context("score thresholds missing")?;
    let requested = input.difficulties.iter().map(|d| d.level).max().unwrap();
    let mut added = Vec::new();
    for level in max + 1..=requested {
        let defaults: Vec<_> = rows
            .iter()
            .filter(|row| row["playLevel"] == max)
            .cloned()
            .collect();
        for mut row in defaults {
            row["playLevel"] = json!(level);
            rows.push(row);
        }
        added.push(level);
    }
    store::write(&directory.join(split), &codec::encode_master(&data)?)?;
    Ok(added)
}

async fn publish(
    app: &Shared,
    mut job: Job,
    directory: &Path,
    split: &str,
    revision: &str,
    result: Value,
) -> Result<()> {
    let mut current = app.song_import.lock().await;
    let _guard = app.mutations.lock().await;
    ensure!(
        store::revision(&fs::read(app.master().join(split))?) == revision,
        "master data changed"
    );
    let published = app.published.read().await;
    let mut versions = published.versions.clone();
    if job.input.publish {
        versions.data_version = crate::admin::increment_version(&versions.data_version)?;
        versions.asset_version = crate::admin::increment_version(&versions.asset_version)?;
    }
    let indices = published.indexes.clone();
    drop(published);
    let worker = app.clone();
    let root = directory.to_owned();
    let split = split.to_owned();
    let (indexes, done) = tokio::task::spawn_blocking(move || -> Result<_> {
        let added = prepare_master(&root.join("master"),&job.input,&result)?;
        let mut indexes = BTreeMap::new();let mut files = Vec::new();
        let outputs = result["outputs"].as_array().context("worker outputs missing")?;
        ensure!(outputs.len() == 8,"worker must generate eight bundles");
        for platform in ["ios","android"] {
            let source = indices.get(platform).context("platform index disappeared")?;
            let mut index: assets::Index = serde_json::from_value(serde_json::to_value(&*source.catalog)?)?;
            let mut roles = BTreeSet::new();
            for output in outputs.iter().filter(|o|o["platform"] == platform) {
                let role = output["role"].as_str().context("output role missing")?;
                ensure!(matches!(role,"long"|"short"|"jacket"|"score") && roles.insert(role),"invalid/dupe output role");
                let entry: assets::Entry = serde_json::from_value(output["entry"].clone())?;
                let expected = match role {
                    "long"|"short" => format!("music/{role}/vs_{:04}_01",job.input.music_id),
                    "jacket" => format!("music/jacket/jacket_s_{}",job.input.music_id),
                    _ => format!("music/music_score/{:04}_01",job.input.music_id),
                };
                ensure!(entry.bundle_name == expected,"worker output has an unexpected bundle name");
                let bytes = fs::read(root.join("output").join(platform).join(format!("{role}.bundle")))?;
                ensure!(entry.file_size == bytes.len() as u64,"generated fileSize differs from its upload size");
                let (_,path) = assets::prepare_upload(worker.data(),platform,&worker.config.game.asset_version,&entry)?;
                store::write(&path,&bytes)?;
                index.bundles.insert(entry.bundle_name.clone(),entry);
            }
            ensure!(roles.len() == 4,"missing platform bundles");
            files.push((worker.data().join("assets").join(platform).join("index.json"),serde_json::to_vec(&index)?));
            indexes.insert(platform.to_owned(),Arc::new(Indexed::new(index,&versions.asset_version)?));
        }
        files.push((worker.master().join(&split),fs::read(root.join("master").join(split))?));
        files.push((worker.data().join(Versions::FILE),serde_json::to_vec(&versions)?));
        job.phase = "done".into();job.message = "bundles finished, use the gift feature in add music tab to give to players".into();
        job.result = Some(json!({"music_id":job.input.music_id,"notes":result["notes"],"duration":result["duration"],
            "lead_in_seconds":job.input.lead_in_seconds,"tail_silence_seconds":job.input.tail_silence_seconds,
            "charts":result["charts"],"gameplay_duration":result["gameplay_duration"],
            "warnings":result["warnings"],"score_fallback_levels":added,"versions":versions,"published":job.input.publish}));
        job.updated_at = crate::account::now();
        files.push((worker.data().join("song-imports/current.json"),serde_json::to_vec(&job)?));
        let backups: Vec<_> = files.iter().map(|(path,_)| match fs::read(path) {
            Ok(bytes)=>Ok(Some(bytes)),Err(e) if e.kind()==std::io::ErrorKind::NotFound=>Ok(None),Err(e)=>Err(e)
        }).collect::<std::io::Result<_>>()?;
        let mut journal = Vec::new();
        for (n, ((path, _), old)) in files.iter().zip(&backups).enumerate() {
            let backup = if let Some(bytes) = old {
                let name = format!("rollback-{n}.bin");
                store::write(&root.join(&name), bytes)?;
                Some(name)
            } else { None };
            journal.push(RecoveryFile { path:path.strip_prefix(worker.data())?.to_owned(), backup });
        }
        store::write(&root.join("transaction.json"), &serde_json::to_vec(&journal)?)?;
        for (path, bytes) in &files {
            if let Err(error) = store::write(path, bytes) {
                recover(worker.data(), &root, false).context("roll back interrupted custom song publication")?;
                return Err(error);
            }
        }
        if let Err(error) = recover(worker.data(), &root, true) {
            tracing::warn!(%error,"clean up completed custom song transaction");
        }
        Ok((indexes,(job,versions)))
    }).await??;
    let (job, versions) = done;
    let mut published = app.published.write().await;
    published.indexes = indexes;
    published.versions = versions;
    drop(published);
    *app.catalog.lock().await = None;
    *app.references.lock().await = None;
    app.tips.lock().await.invalidate();
    *current = Some(job);
    Ok(())
}
