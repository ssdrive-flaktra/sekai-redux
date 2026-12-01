use anyhow::{Result, ensure};
use axum::http::HeaderValue;
use serde::Deserialize;

#[derive(Clone, Copy, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub read_chunk_bytes: usize,
    pub upstream_concurrency: usize,
    pub cache_max_age_seconds: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            read_chunk_bytes: 256 * 1024,
            upstream_concurrency: 8,
            cache_max_age_seconds: 0,
        }
    }
}

impl Settings {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            (8192..=4 * 1024 * 1024).contains(&self.read_chunk_bytes),
            "asset_delivery.read_chunk_bytes must be between 8192 and 4194304"
        );
        ensure!(
            (1..=128).contains(&self.upstream_concurrency),
            "asset_delivery.upstream_concurrency must be between 1 and 128"
        );
        ensure!(
            self.cache_max_age_seconds <= 31_536_000,
            "asset_delivery.cache_max_age_seconds must not exceed one year"
        );
        Ok(())
    }

    pub fn cache_control(&self) -> HeaderValue {
        HeaderValue::from_str(&format!(
            "public, max-age={}, must-revalidate, no-transform",
            self.cache_max_age_seconds
        ))
        .expect("cache age is an integer")
    }
}