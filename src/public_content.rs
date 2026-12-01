use crate::{account::Catalog, progression::num, store};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{BufRead, BufReader},
    path::Path,
};

const FILE: &str = "public-content.json";
const INFORMATION_FILE: &str = "public-information.json";
const SOCIAL: &[(u64, u64, u64, &str, &str, &str, u64, &str)] = &[
    (
        4,
        40,
        19990,
        "Official website",
        "プロジェクトセカイ公式サイト",
        "https://www.colorfulstage.com/",
        1601452800000,
        "content_banner_pjsekai_site_en",
    ),
    (
        6,
        60,
        19980,
        "X",
        "公式X",
        "https://twitter.com/ColorfulStageEN",
        1601452800000,
        "content_banner_pjsekai_twitter",
    ),
    (
        54,
        70,
        19970,
        "YouTube",
        "Youtube公式チャンネル",
        "https://www.youtube.com/channel/UCeWCjteIDYK34E7bCZBTcLA",
        1601496000000,
        "content_banner_pjsekai_youtube_en",
    ),
    (
        20001,
        100,
        19930,
        "Instagram",
        "Instagram",
        "https://www.instagram.com/colorful_stage_en/",
        1641974400000,
        "GAASCS-63_In-game SNS Icons_IG2",
    ),
    (
        20002,
        110,
        19920,
        "Facebook",
        "Facebook",
        "https://www.facebook.com/ColorfulStageEN/",
        1641974400000,
        "GAASCS-63_In-game SNS Icons_FB2",
    ),
    (
        20003,
        120,
        19910,
        "Discord",
        "Discord",
        "https://discord.com/invite/rSVafFv8HU",
        1641974400000,
        "GAASCS-63_In-game SNS Icons_Discord2",
    ),
    (
        20004,
        130,
        19900,
        "Twitch",
        "Twitch",
        "https://t.co/raBRhiSYHs",
        1641974400000,
        "GAASCS-63_In-game SNS Icons_Twitch2",
    ),
];

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    links: BTreeMap<u64, Link>,
    pub multi_live_maintenance: bool,
    story_recommendations: Option<[u64; 3]>,
    #[serde(skip)]
    imported_information: Option<Value>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Link {
    title: String,
    url: url::Url,
    enabled: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    revision: String,
    links: BTreeMap<u64, Link>,
    multi_live_maintenance: bool,
    #[serde(default)]
    story_recommendations: Option<[u64; 3]>,
}

impl Settings {
    pub fn load(directory: &Path) -> Result<Self> {
        let mut settings = match fs::read(directory.join(FILE)) {
            Ok(bytes) => serde_json::from_slice(&bytes).context("read public content settings")?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(error) => return Err(error).context("read public content settings"),
        };
        settings.imported_information = match fs::read(directory.join(INFORMATION_FILE)) {
            Ok(bytes) => Some(serde_json::from_slice(&bytes).context("read imported information")?),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error).context("read imported information"),
        };
        settings.validate()?;
        Ok(settings)
    }

    fn validate(&self) -> Result<()> {
        for (id, link) in &self.links {
            ensure!(
                SOCIAL.iter().any(|entry| entry.0 == *id),
                "Unknown social link"
            );
            ensure!(
                !link.title.trim().is_empty() && link.title.len() <= 256,
                "Enter a title for each social link"
            );
            ensure!(
                valid_http_url(&link.url),
                "Use an HTTP or HTTPS link without credentials"
            );
        }
        ensure!(
            self.story_recommendations
                .is_none_or(|ids| ids.into_iter().all(|id| id > 0 && id <= i32::MAX as u64)),
            "Enter three valid story IDs"
        );
        Ok(())
    }

    fn revision(&self) -> Result<String> {
        Ok(store::revision(&serde_json::to_vec(self)?))
    }

    pub fn edit(&self, directory: &Path, edit: Edit) -> Result<Self> {
        ensure!(
            self.revision()? == edit.revision,
            "Settings changed since they were opened. Reload and try again."
        );
        let next = Self {
            links: edit.links,
            multi_live_maintenance: edit.multi_live_maintenance,
            story_recommendations: edit.story_recommendations,
            imported_information: self.imported_information.clone(),
        };
        next.validate()?;
        store::write(&directory.join(FILE), &serde_json::to_vec_pretty(&next)?)?;
        Ok(next)
    }

    pub fn inspect(&self, issuer_configured: bool, informations: &Value) -> Result<Value> {
        let informations = self.imported_information.as_ref().unwrap_or(informations);
        let links: Vec<_> = SOCIAL.iter().map(|row| {
            let stated = crate::progression::rows(informations).find(|item| item["id"] == row.0);
            let default_title = stated.and_then(|item| item["title"].as_str()).unwrap_or(row.4);
            let default_url = stated.and_then(|item| item["path"].as_str()).unwrap_or(row.5);
            let custom = self.links.get(&row.0);
            json!({"id": row.0, "name":row.3, "default_title":default_title, "default_url":default_url,
                "override":custom})
        }).collect();
        Ok(json!({"revision":self.revision()?,"links":links,
            "multi_live_maintenance":self.multi_live_maintenance,"issuer_configured":issuer_configured,
            "story_recommendations":self.story_recommendations,"imported_information_count":self.imported_information.as_ref().and_then(Value::as_array).map(Vec::len)}))
    }

    pub fn informations(&self, notices: Value) -> Value {
        let notices = self.imported_information.as_ref().unwrap_or(&notices);
        let mut notices = notices.as_array().cloned().unwrap_or_default();
        let mut seen = BTreeSet::new();
        notices.retain_mut(|notice| {
            let id = num(notice, "id");
            if !SOCIAL.iter().any(|row| row.0 == id) {
                return true;
            }
            seen.insert(id);
            self.apply_link(id, notice)
        });
        for &(id, seq, order, _, title, path, at, image) in SOCIAL {
            if seen.contains(&id) {
                continue;
            }
            let mut notice = json!({"id":id,"seq":seq,"displayOrder":order,"informationType":"content",
                "informationTag":"update","browseType":"external","platform":"all","title":title,
                "path":path,"startAt":at,"bannerAssetbundleName":image});
            if self.apply_link(id, &mut notice) {
                notices.push(notice);
            }
        }
        json!(notices)
    }

    fn apply_link(&self, id: u64, notice: &mut Value) -> bool {
        if let Some(link) = self.links.get(&id) {
            if !link.enabled {
                return false;
            }
            notice["title"] = json!(link.title);
            notice["path"] = json!(link.url);
        }
        true
    }

    pub fn story_recommends(&self, catalog: &Catalog) -> Value {
        let [unit, latest, alternate] = self.story_recommendations.unwrap_or([10, 185, 58]);
        let mut stories = vec![json!({"storyType":"unit_story","storyId":unit,
            "reason":"continuously","category":"continuously","seq":1})];
        let events = catalog.gameplay.list("eventStories");
        let latest = if self.story_recommendations.is_some() {
            catalog
                .gameplay
                .id("eventStories", latest)
                .map(|row| num(row, "id"))
        } else {
            events
                .iter()
                .filter(|row| num(row, "id") <= latest)
                .map(|row| num(row, "id"))
                .max()
        };
        if let Some(id) = latest {
            stories.push(json!({"storyType":"event_story","storyId":id,
                "reason":"latest_story","category":"random","seq":2}));
        }
        if catalog.gameplay.id("eventStories", alternate).is_some() {
            stories.push(json!({"storyType":"event_story","storyId":alternate,
                "reason":"recommend","category":"random","seq":stories.len()+1}));
        }
        json!(stories)
    }
}

pub fn valid_http_url(url: &url::Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
}

pub fn captured_banner(name: &str) -> bool {
    SOCIAL.iter().any(|row| row.7 == name)
        || matches!(
            name,
            "banner_news_gacha101186_gl"
                | "banner_news_gacha101181_gl"
                | "news_stampmission_ensemble2026"
        )
}

pub fn import_information(source: &Path, directory: &Path) -> Result<usize> {
    let reader =
        BufReader::new(File::open(source).with_context(|| format!("open {}", source.display()))?);
    let mut calls = BTreeMap::new();
    let mut collecting = false;
    let mut document = String::new();
    let mut informations = None;
    for line in reader.lines() {
        let line = line?;
        if line.contains(" GET /api/information ") && line.ends_with(" mode=official") {
            if let Some(id) = line.split_whitespace().nth(3) {
                calls.insert(id.to_owned(), false);
            }
        }
        if let Some(prefix) = line.split_once(" response status=200 ") {
            if let Some(status) = prefix
                .0
                .split_whitespace()
                .last()
                .and_then(|id| calls.get_mut(id))
            {
                *status = true;
            }
        }
        if let Some(prefix) = line.strip_suffix(" response decrypted payload:") {
            collecting = prefix
                .split_whitespace()
                .last()
                .and_then(|id| calls.get(id))
                .copied()
                .unwrap_or(false);
            document.clear();
            continue;
        }
        if !collecting {
            continue;
        }
        ensure!(
            document.len() + line.len() <= 8 * 1024 * 1024,
            "information payload exceeds 8 MiB"
        );
        document.push_str(&line);
        document.push('\n');
        if line == "}" {
            collecting = false;
            let value: Value =
                serde_json::from_str(&document).context("decode official information payload")?;
            informations = value.get("informations").and_then(Value::as_array).cloned();
        }
    }
    let informations =
        informations.context("capture has no successful official GET /api/information payload")?;
    ensure!(
        !informations.is_empty(),
        "capture has an empty information list"
    );
    let mut ids = BTreeSet::new();
    ensure!(
        informations.iter().all(|value| {
            value["id"].as_u64().is_some_and(|id| ids.insert(id))
                && value["title"].is_string()
                && value["path"].is_string()
        }),
        "invalid official information list"
    );
    store::write(
        &directory.join(INFORMATION_FILE),
        &serde_json::to_vec(&informations)?,
    )?;
    Ok(informations.len())
}
