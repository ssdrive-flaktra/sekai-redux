use crate::{codec, store};
use anyhow::{Context, Result, ensure};
use axum::body::Body;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs,
    path::{Path, PathBuf},
};
use tokio::io::AsyncWriteExt;

pub const INDEX_LIMIT: usize = 128 * 1024 * 1024;
pub const BUNDLE_LIMIT: usize = 512 * 1024 * 1024;
const BUNDLE_MARKER: [u8; 4] = [0x10, 0, 0, 0];
const MARKER_SIZE: u64 = BUNDLE_MARKER.len() as u64;
const WRAPPED_HEADER_SIZE: u64 = MARKER_SIZE + 128;
const WIRE_LIMIT: u64 = BUNDLE_LIMIT as u64 + MARKER_SIZE;

pub enum FetchOutcome {
    Cached,
    Fetched { warning: Option<String> },
}

#[derive(Clone, Default, Deserialize)]
pub struct Upstream {
    pub index_url: Option<reqwest::Url>,
    pub bundle_base_url: Option<reqwest::Url>,
    #[serde(default)]
    pub fetch_on_miss: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub bundle_name: String,
    pub cache_file_name: String,
    pub cache_directory_name: String,
    pub category: String,
    pub hash: String,
    pub crc: u32,
    pub file_size: u64,
    pub dependencies: Vec<String>,
    pub is_builtin: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Entry {
    fn validate(&self) -> Result<()> {
        ensure!(
            store::bundle_path(&self.bundle_name),
            "invalid bundle path {}",
            self.bundle_name
        );
        ensure!(
            store::segment(&self.hash)
                && store::segment(&self.cache_file_name)
                && (self.cache_directory_name.is_empty()
                    || store::segment(&self.cache_directory_name)),
            "invalid hash or cache name for {}",
            self.bundle_name
        );
        ensure!(
            self.dependencies
                .iter()
                .all(|name| store::bundle_path(name)),
            "invalid dependency path for {}",
            self.bundle_name
        );
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
pub struct Index {
    pub version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub os: Option<String>,
    pub bundles: BTreeMap<String, Entry>,
    #[serde(flatten)]
    extra: BTreeMap<String, Value>,
}

impl Index {
    fn validate(&self, platform: &str, version: &str) -> Result<()> {
        ensure!(
            self.version == version,
            "index version {} does not match configured version {version}",
            self.version
        );
        if let Some(os) = &self.os {
            ensure!(
                os.eq_ignore_ascii_case(platform),
                "index platform {os} does not match {platform}"
            );
        }
        for (name, entry) in &self.bundles {
            ensure!(
                name == &entry.bundle_name,
                "index key does not match bundleName for {name}"
            );
            entry.validate()?;
        }
        Ok(())
    }

    pub fn closure(&self, roots: impl IntoIterator<Item = String>) -> BTreeSet<String> {
        let mut todo: VecDeque<_> = roots.into_iter().collect();
        let mut found = BTreeSet::new();
        while let Some(name) = todo.pop_front() {
            if let Some(entry) = self.bundles.get(&name)
                && found.insert(name)
            {
                todo.extend(entry.dependencies.iter().cloned());
            }
        }
        found
    }
}

fn platform_dir(data: &Path, platform: &str) -> Result<PathBuf> {
    store::validate_platform(platform)?;
    Ok(data.join("assets").join(platform))
}

pub fn load(data: &Path, platform: &str, version: &str) -> Result<Index> {
    let path = platform_dir(data, platform)?.join("index.json");
    let bytes = fs::read(&path)
        .with_context(|| format!("load index at {}; import it first", path.display()))?;
    let index: Index = serde_json::from_slice(&bytes)?;
    ensure!(
        index.version == version,
        "stored index is for version {}",
        index.version
    );
    Ok(index)
}

pub fn save(data: &Path, platform: &str, index: &Index) -> Result<()> {
    store::write(
        &platform_dir(data, platform)?.join("index.json"),
        &serde_json::to_vec(index)?,
    )
}

pub fn import(
    data: &Path,
    platform: &str,
    bytes: Vec<u8>,
    version: &str,
    replace: bool,
) -> Result<usize> {
    let index = parse_import(data, platform, bytes, version, replace)?;
    save(data, platform, &index)?;
    Ok(index.bundles.len())
}

pub fn parse_import(
    data: &Path,
    platform: &str,
    bytes: Vec<u8>,
    version: &str,
    replace: bool,
) -> Result<Index> {
    let directory = platform_dir(data, platform)?;
    ensure!(
        replace || !directory.join("index.json").exists(),
        "an index already exists; explicit replacement is required"
    );
    ensure!(bytes.len() <= INDEX_LIMIT, "index exceeds 128 MiB");
    let index: Index = serde_json::from_value(codec::index_input(bytes)?)
        .context("parse AssetBundleInfo fields")?;
    index.validate(platform, version)?;
    Ok(index)
}

pub fn object_path(data: &Path, platform: &str, entry: &Entry) -> Result<PathBuf> {
    let key = store::revision(
        format!(
            "{}\n{}\n{}\n{}\n{}\n{}",
            entry.bundle_name,
            entry.hash,
            entry.cache_directory_name,
            entry.cache_file_name,
            entry.crc,
            entry.file_size
        )
        .as_bytes(),
    );
    Ok(platform_dir(data, platform)?.join("objects").join(key))
}

pub fn is_cached(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|metadata| metadata.is_file() && metadata.len() <= WIRE_LIMIT)
}

pub async fn is_cached_async(path: &Path) -> bool {
    tokio::fs::metadata(path)
        .await
        .is_ok_and(|metadata| metadata.is_file() && metadata.len() <= WIRE_LIMIT)
}

fn is_wrapped_size(wire_size: u64, indexed_size: u64) -> bool {
    wire_size >= WRAPPED_HEADER_SIZE && wire_size.checked_sub(MARKER_SIZE) == Some(indexed_size)
}

pub fn prepare_upload(
    data: &Path,
    platform: &str,
    version: &str,
    entry: &Entry,
) -> Result<(Index, PathBuf)> {
    entry.validate()?;
    ensure!(
        entry.file_size > 0 && entry.file_size <= BUNDLE_LIMIT as u64,
        "upload must be between 1 byte and 512 MiB"
    );
    let mut index = load(data, platform, version)?;
    ensure!(
        entry
            .dependencies
            .iter()
            .all(|dep| dep != &entry.bundle_name && index.bundles.contains_key(dep)),
        "all dependencies must already be indexed for this platform"
    );
    if let Some(old) = index.bundles.get(&entry.bundle_name) {
        ensure!(
            old.hash != entry.hash && old.cache_file_name != entry.cache_file_name,
            "replacement bundles must have a new hash and cacheFileName"
        );
    }
    let path = object_path(data, platform, entry)?;
    index
        .bundles
        .insert(entry.bundle_name.clone(), entry.clone());
    ensure!(
        !index
            .closure(entry.dependencies.clone())
            .contains(&entry.bundle_name),
        "cyclic dependencies"
    );
    Ok((index, path))
}

pub async fn upstream_index(client: &reqwest::Client, url: &reqwest::Url) -> Result<Vec<u8>> {
    let mut response = client.get(url.clone()).send().await?.error_for_status()?;
    ensure!(
        response.status() == reqwest::StatusCode::OK,
        "upstream index must return HTTP 200"
    );
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            bytes.len() + chunk.len() <= INDEX_LIMIT,
            "upstream index exceeds 128 MiB"
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

pub async fn fetch(
    client: &reqwest::Client,
    base: &reqwest::Url,
    name: &str,
    size: u64,
    path: &Path,
) -> Result<FetchOutcome> {
    if is_cached_async(path).await {
        return Ok(FetchOutcome::Cached);
    }
    let mut url = base.clone();
    url.path_segments_mut()
        .map_err(|_| anyhow::anyhow!("invalid upstream base URL"))?
        .pop_if_empty()
        .extend(name.split('/'));
    let mut response = client.get(url).send().await?.error_for_status()?;
    ensure!(
        response.status() == reqwest::StatusCode::OK,
        "upstream bundle must return HTTP 200"
    );
    let upstream_length = response.content_length();
    ensure!(
        upstream_length.is_none_or(|len| len <= WIRE_LIMIT),
        "upstream bundle exceeds the download limit of {WIRE_LIMIT} bytes"
    );
    let (mut file, staging) = stage(path).await?;
    let mut written = 0;
    let mut marker = [0; BUNDLE_MARKER.len()];
    while let Some(chunk) = response.chunk().await? {
        let offset = written.min(MARKER_SIZE) as usize;
        let count = (marker.len() - offset).min(chunk.len());
        marker[offset..offset + count].copy_from_slice(&chunk[..count]);
        stream_chunk(&mut file, &chunk, &mut written, WIRE_LIMIT).await?;
    }
    publish(
        file,
        staging,
        path,
        written,
        upstream_length.unwrap_or(written),
    )
    .await?;
    let warning = (written != size && !(marker == BUNDLE_MARKER && is_wrapped_size(written, size)))
        .then(|| {
            tracing::warn!(
                bundle = name,
                indexed_bytes = size,
                upstream_bytes = written,
                "cached upstream bundle with a different size than indexed"
            );
            format!("Indexed {size} bytes, received and cached {written} bytes")
        });
    Ok(FetchOutcome::Fetched { warning })
}

pub async fn upload(mut body: Body, size: u64, path: &Path) -> Result<()> {
    let (mut file, staging) = stage(path).await?;
    let mut written = 0;
    let mut marker = [0; BUNDLE_MARKER.len()];
    while let Some(chunk) = body.frame().await {
        if let Ok(chunk) = chunk?.into_data() {
            let offset = written.min(MARKER_SIZE) as usize;
            let count = (marker.len() - offset).min(chunk.len());
            marker[offset..offset + count].copy_from_slice(&chunk[..count]);
            stream_chunk(&mut file, &chunk, &mut written, size + MARKER_SIZE).await?;
        }
    }
    let wrapped = marker == BUNDLE_MARKER && is_wrapped_size(written, size);
    publish(
        file,
        staging,
        path,
        written,
        if wrapped { written } else { size },
    )
    .await
}

use http_body_util::BodyExt;

async fn stage(path: &Path) -> Result<(tokio::fs::File, tempfile::TempPath)> {
    let parent = path.parent().context("bundle path has no parent")?;
    tokio::fs::create_dir_all(parent).await?;
    let (file, staging) = tempfile::NamedTempFile::new_in(parent)?.into_parts();
    Ok((tokio::fs::File::from_std(file), staging))
}

async fn stream_chunk(
    file: &mut tokio::fs::File,
    chunk: &[u8],
    written: &mut u64,
    size: u64,
) -> Result<()> {
    *written += chunk.len() as u64;
    ensure!(
        *written <= size,
        "stream exceeds allowed size of {size} bytes"
    );
    file.write_all(chunk).await?;
    Ok(())
}

async fn publish(
    file: tokio::fs::File,
    staging: tempfile::TempPath,
    path: &Path,
    written: u64,
    size: u64,
) -> Result<()> {
    ensure!(written == size, "expected {size} bytes, received {written}");
    file.sync_all().await?;
    drop(file);
    staging.persist(path)?;
    Ok(())
}
