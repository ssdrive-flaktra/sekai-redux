use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{fs, io::Write, path::Path};

pub fn segment(value: &str) -> bool {
    !value.is_empty()
        && value != "."
        && value != ".."
        && value.len() <= 150
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

pub fn bundle_path(value: &str) -> bool {
    value.len() <= 512
        && value.split('/').all(|part| {
            !matches!(part.trim_matches(' '), "" | "." | "..")
                && part.len() <= 150
                && part
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b" ._-".contains(&c))
        })
}

pub fn revision(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

pub fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().context("storage path has no parent")?;
    fs::create_dir_all(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist(path)
        .with_context(|| format!("publish {}", path.display()))?;
    Ok(())
}

pub fn validate_platform(platform: &str) -> Result<()> {
    ensure!(
        matches!(platform, "ios" | "android"),
        "expected ios or android"
    );
    Ok(())
}
