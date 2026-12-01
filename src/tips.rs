use crate::{codec, master, store};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeSet, fs, path::Path, sync::Arc};
use tempfile::TempPath;

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    enabled: bool,
    custom: Vec<TextTip>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct TextTip {
    title: String,
    description: String,
    from_user_rank: u32,
    to_user_rank: u32,
}

#[derive(Deserialize)]
pub struct Edit {
    revision: String,
    settings: Settings,
}

pub struct State {
    settings: Settings,
    snapshot: Option<(String, Arc<TempPath>)>,
}

impl State {
    const FILE: &str = "loading-tips.json";

    pub fn load(data: &Path) -> Result<Self> {
        let settings = match fs::read(data.join(Self::FILE)) {
            Ok(bytes) => serde_json::from_slice(&bytes).context("read loading-tip settings")?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Settings::default(),
            Err(error) => return Err(error).context("read loading-tip settings"),
        };
        Ok(Self {
            settings,
            snapshot: None,
        })
    }

    pub fn enabled(&self) -> bool {
        self.settings.enabled
    }

    pub fn invalidate(&mut self) {
        self.snapshot = None;
    }

    pub fn inspect(&self) -> Result<Value> {
        Ok(json!({"revision": self.revision()?, "settings": self.settings}))
    }

    fn revision(&self) -> Result<String> {
        Ok(store::revision(&serde_json::to_vec(&self.settings)?))
    }

    pub fn edit(&self, data: &Path, mut edit: Edit) -> Result<Self> {
        ensure!(
            edit.revision == self.revision()?,
            "tip settings changed; reload before saving"
        );
        ensure!(
            edit.settings.custom.len() <= 500,
            "save up to 500 custom tips"
        );
        ensure!(
            !edit.settings.enabled || !edit.settings.custom.is_empty(),
            "add a text tip before enabling custom tips"
        );
        for tip in &mut edit.settings.custom {
            tip.title = tip.title.trim().to_owned();
            tip.description = tip.description.trim().to_owned();
            ensure!(
                !tip.title.is_empty() && tip.title.chars().count() <= 120,
                "tip titles must contain 1-120 characters"
            );
            ensure!(
                !tip.description.is_empty() && tip.description.chars().count() <= 1500,
                "tip text must contain 1-1500 characters"
            );
            ensure!(
                (1..=999).contains(&tip.from_user_rank)
                    && (tip.from_user_rank..=999).contains(&tip.to_user_rank),
                "enter a valid rank range from 1 to 999"
            );
        }
        let mut next = Self {
            settings: edit.settings,
            snapshot: None,
        };
        if next.enabled() {
            let file = master::numbered_split(&data.join("master"), "04")?;
            next.snapshot(data, &file)?;
        }
        store::write(
            &data.join(Self::FILE),
            &serde_json::to_vec_pretty(&next.settings)?,
        )?;
        Ok(next)
    }

    pub fn snapshot(&mut self, data: &Path, file: &str) -> Result<Arc<TempPath>> {
        if let Some((name, snapshot)) = &self.snapshot
            && file == name
        {
            return Ok(snapshot.clone());
        }
        let (_, mut split) = master::read(&data.join("master"), file)?;
        let rows = split["tips"]
            .as_array_mut()
            .context("split 04 has no tips table")?;
        let mut ids: BTreeSet<_> = rows.iter().filter_map(|row| row["id"].as_u64()).collect();
        // not removing the comic tips for now
        rows.retain(|row| !row["description"].is_string() || row["assetbundleName"].is_string());
        let mut id = 1_000_000;
        for tip in &self.settings.custom {
            while !ids.insert(id) {
                id += 1;
            }
            let mut row = serde_json::to_value(tip)?;
            row["id"] = json!(id);
            rows.push(row);
        }
        let temporary = tempfile::Builder::new()
            .prefix(".loading-tips-")
            .tempfile_in(data)?;
        let path = Arc::new(temporary.into_temp_path());
        fs::write(path.as_ref(), codec::encode_master(&split)?)?;
        self.snapshot = Some((file.to_owned(), path.clone()));
        Ok(path)
    }
}
