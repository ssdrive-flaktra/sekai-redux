use crate::{Shared, codec, encrypted, game_error, live, master, onboarding, seed, store};
use anyhow::{Context, Result};
use axum::{
    Router,
    body::to_bytes,
    extract::{Path as Route, Query, Request, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, patch, post, put},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use subtle::ConstantTimeEq;
use time::{Date, OffsetDateTime};
use uuid::Uuid;

const STARTER_MUSIC: &[u64] = &[1, 2, 10, 26, 41, 50, 51, 54, 57, 60, 67, 76, 77, 82];
const STARTER_CARDS: &[u64] = &[81, 89, 93, 97, 101, 105];
const MUSIC_SHOP_ACTION_SETS: &[u64] = &[3, 838, 2001, 2006];
const MAX_BOOST: u64 = 25;
pub const RETIRED_ASSET_VERSION: &str = "1.3.1.0";
const BOOST_INTERVAL: u64 = 30 * 60 * 1000;

#[derive(Default)]
pub struct Catalog {
    pub gameplay: crate::progression::Tables,
    pub card_master: BTreeMap<u64, Value>,
    character_names: BTreeMap<u64, String>,
    pub card_rarities: BTreeMap<String, Value>,
    pub master_lesson_costs: BTreeMap<u64, Value>,
    pub master_lesson_rewards: BTreeMap<(u64, u64), Vec<u64>>,
    pub practice_tickets: BTreeMap<u64, Value>,
    pub levels: BTreeMap<String, BTreeMap<u64, u64>>,
    pub card_conditions: BTreeMap<u64, Vec<(u64, u64)>>,
    pub rank_conditions: Vec<(u64, u64)>,
    pub bonds_groups: BTreeMap<(u64, u64), u64>,
    pub gachas: BTreeMap<u64, Value>,
    pub gacha_extras: BTreeMap<u64, Value>,
    pub gacha_bonus_points: BTreeMap<String, f64>,
    pub reward_boxes: BTreeMap<(String, u64), Value>,
    pub music_achievements: BTreeMap<u64, Value>,
    pub rank_rewards: BTreeMap<u64, Vec<u64>>,
    pub songs: BTreeMap<u64, Value>,
    pub vocals: BTreeMap<u64, Value>,
    pub charts: BTreeMap<u64, Value>,
    pub ranks: BTreeMap<u64, [u64; 4]>,
    pub boosts: BTreeMap<u64, Value>,
    pub beginner_missions: BTreeMap<u64, Value>,
    pub honor_missions: BTreeMap<u64, Value>,
    pub weekly_missions: BTreeMap<u64, Value>,
    pub panel_campaigns: BTreeMap<u64, Value>,
    pub mission_rewards: BTreeMap<u64, Value>,
    opening_decks: BTreeMap<u64, [u64; 5]>,
    unit_openings: BTreeMap<u64, (u64, Option<u64>)>,
    cards: Vec<u64>,
    available_cards: BTreeSet<u64>,
    card_episodes: BTreeMap<u64, Vec<Value>>,
    card_units: BTreeMap<u64, u64>,
    cutins: BTreeMap<(u64, u64), Vec<u64>>,
    character_costume_defaults: BTreeMap<(u64, String), Value>,
    music_shop_actions: Vec<(u64, u64, u64)>,
    areas: Vec<u64>,
    characters: Vec<u64>,
}

impl Catalog {
    fn read(directory: &Path) -> Result<Self> {
        let mut catalog = Self::default();
        let mut card_units = BTreeMap::new();
        let mut character_units = BTreeMap::new();
        let mut unit_owners = BTreeMap::new();
        let mut conflicting_cutin_units = BTreeSet::new();
        let mut cutin_voices = BTreeSet::new();
        let mut voice_owners = BTreeMap::new();
        for file in master::files(directory)? {
            let number = file.split(['_', '.']).next().unwrap_or_default();
            if !matches!(number, "01" | "02" | "03" | "04" | "05" | "06") {
                continue;
            }
            let (_, value) = master::read(directory, &file)?;
            let rows = |key: &str| {
                value
                    .get(key)
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
            };
            let map = |key: &str, field: &str| -> BTreeMap<u64, Value> {
                rows(key)
                    .filter_map(|row| Some((row.get(field)?.as_u64()?, row.clone())))
                    .collect()
            };
            catalog.gameplay.read(&value);
            match number {
                "01" => {
                    let mut costumes: Vec<_> = rows("character3ds")
                        .filter(|row| row["characterType"] == "game_character")
                        .collect();
                    costumes.sort_by_key(|row| row["id"].as_u64());
                    for row in costumes {
                        if let (Some(character), Some(unit), Some(head), Some(hair), Some(body)) = (
                            row["characterId"].as_u64(),
                            row["unit"].as_str(),
                            row["headCostume3dId"].as_u64(),
                            row["hairCostume3dId"].as_u64(),
                            row["bodyCostume3dId"].as_u64(),
                        ) {
                            catalog.character_costume_defaults
                                .entry((character, unit.to_owned()))
                                .or_insert_with(|| json!({
                                    "characterId":character, "unit":unit,
                                    "headCostume3dId":head, "hairCostume3dId":hair, "bodyCostume3dId":body
                                }));
                        }
                    }
                    for row in rows("actionSets") {
                        if let (Some(id), Some(area), Some(condition)) = (
                            row["id"].as_u64(),
                            row["areaId"].as_u64(),
                            row["releaseConditionId"].as_u64(),
                        ) && MUSIC_SHOP_ACTION_SETS.contains(&id)
                        {
                            catalog.music_shop_actions.push((area, id, condition));
                        }
                    }
                    for card in rows("cards") {
                        if let Some(id) = card["id"].as_u64() {
                            catalog.card_master.insert(id, json!({
                                "characterId":card["characterId"],
                                "attr":card["attr"],
                                "prefix":card["prefix"],
                                "assetbundleName":card["assetbundleName"],
                                "cardRarityType":card["cardRarityType"],
                                "initialSpecialTrainingStatus":card["initialSpecialTrainingStatus"],
                                "specialTrainingCosts":card["specialTrainingCosts"],
                            }));
                        }
                    }
                    catalog.card_rarities = rows("cardRarities")
                        .filter_map(|row| {
                            Some((row["cardRarityType"].as_str()?.to_owned(), row.clone()))
                        })
                        .collect();
                    catalog.master_lesson_costs = rows("masterLessons")
                        .filter_map(|row| row["costs"].as_array())
                        .flatten()
                        .filter_map(|row| Some((row["id"].as_u64()?, row.clone())))
                        .collect();
                    for row in rows("masterLessonRewards") {
                        if let (Some(card), Some(rank), Some(id)) = (
                            row["cardId"].as_u64(),
                            row["masterRank"].as_u64(),
                            row["resourceBoxId"].as_u64(),
                        ) {
                            catalog
                                .master_lesson_rewards
                                .entry((card, rank))
                                .or_default()
                                .push(id);
                        }
                    }
                    for row in rows("playerRankRewards") {
                        if let (Some(rank), Some(box_id)) =
                            (row["playerRank"].as_u64(), row["resourceBoxId"].as_u64())
                        {
                            catalog.rank_rewards.entry(rank).or_default().push(box_id);
                        }
                    }
                    catalog.available_cards =
                        rows("cards").filter_map(|row| row["id"].as_u64()).collect();
                    catalog.cards = STARTER_CARDS
                        .iter()
                        .copied()
                        .filter(|id| rows("cards").any(|row| row["id"].as_u64() == Some(*id)))
                        .collect();
                    catalog.boosts = map("boosts", "costBoost");
                    catalog.characters = rows("gameCharacters")
                        .filter_map(|row| row["id"].as_u64())
                        .collect();
                    catalog.character_names = rows("gameCharacters")
                        .filter_map(|row| {
                            let name = [row["firstName"].as_str(), row["givenName"].as_str()]
                                .into_iter()
                                .flatten()
                                .filter(|name| !name.is_empty())
                                .collect::<Vec<_>>()
                                .join(" ");
                            Some((row["id"].as_u64()?, name))
                        })
                        .collect();
                    let default_units: BTreeMap<_, _> = rows("gameCharacters")
                        .filter_map(|row| Some((row["id"].as_u64()?, row["unit"].as_str()?)))
                        .collect();
                    for card in rows("cards") {
                        if let (Some(id), Some(character)) =
                            (card["id"].as_u64(), card["characterId"].as_u64())
                            && let Some(unit) = card["supportUnit"]
                                .as_str()
                                .filter(|unit| *unit != "none")
                                .or_else(|| default_units.get(&character).copied())
                        {
                            card_units.insert(id, (character, unit.to_owned()));
                        }
                    }
                    for (index, unit) in onboarding::OPENING_UNITS.iter().enumerate() {
                        let miku = rows("cards")
                            .filter(|card| {
                                card["characterId"] == 21
                                    && card["cardRarityType"] == "rarity_2"
                                    && card["supportUnit"] == *unit
                            })
                            .filter_map(|card| card["id"].as_u64())
                            .min();
                        let mut members: Vec<_> = rows("gameCharacters")
                            .filter(|character| character["unit"] == *unit)
                            .filter_map(|character| character["id"].as_u64())
                            .collect();
                        members.sort_unstable();
                        let deck: Vec<_> = miku
                            .into_iter()
                            .chain(members.into_iter().filter_map(|id| {
                                rows("cards")
                                    .filter(|card| {
                                        card["characterId"] == id
                                            && card["cardRarityType"] == "rarity_1"
                                    })
                                    .filter_map(|card| card["id"].as_u64())
                                    .min()
                            }))
                            .collect();
                        if let Ok(deck) = <[u64; 5]>::try_from(deck) {
                            catalog.opening_decks.insert(index as u64 + 1, deck);
                        }
                    }
                }
                "02" => {
                    for row in rows("resourceBoxes") {
                        if let (Some(purpose), Some(id)) =
                            (row["resourceBoxPurpose"].as_str(), row["id"].as_u64())
                            && matches!(
                                purpose,
                                "gacha_extra"
                                    | "player_rank_reward"
                                    | "music_achievement"
                                    | "master_lesson_reward"
                                    | "mission_reward"
                                    | "shop_item"
                                    | "episode_reward"
                                    | "character_rank_reward"
                                    | "character_rank_achieve"
                                    | "bonds_reward"
                                    | "challenge_live_stage"
                                    | "challenge_live_high_score"
                                    | "challenge_live_play_day_reward"
                                    | "challenge_live_score_rank_reward_detail"
                            )
                        {
                            catalog
                                .reward_boxes
                                .insert((purpose.into(), id), row["details"].clone());
                        }
                    }
                    for row in rows("gameCharacterUnits") {
                        if let (Some(character), Some(unit), Some(id)) = (
                            row["gameCharacterId"].as_u64(),
                            row["unit"].as_str(),
                            row["id"].as_u64(),
                        ) {
                            character_units.insert((character, unit.to_owned()), id);
                            if unit_owners.insert(id, character).is_some() {
                                conflicting_cutin_units.insert(id);
                            }
                        }
                    }
                    catalog.songs = map("musics", "id");
                    catalog.vocals = map("musicVocals", "id");
                    catalog.mission_rewards = rows("resourceBoxes")
                        .filter(|row| row["resourceBoxPurpose"] == "mission_reward")
                        .filter_map(|row| Some((row["id"].as_u64()?, row["details"].clone())))
                        .collect();
                    for story in rows("unitStories") {
                        let Some(index) = onboarding::OPENING_UNITS
                            .iter()
                            .position(|unit| story["unit"] == *unit)
                        else {
                            continue;
                        };
                        let chapter = story["chapters"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .find(|chapter| chapter["chapterNo"] == 1);
                        let episode = |number: u64| {
                            chapter?["episodes"]
                                .as_array()?
                                .iter()
                                .find(|episode| episode["episodeNo"] == number)?["id"]
                                .as_u64()
                        };
                        if let Some(opening) = episode(1) {
                            catalog
                                .unit_openings
                                .insert(index as u64 + 1, (opening, episode(2)));
                        }
                    }
                    catalog.charts = map("musicDifficulties", "id");
                    catalog.ranks = rows("playLevelScores")
                        .filter(|row| row["liveType"] == "solo")
                        .filter_map(|row| {
                            Some((
                                row["playLevel"].as_u64()?,
                                [
                                    row["s"].as_u64()?,
                                    row["a"].as_u64()?,
                                    row["b"].as_u64()?,
                                    row["c"].as_u64()?,
                                ],
                            ))
                        })
                        .collect();
                }
                "03" => {
                    catalog.honor_missions = map("honorMissions", "id");
                    catalog.rank_conditions = rows("releaseConditions")
                        .filter(|row| row["releaseConditionType"] == "user_rank")
                        .filter_map(|row| {
                            Some((
                                row["releaseConditionTypeLevel"].as_u64()?,
                                row["id"].as_u64()?,
                            ))
                        })
                        .collect();
                    catalog.bonds_groups = rows("bonds")
                        .filter_map(|row| {
                            let first = row["characterId1"].as_u64()?;
                            let second = row["characterId2"].as_u64()?;
                            Some((
                                (first.min(second), first.max(second)),
                                row["groupId"].as_u64()?,
                            ))
                        })
                        .collect();
                    catalog.practice_tickets = map("practiceTickets", "id");
                    for row in rows("releaseConditions")
                        .filter(|row| row["releaseConditionType"] == "card_level")
                    {
                        if let (Some(card), Some(level), Some(id)) = (
                            row["releaseConditionTypeId"].as_u64(),
                            row["releaseConditionTypeLevel"].as_u64(),
                            row["id"].as_u64(),
                        ) {
                            catalog
                                .card_conditions
                                .entry(card)
                                .or_default()
                                .push((level, id));
                        }
                    }
                    catalog.areas = rows("areas")
                        .filter(|area| area["isBaseArea"] == true)
                        .filter_map(|area| area["id"].as_u64())
                        .collect();
                    for row in rows("ingameCutinCharacters").filter(|row| {
                        row["isLotteryTarget"] == true
                            && matches!(
                                row["ingameCutinCharacterType"].as_str(),
                                Some("normal" | "sp")
                            )
                    }) {
                        if let (Some(first), Some(second), Some(id)) = (
                            row["gameCharacterUnitId1"].as_u64(),
                            row["gameCharacterUnitId2"].as_u64(),
                            row["id"].as_u64(),
                        ) {
                            catalog.cutins.entry((first, second)).or_default().push(id);
                            if let Some(voice) = row["firstCharacterArchiveVoiceId"].as_u64() {
                                cutin_voices.insert((first, voice));
                            }
                            if let Some(voice) = row["secondCharacterArchiveVoiceId"].as_u64() {
                                cutin_voices.insert((second, voice));
                            }
                        }
                    }
                }
                "04" => {
                    catalog.panel_campaigns = map("panelMissionCampaigns", "id");
                    catalog.gachas = map("gachas", "id");
                    catalog.gacha_extras = map("gachaExtras", "id");
                    catalog.gacha_bonus_points = rows("gachaBonusPoints")
                        .filter_map(|row| {
                            Some((row["resourceType"].as_str()?.into(), row["point"].as_f64()?))
                        })
                        .collect();
                }
                "05" => {
                    catalog.music_achievements = map("musicAchievements", "id");
                    for row in rows("levels") {
                        if let (
                            Some(kind @ ("user" | "card" | "character" | "bonds")),
                            Some(level),
                            Some(exp),
                        ) = (
                            row["levelType"].as_str(),
                            row["level"].as_u64(),
                            row["totalExp"].as_u64(),
                        ) {
                            catalog
                                .levels
                                .entry(kind.into())
                                .or_default()
                                .insert(level, exp);
                        }
                    }
                    let mut episodes: Vec<_> = rows("cardEpisodes").collect();
                    episodes.sort_by_key(|row| row["seq"].as_u64());
                    for row in episodes {
                        let (Some(card), Some(episode)) =
                            (row["cardId"].as_u64(), row["id"].as_u64())
                        else {
                            continue;
                        };
                        let (status, reasons) = match row["cardEpisodePartType"].as_str() {
                            Some("first_part") => ("unreleased", &[][..]),
                            Some("second_part") => (
                                "can_not_read",
                                &["unread_before_scenario", "not_enough_release_condition"][..],
                            ),
                            _ => continue,
                        };
                        catalog.card_episodes.entry(card).or_default().push(json!({
                            "cardEpisodeId":episode,"scenarioStatus":status,
                            "scenarioStatusReasons":reasons,"isNotSkipped":false
                        }));
                    }
                }
                "06" => {
                    catalog.beginner_missions = map("beginnerMissionV2s", "id");
                    catalog.weekly_missions = map("weeklyMissionGls", "id");
                    voice_owners.extend(rows("characterArchiveVoices").filter_map(|row| {
                        Some((row["id"].as_u64()?, row["gameCharacterId"].as_u64()?))
                    }));
                }
                _ => unreachable!(),
            }
        }
        catalog.card_units = card_units
            .into_iter()
            .filter_map(|(id, unit)| Some((id, *character_units.get(&unit)?)))
            .collect();
        for (unit, voice) in cutin_voices {
            if let (Some(actual), Some(authored)) =
                (unit_owners.get(&unit), voice_owners.get(&voice))
                && actual != authored
            {
                conflicting_cutin_units.insert(unit);
            }
        }
        catalog.cutins.retain(|(first, second), _| {
            !conflicting_cutin_units.contains(first) && !conflicting_cutin_units.contains(second)
        });
        Ok(catalog)
    }

    pub fn character_name(&self, id: u64) -> Option<&str> {
        self.character_names.get(&id).map(String::as_str)
    }

    pub fn card_unit(&self, card: u64) -> Option<u64> {
        self.card_units.get(&card).copied()
    }

    pub fn live_cutin_ids(&self, first: u64, second: u64) -> Option<&[u64]> {
        let pair = (self.card_unit(first)?, self.card_unit(second)?);
        self.cutins.get(&pair).map(Vec::as_slice)
    }

    pub fn live_cutins(&self, cards: &[u64]) -> Vec<Value> {
        let mut cutins = Vec::new();
        for (index, &first) in cards.iter().enumerate() {
            for &second in &cards[index + 1..] {
                for (first, second) in [(first, second), (second, first)] {
                    if let Some(ids) = self.live_cutin_ids(first, second) {
                        cutins.extend(ids.iter().map(|id| {
                            json!({"cardId1":first,"cardId2":second,"ingameCutinCharacterId":id})
                        }));
                    }
                }
            }
        }
        cutins
    }

    pub fn vocals_for(&self, music: u64) -> impl Iterator<Item = u64> + '_ {
        self.vocals
            .iter()
            .filter(move |(_, vocal)| vocal["musicId"].as_u64() == Some(music))
            .map(|(id, _)| *id)
    }
}

pub async fn catalog(app: &Shared) -> GameResult<Arc<Catalog>> {
    let mut cached = app.catalog.lock().await;
    if let Some(catalog) = &*cached {
        return Ok(catalog.clone());
    }
    let path = app.master();
    let catalog = tokio::task::spawn_blocking(move || Catalog::read(&path))
        .await
        .context("catalog worker stopped")??;
    let catalog = Arc::new(catalog);
    *cached = Some(catalog.clone());
    Ok(catalog)
}

#[derive(Serialize, Deserialize)]
pub struct Player {
    pub id: u64,
    credential: String,
    session: Option<String>,
    device_id: String,
    registered_at: u64,
    last_login_at: u64,
    registration: Value,
    config: Value,
    name: String,
    tutorial: String,
    #[serde(default)]
    pub onboarding: onboarding::Progress,
    #[serde(default)]
    pub progression: crate::progression::Progress,
    #[serde(default)]
    pub challenge: crate::challenge::Progress,
    #[serde(default)]
    pub seed_state: seed::PlayerState,
    #[serde(default)]
    pub card_progress: BTreeMap<u64, crate::cards::Progress>,
    #[serde(default)]
    pub gacha: crate::gacha::Progress,
    #[serde(default)]
    pub release_conditions: BTreeMap<u64, u64>,
    #[serde(default)]
    pub music_achievements: BTreeMap<u64, BTreeSet<u64>>,
    #[serde(default)]
    pub bonds: BTreeSet<u64>,
    #[serde(default)]
    pub live_usage: BTreeMap<String, BTreeMap<u64, u64>>,
    pub deck: [u64; 5],
    #[serde(default)]
    saved_decks: BTreeMap<u64, SavedDeck>,
    #[serde(default)]
    selected_deck: Option<u64>,
    pub cards: Vec<u64>,
    pub music: BTreeSet<u64>,
    pub results: BTreeMap<String, live::MusicResult>,
    #[serde(default)]
    pub active: Option<live::Active>,
    #[serde(default)]
    pub receipt: Option<live::Receipt>,
    #[serde(default)]
    pub recent_shows: VecDeque<crate::dashboard::Show>,
    pub boost: u64,
    recovery_at: u64,
    gifts: BTreeMap<u64, Gift>,
    pub stories: BTreeMap<String, BTreeSet<u64>>,
    #[serde(default)]
    pub archive_voices: BTreeSet<u64>,
    #[serde(default)]
    pub balances: Balances,
    #[serde(default)]
    ban: Option<Ban>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Balances {
    coin: u64,
    virtual_coin: u64,
    pub free_crystals: u64,
    pub paid_crystals: u64,
}

#[derive(Deserialize, Serialize)]
struct Ban {
    reason: String,
    at: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdminEdit {
    revision: String,
    name: Option<String>,
    balances: Option<Balances>,
    boost: Option<u64>,
    banned: Option<bool>,
    reason: Option<String>,
    #[serde(default)]
    revoke_session: bool,
    #[serde(default)]
    clear_gacha_pulls: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CardEdit {
    revision: String,
    #[serde(default)]
    grant: BTreeSet<u64>,
    #[serde(default)]
    remove: BTreeSet<u64>,
}

#[derive(Clone, Deserialize, Serialize)]
struct SavedDeck {
    name: String,
    members: [u64; 5],
    leader: u64,
    sub_leader: u64,
}

impl SavedDeck {
    fn wire(&self, player: u64, deck: u64) -> Value {
        let [first, second, third, fourth, fifth] = self.members;
        json!({"userId":player,"deckId":deck,"name":self.name,"leader":self.leader,
            "subLeader":self.sub_leader,"member1":first,"member2":second,"member3":third,"member4":fourth,"member5":fifth})
    }
}

#[derive(Serialize, Deserialize)]
struct Gift {
    music: u64,
    granted: u64,
    received: Option<u64>,
}

impl Gift {
    fn public_id(player_id: u64, sequence: u64) -> Uuid {
        let mut digest = Sha256::new();
        digest.update(player_id.to_be_bytes());
        digest.update(sequence.to_be_bytes());
        let bytes = digest.finalize();
        uuid::Builder::from_custom_bytes(bytes[..16].try_into().unwrap()).into_uuid()
    }

    fn wire(&self, player_id: u64, sequence: u64, seed: &seed::Seed) -> Value {
        const NO_EXPIRY_MS: u64 = 253_402_300_799_999;
        let mut value = json!({"presentId":Self::public_id(player_id, sequence),"seq":sequence,"resourceType":"music","resourceId":self.music,
            "resourceQuantity":1,"expiredAt":NO_EXPIRY_MS});
        if let Some(reason) = seed.music_gift_reason(self.music) {
            value["reason"] = json!(reason);
        }
        if let Some(received) = self.received {
            value["receivedAt"] = json!(received);
        } else {
            value["grantedAt"] = json!(self.granted);
        }
        value
    }
}

impl Player {
    pub fn registered_at(&self) -> u64 {
        self.registered_at
    }
    fn path(app: &Shared, id: u64) -> PathBuf {
        app.data().join("players").join(format!("{id}.json"))
    }

    pub fn load(app: &Shared, id: u64) -> GameResult<Self> {
        let path = Self::path(app, id);
        let bytes = fs::read(path).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                GameError::session()
            } else {
                anyhow::Error::new(error).into()
            }
        })?;
        Ok(serde_json::from_slice(&bytes).context("decode local player state")?)
    }

    pub fn save(&self, app: &Shared) -> GameResult<()> {
        store::write(
            &Self::path(app, self.id),
            &serde_json::to_vec(self).context("encode local player state")?,
        )?;
        Ok(())
    }

    pub fn authenticated(app: &Shared, id: u64, headers: &HeaderMap) -> GameResult<Self> {
        let player = Self::load(app, id)?;
        let token = headers
            .get("x-session-token")
            .and_then(|value| value.to_str().ok());
        if !token
            .zip(player.session.as_deref())
            .is_some_and(|(token, expected)| token_matches(token, expected))
        {
            return Err(GameError::session());
        }
        if player.ban.is_some() {
            return Err(GameError::banned());
        }
        app.dashboard.seen(id);
        Ok(player)
    }

    pub fn restore_boost(&mut self, now: u64) {
        if self.boost >= MAX_BOOST || now < self.recovery_at {
            return;
        }
        let intervals = (now - self.recovery_at) / BOOST_INTERVAL + 1;
        self.boost = (self.boost + intervals).min(MAX_BOOST);
        self.recovery_at += intervals * BOOST_INTERVAL;
    }

    pub fn use_boost(&mut self, amount: u64, now: u64) -> GameResult<()> {
        self.restore_boost(now);
        if amount > self.boost {
            return Err(GameError::conflict("insufficient_boost"));
        }
        if amount > 0 && self.boost == MAX_BOOST {
            self.recovery_at = now + BOOST_INTERVAL;
        }
        self.boost -= amount;
        Ok(())
    }

    pub fn boost_data(&self) -> Value {
        json!({"current":self.boost,"recoveryAt":self.recovery_at})
    }

    pub fn deck_data(&self, seed: &seed::Seed, id: u64) -> Option<Value> {
        self.saved_decks
            .get(&id)
            .map(|deck| deck.wire(self.id, id))
            .or_else(|| {
                (id == 1).then(|| {
                    SavedDeck {
                        name: seed.deck_name().into(),
                        members: self.deck,
                        leader: self.deck[0],
                        sub_leader: self.deck[1],
                    }
                    .wire(self.id, id)
                })
            })
    }

    fn deck_rows(&self, seed: &seed::Seed) -> Value {
        let mut rows = vec![self.deck_data(seed, 1).unwrap()];
        rows.extend(
            self.saved_decks
                .iter()
                .filter(|(id, _)| **id != 1)
                .map(|(id, deck)| deck.wire(self.id, *id)),
        );
        Value::Array(rows)
    }

    fn equipped(&self, card: u64) -> bool {
        (!self.saved_decks.contains_key(&1) && self.deck.contains(&card))
            || self
                .saved_decks
                .values()
                .any(|deck| deck.members.contains(&card))
    }

    pub fn gamedata(&self) -> Value {
        json!({"userId":self.id,"name":self.name,"deck":self.selected_deck.unwrap_or(1),"rank":self.seed_state.rank.max(1),"exp":self.seed_state.exp,"totalExp":self.seed_state.total_exp,
            "coin":self.balances.coin,"virtualCoin":self.balances.virtual_coin,"lastLoginAt":self.last_login_at})
    }

    pub fn charged_currency(&self) -> Value {
        json!({"paid":self.balances.paid_crystals,"free":self.balances.free_crystals,"paidUnitPrices":[]})
    }

    pub fn credit_free_crystals(&mut self, amount: u64) -> GameResult<()> {
        self.balances.free_crystals = self
            .balances
            .free_crystals
            .checked_add(amount)
            .filter(|balance| *balance <= i32::MAX as u64)
            .ok_or_else(|| GameError::conflict("balance_overflow"))?;
        Ok(())
    }

    fn seed_presents<'a>(
        &self,
        seed: &'a seed::Seed,
    ) -> impl Iterator<Item = (u64, &'a seed::Present)> + use<'a> {
        let phase = if self.seed_state.home_after_tutorial {
            seed::Phase::AfterTutorialHome
        } else if self.seed_state.home_seen {
            seed::Phase::Home
        } else {
            seed::Phase::Gameplay
        };
        seed.ordered_presents(phase)
            .map(|(index, present)| (seed::PRESENT_SEQUENCE_BASE + index as u64, present))
    }

    pub fn delta(&self, seed: &seed::Seed) -> Value {
        let mut presents: Vec<_> = self
            .gifts
            .iter()
            .filter(|(_, gift)| gift.received.is_none())
            .map(|(id, gift)| gift.wire(self.id, *id, seed))
            .collect();
        presents.extend(
            self.seed_presents(seed)
                .filter(|(_, present)| !self.seed_state.claimed.contains_key(&present.key))
                .map(|(sequence, present)| {
                    present.wire(self.id, sequence, self.registered_at, None)
                }),
        );
        let mut value = json!({"now":now(),"refreshableTypes":[],"userPresents":presents,"userHomeBillingShopDailyRandomItems":[],
            "unreadUserTopics":[],"userHomeBanners":[],"userMaterialExchanges":[],"userGachaCeilExchanges":[],
            "userRankMatchResult":{"liveId":"","liveStatus":"none"},"userViewableAppeal":{"appealIds":[]},
            "userBillingRefunds":[],"userUnprocessedOrders":[],"userRecommendgls":[],"userInformations":[]});
        seed.shared(&mut value, self.id, &self.seed_state);
        self.progression.profile_resources(self.id, &mut value);
        value
    }

    pub fn seeded_lists(&self, seed: &seed::Seed, output: &mut Value) {
        seed.later(output, self.id);
        seed.solo_resources(output, self.id, &self.seed_state);
        if self.seed_state.captured_presents_completed {
            seed.post_claim_lists(output, self.id);
        }
        seed.progression_lists(output, self.id, &self.seed_state, &self.archive_voices);
        seed.inventory(output, self.id, &self.seed_state);
        if output.get("userOffers").is_some() {
            output["userOffers"] = seed.offers(
                self.id,
                &self.seed_state.offers_read,
                !self.seed_state.claimed.is_empty(),
            );
        }
    }

    pub fn grant_resource(
        &mut self,
        resource: &str,
        resource_id: Option<u64>,
        quantity: u64,
        catalog: &Catalog,
        at: u64,
    ) -> GameResult<bool> {
        match (resource, resource_id) {
            ("music", Some(id)) if catalog.songs.contains_key(&id) => {
                self.music.insert(id);
            }
            ("card", Some(id)) if catalog.available_cards.contains(&id) => {
                if !self.cards.contains(&id) {
                    self.cards.push(id);
                }
            }
            ("jewel", _) => self.credit_free_crystals(quantity)?,
            ("honor", Some(id)) => {
                self.progression.honors.entry(id).or_insert(at);
            }
            ("coin", _) => {
                self.balances.coin = self
                    .balances
                    .coin
                    .checked_add(quantity)
                    .filter(|balance| *balance <= i32::MAX as u64)
                    .ok_or_else(|| GameError::conflict("balance_overflow"))?;
            }
            (kind, Some(id))
                if seed::INVENTORY_FIELDS
                    .iter()
                    .any(|(resource, _, _)| *resource == kind) =>
            {
                let item = self
                    .seed_state
                    .inventory
                    .entry(kind.into())
                    .or_default()
                    .entry(id)
                    .or_default();
                item.quantity = item
                    .quantity
                    .checked_add(quantity)
                    .filter(|amount| *amount <= i32::MAX as u64)
                    .ok_or_else(|| GameError::conflict("inventory_overflow"))?;
                item.obtained_at = at;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    pub fn grant_recorded(&mut self, row: &Value, catalog: &Catalog, at: u64) -> GameResult<bool> {
        let Some(resource) = row["resourceType"].as_str() else {
            return Ok(false);
        };
        let Some(quantity) = row["quantity"].as_u64() else {
            return Ok(false);
        };
        self.grant_resource(resource, row["resourceId"].as_u64(), quantity, catalog, at)
    }

    pub fn grant_box(
        &mut self,
        catalog: &Catalog,
        purpose: &str,
        id: u64,
        at: u64,
    ) -> GameResult<Vec<Value>> {
        let mut rewards = Vec::new();
        for row in catalog
            .reward_boxes
            .get(&(purpose.to_owned(), id))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let (Some(kind), Some(quantity)) = (
                row["resourceType"].as_str(),
                row["resourceQuantity"].as_u64(),
            ) else {
                continue;
            };
            if self.grant_resource(kind, row["resourceId"].as_u64(), quantity, catalog, at)? {
                let mut reward = json!({"resourceType":kind,"quantity":quantity});
                if let Some(id) = row.get("resourceId") {
                    reward["resourceId"] = id.clone();
                }
                if let Some(level) = row.get("resourceLevel") {
                    reward["resourceLevel"] = level.clone();
                }
                rewards.push(reward);
            }
        }
        Ok(rewards)
    }

    pub fn spend_item(&mut self, kind: &str, id: u64, quantity: u64) -> GameResult<u64> {
        let item = self
            .seed_state
            .inventory
            .get_mut(kind)
            .and_then(|items| items.get_mut(&id))
            .ok_or_else(|| GameError::conflict("insufficient_resource"))?;
        item.quantity = item
            .quantity
            .checked_sub(quantity)
            .ok_or_else(|| GameError::conflict("insufficient_resource"))?;
        Ok(item.quantity)
    }

    pub fn release_rows(&self, seed: &seed::Seed, other: &Value) -> Value {
        let initial =
            seed.bootstrap
                .suite_field("userReleaseConditions", self.id, self.registered_at);
        let mut rows = BTreeMap::new();
        for row in initial
            .iter()
            .chain(std::iter::once(other))
            .filter_map(Value::as_array)
            .flatten()
        {
            if let Some(id) = row["releaseConditionId"].as_u64() {
                rows.entry(id).or_insert_with(|| row.clone());
            }
        }
        for (&id, &at) in &self.release_conditions {
            rows.entry(id)
                .or_insert_with(|| json!({"releaseConditionId":id,"createdAt":at}));
        }
        json!(rows.values().collect::<Vec<_>>())
    }

    pub fn achievement_rows(&self) -> Value {
        json!(
            self.music_achievements
                .iter()
                .flat_map(|(music, achievements)| {
                    achievements
                        .iter()
                        .map(move |id| json!({"musicId":music,"musicAchievementId":id}))
                })
                .collect::<Vec<_>>()
        )
    }

    pub fn live_character_rows(&self, output: &mut Value) {
        if !self.bonds.is_empty() {
            output["userBonds"] = json!(
                self.bonds
                    .iter()
                    .map(|id| {
                        let (rank, exp, _) = self
                            .progression
                            .bonds_exp
                            .get(id)
                            .copied()
                            .unwrap_or((1, 0, 0));
                        json!({"bondsGroupId":id,"rank":rank,"exp":exp})
                    })
                    .collect::<Vec<_>>()
            );
        }
        if !self.progression.bonds_rewards.is_empty() {
            crate::progression::put_rows(
                output,
                "userBondsRewards",
                self.progression
                    .bonds_rewards
                    .iter()
                    .map(|id| json!({"bondsRewardId":id})),
            );
        }
        if !self.live_usage.is_empty() {
            output["userCharacterLiveUsageCounts"] = json!(self.live_usage.iter().flat_map(|(kind, rows)| {
                rows.iter().map(move |(character, count)| {
                    json!({"characterId":character,"characterLiveUsageType":kind,"usageCount":count})
                })
            }).collect::<Vec<_>>());
        }
    }

    pub fn apply_recorded_solo(
        &mut self,
        record: &seed::SoloResult,
        catalog: &Catalog,
    ) -> GameResult<()> {
        let now = now();
        self.grant_resource("coin", None, record.coins, catalog, now)?;
        self.credit_free_crystals(record.jewels)?;
        let resources = &record.resources;
        let progress = &resources["userGamedata"];
        self.seed_state.rank = progress["rank"].as_u64().unwrap_or(1);
        self.seed_state.exp = progress["exp"].as_u64().unwrap_or_default();
        self.seed_state.total_exp = progress["totalExp"].as_u64().unwrap_or_default();
        for card in resources["userCards"].as_array().into_iter().flatten() {
            if let (Some(id), Some(level), Some(exp), Some(total)) = (
                card["cardId"].as_u64(),
                card["level"].as_u64(),
                card["exp"].as_u64(),
                card["totalExp"].as_u64(),
            ) {
                self.seed_state.card_exp.insert(id, (level, exp, total));
            }
        }
        for (kind, field, id_key) in seed::INVENTORY_FIELDS {
            for row in resources[*field].as_array().into_iter().flatten() {
                if let Some(quantity) = row["quantity"].as_u64() {
                    self.grant_resource(kind, row[*id_key].as_u64(), quantity, catalog, now)?;
                }
            }
        }
        self.archive_voices.extend(
            resources["userLiveCharacterArchiveVoice"]["characterArchiveVoiceGroupIds"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_u64),
        );
        if let Some(boost) = resources["userBoost"]["current"]
            .as_u64()
            .filter(|boost| *boost <= MAX_BOOST)
        {
            self.boost = boost;
            self.recovery_at = now;
        }
        self.seed_state.captured_live_completed = true;
        Ok(())
    }

    fn areas(&self, catalog: &Catalog, seed: &seed::Seed) -> Value {
        let mut areas = seed
            .bootstrap
            .suite_field("userAreas", self.id, self.registered_at)
            .unwrap_or_else(|| {
                json!(
                    catalog
                        .areas
                        .iter()
                        .map(|id| json!({"areaId":id,"areaItems":[],"actionSets":[],
                    "userAreaStatus":{"areaId":id,"status":"released"}}))
                        .collect::<Vec<_>>()
                )
            });
        self.music_shop_actions(catalog, seed, &mut areas);
        areas
    }

    fn music_shop_actions(&self, catalog: &Catalog, seed: &seed::Seed, areas: &mut Value) {
        if self.tutorial != "end" || catalog.music_shop_actions.is_empty() {
            return;
        }
        let releases = self.release_rows(seed, &Value::Null);
        let unlocked: BTreeSet<_> = releases
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|row| row["releaseConditionId"].as_u64())
            .collect();
        for area in areas.as_array_mut().into_iter().flatten() {
            if area["userAreaStatus"]["status"] != "released" {
                continue;
            }
            let Some(area_id) = area["areaId"].as_u64() else {
                continue;
            };
            if let Some(actions) = area["actionSets"].as_array_mut() {
                for &(_, id, _) in
                    catalog
                        .music_shop_actions
                        .iter()
                        .filter(|&&(target, _, condition)| {
                            area_id == target && (condition == 0 || unlocked.contains(&condition))
                        })
                {
                    if !actions.iter().any(|action| action["id"] == id) {
                        actions.push(json!({"id":id, "status":"unread"}));
                    }
                }
            }
        }
    }

    fn add_character_costume_defaults(&self, catalog: &Catalog, output: &mut Value) {
        let Some(costumes) = output["userCharacterCostume3ds"].as_array_mut() else {
            return;
        };
        let equipped: BTreeSet<_> = costumes
            .iter()
            .filter_map(|row| row["characterId"].as_u64())
            .collect();
        costumes.extend(
            catalog
                .character_costume_defaults
                .iter()
                .filter(|((id, _), _)| catalog.characters.contains(id) && !equipped.contains(id))
                .map(|(_, costume)| costume.clone()),
        );
    }

    pub fn music_rows(
        &self,
        ids: impl Iterator<Item = u64>,
        catalog: &Catalog,
        seed: &seed::Seed,
    ) -> (Value, Value, Value) {
        let mut musics = Vec::new();
        let mut vocals = Vec::new();
        let mut releases = BTreeSet::new();
        for music in ids {
            if let Some(song) = catalog.songs.get(&music) {
                musics.push(json!({"musicId":music}));
                releases.extend(song["releaseConditionId"].as_u64().filter(|id| *id > 0));
                for vocal in catalog.vocals_for(music) {
                    if self.seed_state.captured_presents_completed
                        && !self.progression.shop_music.contains(&music)
                        && vocal < crate::music::LOCAL_VOCAL_ID
                        && !seed.allows_captured_vocal(music, vocal)
                    {
                        continue;
                    }
                    vocals.push(json!({"musicId":music,"musicVocalId":vocal}));
                    releases.extend(
                        catalog.vocals[&vocal]["releaseConditionId"]
                            .as_u64()
                            .filter(|id| *id > 0),
                    );
                }
            }
        }
        if self.seed_state.captured_presents_completed {
            let mut recorded = Vec::new();
            let mut recorded_ids = BTreeSet::new();
            for row in seed.claimed_bootstrap("userMusicVocals") {
                let Some(id) = row["musicVocalId"].as_u64() else {
                    continue;
                };
                if let Some(vocal) = catalog
                    .vocals
                    .get(&id)
                    .filter(|vocal| vocal["musicId"] == row["musicId"])
                {
                    recorded_ids.insert(id);
                    recorded.push(row.clone());
                    releases.extend(vocal["releaseConditionId"].as_u64().filter(|id| *id > 0));
                }
            }
            recorded.extend(vocals.into_iter().filter(|row| {
                row["musicVocalId"]
                    .as_u64()
                    .is_some_and(|id| !recorded_ids.contains(&id))
            }));
            vocals = recorded;
        }
        (
            json!(musics),
            json!(vocals),
            json!(
                releases
                    .iter()
                    .map(|id| json!({"releaseConditionId":id,"createdAt":now()}))
                    .collect::<Vec<_>>()
            ),
        )
    }

    fn initial_resources(
        &self,
        catalog: &Catalog,
        seed: &seed::Seed,
        suite: bool,
    ) -> Option<Value> {
        let mut resources = seed
            .bootstrap
            .resources(self.id, self.registered_at, suite)?;
        resources
            .as_object_mut()?
            .append(self.delta(seed).as_object_mut()?);
        resources["userRegistration"] = self.current_registration();
        resources["userGamedata"] = self.gamedata();
        resources["userGamedata"]
            .as_object_mut()?
            .remove("lastLoginAt");
        resources["userBoost"] = self.boost_data();
        resources["userTutorial"] = self.tutorial_data();
        resources["userCards"] = self.card_rows(catalog, seed);
        resources["userDecks"] = self.deck_rows(seed);
        resources["userMusics"] = json!(
            self.music
                .iter()
                .map(|id| json!({"musicId":id}))
                .collect::<Vec<_>>()
        );
        let vocals = resources["userMusicVocals"].as_array_mut()?;
        vocals.retain(|row| {
            row["musicVocalId"]
                .as_u64()
                .and_then(|id| catalog.vocals.get(&id))
                .is_some_and(|vocal| vocal["musicId"] == row["musicId"])
        });
        let mut local_conditions = BTreeSet::new();
        for (&id, vocal) in catalog.vocals.range(crate::music::LOCAL_VOCAL_ID..) {
            if let Some(music) = vocal["musicId"]
                .as_u64()
                .filter(|music| self.music.contains(music))
            {
                if !vocals
                    .iter()
                    .any(|row| row["musicVocalId"].as_u64() == Some(id))
                {
                    vocals.push(json!({"musicId":music,"musicVocalId":id}));
                }
                local_conditions.extend(vocal["releaseConditionId"].as_u64().filter(|id| *id > 0));
            }
        }
        if let Some(releases) = resources["userReleaseConditions"].as_array_mut() {
            for condition in local_conditions {
                if !releases
                    .iter()
                    .any(|row| row["releaseConditionId"].as_u64() == Some(condition))
                {
                    releases.push(json!({"releaseConditionId":condition,"createdAt":now()}));
                }
            }
        }
        resources["userLiveCharacterArchiveVoice"]["characterArchiveVoiceGroupIds"] =
            json!(self.archive_voices);
        if suite {
            resources["userConfig"] = self.config.clone();
            resources["userChargedCurrency"] = self.charged_currency();
        }
        Some(resources)
    }

    fn resources(&self, catalog: &Catalog, seed: &seed::Seed) -> Value {
        if self.tutorial == "start"
            && let Some(resources) = self.initial_resources(catalog, seed, true)
        {
            return resources;
        }
        let mut resources = self.delta(seed);
        resources["userRegistration"] = self.current_registration();
        resources["userGamedata"] = self.gamedata();
        resources["userConfig"] = self.config.clone();
        resources["userBoost"] = self.boost_data();
        resources["userChargedCurrency"] = self.charged_currency();
        resources["userTutorial"] = self.tutorial_data();
        resources["userAreas"] = self.areas(catalog, seed);
        resources["userDecks"] = self.deck_rows(seed);
        resources["userCards"] = self.card_rows(catalog, seed);
        resources["userCharacters"] = json!(
            catalog
                .characters
                .iter()
                .map(|id| json!({"characterId":id,"characterRank":1,"exp":0,"totalExp":0}))
                .collect::<Vec<_>>()
        );
        resources["userUnits"] = json!(
            [
                "idol",
                "light_sound",
                "none",
                "piapro",
                "school_refusal",
                "street",
                "theme_park",
            ]
            .map(|unit| json!({"userId":self.id,"unit":unit,"rank":1,"exp":0,"totalExp":0}))
        );
        let (music, vocals, releases) = self.music_rows(self.music.iter().copied(), catalog, seed);
        resources["userMusics"] = music;
        resources["userMusicVocals"] = vocals;
        resources["userReleaseConditions"] = self.release_rows(seed, &releases);
        resources["userMusicResults"] = json!(self.results.values().collect::<Vec<_>>());
        for key in [
            "userMusicAchievements",
            "userShops",
            "userStamps",
            "userPracticeTickets",
            "userSkillPracticeTickets",
            "userMaterials",
            "userBonds",
            "userLoginBonuses",
            "userGachas",
            "userGachaBonusPoints",
            "userCostume3dStatuses",
            "userCharacterCostume3ds",
            "userCostume3dShopItems",
            "userBoostItems",
            "userStampFavoriteTabs",
            "userStampFavorites",
            "userGachaCeilItems",
            "userGachaCeilExchangeSubstituteCosts",
            "userSubscriptions",
            "userFriends",
            "userOffers",
            "userCharacterMissionV2s",
            "userCharacterMissionV2Statuses",
            "userCharacterLiveUsageCounts",
            "userHonorMissions",
            "userEventMissionStatuses",
            "userGachaTickets",
            "userVirtualShops",
            "userAvatarMotions",
            "userMysekaiItems",
            "userMysekaiTools",
        ] {
            resources[key] = json!([]);
        }
        for (story, key) in [
            ("special_story", "userSpecialEpisodeStatuses"),
            ("event_story", "userEventEpisodeStatuses"),
            ("archive_event_story", "userArchiveEventEpisodeStatuses"),
            (
                "character_profile_story",
                "userCharacterProfileEpisodeStatuses",
            ),
            ("card_story", "userCardEpisodeStatuses"),
        ] {
            resources[key] = self.story_status(story, seed);
        }
        resources["userUnitEpisodeStatuses"] = self.unit_episode_status(catalog, seed);
        resources["userProfile"] = json!({"userId":self.id,"profileImageType":"leader"});
        resources["userBeginnerMissionBehavior"] =
            json!({"userBeginnerMissionBehaviorType":"beginner_mission_v2"});
        resources["userAvatar"] = json!({"avatarSkinColorId":1});
        resources["userAvatarCostumes"] = json!([{"avatarCostumeId":1}]);
        resources["userAvatarSkinColors"] = json!([{"avatarSkinColorId":1}]);
        resources["userLiveCharacterArchiveVoice"] =
            json!({"characterArchiveVoiceGroupIds":self.archive_voices});
        resources["userPenlights"] = json!([{"penlightId":1,"favoriteFlg":true}]);
        seed.bootstrap
            .character_costumes(&mut resources, self.id, self.registered_at);
        self.add_character_costume_defaults(catalog, &mut resources);
        self.onboarding.mission_resources(&mut resources, catalog);
        self.onboarding.panel_resources(&mut resources);
        self.seeded_lists(seed, &mut resources);
        self.onboarding
            .play_missions(&mut resources, catalog, &self.seed_state.captured_missions);
        seed.bootstrap
            .fill_missing(&mut resources, self.id, self.registered_at);
        self.gacha.resources(&mut resources, self.id);
        self.live_character_rows(&mut resources);
        if !self.music_achievements.is_empty() {
            resources["userMusicAchievements"] = self.achievement_rows();
        }
        for key in ["userCharacterMissionV2s", "userCharacterMissionV2Statuses"] {
            if resources[key].as_array().is_some_and(Vec::is_empty)
                && let Some(rows) = seed.bootstrap.suite_field(key, self.id, self.registered_at)
            {
                resources[key] = rows;
            }
        }
        self.progression_resources(catalog, seed, &mut resources);
        resources
    }

    fn tutorial_data(&self) -> Value {
        let mut data = json!({"tutorialStatus":self.tutorial});
        if let Some(end) = self.onboarding.tutorial_end_at {
            data["tutorialEndAt"] = json!(end);
        }
        data
    }

    pub fn card_rows(&self, catalog: &Catalog, seed: &seed::Seed) -> Value {
        json!(
            self.cards
                .iter()
                .map(|id| {
                    let rarity = crate::cards::rarity(catalog, *id);
                    let trained = crate::cards::is_trained(self, *id, rarity);
                    let cap = crate::cards::level_cap(rarity, trained);
                    let (level, exp, total) = crate::cards::experience(self, catalog, *id, cap);
                    let progress = self.card_progress.get(id);
                    let mut row = json!({"userId":self.id,"cardId":id,"level":level,
                    "exp":exp,"totalExp":total,"skillLevel":1,"skillExp":0,"totalSkillExp":0,
                    "masterRank":progress.map_or(0, |p| p.master_rank),
                    "specialTrainingStatus":if trained { "done" } else { "not_doing" },
                    "defaultImage":if trained { "special_training" } else { "original" },
                    "duplicateCount":progress.map_or(0, |p| p.duplicates),
                    "createdAt":progress.and_then(|p| p.created_at).unwrap_or(self.registered_at)});
                    let mut episodes = seed.card_episodes(*id);
                    if episodes.as_array().is_none_or(Vec::is_empty)
                        && let Some(defaults) = catalog.card_episodes.get(id)
                    {
                        episodes = Value::Array(defaults.clone());
                    }
                    if let Some(episodes) = episodes.as_array_mut() {
                        if catalog.card_conditions.get(id).is_some_and(|conditions| {
                            conditions.iter().any(|(_, condition)| {
                                self.release_conditions.contains_key(condition)
                            })
                        }) {
                            for episode in episodes {
                                if let Some(reasons) =
                                    episode["scenarioStatusReasons"].as_array_mut()
                                {
                                    reasons
                                        .retain(|reason| reason != "not_enough_release_condition");
                                }
                            }
                        }
                    }
                    if !episodes.is_null() {
                        row["episodes"] = episodes;
                    }
                    row
                })
                .collect::<Vec<_>>()
        )
    }

    fn current_registration(&self) -> Value {
        let mut registration = self.registration.clone();
        let (year, month, day) = OffsetDateTime::now_utc().date().to_calendar_date();
        if let Some(birth) = birth_date(&registration) {
            let (birth_year, birth_month, birth_day) = birth.to_calendar_date();
            let age = year - birth_year - i32::from((month, day) < (birth_month, birth_day));
            registration["age"] = json!((age >= 0).then_some(age));
            if (14..20).contains(&age)
                && let Ok(expiry) = Date::from_calendar_date(birth_year + 20, birth_month, 1)
            {
                registration["billableLimitAgeType"] = json!("over_13_and_under_20");
                registration["billableLimitAgeTypeExpiredAt"] =
                    json!(expiry.midnight().assume_utc().unix_timestamp() * 1000);
            }
        }
        registration
    }

    fn story_status(&self, name: &str, seed: &seed::Seed) -> Value {
        let read = self.stories.get(name);
        let mut rows: Vec<_> = read.into_iter().flatten()
            .map(|id| json!({"storyType":name,"episodeId":id,"status":"already_read","isNotSkipped":false}))
            .collect();
        if name == "character_profile_story"
            && let Some(Value::Array(defaults)) = seed.bootstrap.suite_field(
                "userCharacterProfileEpisodeStatuses",
                self.id,
                self.registered_at,
            )
        {
            rows.extend(defaults.into_iter().filter(|row| {
                row["episodeId"]
                    .as_u64()
                    .is_some_and(|id| read.is_none_or(|read| !read.contains(&id)))
            }));
            rows.sort_by_key(|row| row["episodeId"].as_u64());
        }
        Value::Array(rows)
    }

    fn unit_episode_status(&self, catalog: &Catalog, seed: &seed::Seed) -> Value {
        let mut statuses = BTreeMap::new();
        if self.onboarding.reached_summary {
            for row in seed.unit_defaults() {
                if let Some(id) = row["episodeId"].as_u64() {
                    statuses.insert(id, ("can_not_read", false));
                }
            }
            for (unit, (opening, next)) in &catalog.unit_openings {
                let selected = self.onboarding.opening_unit == Some(*unit);
                statuses.insert(
                    *opening,
                    (
                        if selected {
                            "already_read"
                        } else {
                            "unreleased"
                        },
                        selected,
                    ),
                );
                if selected && let Some(next) = next {
                    statuses.insert(*next, ("unreleased", false));
                }
            }
        }
        for episode in self.stories.get("unit_story").into_iter().flatten() {
            statuses
                .entry(*episode)
                .and_modify(|status| status.0 = "already_read")
                .or_insert(("already_read", false));
        }
        json!(
            statuses
                .into_iter()
                .map(|(id, (status, viewed))| json!({
                    "storyType":"unit_story","episodeId":id,"status":status,"isNotSkipped":viewed
                }))
                .collect::<Vec<_>>()
        )
    }

    fn admin_revision(&self) -> Result<String> {
        Ok(store::revision(&serde_json::to_vec(self)?))
    }

    pub fn banned(&self) -> bool {
        self.ban.is_some()
    }

    pub fn display_name(&self) -> &str {
        &self.name
    }

    pub fn has_game_session(&self) -> bool {
        self.session.is_some()
    }

    pub fn last_login(&self) -> u64 {
        self.last_login_at
    }

    fn dashboard_deck(&self, catalog: &Catalog, seed: &seed::Seed, images: &str) -> Value {
        let slot = self.selected_deck.unwrap_or(1);
        let deck = self.deck_data(seed, slot).unwrap_or_default();
        let cards: Vec<_> = (1..=5).map(|position| {
            let id = deck[format!("member{position}")].as_u64().unwrap_or_default();
            let Some(card) = catalog.card_master.get(&id) else { return Value::Null };
            if !self.cards.contains(&id) { return Value::Null; }
            let rarity = crate::cards::rarity(catalog, id);
            let trained = crate::cards::is_trained(self, id, rarity);
            let style = if trained { "trained" } else { "original" };
            let cap = crate::cards::level_cap(rarity, trained);
            let (level, _, _) = crate::cards::experience(self, catalog, id, cap);
            let character = card["characterId"].as_u64().and_then(|id| catalog.character_names.get(&id));
            json!({"id":id,"name":card["prefix"],"character":character,"rarity":card["cardRarityType"],
                "level":level,"leader":deck["leader"]==id,"sub_leader":deck["subLeader"]==id,
                "thumbnail":format!("{images}/{id}/{style}")})
        }).collect();
        json!({"slot":slot,"name":deck["name"],"cards":cards})
    }

    pub fn dashboard_activity(
        &self,
        catalog: &Catalog,
        seed: &seed::Seed,
        images: &str,
        seen: u64,
    ) -> Value {
        let playing = self
            .active
            .as_ref()
            .map(live::Active::music_id)
            .or_else(|| self.challenge.active_music());
        json!({"id":self.id.to_string(),"name":self.name,"platform":self.registration["platform"],
            "rank":self.seed_state.rank.max(1),"last_active_at":seen,"deck":self.dashboard_deck(catalog,seed,images),
            "playing":playing.and_then(|id| catalog.songs.get(&id).and_then(|song| song["title"].as_str()))})
    }

    pub fn dashboard_details(&self, catalog: &Catalog, seed: &seed::Seed, images: &str) -> Value {
        json!({"name":self.name,"profile_word":self.progression.profile_word(),"platform":self.registration["platform"],
            "rank":self.seed_state.rank.max(1),"rank_exp":self.seed_state.exp,"joined_at":self.registered_at,
            "balances":self.balances,"boost":self.boost,"card_count":self.cards.len(),
            "song_count":self.music.len(),"chart_count":self.results.len(),"deck":self.dashboard_deck(catalog,seed,images),
            "recent_shows":crate::dashboard::show_rows(&self.recent_shows,catalog),
            "gachas":crate::gacha::dashboard_rows(catalog,now(),Some(self.registered_at))})
    }
    fn admin_summary(&self) -> Value {
        json!({"id":self.id.to_string(),"name":self.name,"platform":self.registration["platform"],
            "registered_at":self.registered_at,"last_login_at":self.last_login_at,"banned":self.ban.is_some()})
    }

    fn admin_details(mut self) -> GameResult<Value> {
        let revision = self.admin_revision()?;
        self.restore_boost(now());
        let mut value = self.admin_summary();
        value["revision"] = json!(revision);
        value["balances"] = json!(self.balances);
        value["boost"] = json!(self.boost);
        value["ban"] = json!(self.ban);
        value["has_session"] = json!(self.session.is_some());
        value["songs"] = json!(self.music.len());
        value["cards"] = json!(self.cards.len());
        value["results"] = json!(self.results.len());
        value["tutorial"] = json!(self.tutorial);
        Ok(value)
    }
}

pub fn list_players(
    app: &Shared,
    query: &str,
    filter: Option<&str>,
    offset: usize,
    limit: usize,
) -> Result<Value> {
    let directory = app.data().join("players");
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(json!({"rows":[],"total":0}));
        }
        Err(error) => return Err(error.into()),
    };
    let query = query.trim().to_lowercase();
    let mut rows = Vec::new();
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json")
            || !entry.file_type()?.is_file()
        {
            continue;
        }
        let Some(id) = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .and_then(|stem| stem.parse::<u64>().ok())
        else {
            continue;
        };
        let player = Player::load(app, id)
            .map_err(|error| anyhow::anyhow!("could not read player {id}: {}", error.1))?;
        if (!query.is_empty()
            && !player.name.to_lowercase().contains(&query)
            && !id.to_string().contains(&query))
            || (filter == Some("banned") && player.ban.is_none())
            || (filter == Some("active") && player.ban.is_some())
        {
            continue;
        }
        rows.push((player.registered_at, id, player.admin_summary()));
    }
    rows.sort_unstable_by_key(|(registered, id, _)| std::cmp::Reverse((*registered, *id)));
    let total = rows.len();
    let rows: Vec<_> = rows
        .into_iter()
        .skip(offset)
        .take(limit)
        .map(|(_, _, value)| value)
        .collect();
    Ok(json!({"rows":rows,"total":total}))
}

pub fn inspect_player(app: &Shared, id: u64) -> GameResult<Value> {
    Player::load(app, id)?.admin_details()
}

pub async fn player_cards(
    app: &Shared,
    id: u64,
    query: &str,
    filter: Option<&str>,
    offset: usize,
    limit: usize,
) -> GameResult<Value> {
    let catalog = catalog(app).await?;
    let player = Player::load(app, id)?;
    let owned: BTreeSet<_> = player.cards.iter().copied().collect();
    let ids: BTreeSet<_> = catalog
        .card_master
        .keys()
        .copied()
        .chain(owned.iter().copied())
        .collect();
    let query = query.trim().to_lowercase();
    let mut total = 0;
    let mut rows = Vec::new();
    for card in ids {
        let is_owned = owned.contains(&card);
        if (filter == Some("owned") && !is_owned) || (filter == Some("unowned") && is_owned) {
            continue;
        }
        let info = catalog.card_master.get(&card).unwrap_or(&Value::Null);
        let name = info["prefix"].as_str().unwrap_or("");
        let character = info["characterId"]
            .as_u64()
            .and_then(|id| catalog.character_names.get(&id));
        if !query.is_empty()
            && !card.to_string().contains(&query)
            && !name.to_lowercase().contains(&query)
            && !character.is_some_and(|name| name.to_lowercase().contains(&query))
        {
            continue;
        }
        if total >= offset && rows.len() < limit {
            rows.push(
                json!({"id":card,"name":name,"character":character,"rarity":info["cardRarityType"],
                "owned":is_owned,"equipped":player.equipped(card)}),
            );
        }
        total += 1;
    }
    Ok(json!({"rows":rows,"total":total,"owned":owned.len(),"revision":player.admin_revision()?}))
}

pub async fn edit_player_cards(app: &Shared, id: u64, input: CardEdit) -> GameResult<Value> {
    let catalog = catalog(app).await?;
    let _guard = app.players.lock().await;
    let mut player = Player::load(app, id)?;
    if player.admin_revision()? != input.revision {
        return Err(GameError::conflict("player_changed"));
    }
    if !(1..=100).contains(&(input.grant.len() + input.remove.len()))
        || !input.grant.is_disjoint(&input.remove)
        || !input
            .grant
            .iter()
            .all(|id| catalog.available_cards.contains(id))
        || !input.remove.iter().all(|id| player.cards.contains(id))
    {
        return Err(GameError::invalid());
    }
    if player.active.is_some() && !input.remove.is_empty() {
        return Err(GameError::conflict("live_active"));
    }
    let mut owned: BTreeSet<_> = player.cards.iter().copied().collect();
    let at = now();
    for card in input.grant {
        if owned.insert(card) {
            player
                .card_progress
                .entry(card)
                .or_default()
                .created_at
                .get_or_insert(at);
        }
    }
    for card in &input.remove {
        owned.remove(card);
    }
    let mut replacements = Vec::new();
    if !player.saved_decks.contains_key(&1) {
        replace_deck_cards(
            &mut player.deck,
            1,
            &input.remove,
            &owned,
            &catalog,
            &mut replacements,
        )?;
    }
    for (&id, deck) in &mut player.saved_decks {
        let prior = deck.members;
        replace_deck_cards(
            &mut deck.members,
            id,
            &input.remove,
            &owned,
            &catalog,
            &mut replacements,
        )?;
        if let Some(index) = prior.iter().position(|card| *card == deck.leader) {
            deck.leader = deck.members[index];
        }
        if let Some(index) = prior.iter().position(|card| *card == deck.sub_leader) {
            deck.sub_leader = deck.members[index];
        }
        if id == 1 {
            player.deck = deck.members;
        }
    }
    player.cards = owned.into_iter().collect();
    player.save(app)?;
    let mut result = player.admin_details()?;
    result["replacements"] = json!(replacements);
    Ok(result)
}

fn replace_deck_cards(
    deck: &mut [u64; 5],
    id: u64,
    removed: &BTreeSet<u64>,
    owned: &BTreeSet<u64>,
    catalog: &Catalog,
    replacements: &mut Vec<Value>,
) -> GameResult<()> {
    if !deck.iter().any(|card| removed.contains(card)) {
        return Ok(());
    }
    let character = |card: u64| catalog.card_master.get(&card)?.get("characterId")?.as_u64();
    let mut used: BTreeSet<_> = deck
        .iter()
        .copied()
        .filter(|card| !removed.contains(card))
        .filter_map(character)
        .collect();
    for (index, slot) in deck.iter_mut().enumerate() {
        if !removed.contains(slot) {
            continue;
        }
        let preferred = character(*slot);
        let (card, character) = owned
            .iter()
            .copied()
            .filter_map(|card| Some((card, character(card)?)))
            .filter(|(_, character)| !used.contains(character))
            .min_by_key(|(id, character)| (Some(*character) != preferred, *id))
            .ok_or_else(|| GameError::conflict("deck_needs_replacement"))?;
        replacements.push(json!({"deck":id,"slot":index+1,"old":*slot,"new":card}));
        *slot = card;
        used.insert(character);
    }
    Ok(())
}

pub async fn edit_player(app: &Shared, id: u64, input: AdminEdit) -> GameResult<Value> {
    let _guard = app.players.lock().await;
    let mut player = Player::load(app, id)?;
    if player.admin_revision()? != input.revision {
        return Err(GameError::conflict("player_changed"));
    }
    if let Some(name) = input.name {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 50 || name.chars().any(char::is_control) {
            return Err(GameError::invalid());
        }
        player.name = name.to_owned();
    }
    if let Some(balances) = input.balances {
        if [
            balances.coin,
            balances.virtual_coin,
            balances.free_crystals,
            balances.paid_crystals,
        ]
        .iter()
        .any(|amount| *amount > i32::MAX as u64)
        {
            return Err(GameError::invalid());
        }
        player.balances = balances;
    }
    if let Some(boost) = input.boost {
        if boost > MAX_BOOST {
            return Err(GameError::invalid());
        }
        player.boost = boost;
        player.recovery_at = now() + BOOST_INTERVAL;
    }
    if let Some(banned) = input.banned {
        if banned {
            let reason = input
                .reason
                .as_deref()
                .map(str::trim)
                .filter(|reason| !reason.is_empty())
                .unwrap_or("Example moderation reason");
            if reason.chars().count() > 250 || reason.chars().any(char::is_control) {
                return Err(GameError::invalid());
            }
            let at = player.ban.as_ref().map_or_else(now, |ban| ban.at);
            player.ban = Some(Ban {
                reason: reason.to_owned(),
                at,
            });
            player.session = None;
            player.active = None;
        } else {
            player.ban = None;
        }
    } else if input.reason.is_some() {
        return Err(GameError::invalid());
    }
    if input.revoke_session {
        player.session = None;
    }
    if input.clear_gacha_pulls {
        player.gacha.clear_pulls();
    }
    player.save(app)?;
    player.admin_details()
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes)
        .map_err(|error| anyhow::anyhow!("OS random source failed: {error}"))?;
    Ok(bytes)
}

fn credential(user_id: u64, registration_signature: bool) -> Result<String> {
    let header = URL_SAFE_NO_PAD.encode(br#"{"typ":"JWT","alg":"HS256"}"#);
    let mut claims = json!({"userId":user_id.to_string()});
    if !registration_signature {
        claims["credential"] = json!(Uuid::new_v4().to_string());
    }
    Ok(format!(
        "{header}.{}.{}",
        URL_SAFE_NO_PAD.encode(claims.to_string()),
        URL_SAFE_NO_PAD.encode(random::<32>()?)
    ))
}

fn token_matches(token: &str, expected: &str) -> bool {
    bool::from(
        store::revision(token.as_bytes())
            .as_bytes()
            .ct_eq(expected.as_bytes()),
    )
}

pub struct GameError(StatusCode, &'static str);
pub type GameResult<T> = std::result::Result<T, GameError>;
pub type Reply = GameResult<Response>;

impl GameError {
    pub fn invalid() -> Self {
        Self(StatusCode::UNPROCESSABLE_ENTITY, "invalid_request")
    }
    pub fn session() -> Self {
        Self(StatusCode::UNAUTHORIZED, "session_error")
    }
    pub fn conflict(code: &'static str) -> Self {
        Self(StatusCode::CONFLICT, code)
    }
    fn banned() -> Self {
        Self(StatusCode::FORBIDDEN, "user_banned")
    }
    pub fn status_and_code(&self) -> (StatusCode, &'static str) {
        (self.0, self.1)
    }
}

impl From<anyhow::Error> for GameError {
    fn from(error: anyhow::Error) -> Self {
        tracing::error!(%error, "game request failed");
        Self(StatusCode::INTERNAL_SERVER_ERROR, "internal_server_error")
    }
}

impl IntoResponse for GameError {
    fn into_response(self) -> Response {
        game_error(self.0, self.1)
    }
}

pub async fn body<T: DeserializeOwned>(request: Request) -> GameResult<T> {
    let bytes = to_bytes(request.into_body(), 1024 * 1024)
        .await
        .map_err(|_| GameError::invalid())?;
    let value = codec::decode(bytes.to_vec()).map_err(|_| GameError::invalid())?;
    serde_json::from_value(value).map_err(|_| GameError::invalid())
}

pub fn router() -> Router<Shared> {
    Router::new()
        .route("/api/user", post(register))
        .route("/api/user/{id}/auth", put(auth))
        .route("/api/suite/user/{id}", get(suite_user))
        .route("/api/user/{id}", patch(patch_user))
        .route("/api/user/{id}/deck", put(save_decks))
        .route("/api/user/{id}/tutorial", patch(tutorial))
        .route("/api/user/{id}/home/refresh", put(home))
        .route("/api/user/{id}/area", get(areas))
        .route("/api/user/{id}/invitation", get(invitations))
        .route("/api/user/na/{id}/legal/ageinfo", get(age))
        .route("/api/user/{id}/present", post(claim))
        .route("/api/user/{id}/present/history", get(present_history))
        .route("/api/user/{id}/story/{kind}/episode/{episode}", post(story))
        .route(
            "/api/user/{id}/story/{kind}/episode/{episode}/log",
            post(story_log),
        )
        .route("/api/user/{id}/{param}", post(user_param))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Register {
    platform: String,
    device_model: String,
    operating_system: String,
}

async fn register(State(app): State<Shared>, request: Request) -> Reply {
    let seed = app.seed();
    let input: Register = body(request).await?;
    if !matches!(
        input.platform.as_str(),
        "iOS" | "Android" | "ios" | "android"
    ) || input.device_model.len() > 256
        || input.operating_system.len() > 256
    {
        return Err(GameError::invalid());
    }
    let catalog = catalog(&app).await?;
    let _guard = app.players.lock().await;
    let id = loop {
        let candidate =
            100_000_000_000_000_000 + u64::from_ne_bytes(random()?) % 900_000_000_000_000_000;
        if !Player::path(&app, candidate).exists() {
            break candidate;
        }
    };
    let token = credential(id, false)?;
    let timestamp = now();
    let registration = json!({"userId":id,"signature":credential(id,true)?,"platform":input.platform,
        "deviceModel":input.device_model,"operatingSystem":input.operating_system,"registeredAt":timestamp});
    let config = json!({"defaultMusicType":"sekai","isDisplayLoginStatus":true,"friendRequestScope":"all",
        "naOptoutAdvertisingType":"on","naOptoutSupportAndAnalyticsType":"on"});
    let mut deck = [0; 5];
    for (slot, id) in deck.iter_mut().zip(&catalog.cards) {
        *slot = *id;
    }
    let bootstrap = &seed.bootstrap;
    let music = bootstrap
        .initial("userMusics")
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|row| row["musicId"].as_u64())
                .collect::<Vec<_>>()
        })
        .unwrap_or_else(|| STARTER_MUSIC.to_vec());
    let player = Player {
        id,
        credential: store::revision(token.as_bytes()),
        session: None,
        device_id: Uuid::new_v4().to_string(),
        registered_at: timestamp,
        last_login_at: timestamp,
        registration: registration.clone(),
        config,
        name: bootstrap.initial("userGamedata")["name"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        tutorial: bootstrap.initial("userTutorial")["tutorialStatus"]
            .as_str()
            .unwrap_or("none")
            .into(),
        onboarding: onboarding::Progress::default(),
        progression: Default::default(),
        challenge: Default::default(),
        seed_state: seed::PlayerState::default(),
        card_progress: BTreeMap::new(),
        gacha: crate::gacha::Progress::default(),
        release_conditions: BTreeMap::new(),
        music_achievements: BTreeMap::new(),
        bonds: BTreeSet::new(),
        live_usage: BTreeMap::new(),
        deck,
        saved_decks: BTreeMap::new(),
        selected_deck: None,
        cards: catalog.cards.clone(),
        music: music
            .into_iter()
            .filter(|id| catalog.songs.contains_key(id))
            .collect(),
        results: BTreeMap::new(),
        active: None,
        receipt: None,
        recent_shows: VecDeque::new(),
        boost: MAX_BOOST,
        recovery_at: timestamp,
        gifts: BTreeMap::new(),
        stories: BTreeMap::new(),
        archive_voices:
            bootstrap.initial("userLiveCharacterArchiveVoice")["characterArchiveVoiceGroupIds"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_u64)
                .collect(),
        balances: Balances::default(),
        ban: None,
    };
    player.save(&app)?;
    let resources = player
        .initial_resources(&catalog, &seed, false)
        .unwrap_or_else(|| {
            let mut resources = player.resources(&catalog, &seed);
            resources["userConfig"] = Value::Null;
            resources
        });
    Ok(encrypted(
        &json!({"userRegistration":registration,"credential":token,"updatedResources":resources}),
    ))
}

#[derive(Deserialize)]
struct Auth {
    credential: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AuthQuery {
    refresh_updated_resources: Option<String>,
}

async fn auth(
    State(app): State<Shared>,
    Route(id): Route<u64>,
    Query(query): Query<AuthQuery>,
    request: Request,
) -> Reply {
    let seed = app.seed();
    let input: Auth = body(request).await?;
    let catalog = catalog(&app).await?;
    let _guard = app.players.lock().await;
    let mut player = Player::load(&app, id)?;
    if !token_matches(&input.credential, &player.credential) {
        return Err(GameError::session());
    }
    if player.ban.is_some() {
        return Err(GameError::banned());
    }
    let session = credential(id, false)?;
    player.session = Some(store::revision(session.as_bytes()));
    player.last_login_at = now();
    player.restore_boost(player.last_login_at);
    player.save(&app)?;
    app.dashboard.seen(id);
    let game = &app.config.game;
    let published = app.versions().await;
    let splits: Vec<_> = master::files(&app.master())?
        .into_iter()
        .map(|file| format!("suitemasterfile/{}/{file}", published.data_version))
        .collect();
    let resources = if query
        .refresh_updated_resources
        .as_deref()
        .is_some_and(|v| v.eq_ignore_ascii_case("false"))
    {
        json!({})
    } else {
        player.resources(&catalog, &seed)
    };
    Ok(encrypted(
        &json!({"sessionToken":session,"appVersion":game.app_version,"multiPlayVersion":game.multiplayer_version,
        "dataVersion":published.data_version,"assetVersion":published.asset_version,"removeAssetVersion":RETIRED_ASSET_VERSION,"assetHash":game.asset_revision,
        "appVersionStatus":"available","isStreamingVirtualLiveForceOpenUser":false,"deviceId":player.device_id,
        "updatedResources":resources,"suiteMasterSplitPath":splits,"obtainedBondsRewardIds":[],
        "segaAccountUuid":null,"isSegaAccountRewardReceived":false,"registeredAt":player.registered_at}),
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SuiteQuery {
    name: Option<String>,
    is_force_all_reload: Option<String>,
}

async fn suite_user(
    State(app): State<Shared>,
    Route(id): Route<u64>,
    Query(query): Query<SuiteQuery>,
    headers: HeaderMap,
) -> Reply {
    let seed = app.seed();
    let mut player = Player::authenticated(&app, id, &headers)?;
    if let Some(field) = match query.name.as_deref() {
        Some("user_subscription") => Some("userSubscriptions"),
        Some("user_friend") => Some("userFriends"),
        _ => None,
    } && query
        .is_force_all_reload
        .as_deref()
        .is_none_or(|value| value.eq_ignore_ascii_case("false"))
    {
        let mut resources = player.delta(&seed);
        resources[field] = json!([]);
        return Ok(encrypted(&resources));
    }
    let catalog = catalog(&app).await?;
    player.restore_boost(now());
    Ok(encrypted(&player.resources(&catalog, &seed)))
}

async fn invitations(
    State(app): State<Shared>,
    Route(id): Route<u64>,
    headers: HeaderMap,
) -> Reply {
    Player::authenticated(&app, id, &headers)?;
    Ok(encrypted(&json!({"userInvitations":[]})))
}

fn birth_date(registration: &Value) -> Option<Date> {
    let year = i32::try_from(registration["yearOfBirth"].as_u64()?).ok()?;
    let month = u8::try_from(registration["monthOfBirth"].as_u64()?).ok()?;
    let day = u8::try_from(registration["dayOfBirth"].as_u64()?).ok()?;
    Date::from_calendar_date(year, month.try_into().ok()?, day).ok()
}

fn gamedata_patch(player: &Player) -> Value {
    let mut data = player.gamedata();
    data.as_object_mut().unwrap().remove("lastLoginAt");
    data
}

async fn save_decks(
    State(app): State<Shared>,
    Route(id): Route<u64>,
    headers: HeaderMap,
    request: Request,
) -> Reply {
    let seed = app.seed();
    let input: Value = body(request).await?;
    let captured = input.get("userDeckUpdates").is_some();
    let updates = if captured {
        input["userDeckUpdates"].as_array().map(Vec::as_slice)
    } else if input.is_array() {
        input.as_array().map(Vec::as_slice)
    } else if let Some(decks) = input.get("userDecks") {
        decks.as_array().map(Vec::as_slice)
    } else {
        Some(std::slice::from_ref(
            input.get("userDeck").unwrap_or(&input),
        ))
    };
    let updates = updates
        .filter(|updates| updates.len() <= 100 && (!updates.is_empty() || captured))
        .ok_or_else(GameError::invalid)?;
    let catalog = catalog(&app).await?;
    let _guard = app.players.lock().await;
    let mut player = Player::authenticated(&app, id, &headers)?;
    let mut ids = BTreeSet::new();
    let mut changed = Vec::new();
    for update in updates {
        let (row, deleted) = if captured {
            (
                &update["userDeck"],
                update["isDeleted"]
                    .as_bool()
                    .ok_or_else(GameError::invalid)?,
            )
        } else {
            (update, false)
        };
        if row.get("userId").is_some_and(|user| {
            !user.is_null() && user.as_u64() != Some(0) && user.as_u64() != Some(id)
        }) {
            return Err(GameError::invalid());
        }
        let deck_id = row["deckId"]
            .as_u64()
            .filter(|id| (1..=100).contains(id) && ids.insert(*id))
            .ok_or_else(GameError::invalid)?;
        if deleted {
            if deck_id == 1 {
                return Err(GameError::invalid());
            }
            player.saved_decks.remove(&deck_id);
            if player.selected_deck == Some(deck_id) {
                player.selected_deck = None;
            }
            continue;
        }
        let previous = player.deck_data(&seed, deck_id).unwrap_or_default();
        let name = if let Some(name) = row.get("name") {
            name.as_str()
                .filter(|name| name.chars().count() <= 50 && !name.chars().any(char::is_control))
                .ok_or_else(GameError::invalid)?
        } else {
            previous["name"]
                .as_str()
                .unwrap_or_else(|| seed.deck_name())
        }
        .to_owned();
        let mut members = [0; 5];
        let mut characters = BTreeSet::new();
        for (member, key) in members
            .iter_mut()
            .zip(["member1", "member2", "member3", "member4", "member5"])
        {
            *member = match row.get(key) {
                Some(value) if value.is_null() => 0,
                Some(value) => value.as_u64().ok_or_else(GameError::invalid)?,
                None => previous[key].as_u64().unwrap_or(0),
            };
            if *member > 0 {
                let character = catalog
                    .card_master
                    .get(member)
                    .and_then(|card| card["characterId"].as_u64())
                    .filter(|_| player.cards.contains(member))
                    .ok_or_else(GameError::invalid)?;
                if !characters.insert(character) {
                    return Err(GameError::invalid());
                }
            }
        }
        let captain = |key, excluded| -> GameResult<u64> {
            if let Some(value) = row.get(key).filter(|value| !value.is_null()) {
                let card = value.as_u64().ok_or_else(GameError::invalid)?;
                if card > 0 {
                    return (members.contains(&card) && card != excluded)
                        .then_some(card)
                        .ok_or_else(GameError::invalid);
                }
            }
            let prior = previous[key].as_u64().unwrap_or(0);
            Ok(
                if prior > 0 && prior != excluded && members.contains(&prior) {
                    prior
                } else {
                    members
                        .iter()
                        .copied()
                        .find(|&member| member > 0 && member != excluded)
                        .unwrap_or(0)
                },
            )
        };
        let leader = captain("leader", 0)?;
        let sub_leader = captain("subLeader", leader)?;
        if deck_id == 1 {
            player.deck = members;
        }
        player.saved_decks.insert(
            deck_id,
            SavedDeck {
                name,
                members,
                leader,
                sub_leader,
            },
        );
        changed.extend(player.deck_data(&seed, deck_id));
    }
    if captured
        && !input["userWorldBloomSupportDeckUpdates"].is_null()
        && !input["userWorldBloomSupportDeckUpdates"]
            .as_array()
            .is_some_and(Vec::is_empty)
    {
        return Err(GameError::conflict("world_bloom_deck_unavailable"));
    }
    let mut delta = player.delta(&seed);
    if let Some(value) = input
        .get("mainDeckId")
        .filter(|value| !value.is_null())
        .or_else(|| input["userGamedata"].get("deck"))
    {
        let deck = value
            .as_u64()
            .filter(|deck| *deck == 1 || player.saved_decks.contains_key(deck))
            .ok_or_else(GameError::invalid)?;
        player.selected_deck = Some(deck);
        delta["userGamedata"] = gamedata_patch(&player);
    }
    delta["userDecks"] = if captured && updates.iter().all(|update| update["isDeleted"] == false) {
        json!(changed)
    } else {
        player.deck_rows(&seed)
    };
    player.save(&app)?;
    Ok(encrypted(&json!({"updatedResources":delta})))
}

async fn patch_user(
    State(app): State<Shared>,
    Route(id): Route<u64>,
    headers: HeaderMap,
    request: Request,
) -> Reply {
    let seed = app.seed();
    let input: Value = body(request).await?;
    let _guard = app.players.lock().await;
    let mut player = Player::authenticated(&app, id, &headers)?;
    let mut delta = player.delta(&seed);
    let mut updated = false;
    if let Some(name) = input["userGamedata"]["name"].as_str() {
        if name.trim().is_empty() || name.chars().count() > 50 {
            return Err(GameError::invalid());
        }
        player.name = name.to_owned();
        delta["userGamedata"] = gamedata_patch(&player);
        updated = true;
    }
    if let Some(value) = input["userGamedata"].get("deck") {
        let deck = value.as_u64().ok_or_else(GameError::invalid)?;
        if deck != 1 && !player.saved_decks.contains_key(&deck) {
            return Err(GameError::invalid());
        }
        player.selected_deck = Some(deck);
        delta["userGamedata"] = gamedata_patch(&player);
        updated = true;
    }
    if let Some(registration) = input["userRegistration"].as_object() {
        if let Some(user_id) = registration.get("userId")
            && user_id.as_u64() != Some(0)
            && user_id.as_u64() != Some(id)
        {
            return Err(GameError::invalid());
        }
        // no idea why i had to do this, but ensekai requires it so
        let birth_date_unspecified =
            registration.get("yearOfBirth").and_then(Value::as_u64) == Some(0);
        let mut birth_date_changed = false;
        for (key, range) in [
            ("yearOfBirth", 1..=9999),
            ("monthOfBirth", 1..=12),
            ("dayOfBirth", 1..=31),
        ] {
            if let Some(value) = registration.get(key)
                && !birth_date_unspecified
            {
                if !value.is_null() && !value.as_u64().is_some_and(|number| range.contains(&number))
                {
                    return Err(GameError::invalid());
                }
                player.registration[key] = value.clone();
                birth_date_changed = true;
            }
        }
        if birth_date_changed {
            let complete = ["yearOfBirth", "monthOfBirth", "dayOfBirth"]
                .iter()
                .all(|key| player.registration[*key].is_number());
            if complete
                && birth_date(&player.registration)
                    .is_none_or(|birth| birth > OffsetDateTime::now_utc().date())
            {
                return Err(GameError::invalid());
            }
            player.registration["age"] = Value::Null;
        }
        if let Some(value) = registration
            .get("billableLimitAgeType")
            .filter(|value| value.as_str().is_some_and(store::segment))
        {
            player.registration["billableLimitAgeType"] = value.clone();
        }
        delta["userRegistration"] = player.current_registration();
        updated = true;
    }
    if let Some(settings) = input["userConfig"].as_object() {
        for key in [
            "defaultMusicType",
            "friendRequestScope",
            "naOptoutAdvertisingType",
            "naOptoutSupportAndAnalyticsType",
        ] {
            if let Some(value) = settings.get(key) {
                if !value.as_str().is_some_and(store::segment) {
                    return Err(GameError::invalid());
                }
                player.config[key] = value.clone();
            }
        }
        if let Some(value) = settings.get("isDisplayLoginStatus") {
            if !value.is_boolean() {
                return Err(GameError::invalid());
            }
            player.config["isDisplayLoginStatus"] = value.clone();
        }
        delta["userConfig"] = player.config.clone();
        updated = true;
    }
    if !updated {
        return Err(GameError::invalid());
    }
    player.save(&app)?;
    Ok(encrypted(&json!({"updatedResources":delta})))
}

async fn tutorial(
    State(app): State<Shared>,
    Route(id): Route<u64>,
    headers: HeaderMap,
    request: Request,
) -> Reply {
    let seed = app.seed();
    let input: Value = body(request).await?;
    let status = input["tutorialStatus"]
        .as_str()
        .filter(|status| store::segment(status))
        .ok_or_else(GameError::invalid)?;
    let _guard = app.players.lock().await;
    let mut player = Player::authenticated(&app, id, &headers)?;
    player.tutorial = status.into();
    if !player.onboarding.reached_summary
        && let Some(unit) = status.strip_suffix("_opening").and_then(|unit| {
            onboarding::OPENING_UNITS
                .iter()
                .position(|name| *name == unit)
        })
    {
        player.onboarding.opening_unit = Some(unit as u64 + 1);
    }
    if status == "end" {
        player.onboarding.tutorial_end_at.get_or_insert_with(now);
    }
    let mut delta = player.delta(&seed);
    delta["userTutorial"] = player.tutorial_data();
    delta["userBeginnerMissionBehavior"] =
        json!({"userBeginnerMissionBehaviorType":"beginner_mission_v2"});
    if status == "summary" {
        let catalog = catalog(&app).await?;
        if !player.onboarding.reached_summary
            && let Some(deck) = player
                .onboarding
                .opening_unit
                .and_then(|unit| catalog.opening_decks.get(&unit))
        {
            player.deck = *deck;
            player.cards.extend(deck);
            player.cards.sort_unstable();
            player.cards.dedup();
        }
        player.onboarding.reached_summary = true;
        delta["userCards"] = player.card_rows(&catalog, &seed);
        delta["userDecks"] = player.deck_rows(&seed);
        delta["userUnitEpisodeStatuses"] = player.unit_episode_status(&catalog, &seed);
        for key in [
            "userCharacterMissionV2s",
            "userCharacterMissionV2Statuses",
            "userHonorMissions",
        ] {
            delta[key] = json!([]);
        }
        player.onboarding.mission_resources(&mut delta, &catalog);
    }
    player.seeded_lists(&seed, &mut delta);
    player.save(&app)?;
    Ok(encrypted(&json!({"updatedResources":delta})))
}

async fn home(
    State(app): State<Shared>,
    Route(id): Route<u64>,
    headers: HeaderMap,
    request: Request,
) -> Reply {
    let seed = app.seed();
    let input: Value = body(request).await?;
    let Some(types) = input["refreshableTypes"].as_array() else {
        return Err(GameError::invalid());
    };
    if !input["isAdult"].is_boolean() {
        return Err(GameError::invalid());
    }
    let requested = |key: &str| types.iter().any(|kind| kind == key);
    let catalog = catalog(&app).await?;
    let _guard = app.players.lock().await;
    let mut player = Player::authenticated(&app, id, &headers)?;
    let first_seeded_home = seed.enabled() && !player.seed_state.home_seen;
    let first_after_tutorial = seed.enabled()
        && !player.seed_state.home_after_tutorial
        && (player.onboarding.tutorial_end_at.is_some() || player.tutorial == "end");
    if first_seeded_home || first_after_tutorial {
        player.seed_state.home_seen = true;
        player.seed_state.home_after_tutorial |= first_after_tutorial;
        player.save(&app)?;
    }
    let mut delta = player.delta(&seed);
    delta["userFriends"] = json!([]);
    if requested("lottery_action_set") {
        delta["userAreas"] = player.areas(&catalog, &seed);
    }
    if requested("login_bonus") {
        delta["userGamedata"] = player.gamedata();
        delta["userLoginBonuses"] = json!([]);
    }
    if requested("user_report_thanks_message") {
        delta["userHonorMissions"] = json!([]);
    }
    player.onboarding.mission_resources(&mut delta, &catalog);
    player.seeded_lists(&seed, &mut delta);
    seed.home_lists(&mut delta, id, &player.seed_state);
    if let Some(areas) = delta.get_mut("userAreas") {
        player.music_shop_actions(&catalog, &seed, areas);
    }
    player
        .progression
        .shows
        .resources(&catalog, &mut delta, now());
    let mut result = json!({"updatedResources":delta});
    if requested("login_bonus") {
        result["userLoginBonuses"] = if first_seeded_home || first_after_tutorial {
            seed.home_bonuses(id, first_after_tutorial)
        } else {
            json!([])
        };
    }
    for (request, field, default) in [
        (
            "new_pending_friend_request",
            "newPendingUserFriends",
            json!([]),
        ),
        ("web_payments", "shouldReflectWebPayment", json!(false)),
        (
            "streaming_virtual_live_reward_status",
            "receivableRewardStreamingVirtualLiveSchedules",
            json!([]),
        ),
        (
            "receivable_unprocessed_serial_code_campaign",
            "receivableUnprocessedSerialCodeCampaignIds",
            json!([]),
        ),
        (
            "get_displayable_offline_event_info",
            "displayableOfflineEventIds",
            json!([]),
        ),
    ] {
        if requested(request) {
            result[field] = default;
        }
    }
    Ok(encrypted(&result))
}

async fn areas(State(app): State<Shared>, Route(id): Route<u64>, headers: HeaderMap) -> Reply {
    let seed = app.seed();
    let catalog = catalog(&app).await?;
    let player = Player::authenticated(&app, id, &headers)?;
    Ok(encrypted(
        &json!({"userAreas":player.areas(&catalog,&seed)}),
    ))
}

async fn age(State(app): State<Shared>, Route(id): Route<u64>, headers: HeaderMap) -> Reply {
    let player = Player::authenticated(&app, id, &headers)?;
    let registration = player.current_registration();
    Ok(encrypted(&json!({
        "userId": id,
        "yearOfBirth": registration["yearOfBirth"],
        "monthOfBirth": registration["monthOfBirth"],
        "dayOfBirth": registration["dayOfBirth"],
        "age": registration["age"],
    })))
}

pub async fn gift_music(app: &Shared, id: u64, music: u64) -> GameResult<u64> {
    let catalog = catalog(app).await?;
    if !catalog.songs.contains_key(&music) || catalog.vocals_for(music).next().is_none() {
        return Err(GameError::invalid());
    }
    let _guard = app.players.lock().await;
    let mut player = Player::load(app, id)?;
    if player.music.contains(&music) {
        return Err(GameError::conflict("music_already_owned"));
    }
    if let Some((present, _)) = player
        .gifts
        .iter()
        .find(|(_, gift)| gift.music == music && gift.received.is_none())
    {
        return Ok(*present);
    }
    let present = player.gifts.keys().next_back().copied().unwrap_or(0) + 1;
    player.gifts.insert(
        present,
        Gift {
            music,
            granted: now(),
            received: None,
        },
    );
    player.save(app)?;
    Ok(present)
}

async fn claim(
    State(app): State<Shared>,
    Route(id): Route<u64>,
    headers: HeaderMap,
    request: Request,
) -> Reply {
    let seed = app.seed();
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum PresentId {
        Uuid(Uuid),
        Sequence(u64),
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Claim {
        present_ids: Vec<PresentId>,
    }
    let input: Claim = body(request).await?;
    if input.present_ids.len() > 500 {
        return Err(GameError::invalid());
    }
    let catalog = catalog(&app).await?;
    let _guard = app.players.lock().await;
    let mut player = Player::authenticated(&app, id, &headers)?;
    let seed_presents: BTreeMap<_, _> = player.seed_presents(&seed).collect();
    let gifts_by_uuid: BTreeMap<_, _> = player
        .gifts
        .keys()
        .map(|sequence| (Gift::public_id(id, *sequence), *sequence))
        .chain(
            seed_presents
                .iter()
                .map(|(sequence, present)| (present.public_id(id), *sequence)),
        )
        .collect();
    let mut seen = BTreeSet::new();
    let presents: Vec<_> = input
        .present_ids
        .into_iter()
        .filter_map(|present| match present {
            PresentId::Uuid(uuid) => gifts_by_uuid.get(&uuid).copied(),
            PresentId::Sequence(sequence) => Some(sequence),
        })
        .filter(|sequence| seen.insert(*sequence))
        .collect();
    let mut received = Vec::new();
    let mut owned = BTreeSet::new();
    let claimed_at = now();
    for present in presents {
        if let Some(gift) = seed_presents.get(&present) {
            let at = match player.seed_state.claimed.get(&gift.key).copied() {
                Some(at) => at,
                None => {
                    let at = claimed_at;
                    if !player.grant_resource(
                        &gift.resource,
                        gift.id,
                        gift.quantity,
                        &catalog,
                        at,
                    )? {
                        continue;
                    }
                    player.seed_state.claimed.insert(gift.key.clone(), at);
                    at
                }
            };
            if gift.resource == "music"
                && let Some(music) = gift.id
            {
                owned.insert(music);
            }
            received.push(gift.wire(id, present, player.registered_at, Some(at)));
            continue;
        }
        let Some(gift) = player
            .gifts
            .get_mut(&present)
            .filter(|gift| catalog.songs.contains_key(&gift.music))
        else {
            continue;
        };
        if gift.received.is_none() {
            gift.received = Some(claimed_at);
        }
        player.music.insert(gift.music);
        owned.insert(gift.music);
        received.push(gift.wire(id, present, &seed));
    }
    let complete = seed.enabled()
        && seed
            .presents
            .iter()
            .all(|present| player.seed_state.claimed.contains_key(&present.key));
    if complete && !player.seed_state.captured_presents_completed {
        player.seed_state.captured_presents_completed = true;
        player.music.extend(
            seed.claimed_bootstrap("userMusics")
                .filter_map(|row| row["musicId"].as_u64())
                .filter(|music| catalog.songs.contains_key(music)),
        );
        let motions = player
            .seed_state
            .inventory
            .entry("avatar_motion".into())
            .or_default();
        for motion in seed
            .claimed_bootstrap("userAvatarMotions")
            .filter_map(|row| row["avatarMotionId"].as_u64())
        {
            motions.entry(motion).or_insert(seed::Item {
                quantity: 1,
                obtained_at: now(),
            });
        }
    }
    player.cards.sort_unstable();
    player.save(&app)?;
    let mut delta = player.delta(&seed);
    if complete {
        owned.extend(&player.music);
    }
    let (music, vocals, releases) = player.music_rows(owned.into_iter(), &catalog, &seed);
    delta["userMusics"] = music;
    delta["userMusicVocals"] = vocals;
    if !complete {
        delta["userReleaseConditions"] = releases;
    }
    delta["userGamedata"] = player.gamedata();
    delta["userChargedCurrency"] = player.charged_currency();
    delta["userCards"] = player.card_rows(&catalog, &seed);
    for key in [
        "userShops",
        "userPracticeTickets",
        "userMaterials",
        "userGachaTickets",
        "userBoostItems",
        "userCharacterMissionV2s",
        "userCharacterMissionV2Statuses",
        "userHonorMissions",
        "userVirtualShops",
        "userAvatarMotions",
        "userMysekaiItems",
        "userMysekaiTools",
        "userOffers",
    ] {
        delta[key] = json!([]);
    }
    player.seeded_lists(&seed, &mut delta);
    Ok(encrypted(
        &json!({"updatedResources":delta,"receivedUserPresents":received}),
    ))
}

async fn present_history(
    State(app): State<Shared>,
    Route(id): Route<u64>,
    headers: HeaderMap,
) -> Reply {
    let seed = app.seed();
    let player = Player::authenticated(&app, id, &headers)?;
    let mut history: Vec<_> = player
        .gifts
        .iter()
        .rev()
        .filter(|(_, gift)| gift.received.is_some())
        .map(|(sequence, gift)| gift.wire(id, *sequence, &seed))
        .collect();
    history.extend(seed.history_presents().filter_map(|(index, present)| {
        let received = player.seed_state.claimed.get(&present.key).copied()?;
        Some(present.wire(
            id,
            seed::PRESENT_SEQUENCE_BASE + index as u64,
            player.registered_at,
            Some(received),
        ))
    }));
    history.sort_by_key(|row| std::cmp::Reverse(row["receivedAt"].as_u64().unwrap_or_default()));
    history.truncate(100usize.max(seed.presents.len()));
    Ok(encrypted(&json!({"userPresentHistories":history})))
}

async fn story(
    State(app): State<Shared>,
    Route((id, kind, episode)): Route<(u64, String, u64)>,
    headers: HeaderMap,
) -> Reply {
    let seed = app.seed();
    let key = match kind.as_str() {
        "special_story" => "userSpecialEpisodeStatuses",
        "unit_story" => "userUnitEpisodeStatuses",
        "event_story" => "userEventEpisodeStatuses",
        "archive_event_story" => "userArchiveEventEpisodeStatuses",
        "character_profile_story" => "userCharacterProfileEpisodeStatuses",
        "card_story" => "userCardEpisodeStatuses",
        _ => return Err(GameError::invalid()),
    };
    let catalog = catalog(&app).await?;
    let _guard = app.players.lock().await;
    let mut player = Player::authenticated(&app, id, &headers)?;
    let is_event = matches!(kind.as_str(), "event_story" | "archive_event_story");
    let reward = if is_event {
        Some(
            catalog
                .gameplay
                .episode(&kind, episode)
                .ok_or_else(GameError::invalid)?,
        )
    } else {
        None
    };
    let first_read = player
        .stories
        .entry(kind.clone())
        .or_default()
        .insert(episode);
    let mut obtained = Vec::new();
    if first_read && let Some(box_id) = reward {
        obtained = player.grant_box(&catalog, "episode_reward", box_id, now())?;
    }
    let mut delta = player.delta(&seed);
    delta[key] = if kind == "unit_story" {
        player.unit_episode_status(&catalog, &seed)
    } else {
        player.story_status(&kind, &seed)
    };
    if is_event {
        delta["userChargedCurrency"] = player.charged_currency();
        delta["userMaterials"] = json!([]);
        player.event_story_resources(&catalog, &seed, &mut delta);
    }
    player.seeded_lists(&seed, &mut delta);
    player.save(&app)?;
    Ok(encrypted(
        &json!({"updatedResources":delta,"obtainedResources":obtained}),
    ))
}

async fn story_log(
    State(app): State<Shared>,
    Route((id, _kind, _episode)): Route<(u64, String, u64)>,
    headers: HeaderMap,
) -> Reply {
    let seed = app.seed();
    let player = Player::authenticated(&app, id, &headers)?;
    Ok(encrypted(
        &json!({"updatedResources":player.delta(&seed), "userObtainResourceResults":[]}),
    ))
}

async fn user_param(
    State(app): State<Shared>,
    Route((id, param)): Route<(u64, String)>,
    headers: HeaderMap,
) -> Reply {
    if Uuid::parse_str(&param).is_err() {
        return Err(GameError(StatusCode::NOT_FOUND, "not_found"));
    }
    Player::authenticated(&app, id, &headers)?;
    Ok(StatusCode::OK.into_response())
}
