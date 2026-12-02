use crate::{codec, store};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

const SPLIT_LIMIT: u64 = 128 * 1024 * 1024;

#[derive(Serialize)]
pub struct Table {
    split: String,
    name: String,
    rows: Option<usize>,
}

#[derive(Deserialize)]
pub struct Edit {
    pub revision: String,
    pub row: Option<usize>,
    pub value: Value,
}

#[derive(Deserialize)]
pub struct FieldEdit {
    pub revision: String,
    pub row: Option<usize>,
    pub fields: BTreeMap<String, Value>,
}

#[derive(Deserialize)]
pub struct DeleteRecord {
    revision: String,
    row: usize,
}

#[derive(Deserialize)]
pub struct NewRecord {
    revision: String,
    template: Option<usize>,
    #[serde(flatten)]
    input: NewRecordInput,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum NewRecordInput {
    Json { value: Value },
    Fields { fields: BTreeMap<String, Value> },
}

#[derive(Deserialize)]
pub struct Song {
    pub template_id: u64,
    pub music_id: u64,
    pub title: String,
    pub jacket: String,
    pub audio: String,
    pub difficulties: Vec<Difficulty>,
}

#[derive(Deserialize)]
pub struct Difficulty {
    pub name: String,
    pub level: u64,
    pub notes: u64,
}

pub fn files(directory: &Path) -> Result<Vec<String>> {
    let mut names = Vec::new();
    if !directory.exists() {
        return Ok(names);
    }
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let prefix = name.split(['_', '.']).next().unwrap_or_default();
        if store::segment(&name)
            && prefix.len() == 2
            && prefix.bytes().all(|byte| byte.is_ascii_digit())
            && entry.file_type()?.is_file()
        {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

fn load(path: &Path) -> Result<Vec<u8>> {
    ensure!(
        fs::metadata(path)?.len() <= SPLIT_LIMIT,
        "split exceeds 128 MiB"
    );
    Ok(fs::read(path)?)
}

pub fn import(source: &Path, data: &Path) -> Result<(usize, usize)> {
    let destination = data.join("master");
    ensure!(
        !destination.exists(),
        "master already exists; choose a fresh data directory for a new import"
    );
    let names = files(source)?;
    ensure!(!names.is_empty(), "no numbered suite-master files found");
    fs::create_dir_all(data)?;
    let staging = tempfile::tempdir_in(data)?;
    let mut tables = BTreeSet::new();
    for name in &names {
        let path = source.join(name);
        let bytes = load(&path)?;
        let decoded_json = serde_json::from_slice::<Value>(&bytes).ok();
        let (value, original_wire) = if let Some(value) = decoded_json {
            (value, None)
        } else {
            (
                codec::decode(bytes.clone())
                    .with_context(|| format!("decode {}", path.display()))?,
                Some(bytes),
            )
        };
        for table in value
            .as_object()
            .context("expected a map of tables")?
            .keys()
        {
            ensure!(
                tables.insert(table.clone()),
                "duplicate master table {table}"
            );
        }
        let wire = match original_wire {
            Some(bytes) => bytes,
            None => codec::encode_master(&value)?,
        };
        store::write(&staging.path().join(name), &wire)?;
    }
    fs::rename(staging.path(), destination)?;
    Ok((names.len(), tables.len()))
}

pub fn tables(directory: &Path) -> Result<Vec<Table>> {
    let mut result = Vec::new();
    for split in files(directory)? {
        let (_, value) = read(directory, &split)?;
        for (name, records) in value.as_object().context("invalid master split")? {
            result.push(Table {
                split: split.clone(),
                name: name.clone(),
                rows: records.as_array().map(Vec::len),
            });
        }
    }
    result.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(result)
}

pub(crate) fn read(directory: &Path, split: &str) -> Result<(String, Value)> {
    ensure!(
        files(directory)?.iter().any(|name| name == split),
        "unknown split"
    );
    let bytes = load(&directory.join(split))?;
    let revision = store::revision(&bytes);
    Ok((revision, codec::decode(bytes)?))
}

pub(crate) fn publish<'a>(splits: impl IntoIterator<Item = (&'a Path, &'a Value)>) -> Result<()> {
    let staged = splits
        .into_iter()
        .map(|(path, data)| Ok((path, fs::read(path)?, codec::encode_master(data)?)))
        .collect::<Result<Vec<_>>>()?;
    for (position, (path, _, bytes)) in staged.iter().enumerate() {
        if let Err(error) = store::write(path, bytes) {
            for (path, backup, _) in staged[..position].iter().rev() {
                if let Err(restore) = store::write(path, backup) {
                    tracing::error!(%restore, path=%path.display(), "could not roll back master edit");
                }
            }
            return Err(error);
        }
    }
    Ok(())
}

pub fn page(
    directory: &Path,
    split: &str,
    table: &str,
    query: &str,
    offset: usize,
    limit: usize,
) -> Result<Value> {
    let (revision, value) = read(directory, split)?;
    let table = value.get(table).context("unknown table")?;
    let Some(records) = table.as_array() else {
        return Ok(json!({ "revision": revision, "value": table }));
    };
    let query = query.trim().to_lowercase();
    let id_query = query.strip_prefix("id:").map(str::trim);
    let matching = records.iter().enumerate().filter(|(_, record)| {
        if let Some(id) = id_query {
            record.get("id").is_some_and(|value| match value {
                Value::String(text) => text.to_lowercase() == id,
                Value::Number(number) => number.to_string() == id,
                _ => false,
            })
        } else {
            query.is_empty() || record.to_string().to_lowercase().contains(&query)
        }
    });
    let total = if query.is_empty() {
        records.len()
    } else {
        matching.clone().count()
    };
    let rows: Vec<_> = matching
        .skip(offset)
        .take(limit)
        .map(|(index, record)| {
            let id = record.get("id").map(Value::to_string);
            let label = record_label(record);
            Ok(json!({"index":index, "id":id, "label":label, "json":serde_json::to_string_pretty(record)?}))
        })
        .collect::<Result<_>>()?;
    Ok(json!({"rows": rows, "total": total, "revision": revision}))
}

fn record_label(record: &Value) -> Option<&str> {
    [
        "title",
        "name",
        "displayName",
        "givenName",
        "prefix",
        "caption",
        "assetbundleName",
    ]
    .iter()
    .filter_map(|key| record.get(key).and_then(Value::as_str))
    .find(|text| !text.is_empty())
}

fn value_type(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(number) if number.is_f64() => "number",
        Value::Number(_) => "integer",
        Value::String(_) => "text",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn record_at<'a>(value: &'a mut Value, table: &str, row: Option<usize>) -> Result<&'a mut Value> {
    if let Some(row) = row {
        return rows_mut(value, table)?
            .get_mut(row)
            .context("row out of range");
    }
    let table = value.get_mut(table).context("unknown table")?;
    ensure!(!table.is_array(), "select a record in this table");
    Ok(table)
}

pub fn record(directory: &Path, split: &str, table: &str, row: Option<usize>) -> Result<Value> {
    let (revision, mut value) = read(directory, split)?;
    record_details(&revision, record_at(&mut value, table, row)?)
}

fn record_details(revision: &str, record: &Value) -> Result<Value> {
    let fields = record.as_object().map(|fields| {
        fields.iter().map(|(name,value)| {
            Ok(json!({"name":name,"kind":value_type(value),"json":serde_json::to_string_pretty(value)?}))
        }).collect::<Result<Vec<_>>>()
    }).transpose()?;
    Ok(
        json!({"revision":revision,"fields":fields,"label":record_label(record),"json":serde_json::to_string_pretty(record)?}),
    )
}

fn template_row(rows: &[Value], template: Option<usize>) -> Result<Option<&Value>> {
    match template {
        Some(index) => Ok(Some(rows.get(index).context("template row out of range")?)),
        None => Ok(rows.first()),
    }
}

fn draft_row(rows: &[Value], template: Option<usize>) -> Result<Value> {
    let Some(template) = template_row(rows, template)? else {
        return Ok(json!({}));
    };
    let mut draft = template.clone();
    if template["id"].is_string() {
        draft["id"] = json!("");
    }
    for key in ["id", "seq"] {
        if template[key].as_u64().is_some() {
            let next = next_integer(rows, key).unwrap_or_default();
            draft[key] = json!(next);
        }
    }
    Ok(draft)
}

pub fn new_record(
    directory: &Path,
    split: &str,
    table: &str,
    template: Option<usize>,
) -> Result<Value> {
    let (revision, mut data) = read(directory, split)?;
    let draft = draft_row(rows_mut(&mut data, table)?, template)?;
    record_details(&revision, &draft)
}

pub fn add_record(directory: &Path, split: &str, table: &str, edit: NewRecord) -> Result<Value> {
    let (revision, mut data) = read(directory, split)?;
    ensure!(
        revision == edit.revision,
        "split changed; reopen the new row before saving"
    );
    let rows = rows_mut(&mut data, table)?;
    let template = template_row(rows, edit.template)?;
    let value = match edit.input {
        NewRecordInput::Json { value } => value,
        NewRecordInput::Fields { fields } => {
            let mut value = draft_row(rows, edit.template)?;
            apply_record_fields(&mut value, fields, true)?;
            value
        }
    };
    if let Some(template) = template {
        ensure!(
            value_type(template) == value_type(&value),
            "use a {} row for this table",
            value_type(template)
        );
    }
    let id = value.get("id");
    if let Some(template_id) = template.and_then(|row| row.get("id")) {
        ensure!(
            id.is_some_and(|id| value_type(id) == value_type(template_id)),
            "a {} record ID is required",
            value_type(template_id)
        );
    }
    if let Some(id) = id {
        match id {
            Value::String(text) => ensure!(!text.trim().is_empty(), "enter a nonempty record ID"),
            _ => ensure!(
                id.as_u64()
                    .is_some_and(|id| (1..=i32::MAX as u64).contains(&id)),
                "enter a positive 32-bit record ID"
            ),
        }
        ensure!(
            !rows.iter().any(|row| row.get("id") == Some(id)),
            "record ID already exists"
        );
    }
    let index = rows.len();
    rows.push(value);
    let wire = codec::encode_master(&data)?;
    ensure!(wire.len() as u64 <= SPLIT_LIMIT, "split exceeds 128 MiB");
    store::write(&directory.join(split), &wire)?;
    Ok(json!({"index":index}))
}

pub fn delete_record(directory: &Path, split: &str, table: &str, edit: DeleteRecord) -> Result<()> {
    let (revision, mut data) = read(directory, split)?;
    ensure!(
        revision == edit.revision,
        "split changed; reload the table before deleting"
    );
    let rows = rows_mut(&mut data, table)?;
    ensure!(edit.row < rows.len(), "row out of range");
    rows.remove(edit.row);
    store::write(&directory.join(split), &codec::encode_master(&data)?)
}

fn update_record(
    directory: &Path,
    split: &str,
    table: &str,
    row: Option<usize>,
    expected_revision: &str,
    change: impl FnOnce(&mut Value) -> Result<()>,
) -> Result<()> {
    let (revision, mut value) = read(directory, split)?;
    ensure!(
        revision == expected_revision,
        "split changed; reload the record before saving"
    );
    change(record_at(&mut value, table, row)?)?;
    store::write(&directory.join(split), &codec::encode_master(&value)?)
}

pub fn edit(directory: &Path, split: &str, table: &str, edit: Edit) -> Result<()> {
    update_record(
        directory,
        split,
        table,
        edit.row,
        &edit.revision,
        |record| {
            ensure!(
                value_type(record) == value_type(&edit.value),
                "keep the existing record type"
            );
            ensure!(
                record.get("id") == edit.value.get("id"),
                "the editor preserves record IDs"
            );
            *record = edit.value;
            Ok(())
        },
    )
}

pub fn edit_fields(directory: &Path, split: &str, table: &str, edit: FieldEdit) -> Result<()> {
    ensure!(!edit.fields.is_empty(), "no changed fields submitted");
    update_record(
        directory,
        split,
        table,
        edit.row,
        &edit.revision,
        |record| apply_record_fields(record, edit.fields, false),
    )
}

pub(crate) fn apply_record_fields(
    record: &mut Value,
    updates: BTreeMap<String, Value>,
    allow_id: bool,
) -> Result<()> {
    let fields = record
        .as_object_mut()
        .context("use the JSON editor for this value")?;
    for (name, replacement) in updates {
        ensure!(allow_id || name != "id", "the editor preserves record IDs");
        let original = fields
            .get_mut(&name)
            .with_context(|| format!("unknown field {name}"))?;
        let kind = value_type(original);
        ensure!(
            kind == value_type(&replacement) || (kind == "number" && replacement.is_number()),
            "{name} must remain {kind}"
        );
        *original = if kind == "number" && value_type(&replacement) == "integer" {
            json!(replacement.as_f64().context("invalid decimal value")?)
        } else {
            replacement
        };
    }
    Ok(())
}

fn rows_mut<'a>(value: &'a mut Value, name: &str) -> Result<&'a mut Vec<Value>> {
    value
        .get_mut(name)
        .and_then(Value::as_array_mut)
        .with_context(|| format!("missing {name} table"))
}

fn next_integer(rows: &[Value], key: &str) -> Option<u64> {
    rows.iter()
        .filter_map(|row| row[key].as_u64())
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .filter(|&next| next <= i32::MAX as u64)
}

fn next_id(value: &mut Value, table: &str) -> Result<u64> {
    next_integer(rows_mut(value, table)?, "id").with_context(|| format!("no IDs left in {table}"))
}

pub(crate) fn numbered_split(directory: &Path, number: &str) -> Result<String> {
    files(directory)?
        .into_iter()
        .find(|name| name.split(['_', '.']).next() == Some(number))
        .with_context(|| format!("import split {number} first"))
}

fn music_split(directory: &Path) -> Result<String> {
    numbered_split(directory, "02")
}

pub fn templates(directory: &Path) -> Result<Value> {
    let split = music_split(directory)?;
    let (_, value) = read(directory, &split)?;
    let vocal_ids: BTreeSet<_> = value["musicVocals"]
        .as_array()
        .context("missing musicVocals table")?
        .iter()
        .filter_map(|vocal| vocal["musicId"].as_u64())
        .collect();
    let songs = value["musics"].as_array().context("missing musics table")?;
    let entries: Vec<_> = songs.iter().filter(|song| {
        song["id"].as_u64().is_some_and(|id| vocal_ids.contains(&id))
        && song["categories"].as_array().is_some_and(|categories| categories.iter().any(|item| item.as_str() == Some("image")))
    }).map(|song| json!({"id":song["id"],"title":song["title"],"jacket":song["assetbundleName"],"releaseConditionId":song["releaseConditionId"]})).collect();
    let max = songs
        .iter()
        .filter_map(|song| song["id"].as_u64())
        .max()
        .unwrap_or(0);
    Ok(json!({"templates":entries,"next_id":max.saturating_add(1)}))
}

pub fn add_song(directory: &Path, mut request: Song) -> Result<Value> {
    ensure!(
        (1..=i32::MAX as u64).contains(&request.music_id),
        "enter a positive 32-bit music ID"
    );
    ensure!(
        !request.title.trim().is_empty() && request.title.chars().count() <= 160,
        "enter a title of 1-160 characters"
    );
    ensure!(
        store::segment(&request.jacket) && store::segment(&request.audio),
        "jacket and audio names must be single path segments"
    );
    ensure!(
        (1..=6).contains(&request.difficulties.len()),
        "provide between one and six difficulties"
    );
    let mut used = BTreeSet::new();
    for difficulty in &request.difficulties {
        ensure!(
            matches!(
                difficulty.name.as_str(),
                "easy" | "normal" | "hard" | "expert" | "master" | "append"
            ) && used.insert(&difficulty.name)
                && (1..=99).contains(&difficulty.level)
                && (1..=100_000).contains(&difficulty.notes),
            "invalid or duplicate difficulty"
        );
    }
    let fallback = request
        .difficulties
        .iter()
        .find(|d| d.name == "master")
        .or_else(|| request.difficulties.iter().min_by_key(|d| d.level))
        .unwrap();
    let (level, notes) = (fallback.level, fallback.notes);
    for name in ["easy", "normal", "hard", "expert", "master", "append"] {
        if !request.difficulties.iter().any(|d| d.name == name) {
            request.difficulties.push(Difficulty {
                name: name.into(),
                level,
                notes,
            });
        }
    }
    request.difficulties.sort_by_key(|d| {
        ["easy", "normal", "hard", "expert", "master", "append"]
            .iter()
            .position(|name| *name == d.name)
            .unwrap()
    });
    let split = music_split(directory)?;
    let (_, mut value) = read(directory, &split)?;
    let music = rows_mut(&mut value, "musics")?;
    ensure!(
        !music
            .iter()
            .any(|row| row["id"].as_u64() == Some(request.music_id)),
        "music ID already exists"
    );
    ensure!(
        !music
            .iter()
            .any(|row| row["assetbundleName"].as_str() == Some(request.jacket.as_str())),
        "jacket name already exists"
    );
    let mut song = music
        .iter()
        .find(|row| row["id"].as_u64() == Some(request.template_id))
        .cloned()
        .context("template song ID not found")?;
    let seq = music
        .iter()
        .filter_map(|row| row["seq"].as_u64())
        .max()
        .unwrap_or(0);
    song["id"] = json!(request.music_id);
    song["seq"] = json!(seq.checked_add(1).context("song sequence exhausted")?);
    song["title"] = json!(request.title.trim());
    song["pronunciation"] = song["title"].clone();
    let categories = song["categories"]
        .as_array()
        .context("template has invalid categories")?;
    ensure!(
        categories.iter().any(|item| item.as_str() == Some("image")),
        "select a template song with the image category"
    );
    song["categories"] = json!(["image"]);
    song["assetbundleName"] = json!(request.jacket);
    song["isFullLength"] = json!(false);
    song["isNewlyWrittenMusic"] = json!(false);
    song.as_object_mut()
        .context("invalid template")?
        .remove("musicCollaborationId");
    music.push(song);

    let vocal_id = next_id(&mut value, "musicVocals")?;
    let vocals = rows_mut(&mut value, "musicVocals")?;
    ensure!(
        !vocals
            .iter()
            .any(|row| row["assetbundleName"].as_str() == Some(request.audio.as_str())),
        "audio name already exists"
    );
    let mut vocal = vocals
        .iter()
        .find(|row| row["musicId"].as_u64() == Some(request.template_id))
        .cloned()
        .context("template has no vocal")?;
    for key in ["specialSeasonId", "archiveDisplayType"] {
        vocal.as_object_mut().context("invalid vocal")?.remove(key);
    }
    vocal["id"] = json!(vocal_id);
    vocal["musicId"] = json!(request.music_id);
    vocal["seq"] = json!(1);
    vocal["assetbundleName"] = json!(request.audio);
    vocal["archivePublishedAt"] = json!(crate::account::now());
    if let Some(credits) = vocal["characters"].as_array_mut() {
        for credit in credits {
            credit["id"] = json!(0);
        }
    }
    crate::music::normalize_credits(
        &mut vocal,
        request.music_id,
        vocal_id,
        &mut crate::music::largest_credit(vocals),
    )?;
    vocals.push(vocal);

    let first_difficulty = next_id(&mut value, "musicDifficulties")?;
    ensure!(
        first_difficulty + request.difficulties.len() as u64 - 1 <= i32::MAX as u64,
        "difficulty IDs exhausted"
    );
    let difficulties = rows_mut(&mut value, "musicDifficulties")?;
    for (offset, difficulty) in request.difficulties.into_iter().enumerate() {
        difficulties.push(json!({"id":first_difficulty + offset as u64,"musicId":request.music_id,
            "musicDifficulty":difficulty.name,"playLevel":difficulty.level,"totalNoteCount":difficulty.notes}));
    }
    if let Some(mut tag) = rows_mut(&mut value, "musicTags")?
        .iter()
        .find(|row| row["musicId"].as_u64() == Some(request.template_id))
        .cloned()
    {
        tag["id"] = json!(next_id(&mut value, "musicTags")?);
        tag["musicId"] = json!(request.music_id);
        rows_mut(&mut value, "musicTags")?.push(tag);
    }
    store::write(&directory.join(split), &codec::encode_master(&value)?)?;
    Ok(
        json!({"musicId":request.music_id,"vocalId":vocal_id,"bundles":[
            format!("music/jacket/{}", request.jacket), format!("music/short/{}", request.audio),
            format!("music/music_score/{:04}_01", request.music_id)
        ]}),
    )
}

pub fn references(directory: &Path) -> Result<BTreeMap<String, BTreeSet<String>>> {
    let mut result = BTreeMap::<String, BTreeSet<String>>::new();
    for split in files(directory)? {
        let (_, map) = read(directory, &split)?;
        for (table, value) in map.as_object().context("invalid master split")? {
            scan_paths(value, table, &mut result);
            let Some(rows) = value.as_array() else {
                continue;
            };
            let prefixes: &[&str] = match table.as_str() {
                "musics" => &["music/jacket"],
                "musicVocals" => &["music/short", "music/long"],
                "cards" => &[
                    "character/member",
                    "character/member_gacha",
                    "character/member_small",
                    "character/member_cutout",
                    "character/member_cutout_trm",
                    "character/member_scenario",
                    "sound/gacha/get_voice",
                ],
                "stamps" => &["stamp"],
                "honors" => &["honor"],
                "areas" => &["area"],
                _ => &[],
            };
            for row in rows {
                for prefix in prefixes {
                    add_reference(row.get("assetbundleName"), prefix, table, &mut result);
                }
                if table == "gachas"
                    && let Some(name) = row["assetbundleName"]
                        .as_str()
                        .filter(|name| store::segment(name))
                {
                    for suffix in ["logo", "screen"] {
                        result
                            .entry(format!("gacha/{name}/{suffix}"))
                            .or_default()
                            .insert(table.clone());
                    }
                }
                if table == "ingameCutinCharacters" {
                    for field in ["assetbundleName1", "assetbundleName2"] {
                        add_reference(row.get(field), "live/voice/cutin", table, &mut result);
                    }
                }
                if table == "musics"
                    && let Some(id) = row["id"].as_u64()
                {
                    result
                        .entry(format!("music/music_score/{id:04}_01"))
                        .or_default()
                        .insert(table.clone());
                }
            }
        }
    }
    Ok(result)
}

fn add_reference(
    value: Option<&Value>,
    prefix: &str,
    table: &str,
    result: &mut BTreeMap<String, BTreeSet<String>>,
) {
    if let Some(name) = value
        .and_then(Value::as_str)
        .filter(|name| store::segment(name))
    {
        result
            .entry(format!("{prefix}/{name}"))
            .or_default()
            .insert(table.to_owned());
    }
}

fn scan_paths(value: &Value, table: &str, result: &mut BTreeMap<String, BTreeSet<String>>) {
    match value {
        Value::String(path) if path.contains('/') && store::bundle_path(path) => {
            result
                .entry(path.clone())
                .or_default()
                .insert(table.to_owned());
        }
        Value::Array(items) => {
            for item in items {
                scan_paths(item, table, result);
            }
        }
        Value::Object(items) => {
            for item in items.values() {
                scan_paths(item, table, result);
            }
        }
        _ => {}
    }
}
