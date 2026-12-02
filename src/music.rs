use crate::{assets, codec, master, store};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

pub const LOCAL_VOCAL_ID: u64 = 1_000_000;

#[derive(Clone, Copy)]
enum Relation {
    Song,
    Music,
    Vocal,
    Artist,
}

struct Section {
    table: &'static str,
    label: &'static str,
    split: &'static str,
    relation: Relation,
}

const SECTIONS: &[Section] = &[
    Section {
        table: "musics",
        label: "Song details",
        split: "02",
        relation: Relation::Song,
    },
    Section {
        table: "musicVocals",
        label: "Vocal versions and credits",
        split: "02",
        relation: Relation::Music,
    },
    Section {
        table: "musicOriginals",
        label: "Original MV links",
        split: "02",
        relation: Relation::Music,
    },
    Section {
        table: "musicAssetVariants",
        label: "Vocal-specific jackets and 2D MVs",
        split: "02",
        relation: Relation::Vocal,
    },
    Section {
        table: "musicVideoCharacters",
        label: "3D MV casting",
        split: "02",
        relation: Relation::Music,
    },
    Section {
        table: "musicDanceMembers",
        label: "3D MV dance slots",
        split: "02",
        relation: Relation::Music,
    },
    Section {
        table: "episodeMusicVideoCostumes",
        label: "MV costumes",
        split: "04",
        relation: Relation::Vocal,
    },
    Section {
        table: "musicDifficulties",
        label: "Chart difficulties",
        split: "02",
        relation: Relation::Music,
    },
    Section {
        table: "musicTags",
        label: "Music tags",
        split: "02",
        relation: Relation::Music,
    },
    Section {
        table: "musicArtists",
        label: "Artist (shared)",
        split: "02",
        relation: Relation::Artist,
    },
    Section {
        table: "limitedTimeMusics",
        label: "Limited availability",
        split: "02",
        relation: Relation::Music,
    },
    Section {
        table: "eventMusics",
        label: "Event associations",
        split: "02",
        relation: Relation::Music,
    },
];

#[derive(Deserialize)]
pub struct Edit {
    revision: String,
    rows: Vec<Value>,
}

fn array<'a>(map: &'a Value, table: &str) -> &'a [Value] {
    map[table].as_array().map_or(&[], Vec::as_slice)
}

fn read(directory: &Path, split: &str) -> Result<(String, String, Value)> {
    let file = master::numbered_split(directory, split)?;
    let (revision, map) = master::read(directory, &file)?;
    Ok((file, revision, map))
}

struct Song<'a> {
    id: u64,
    row: &'a Value,
    vocals: BTreeSet<u64>,
}

impl<'a> Song<'a> {
    fn find(map: &'a Value, id: u64) -> Result<Self> {
        let row = array(map, "musics")
            .iter()
            .find(|row| row["id"].as_u64() == Some(id))
            .context("song not found")?;
        let vocals = array(map, "musicVocals")
            .iter()
            .filter(|row| row["musicId"].as_u64() == Some(id))
            .filter_map(|row| row["id"].as_u64())
            .collect();
        Ok(Self { id, row, vocals })
    }

    fn includes(&self, relation: Relation, row: &Value) -> bool {
        match relation {
            Relation::Song => row["id"].as_u64() == Some(self.id),
            Relation::Music => row["musicId"].as_u64() == Some(self.id),
            Relation::Vocal => row["musicVocalId"]
                .as_u64()
                .is_some_and(|id| self.vocals.contains(&id)),
            Relation::Artist => self.row["creatorArtistId"]
                .as_u64()
                .is_some_and(|id| row["id"].as_u64() == Some(id)),
        }
    }
}

pub fn list(directory: &Path) -> Result<Value> {
    if !master::files(directory)?
        .iter()
        .any(|name| name.split(['_', '.']).next() == Some("02"))
    {
        return Ok(json!([]));
    }
    let (_, _, map) = read(directory, "02")?;
    Ok(json!(
        array(&map, "musics")
            .iter()
            .map(|song| {
                json!({"id":song["id"],"title":song["title"],"categories":song["categories"]})
            })
            .collect::<Vec<_>>()
    ))
}

fn character_rows(directory: &Path) -> Result<Vec<Value>> {
    if !master::files(directory)?
        .iter()
        .any(|name| name.split(['_', '.']).next() == Some("01"))
    {
        return Ok(Vec::new());
    }
    let (_, _, map) = read(directory, "01")?;
    let mut names = Vec::new();
    for (table, kind) in [
        ("gameCharacters", "game_character"),
        ("outsideCharacters", "outside_character"),
    ] {
        for row in array(&map, table) {
            let name = row["name"].as_str().map(str::to_owned).unwrap_or_else(|| {
                ["firstName", "givenName"]
                    .iter()
                    .filter_map(|key| row[*key].as_str())
                    .collect::<Vec<_>>()
                    .join(" ")
            });
            names.push(json!({"type":kind,"id":row["id"],"name":name}));
        }
    }
    Ok(names)
}

pub fn inspect(
    data: &Path,
    platform: &str,
    index: Option<&assets::Index>,
    id: u64,
) -> Result<Value> {
    let directory = data.join("master");
    let (_, revision, map) = read(&directory, "02")?;
    let song = Song::find(&map, id)?;
    let extra = master::numbered_split(&directory, "04")
        .ok()
        .map(|name| master::read(&directory, &name))
        .transpose()?;
    let sections = SECTIONS.iter().filter_map(|section| {
        let (revision, map) = if section.split == "02" {
            (&revision, &map)
        } else {
            let (revision, map) = extra.as_ref()?;
            (revision, map)
        };
        let rows = map[section.table].as_array()?;
        let rows: Vec<_> = rows.iter().filter(|row| song.includes(section.relation, row)).collect();
        Some(json!({"table":section.table,"label":section.label,"revision":revision,"rows":rows}))
    }).collect::<Vec<_>>();
    let slots = slots(data, platform, index, &song, &map)?;
    Ok(
        json!({"song":song.row,"sections":sections,"characters":character_rows(&directory)?,
        "slots":slots,"indexed":index.is_some()}),
    )
}

struct Slots {
    labels: BTreeMap<String, (&'static str, &'static str)>,
}

impl Slots {
    fn add(&mut self, group: &'static str, label: &'static str, path: String) {
        if store::bundle_path(&path) {
            self.labels.entry(path).or_insert((group, label));
        }
    }

    fn named(&mut self, group: &'static str, label: &'static str, prefix: &str, value: &Value) {
        if let Some(name) = value.as_str().filter(|name| store::segment(name)) {
            self.add(group, label, format!("{prefix}/{name}"));
        }
    }
}

fn slots(
    data: &Path,
    platform: &str,
    index: Option<&assets::Index>,
    song: &Song,
    map: &Value,
) -> Result<Vec<Value>> {
    let mut slots = Slots {
        labels: BTreeMap::new(),
    };
    let song_path = format!("{:04}", song.id);
    slots.named(
        "Artwork",
        "Jacket",
        "music/jacket",
        &song.row["assetbundleName"],
    );
    for row in array(map, "musicVocals")
        .iter()
        .filter(|row| song.includes(Relation::Music, row))
    {
        slots.named(
            "Audio",
            "Preview audio",
            "music/short",
            &row["assetbundleName"],
        );
        slots.named("Audio", "Full audio", "music/long", &row["assetbundleName"]);
    }
    for row in array(map, "musicAssetVariants")
        .iter()
        .filter(|row| song.includes(Relation::Vocal, row))
    {
        match row["musicAssetType"].as_str() {
            Some("jacket") => slots.named(
                "Artwork",
                "Vocal-specific jacket",
                "music/jacket",
                &row["assetbundleName"],
            ),
            Some("mv") => slots.named(
                "Video",
                "Vocal-specific 2D MV",
                "live/2dmode/sekai_mv",
                &row["assetbundleName"],
            ),
            _ => {}
        }
    }
    slots.add(
        "Charts",
        "Score bundle",
        format!("music/music_score/{song_path}_01"),
    );
    for (label, prefix) in [
        ("Original MV", "live/2dmode/original_mv"),
        ("2D MV", "live/2dmode/sekai_mv"),
        ("3D MV data", "live_pv/mv_data"),
    ] {
        slots.add(
            if prefix.starts_with("live_pv") {
                "3D MV"
            } else {
                "Video"
            },
            label,
            format!("{prefix}/{song_path}"),
        );
    }
    let timeline = format!("live_pv/timeline/{song_path}/");
    let chart = format!("music/music_score/{song_path}_");
    if let Some(index) = index {
        for (prefix, group, label) in [
            (&timeline, "3D MV", "Timeline track"),
            (&chart, "Charts", "Score bundle"),
        ] {
            for (name, _) in index
                .bundles
                .range(prefix.clone()..)
                .take_while(|(name, _)| name.starts_with(prefix.as_str()))
            {
                slots.add(group, label, name.clone());
            }
        }
    }
    if array(song.row, "categories")
        .iter()
        .any(|value| value == "mv")
    {
        for part in [
            "camera",
            "character",
            "effect",
            "light",
            "stage",
            "penlight",
        ] {
            slots.add("3D MV", "Timeline track", format!("{timeline}{part}"));
        }
        if let Some(index) = index {
            for part in [
                "stage",
                "stage_decoration",
                "music_item",
                "penlight",
                "camera_decoration",
                "mesh_flare_para/textures",
            ] {
                let name = format!("live_pv/model/{part}/{song_path}");
                if index.bundles.contains_key(&name) {
                    slots.add("3D MV", "Song-numbered model", name);
                }
            }
        }
    }
    slots.labels.into_iter().map(|(path,(group,label))| {
        let entry = index.and_then(|index| index.bundles.get(&path));
        let cached = entry.map(|entry| assets::object_path(data,platform,entry).map(|path| assets::is_cached(&path))).transpose()?.unwrap_or_default();
        let template = entry.or_else(|| index.and_then(|index| template(index,&path)));
        Ok(json!({"path":path,"group":group,"label":label,"entry":entry,"cached":cached,"template":template}))
    }).collect()
}

fn template<'a>(index: &'a assets::Index, path: &str) -> Option<&'a assets::Entry> {
    let (prefix, tail) = if let Some(track) = path.strip_prefix("live_pv/timeline/") {
        (
            "live_pv/timeline/".to_owned(),
            track.split_once('/').map(|(_, name)| name),
        )
    } else {
        (format!("{}/", path.rsplit_once('/')?.0), None)
    };
    index
        .bundles
        .range(prefix.clone()..)
        .take_while(|(name, _)| name.starts_with(&prefix))
        .map(|(_, entry)| entry)
        .find(|entry| {
            !entry.is_builtin
                && tail.is_none_or(|part| entry.bundle_name.rsplit('/').next() == Some(part))
        })
}

fn preserve_floats(row: &mut Value, original: &Value) {
    match (row, original) {
        (Value::Object(row), Value::Object(original)) => {
            for (key, value) in row {
                if let Some(previous) = original.get(key) {
                    preserve_floats(value, previous);
                }
            }
        }
        (Value::Array(row), Value::Array(original)) => {
            for (value, previous) in row.iter_mut().zip(original) {
                preserve_floats(value, previous);
            }
        }
        (row, previous) if previous.is_f64() && row.is_number() => {
            *row = json!(row.as_f64().unwrap())
        }
        _ => {}
    }
}

fn take_id(next: &mut u64) -> Result<u64> {
    *next = next
        .checked_add(1)
        .filter(|id| *id <= i32::MAX as u64)
        .context("no 32-bit record IDs left")?;
    Ok(*next)
}

pub fn normalize_credits(row: &mut Value, song: u64, vocal: u64, next: &mut u64) -> Result<()> {
    if let Some(credits) = row.get_mut("characters") {
        for credit in credits
            .as_array_mut()
            .context("characters must be a list")?
        {
            ensure!(credit.is_object(), "invalid singer credit");
            if credit["id"].as_u64().unwrap_or_default() == 0 {
                credit["id"] = json!(take_id(next)?);
            }
            credit["musicId"] = json!(song);
            credit["musicVocalId"] = json!(vocal);
        }
    }
    Ok(())
}

pub fn largest_credit(rows: &[Value]) -> u64 {
    rows.iter()
        .flat_map(|row| array(row, "characters"))
        .filter_map(|row| row["id"].as_u64())
        .max()
        .unwrap_or(0)
}

pub fn edit(directory: &Path, id: u64, table: &str, mut edit: Edit) -> Result<()> {
    let section = SECTIONS
        .iter()
        .find(|section| section.table == table)
        .context("unknown music section")?;
    let (_, _, base) = read(directory, "02")?;
    let song = Song::find(&base, id)?;
    let (file, revision, mut data) = read(directory, section.split)?;
    ensure!(
        revision == edit.revision,
        "split changed; reopen this song before saving"
    );
    ensure!(
        edit.rows.len() <= 500,
        "too many rows for this song section"
    );
    let rows = data[table]
        .as_array_mut()
        .context("section not present in this master")?;
    let original: Vec<_> = rows
        .iter()
        .filter(|row| song.includes(section.relation, row))
        .cloned()
        .collect();
    let preserved: BTreeSet<_> = original
        .iter()
        .filter_map(|row| row["id"].as_u64())
        .collect();
    let mut seen = BTreeSet::new();
    let mut next = rows
        .iter()
        .filter_map(|row| row["id"].as_u64())
        .max()
        .unwrap_or_default();
    let mut next_credit = largest_credit(rows);
    let mut singers = BTreeSet::new();
    if table == "musicVocals" {
        next = next.max(LOCAL_VOCAL_ID - 1);
        for row in character_rows(directory)? {
            if let (Some(kind), Some(id)) = (row["type"].as_str(), row["id"].as_u64()) {
                singers.insert((kind.to_owned(), id));
            }
        }
        ensure!(!edit.rows.is_empty(), "keep at least one vocal version");
    }
    if table == "musicDifficulties" {
        for name in ["easy", "normal", "hard", "expert", "master"] {
            ensure!(
                !original.iter().any(|row| row["musicDifficulty"] == name)
                    || edit.rows.iter().any(|row| row["musicDifficulty"] == name),
                "debug1"
            );
        }
    }
    if matches!(section.relation, Relation::Song | Relation::Artist) {
        ensure!(
            edit.rows.len() == 1 && original.len() == 1,
            "this section edits one existing record"
        );
    }
    for row in &mut edit.rows {
        ensure!(row.is_object(), "section rows must be objects");
        let row_id = if table == "eventMusics" {
            ensure!(
                row["eventId"].as_u64().is_some_and(|id| id > 0)
                    && seen.insert(row["eventId"].as_u64().unwrap()),
                "select a unique event per row"
            );
            None
        } else {
            let submitted = row["id"]
                .as_u64()
                .context("row requires a numeric ID (0 for a new row)")?;
            let row_id = if submitted == 0 {
                ensure!(
                    !matches!(section.relation, Relation::Song | Relation::Artist),
                    "keep the existing record ID"
                );
                take_id(&mut next)?
            } else {
                ensure!(
                    preserved.contains(&submitted),
                    "row ID belongs to a different record"
                );
                submitted
            };
            ensure!(seen.insert(row_id), "duplicate row ID");
            row["id"] = json!(row_id);
            Some(row_id)
        };
        if matches!(section.relation, Relation::Music) {
            row["musicId"] = json!(id);
        }
        ensure!(
            song.includes(section.relation, row),
            "row must reference this song or one of its vocals"
        );
        let previous = original.iter().find(|old| {
            if let Some(row_id) = row_id {
                old["id"].as_u64() == Some(row_id)
            } else {
                old["eventId"] == row["eventId"]
            }
        });
        if let Some(previous) = previous {
            preserve_floats(row, previous);
        }
        if table == "musics" {
            ensure!(
                row["title"]
                    .as_str()
                    .is_some_and(|title| !title.trim().is_empty()),
                "enter a song title"
            );
            ensure!(
                row["assetbundleName"].as_str().is_some_and(store::segment),
                "enter a valid jacket bundle suffix"
            );
            let modes = row["categories"]
                .as_array()
                .context("select at least one game mode")?;
            ensure!(
                !modes.is_empty()
                    && modes.iter().all(|mode| matches!(
                        mode.as_str(),
                        Some("image" | "original" | "mv_2d" | "mv")
                    ))
                    && modes
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<BTreeSet<_>>()
                        .len()
                        == modes.len(),
                "select distinct supported game modes"
            );
        }
        if table == "musicVocals" {
            if row["archivePublishedAt"].is_null() {
                row["archivePublishedAt"] = json!(crate::account::now());
            }
            ensure!(
                row["archivePublishedAt"]
                    .as_u64()
                    .is_some_and(|time| time > 0),
                "must be a positive timestamp"
            );
            ensure!(
                row["caption"]
                    .as_str()
                    .is_some_and(|caption| !caption.trim().is_empty()),
                "enter a vocal caption"
            );
            ensure!(
                row["assetbundleName"].as_str().is_some_and(store::segment),
                "enter a valid audio bundle suffix"
            );
            ensure!(
                matches!(
                    row["musicVocalType"].as_str(),
                    Some(
                        "original_song"
                            | "virtual_singer"
                            | "sekai"
                            | "another_vocal"
                            | "april_fool_2022"
                            | "instrumental"
                    )
                ),
                "select a known vocal type"
            );
            let mut credit_ids = BTreeSet::new();
            for credit in row["characters"]
                .as_array()
                .context("characters must be a list")?
            {
                let kind = credit["characterType"]
                    .as_str()
                    .context("select a singer type")?;
                let character = credit["characterId"].as_u64().context("select a singer")?;
                ensure!(
                    singers.contains(&(kind.to_owned(), character)),
                    "unknown singer {kind} #{character}"
                );
                if let Some(credit_id) = credit["id"].as_u64().filter(|id| *id > 0) {
                    ensure!(
                        previous.is_some_and(|row| array(row, "characters")
                            .iter()
                            .any(|credit| credit["id"].as_u64() == Some(credit_id)))
                            && credit_ids.insert(credit_id),
                        "keep existing credit IDs or use 0 for a new credit"
                    );
                }
            }
            normalize_credits(row, id, row_id.unwrap(), &mut next_credit)?;
        }
    }
    if table == "musicVocals" && seen.intersection(&preserved).count() != preserved.len() {
        let removed: BTreeSet<_> = preserved.difference(&seen).copied().collect();
        let has_refs = |map: &Value, table| {
            array(map, table).iter().any(|row| {
                row["musicVocalId"]
                    .as_u64()
                    .is_some_and(|vocal| removed.contains(&vocal))
            })
        };
        ensure!(
            !has_refs(&base, "musicAssetVariants"),
            "remove the vocal's asset variants first"
        );
        if let Ok(file) = master::numbered_split(directory, "04") {
            let (_, map) = master::read(directory, &file)?;
            ensure!(
                !has_refs(&map, "episodeMusicVideoCostumes"),
                "remove the vocal's MV costumes first"
            );
        }
    }
    let mut replacement = edit.rows.into_iter();
    rows.retain_mut(|row| {
        if !song.includes(section.relation, row) {
            return true;
        }
        if let Some(next) = replacement.next() {
            *row = next;
            true
        } else {
            false
        }
    });
    rows.extend(replacement);
    store::write(&directory.join(file), &codec::encode_master(&data)?)
}
