use crate::{account, bootstrap, seed, store};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{fs, path::Path, sync::Arc};

const FILE: &str = "client-data.json";
pub const UPLOAD_LIMIT: usize = 32 * 1024 * 1024;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Bootstrap,
    Seed,
}

impl Kind {
    pub fn filename(self) -> &'static str {
        match self {
            Self::Bootstrap => bootstrap::FILE,
            Self::Seed => seed::FILE,
        }
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
struct Profile {
    bootstrap: Option<Value>,
    seed: Option<Value>,
}

pub struct Snapshot {
    profile: Profile,
    pub seed: Arc<seed::Seed>,
    pub revision: String,
    managed: bool,
    started_at: u64,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Section {
    Gifts,
    SetupBanners,
    HomeBanners,
    SetupNotices,
    HomeNotices,
    StarterName,
    DeckName,
}

impl Section {
    fn fields(self) -> (Kind, &'static [&'static str], &'static str, &'static str) {
        match self {
            Self::Gifts => (Kind::Seed, &["presents"], "reason", "id"),
            Self::SetupBanners => (
                Kind::Bootstrap,
                &["registration", "userHomeBanners"],
                "name",
                "homeBannerId",
            ),
            Self::HomeBanners => (
                Kind::Seed,
                &["shared", "userHomeBanners"],
                "name",
                "homeBannerId",
            ),
            Self::SetupNotices => (
                Kind::Bootstrap,
                &["registration", "userInformations"],
                "title",
                "id",
            ),
            Self::HomeNotices => (Kind::Seed, &["shared", "userInformations"], "title", "id"),
            Self::StarterName => (
                Kind::Bootstrap,
                &["registration", "userGamedata"],
                "name",
                "",
            ),
            Self::DeckName => (Kind::Seed, &[], "deck_name", ""),
        }
    }
}

#[derive(Deserialize)]
pub struct Edit {
    pub revision: String,
    pub index: usize,
    pub text: String,
}

impl Profile {
    fn part(&self, kind: Kind) -> &Option<Value> {
        match kind {
            Kind::Bootstrap => &self.bootstrap,
            Kind::Seed => &self.seed,
        }
    }

    fn part_mut(&mut self, kind: Kind) -> &mut Option<Value> {
        match kind {
            Kind::Bootstrap => &mut self.bootstrap,
            Kind::Seed => &mut self.seed,
        }
    }
}

impl Snapshot {
    pub fn load(data: &Path) -> Result<Self> {
        let (profile, managed) = match read(data.join(FILE).as_path())? {
            Some(value) => (
                serde_json::from_value(value).context("decode managed client data")?,
                true,
            ),
            None => (
                Profile {
                    bootstrap: read(&data.join(bootstrap::FILE))?,
                    seed: read(&data.join(seed::FILE))?,
                },
                false,
            ),
        };
        Self::build(profile, account::now(), managed)
    }

    fn build(profile: Profile, started_at: u64, managed: bool) -> Result<Self> {
        let bootstrap = profile
            .bootstrap
            .clone()
            .map(serde_json::from_value::<bootstrap::Bootstrap>)
            .transpose()
            .context("invalid EN bootstrap JSON")?
            .unwrap_or_default();
        let seed = profile
            .seed
            .clone()
            .map(serde_json::from_value::<seed::Seed>)
            .transpose()
            .context("invalid EN gameplay seed JSON")?
            .unwrap_or_default();
        seed.validate()?;
        let revision = store::revision(&serde_json::to_vec(&profile)?);
        Ok(Self {
            profile,
            seed: Arc::new(seed::Seed::prepare(seed, bootstrap, started_at)),
            revision,
            managed,
            started_at,
        })
    }

    pub fn overview(&self) -> Value {
        json!({"bootstrap":self.profile.bootstrap.is_some(), "seed":self.profile.seed.is_some(),
            "managed":self.managed,"revision":self.revision})
    }

    pub fn export(&self, kind: Kind) -> Result<Vec<u8>> {
        let value = self
            .profile
            .part(kind)
            .as_ref()
            .context("no imported data for this file")?;
        Ok(serde_json::to_vec_pretty(value)?)
    }

    pub fn replace(&self, data: &Path, kind: Kind, value: Value, revision: &str) -> Result<Self> {
        ensure!(
            self.revision == revision,
            "client data changed. Reload before replacing it"
        );
        let mut profile = self.profile.clone();
        *profile.part_mut(kind) = Some(value);
        self.save(data, profile)
    }

    pub fn rows(&self, section: Section, query: &str, offset: usize) -> Value {
        let (kind, path, field, id) = section.fields();
        let mut row = self.profile.part(kind).as_ref();
        for key in path {
            row = row.and_then(|row| row.get(key));
        }
        let query = query.trim().to_lowercase();
        let mut found = Vec::new();
        let mut total = 0;
        if let Some(value) = row {
            let rows = value
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_else(|| std::slice::from_ref(value));
            for (index, row) in rows.iter().enumerate() {
                let text = row[field].as_str().unwrap_or_default();
                let reference = if id.is_empty() {
                    String::new()
                } else if let Some(resource) = row["resource"].as_str() {
                    format!(
                        "{} -> {}{}",
                        row["quantity"],
                        resource,
                        row[id]
                            .as_u64()
                            .map_or(String::new(), |id| format!(" {id}"))
                    )
                } else {
                    row[id].as_u64().map_or(String::new(), |id| id.to_string())
                };
                if !query.is_empty()
                    && !text.to_lowercase().contains(&query)
                    && !reference.contains(&query)
                {
                    continue;
                }
                if total >= offset && found.len() < 25 {
                    found.push(json!({"index":index,"text":text,"reference":reference}));
                }
                total += 1;
            }
        }
        json!({"rows":found,"total":total,"revision":self.revision})
    }

    pub fn edit(&self, data: &Path, section: Section, edit: Edit) -> Result<Self> {
        ensure!(
            self.revision == edit.revision,
            "client data changed. Reload before saving"
        );
        let (kind, path, field, _) = section.fields();
        let limit = match section {
            Section::StarterName | Section::DeckName => 50,
            _ => 1000,
        };
        ensure!(
            !edit.text.trim().is_empty() && edit.text.chars().count() <= limit,
            "enter 1 to {limit} characters"
        );
        let mut profile = self.profile.clone();
        let mut row = profile
            .part_mut(kind)
            .as_mut()
            .context("import source data first")?;
        for key in path {
            row = row
                .get_mut(key)
                .context("the selected section is missing")?;
        }
        if let Value::Array(rows) = row {
            row = rows.get_mut(edit.index).context("record is missing")?;
        } else {
            ensure!(edit.index == 0, "record is missing");
        }
        let row = row.as_object_mut().context("invalid client data record")?;
        row.insert(field.into(), Value::String(edit.text));
        self.save(data, profile)
    }

    fn save(&self, data: &Path, profile: Profile) -> Result<Self> {
        let next = Self::build(profile, self.started_at, true)?;
        store::write(&data.join(FILE), &serde_json::to_vec(&next.profile)?)?;
        Ok(next)
    }
}

fn read(path: &Path) -> Result<Option<Value>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(
            serde_json::from_slice(&bytes).with_context(|| format!("decode {}", path.display()))?,
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("read {}", path.display())),
    }
}

pub fn update_after_cli_import(data: &Path, kind: Kind) -> Result<()> {
    if data.join(FILE).is_file() {
        let current = Snapshot::load(data)?;
        let value = read(&data.join(kind.filename()))?.context("import did not produce a file")?;
        current.replace(data, kind, value, &current.revision)?;
    }
    Ok(())
}
