use crate::{assets, master, store};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

// yes, im hardcoding because i forget IDs
// sue me
const KAITO: u64 = 26;
const KAITO_UNIT: u64 = 26;
const UNIT: &str = "piapro";
const TABLES: &[(&str, &str)] = &[
    ("gameCharacters", "01"),
    ("gameCharacterUnits", "02"),
    ("cards", "01"),
    ("character3ds", "01"),
    ("costume3ds", "00"),
    ("costume3dModels", "00"),
    ("unitProfiles", "01"),
    ("characterProfiles", "03"),
    ("characterRanks", "04"),
    ("gameCharacterUnit3dMotions", "01"),
    ("liveClearVoices", "06"),
    ("characterArchiveVoices", "06"),
    ("ingameCutinCharacters", "03"),
];
const VOICE_FIELDS: [&str; 2] = [
    "firstCharacterArchiveVoiceId",
    "secondCharacterArchiveVoiceId",
];
const ASSET_FIELDS: [&str; 2] = ["assetbundleName1", "assetbundleName2"];
const UNIT_FIELDS: [&str; 2] = ["gameCharacterUnitId1", "gameCharacterUnitId2"];

fn num(row: &Value, key: &str) -> u64 {
    row[key].as_u64().unwrap_or_default()
}

fn name(row: &Value) -> String {
    ["firstName", "givenName"]
        .into_iter()
        .filter_map(|field| row[field].as_str())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

struct Split {
    file: String,
    revision: String,
    value: Value,
}

struct Master(BTreeMap<&'static str, Split>);

impl Master {
    fn read(directory: &Path) -> Result<Self> {
        let mut splits = BTreeMap::new();
        for number in BTreeSet::from_iter(TABLES.iter().map(|(_, number)| *number)) {
            let file = master::numbered_split(directory, number)?;
            let (revision, value) = master::read(directory, &file)?;
            splits.insert(
                number,
                Split {
                    file,
                    revision,
                    value,
                },
            );
        }
        Ok(Self(splits))
    }

    fn split(&self, table: &str) -> &Split {
        &self.0[split_number(table)]
    }

    fn rows(&self, table: &str) -> &[Value] {
        self.split(table).value[table]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    fn revision(&self) -> String {
        let revisions: String = self
            .0
            .values()
            .map(|split| split.revision.as_str())
            .collect();
        store::revision(revisions.as_bytes())
    }

    fn save(mut self, directory: &Path, plan: Plan) -> Result<()> {
        let mut changed = BTreeSet::new();
        if let Some((index, character)) = plan.character {
            self.0.get_mut("01").unwrap().value["gameCharacters"][index] = character;
            changed.insert("01");
        }
        for (table, rows) in plan.additions {
            let number = split_number(table);
            let split = self.0.get_mut(number).unwrap();
            split.value[table]
                .as_array_mut()
                .with_context(|| format!("import the {table} master table first"))?
                .extend(rows);
            changed.insert(number);
        }
        let files: Vec<_> = changed
            .iter()
            .map(|number| {
                let split = &self.0[number];
                (directory.join(&split.file), &split.value)
            })
            .collect();
        master::publish(files.iter().map(|(path, value)| (path.as_path(), *value)))
    }
}

fn split_number(table: &str) -> &'static str {
    TABLES.iter().find(|(name, _)| *name == table).unwrap().1
}

#[derive(Default)]
struct Plan {
    character: Option<(usize, Value)>,
    additions: BTreeMap<&'static str, Vec<Value>>,
    last_id: BTreeMap<&'static str, u64>,
}

impl Plan {
    fn allocate(&mut self, master: &Master, table: &'static str) -> Result<u64> {
        let last = self.last_id.entry(table).or_insert_with(|| {
            master
                .rows(table)
                .iter()
                .flat_map(|row| {
                    [
                        num(row, "id"),
                        if table == "characterArchiveVoices" {
                            num(row, "groupId")
                        } else {
                            0
                        },
                    ]
                })
                .max()
                .unwrap_or_default()
        });
        ensure!(
            *last < i32::MAX as u64,
            "{table} has no free IDs above its current maximum"
        );
        *last += 1;
        Ok(*last)
    }

    fn append(&mut self, table: &'static str, row: Value) {
        self.additions.entry(table).or_default().push(row);
    }

    fn counts(&self) -> BTreeMap<&str, usize> {
        let mut result = self
            .additions
            .iter()
            .map(|(table, rows)| (*table, rows.len()))
            .collect::<BTreeMap<_, _>>();
        if self.character.is_some() {
            result.insert("gameCharacters", 1);
        }
        result
    }
}

#[derive(Serialize)]
struct Finding {
    check: &'static str,
    detail: String,
    repairable: bool,
}

#[derive(Default)]
struct Review {
    findings: Vec<Finding>,
    plan: Plan,
}

impl Review {
    fn issue(&mut self, check: &'static str, detail: impl Into<String>, repairable: bool) {
        self.findings.push(Finding {
            check,
            detail: detail.into(),
            repairable,
        });
    }
}

#[derive(Clone, Copy)]
struct Unit<'a> {
    id: u64,
    owner: u64,
    key: &'a str,
}

struct Catalog<'a> {
    master: &'a Master,
    characters: BTreeMap<u64, (usize, &'a Value)>,
    duplicate_characters: BTreeSet<u64>,
    unit_keys: BTreeSet<&'a str>,
    units: BTreeMap<u64, Unit<'a>>,
    palettes: BTreeMap<(u64, &'a str), &'a Value>,
    conflicts: BTreeSet<u64>,
    pairs: BTreeSet<(u64, u64)>,
    bad_pairs: BTreeMap<u64, BTreeSet<u64>>,
    fallback_voices: BTreeMap<(u64, usize), &'a Value>,
    costumes: BTreeMap<u64, &'a Value>,
    models: BTreeSet<(u64, &'a str)>,
}

impl<'a> Catalog<'a> {
    fn new(master: &'a Master) -> Self {
        let mut characters = BTreeMap::new();
        let mut duplicate_characters = BTreeSet::new();
        for (index, row) in master.rows("gameCharacters").iter().enumerate() {
            if let Some(id) = row["id"].as_u64()
                && characters.insert(id, (index, row)).is_some()
            {
                duplicate_characters.insert(id);
            }
        }
        let unit_keys = master
            .rows("unitProfiles")
            .iter()
            .filter_map(|row| row["unit"].as_str())
            .collect::<BTreeSet<_>>();
        let mut conflicts = BTreeSet::new();
        let mut units = BTreeMap::new();
        let mut palettes = BTreeMap::new();
        for row in master.rows("gameCharacterUnits") {
            let (id, owner) = (num(row, "id"), num(row, "gameCharacterId"));
            let key = row["unit"].as_str().unwrap_or_default();
            if id == 0 || !unit_keys.contains(key) || !characters.contains_key(&owner) {
                conflicts.insert(id);
            }
            if units.insert(id, Unit { id, owner, key }).is_some() {
                conflicts.insert(id);
            }
            if let Some(prior) = palettes.insert((owner, key), row) {
                conflicts.extend([num(prior, "id"), id]);
            }
        }

        let voices: BTreeMap<_, _> = master
            .rows("characterArchiveVoices")
            .iter()
            .map(|row| (num(row, "id"), row))
            .collect();
        let mut pairs = BTreeSet::new();
        let mut bad_pairs: BTreeMap<u64, BTreeSet<u64>> = BTreeMap::new();
        let mut fallback_voices = BTreeMap::new();
        for row in master.rows("ingameCutinCharacters") {
            if row["isLotteryTarget"] != true {
                continue;
            }
            let normal = row["ingameCutinCharacterType"] == "normal";
            let mut valid = true;
            let pair = UNIT_FIELDS.map(|field| num(row, field));
            for side in [0, 1] {
                let id = pair[side];
                let voice = voices.get(&num(row, VOICE_FIELDS[side])).copied();
                let owner = units.get(&id).map(|unit| unit.owner);
                if let (Some(voice), Some(owner)) = (voice, owner) {
                    if num(voice, "gameCharacterId") != owner {
                        conflicts.insert(id);
                        valid = false;
                    } else if normal
                        && (voice["assetName"] != row[ASSET_FIELDS[side]]
                            || voice["assetName"].as_str().is_none_or(str::is_empty))
                    {
                        valid = false;
                    } else if normal {
                        fallback_voices.entry((id, side)).or_insert(voice);
                    }
                } else if normal || num(row, VOICE_FIELDS[side]) != 0 || owner.is_none() {
                    valid = false;
                }
            }
            if normal && valid {
                pairs.insert((pair[0], pair[1]));
            } else if !valid {
                for id in pair {
                    bad_pairs.entry(id).or_default().insert(num(row, "id"));
                }
            }
        }
        // FUCK this shit bro
        for (&id, voice) in &voices {
            if id == 0 || voice["characterArchiveVoiceType"] != "live_cutin_normal" {
                continue;
            }
            let owner = num(voice, "gameCharacterId");
            let key = voice["unit"]
                .as_str()
                .or_else(|| characters.get(&owner)?.1["unit"].as_str());
            let Some(palette) = key.and_then(|key| palettes.get(&(owner, key))) else {
                continue;
            };
            let asset = voice["assetName"].as_str().unwrap_or_default();
            for (side, marker) in ["_first_", "_second_"].into_iter().enumerate() {
                if asset.contains(marker) {
                    fallback_voices
                        .entry((num(palette, "id"), side))
                        .or_insert(voice);
                }
            }
        }

        Self {
            master,
            characters,
            duplicate_characters,
            unit_keys,
            units,
            palettes,
            conflicts,
            pairs,
            bad_pairs,
            fallback_voices,
            costumes: master
                .rows("costume3ds")
                .iter()
                .map(|row| (num(row, "id"), row))
                .collect(),
            models: master
                .rows("costume3dModels")
                .iter()
                .filter_map(|row| Some((row["costume3dId"].as_u64()?, row["unit"].as_str()?)))
                .collect(),
        }
    }

    fn character(&self, id: u64) -> Result<(usize, &'a Value)> {
        self.characters
            .get(&id)
            .copied()
            .context("unknown game character")
    }

    fn owned(&self, id: u64, table: &str, field: &str) -> impl Iterator<Item = &'a Value> {
        self.master
            .rows(table)
            .iter()
            .filter(move |row| row[field] == id)
    }

    fn review(&self, id: u64) -> Result<Review> {
        let (index, character) = self.character(id)?;
        let mut review = Review::default();
        if self.duplicate_characters.contains(&id) {
            review.issue(
                "Character ID",
                format!("More than one entry uses character ID {id}"),
                false,
            );
            return Ok(review);
        }
        let donor = self.characters.get(&KAITO).map(|(_, row)| *row);
        let base = character["unit"].as_str().unwrap_or_default();
        let effective_base = if self.unit_keys.contains(base) {
            base
        } else {
            UNIT
        };
        let mut repaired = character.clone();
        let mut profile_fields = Vec::new();
        if effective_base != base {
            repaired["unit"] = json!(UNIT);
            profile_fields.push("base unit");
        }
        for field in ["resourceId", "modelName", "figure", "supportUnitType"] {
            let empty = if field == "resourceId" {
                num(character, field) == 0
            } else {
                character[field].as_str().is_none_or(str::is_empty)
            };
            if empty && let Some(donor) = donor {
                repaired[field] = donor[field].clone();
                profile_fields.push(field);
            }
        }
        if !profile_fields.is_empty() {
            review.issue(
                "Character setup",
                format!("Missing or invalid {}", profile_fields.join(", ")),
                true,
            );
            review.plan.character = Some((index, repaired));
        }
        self.review_profile_and_ranks(id, &mut review)?;

        let own_units = self.review_units(id, effective_base, &mut review)?;
        self.review_costumes(id, effective_base, &own_units, &mut review)?;
        self.review_unit_assets(effective_base, &own_units, &mut review)?;
        self.review_cutins(id, &own_units, &mut review)?;
        Ok(review)
    }

    fn review_profile_and_ranks(&self, id: u64, review: &mut Review) -> Result<()> {
        if self
            .owned(id, "characterProfiles", "characterId")
            .next()
            .is_none()
        {
            let donor = self.owned(KAITO, "characterProfiles", "characterId").next();
            review.issue("Profile", "No character profile", donor.is_some());
            if let Some(donor) = donor {
                let mut row = donor.clone();
                row["characterId"] = json!(id);
                review.plan.append("characterProfiles", row);
            }
        }
        let existing: BTreeSet<_> = self
            .owned(id, "characterRanks", "characterId")
            .map(|row| num(row, "characterRank"))
            .collect();
        let missing: Vec<_> = self
            .owned(KAITO, "characterRanks", "characterId")
            .filter(|row| !existing.contains(&num(row, "characterRank")))
            .collect();
        if !missing.is_empty() {
            review.issue(
                "Ranks",
                format!("{} rank tiers missing", missing.len()),
                true,
            );
            for donor in missing {
                let mut row = donor.clone();
                row["id"] = json!(review.plan.allocate(self.master, "characterRanks")?);
                row["characterId"] = json!(id);
                row["rewardResourceBoxIds"] = json!([]);
                row["characterRankAchieveResources"] = json!([]);
                review.plan.append("characterRanks", row);
            }
        } else if existing.is_empty() {
            review.issue(
                "Ranks",
                "No character rank rows or KAITO rank template",
                false,
            );
        }
        Ok(())
    }

    fn review_units(&self, id: u64, base: &'a str, review: &mut Review) -> Result<Vec<Unit<'a>>> {
        let mut keys = BTreeSet::from([base]);
        let mut invalid_cards = Vec::new();
        for card in self.owned(id, "cards", "characterId") {
            let key = card["supportUnit"].as_str().unwrap_or_default();
            if self.unit_keys.contains(key) {
                keys.insert(key);
            } else if key != "none" {
                invalid_cards.push(num(card, "id").to_string());
            }
        }
        if !invalid_cards.is_empty() {
            review.issue(
                "Card support units",
                format!("Invalid supportUnit on cards {}", invalid_cards.join(", ")),
                false,
            );
        }
        let owned = self.owned(id, "gameCharacterUnits", "gameCharacterId");
        let mut units = Vec::new();
        for row in owned {
            let unit_id = num(row, "id");
            if self.conflicts.contains(&unit_id) {
                review.issue("Unit references", format!("Unit #{unit_id} has an invalid or duplicate key, or a cut-in voice owned by another character"), false);
                if let Some(bad) = self.bad_pairs.get(&unit_id) {
                    review.issue(
                        "Cut-in rows",
                        format!(
                            "Review cut-in IDs {}",
                            bad.iter()
                                .take(8)
                                .map(u64::to_string)
                                .collect::<Vec<_>>()
                                .join(", ")
                        ),
                        false,
                    );
                }
            } else if let Some(unit) = self.units.get(&unit_id) {
                units.push(*unit);
            }
        }
        for key in keys {
            if self.palettes.contains_key(&(id, key)) {
                continue;
            }
            let donor = self
                .palettes
                .get(&(KAITO, key))
                .or_else(|| self.palettes.get(&(KAITO, UNIT)));
            review.issue(
                "Unit palette",
                format!("Missing {key} unit"),
                donor.is_some(),
            );
            if let Some(donor) = donor {
                let mut row = (*donor).clone();
                let unit_id = review.plan.allocate(self.master, "gameCharacterUnits")?;
                row["id"] = json!(unit_id);
                row["gameCharacterId"] = json!(id);
                row["unit"] = json!(key);
                review.plan.append("gameCharacterUnits", row);
                units.push(Unit {
                    id: unit_id,
                    owner: id,
                    key,
                });
            }
        }
        Ok(units)
    }

    fn default_costume(&self, id: u64, unit: &str) -> Option<&'a Value> {
        self.owned(id, "character3ds", "characterId")
            .filter(|row| row["characterType"] == "game_character" && row["unit"] == unit)
            .min_by_key(|row| num(row, "id"))
    }

    fn costume_parts_valid(&self, row: &Value, unit: &str) -> bool {
        [
            ("headCostume3dId", "head"),
            ("hairCostume3dId", "hair"),
            ("bodyCostume3dId", "body"),
        ]
        .into_iter()
        .all(|(field, part)| {
            let id = num(row, field);
            self.costumes
                .get(&id)
                .is_some_and(|costume| costume["partType"] == part)
                && self.models.contains(&(id, unit))
        })
    }

    fn review_costumes(
        &self,
        id: u64,
        base: &str,
        units: &[Unit],
        review: &mut Review,
    ) -> Result<()> {
        let mut keys = BTreeSet::from([base]);
        // The shipped roster uses per-character and per-unit fallback outfits.
        // Check authored support variants for characters added to that roster.
        if id > KAITO {
            keys.extend(units.iter().map(|unit| unit.key));
        }
        for key in keys {
            if let Some(row) = self.default_costume(id, key) {
                if !self.costume_parts_valid(row, key) {
                    review.issue(
                        "Costume parts",
                        format!(
                            "Costume #{} for {key} has a missing head, hair, body, or unit model",
                            num(row, "id")
                        ),
                        false,
                    );
                }
                continue;
            }
            let donor = self
                .default_costume(KAITO, key)
                .or_else(|| self.default_costume(KAITO, UNIT))
                .filter(|row| self.costume_parts_valid(row, key));
            review.issue(
                "Default costume",
                format!("No 3D costume for {key}"),
                donor.is_some(),
            );
            if let Some(donor) = donor {
                let mut row = donor.clone();
                row["id"] = json!(review.plan.allocate(self.master, "character3ds")?);
                row["characterId"] = json!(id);
                row["unit"] = json!(key);
                row["name"] = json!(format!("{} (Default Costume)", name(self.character(id)?.1)));
                review.plan.append("character3ds", row);
            }
        }
        Ok(())
    }

    fn review_unit_assets(&self, base: &str, units: &[Unit], review: &mut Review) -> Result<()> {
        for (table, label) in [
            ("gameCharacterUnit3dMotions", "Costume screen motion"),
            ("liveClearVoices", "Live result voices"),
        ] {
            for unit in units {
                if table == "gameCharacterUnit3dMotions" && unit.key != base {
                    continue;
                }
                if self
                    .owned(unit.id, table, "gameCharacterUnitId")
                    .next()
                    .is_some()
                {
                    continue;
                }
                let donor = self
                    .palettes
                    .get(&(KAITO, unit.key))
                    .map_or(KAITO_UNIT, |row| num(row, "id"));
                let mut rows: Vec<_> = self.owned(donor, table, "gameCharacterUnitId").collect();
                if rows.is_empty() && donor != KAITO_UNIT {
                    rows.extend(self.owned(KAITO_UNIT, table, "gameCharacterUnitId"));
                }
                review.issue(
                    label,
                    format!("Unit #{} ({}) has no rows", unit.id, unit.key),
                    !rows.is_empty(),
                );
                for row in rows {
                    let mut row = row.clone();
                    row["id"] = json!(review.plan.allocate(self.master, table)?);
                    row["gameCharacterUnitId"] = json!(unit.id);
                    review.plan.append(table, row);
                }
            }
        }
        Ok(())
    }

    fn review_cutins(&self, id: u64, units: &[Unit], review: &mut Review) -> Result<()> {
        let mut repairable = 0;
        let mut unavailable = 0;
        let mut invalid_rows = BTreeSet::<u64>::new();
        for unit in units {
            if let Some(bad) = self.bad_pairs.get(&unit.id) {
                invalid_rows.extend(bad.iter().copied());
            }
            for side in [0, 1] {
                let partners: Vec<_> = self
                    .units
                    .values()
                    .filter(|other| {
                        let pair = if side == 0 {
                            (unit.id, other.id)
                        } else {
                            (other.id, unit.id)
                        };
                        other.owner != id
                            && !self.conflicts.contains(&other.id)
                            && !self.pairs.contains(&pair)
                    })
                    .collect();
                if partners.is_empty() {
                    continue;
                }
                let own_voice = self.fallback_voices.get(&(unit.id, side)).copied();
                let donor = self.fallback_voices.get(&(KAITO_UNIT, side)).copied();
                let mut usable = Vec::new();
                for other in partners {
                    if let Some(voice) = self.fallback_voices.get(&(other.id, 1 - side)) {
                        usable.push((other, *voice));
                    } else {
                        unavailable += 1;
                    }
                }
                if usable.is_empty() {
                    continue;
                }
                let Some(mut voice) = own_voice.or(donor).cloned() else {
                    unavailable += usable.len();
                    continue;
                };
                if own_voice.is_none() {
                    let new_id = review
                        .plan
                        .allocate(self.master, "characterArchiveVoices")?;
                    voice["id"] = json!(new_id);
                    voice["groupId"] = json!(new_id);
                    voice["gameCharacterId"] = json!(id);
                    voice["unit"] = json!(unit.key);
                    review.plan.append("characterArchiveVoices", voice.clone());
                }
                for (other, partner) in usable {
                    let (ids, clips) = if side == 0 {
                        ([unit.id, other.id], [&voice, partner])
                    } else {
                        ([other.id, unit.id], [partner, &voice])
                    };
                    let row = json!({
                        "id": review.plan.allocate(self.master, "ingameCutinCharacters")?,
                        "ingameCutinCharacterType":"normal","priority":100,"isLotteryTarget":true,
                        "gameCharacterUnitId1":ids[0],"gameCharacterUnitId2":ids[1],
                        "assetbundleName1":clips[0]["assetName"],"assetbundleName2":clips[1]["assetName"],
                        "firstCharacterArchiveVoiceId":clips[0]["id"],"secondCharacterArchiveVoiceId":clips[1]["id"]
                    });
                    review.plan.append("ingameCutinCharacters", row);
                    repairable += 1;
                }
            }
        }
        if repairable > 0 {
            review.issue(
                "Combo cut-ins",
                format!("{repairable} missing ordered pairs with other characters"),
                true,
            );
        }
        if unavailable > 0 {
            review.issue("Combo cut-ins", format!("{unavailable} pairs are missing a voice for one side. Repair the other character's voice setup and recheck."), false);
        }
        if !invalid_rows.is_empty() {
            review.issue(
                "Cut-in references",
                format!(
                    "{} cut-ins have a missing unit, voice, or matching asset name",
                    invalid_rows.len()
                ),
                false,
            );
        }
        Ok(())
    }

    fn linked_rows(&self, id: u64) -> Vec<Value> {
        let units: BTreeSet<_> = self
            .owned(id, "gameCharacterUnits", "gameCharacterId")
            .map(|row| num(row, "id"))
            .collect();
        [
            ("gameCharacters", &["id"][..], false),
            ("gameCharacterUnits", &["gameCharacterId"], false),
            ("cards", &["characterId"], false),
            ("character3ds", &["characterId"], false),
            ("characterProfiles", &["characterId"], false),
            ("characterRanks", &["characterId"], false),
            ("gameCharacterUnit3dMotions", &["gameCharacterUnitId"], true),
            ("liveClearVoices", &["gameCharacterUnitId"], true),
            ("characterArchiveVoices", &["gameCharacterId"], false),
            ("ingameCutinCharacters", &UNIT_FIELDS, true),
        ]
        .into_iter()
        .map(|(table, fields, by_unit)| {
            let split = self.master.split(table);
            let rows: Vec<_> = self
                .master
                .rows(table)
                .iter()
                .enumerate()
                .filter(|(_, row)| {
                    fields.iter().any(|field| {
                        if by_unit {
                            units.contains(&num(row, field))
                        } else {
                            row[*field] == id
                        }
                    })
                })
                .map(|(index, row)| {
                    let label = if table == "ingameCutinCharacters" {
                        format!(
                            "Unit {} -> {} - {}",
                            row[UNIT_FIELDS[0]],
                            row[UNIT_FIELDS[1]],
                            row["ingameCutinCharacterType"].as_str().unwrap_or("")
                        )
                    } else {
                        [
                            "name",
                            "displayPhrase",
                            "prefix",
                            "unit",
                            "motionType",
                            "liveClearVoiceType",
                            "givenName",
                        ]
                        .into_iter()
                        .find_map(|key| row[key].as_str())
                        .map(str::to_owned)
                        .unwrap_or_else(|| {
                            if table == "characterRanks" {
                                format!("Rank {}", row["characterRank"])
                            } else {
                                String::new()
                            }
                        })
                    };
                    json!({"index":index,"id":row["id"].as_u64(),"label":label})
                })
                .collect();
            json!({"table":table,"split":split.file,"revision":split.revision,"rows":rows})
        })
        .collect()
    }

    fn asset_findings(&self, id: u64, index: &assets::Index, review: &mut Review) {
        let units: BTreeSet<_> = self
            .owned(id, "gameCharacterUnits", "gameCharacterId")
            .chain(
                review
                    .plan
                    .additions
                    .get("gameCharacterUnits")
                    .into_iter()
                    .flatten(),
            )
            .map(|row| num(row, "id"))
            .collect();
        let mut missing = BTreeSet::new();
        let cutins = self.master.rows("ingameCutinCharacters").iter().chain(
            review
                .plan
                .additions
                .get("ingameCutinCharacters")
                .into_iter()
                .flatten(),
        );
        for row in cutins {
            if row["ingameCutinCharacterType"] != "normal"
                || row["isLotteryTarget"] != true
                || !UNIT_FIELDS
                    .iter()
                    .any(|field| units.contains(&num(row, field)))
            {
                continue;
            }
            for name in ASSET_FIELDS.iter().filter_map(|field| row[*field].as_str()) {
                let path = format!("live/voice/cutin/{name}");
                if !index.bundles.contains_key(&path) {
                    missing.insert(path);
                }
            }
        }
        if !missing.is_empty() {
            let examples = missing
                .iter()
                .take(5)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            review.issue(
                "Cut-in asset index",
                format!(
                    "{} paths missing from this platform's index. {examples}",
                    missing.len()
                ),
                false,
            );
        }
        // they made separate bundles for this shit...
        // and then thumbnail/chara exists.
        // SEGA FUCK YOU
        if id > KAITO {
            let mut missing = BTreeSet::new();
            for card in self.owned(id, "cards", "characterId") {
                let Some(stem) = card["assetbundleName"].as_str() else {
                    continue;
                };
                for prefix in [
                    "character/member",
                    "character/member_small",
                    "character/member_cutout",
                ] {
                    let path = format!("{prefix}/{stem}");
                    if !index.bundles.contains_key(&path) {
                        missing.insert(path);
                    }
                }
            }
            if !missing.is_empty() {
                let examples = missing
                    .iter()
                    .take(5)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ");
                review.issue(
                    "Card asset index",
                    format!(
                        "{} artwork paths missing from this platform's index. {examples}",
                        missing.len()
                    ),
                    false,
                );
            }
        }
    }
}

pub fn list(directory: &Path) -> Result<Value> {
    if master::files(directory)?.is_empty() {
        return Ok(json!({"characters":[]}));
    }
    let master = Master::read(directory)?;
    let catalog = Catalog::new(&master);
    let characters = catalog
        .characters
        .iter()
        .map(|(&id, &(_, row))| {
            let review = catalog.review(id)?;
            Ok(json!({"id":id,"name":name(row),"unit":row["unit"],
            "issues":review.findings.len(),"repairable":!review.plan.counts().is_empty()}))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(json!({"characters":characters}))
}

pub fn detail(directory: &Path, id: u64, index: Option<&assets::Index>) -> Result<Value> {
    let master = Master::read(directory)?;
    let catalog = Catalog::new(&master);
    let (_, character) = catalog.character(id)?;
    let mut review = catalog.review(id)?;
    if let Some(index) = index {
        catalog.asset_findings(id, index, &mut review);
    }
    Ok(
        json!({"id":id,"name":name(character),"unit":character["unit"],
        "revision":master.revision(),"findings":review.findings,"repairs":review.plan.counts(),
        "indexed":index.is_some(),"tables":catalog.linked_rows(id)}),
    )
}

pub fn repair(directory: &Path, id: u64, revision: &str) -> Result<Value> {
    let master = Master::read(directory)?;
    ensure!(
        master.revision() == revision,
        "Master tables changed. Recheck the character before applying repairs."
    );
    let review = Catalog::new(&master).review(id)?;
    let changes = serde_json::to_value(review.plan.counts())?;
    master.save(directory, review.plan)?;
    Ok(json!({"changes":changes}))
}

#[derive(Deserialize)]
pub struct VoiceEdit {
    revision: String,
    row: usize,
    #[serde(flatten)]
    input: VoiceInput,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum VoiceInput {
    Fields { fields: BTreeMap<String, Value> },
    Json { value: Value },
}

pub fn edit_voice(directory: &Path, id: u64, edit: VoiceEdit) -> Result<Value> {
    let voice_file = master::numbered_split(directory, "06")?;
    let (revision, mut voices) = master::read(directory, &voice_file)?;
    ensure!(
        revision == edit.revision,
        "Voice table changed. Recheck the character before saving."
    );
    let voice = voices["characterArchiveVoices"]
        .as_array_mut()
        .and_then(|rows| rows.get_mut(edit.row))
        .context("Unknown voice record")?;
    ensure!(
        voice["gameCharacterId"] == id,
        "Voice belongs to a different character"
    );
    let voice_id = num(voice, "id");
    let previous_asset = voice["assetName"].clone();
    match edit.input {
        VoiceInput::Fields { fields } => master::apply_record_fields(voice, fields, false)?,
        VoiceInput::Json { value } => {
            ensure!(
                value["id"] == voice_id && value["gameCharacterId"] == id,
                "Keep the voice ID and owning character"
            );
            *voice = value;
        }
    }
    ensure!(voice["gameCharacterId"] == id, "Keep the owning character");
    let asset = voice["assetName"].clone();
    let voice_path = directory.join(voice_file);
    let mut updated = 0;
    if asset != previous_asset {
        let cutin_file = master::numbered_split(directory, "03")?;
        let (_, mut cutins) = master::read(directory, &cutin_file)?;
        if let Some(rows) = cutins["ingameCutinCharacters"].as_array_mut() {
            for row in rows {
                for side in [0, 1] {
                    if row[VOICE_FIELDS[side]] == voice_id {
                        ensure!(
                            asset.as_str().is_some_and(store::segment),
                            "Linked cut-ins need a valid voice asset name"
                        );
                        row[ASSET_FIELDS[side]] = asset.clone();
                        updated += 1;
                    }
                }
            }
        }
        if updated > 0 {
            master::publish([
                (&*voice_path, &voices),
                (&*directory.join(cutin_file), &cutins),
            ])?;
            return Ok(json!({"saved":true,"updated_cutins":updated}));
        }
    }
    master::publish([(&*voice_path, &voices)])?;
    Ok(json!({"saved":true,"updated_cutins":updated}))
}
