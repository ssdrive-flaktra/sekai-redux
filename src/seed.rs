use crate::{account, bootstrap::Bootstrap, store};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{BufRead, BufReader},
    path::Path,
};
use uuid::Uuid;

pub const FILE: &str = "en-seed.json";
const SHARED: &[&str] = &[
    "userHomeBillingShopDailyRandomItems",
    "unreadUserTopics",
    "userHomeBanners",
    "userMaterialExchanges",
    "userGachaCeilExchanges",
    "userRecommendgls",
    "userInformations",
    "userViewableAppeal",
];
const LATER: &[&str] = &[
    "userLoginBonuses",
    "userSpecialEpisodeStatuses",
    "userShops",
    "userVirtualShops",
    "userOffers",
    "userCharacterMissionV2Statuses",
    "userCharacterMissionV2s",
    "userHonorMissions",
    "userWeeklyMissionGls",
    "userEventMissions",
    "userLiveMissions",
    "userGoldTicketPeriodLivePlays",
    "userEvents",
];
const TIMES: &[&str] = &[
    "startAt",
    "endAt",
    "resetAt",
    "refreshedAt",
    "updatedAt",
    "receivedAt",
    "targetDate",
];
const NO_EXPIRY_MS: u64 = 253_402_300_799_999;
pub const PRESENT_SEQUENCE_BASE: u64 = 1 << 40;
pub const INVENTORY_FIELDS: &[(&str, &str, &str)] = &[
    ("practice_ticket", "userPracticeTickets", "practiceTicketId"),
    ("material", "userMaterials", "materialId"),
    ("gacha_ticket", "userGachaTickets", "gachaTicketId"),
    ("boost_item", "userBoostItems", "boostItemId"),
    ("avatar_motion", "userAvatarMotions", "avatarMotionId"),
    ("mysekai_item", "userMysekaiItems", "mysekaiItemId"),
    ("mysekai_tool", "userMysekaiTools", "mysekaiToolId"),
];

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PlayerState {
    pub home_seen: bool,
    pub home_after_tutorial: bool,
    pub claimed: BTreeMap<String, u64>,
    pub topics_read: BTreeSet<u64>,
    pub offers_read: BTreeMap<u64, bool>,
    pub inventory: BTreeMap<String, BTreeMap<u64, Item>>,
    pub captured_live_completed: bool,
    pub captured_presents_completed: bool,
    pub captured_missions: BTreeSet<String>,
    pub live_start_count: usize,
    pub rank: u64,
    pub exp: u64,
    pub total_exp: u64,
    pub card_exp: BTreeMap<u64, (u64, u64, u64)>,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Item {
    pub quantity: u64,
    pub obtained_at: u64,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Seed {
    captured_at: u64,
    shared: BTreeMap<String, Value>,
    later: BTreeMap<String, Value>,
    first_home_bonuses: Value,
    #[serde(default)]
    later_home_bonuses: Value,
    #[serde(default)]
    home_areas: Value,
    #[serde(default)]
    later_home_areas: BTreeMap<usize, Value>,
    #[serde(default)]
    later_home_login_state: Value,
    #[serde(default)]
    home_honor_missions: Value,
    #[serde(default)]
    app_versions: Value,
    #[serde(default)]
    deck_name: Option<String>,
    #[serde(default)]
    unit_statuses: Value,
    #[serde(default)]
    card_episodes: BTreeMap<u64, Value>,
    #[serde(default)]
    live_starts: Vec<LiveStart>,
    #[serde(default)]
    offers_after_claim: BTreeSet<u64>,
    #[serde(default)]
    pub solo: Option<SoloResult>,
    #[serde(default)]
    mission_claims: Vec<MissionClaim>,
    #[serde(default)]
    claim_resources: Value,
    #[serde(default)]
    present_order: BTreeMap<Phase, Vec<usize>>,
    #[serde(default)]
    history_order: Vec<usize>,
    #[serde(default)]
    archive_missions: BTreeMap<u64, Value>,
    #[serde(default)]
    weekly_honor_missions: Value,
    tool_durability: BTreeMap<u64, u64>,
    pub presents: Vec<Present>,
    #[serde(skip)]
    pub bootstrap: Bootstrap,
    #[serde(skip)]
    started_at: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Gameplay,
    Home,
    AfterTutorialHome,
}

#[derive(Serialize, Deserialize)]
pub struct Present {
    pub key: String,
    pub resource: String,
    pub id: Option<u64>,
    pub quantity: u64,
    pub phase: Phase,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    level: Option<u64>,
    #[serde(default)]
    grant_offset_ms: u64,
    #[serde(default)]
    pending_ttl_ms: Option<u64>,
    #[serde(default)]
    history_ttl_ms: Option<u64>,
}

#[derive(Serialize, Deserialize)]
struct LiveStart {
    music: u64,
    vocal: u64,
    skills: Value,
    cutins: Value,
}

#[derive(Serialize, Deserialize)]
pub struct SoloResult {
    pub start: Value,
    pub finish: Value,
    pub display: Value,
    pub resources: Value,
    pub jewels: u64,
    pub coins: u64,
}

#[derive(Serialize, Deserialize)]
struct MissionClaim {
    kind: String,
    ids: BTreeSet<u64>,
    rewards: Value,
}

const SOLO_FIELDS: &[&str] = &[
    "unreadUserTopics",
    "userGamedata",
    "userBoost",
    "userCards",
    "userMusicAchievements",
    "userPracticeTickets",
    "userMaterials",
    "userReleaseConditions",
    "userCharacterMissionV2s",
    "userBonds",
    "userBeginnerMissionV2s",
    "userMissionStatuses",
    "userEventMissionStatuses",
    "userLiveMissions",
    "userEventMissions",
    "userWeeklyMissionGls",
    "userGoldTicketPeriodLivePlays",
    "userHonorMissions",
    "userCharacterLiveUsageCounts",
    "userEvents",
    "userEventItems",
    "userPanelMissions",
    "userPanelMissionAchievedElements",
    "userLiveCharacterArchiveVoice",
    "newReleaseConditions",
];

impl Present {
    pub fn public_id(&self, player: u64) -> Uuid {
        let mut digest = Sha256::new();
        digest.update(b"sekai-redux:en-seed:");
        digest.update(player.to_be_bytes());
        digest.update(self.key.as_bytes());
        let bytes = digest.finalize();
        uuid::Builder::from_custom_bytes(bytes[..16].try_into().unwrap()).into_uuid()
    }

    pub fn wire(&self, player: u64, seq: u64, granted: u64, received: Option<u64>) -> Value {
        let granted = granted
            .saturating_add(self.grant_offset_ms)
            .min(account::now());
        let at = received.unwrap_or(granted);
        let sequence = if self.reason.is_some() {
            (i64::MAX as u64).saturating_sub(at)
        } else {
            seq
        };
        let mut row = json!({"presentId":self.public_id(player),"seq":sequence,
            "resourceType":self.resource,"resourceQuantity":self.quantity});
        if let Some(id) = self.id {
            row["resourceId"] = json!(id);
        }
        if let Some(reason) = &self.reason {
            row["reason"] = json!(reason);
        }
        if let Some(level) = self.level {
            row["resourceLevel"] = json!(level);
        }
        if let Some(at) = received {
            row["receivedAt"] = json!(at);
            row["expiredAt"] = json!(
                self.history_ttl_ms
                    .map_or(NO_EXPIRY_MS, |ttl| at.saturating_add(ttl))
            );
        } else {
            row["grantedAt"] = json!(granted);
            if let Some(ttl) = self.pending_ttl_ms {
                row["expiredAt"] = json!(granted.saturating_add(ttl));
            }
        }
        row
    }
}

impl Seed {
    pub fn history_presents(&self) -> impl Iterator<Item = (usize, &Present)> {
        let order = (!self.history_order.is_empty()).then_some(&self.history_order);
        (0..order.map_or(self.presents.len(), Vec::len)).filter_map(move |offset| {
            let index = order.map_or(offset, |entries| entries[offset]);
            Some((index, self.presents.get(index)?))
        })
    }

    pub fn ordered_presents(&self, phase: Phase) -> impl Iterator<Item = (usize, &Present)> {
        let order = self.present_order.get(&phase);
        (0..order.map_or(self.presents.len(), Vec::len)).filter_map(move |offset| {
            let index = order.map_or(offset, |indices| indices[offset]);
            let present = self.presents.get(index)?;
            (present.phase <= phase).then_some((index, present))
        })
    }

    pub fn claimed_bootstrap(&self, key: &str) -> impl Iterator<Item = &Value> {
        self.claim_resources[key].as_array().into_iter().flatten()
    }

    pub fn allows_captured_vocal(&self, song: u64, vocal: u64) -> bool {
        !self
            .claimed_bootstrap("userMusics")
            .any(|row| row["musicId"].as_u64() == Some(song))
            || self
                .claimed_bootstrap("userMusicVocals")
                .any(|row| row["musicVocalId"].as_u64() == Some(vocal))
    }
    pub fn app_versions(&self) -> Option<Vec<Value>> {
        self.bootstrap
            .app_versions
            .clone()
            .or_else(|| self.app_versions.as_array().cloned())
    }

    pub fn deck_name(&self) -> &str {
        self.deck_name.as_deref().unwrap_or("Group 01")
    }

    pub fn card_episodes(&self, id: u64) -> Value {
        self.card_episodes
            .get(&id)
            .cloned()
            .or_else(|| {
                self.bootstrap
                    .initial("userCards")
                    .as_array()?
                    .iter()
                    .find(|row| row["cardId"].as_u64() == Some(id))?
                    .get("episodes")
                    .cloned()
            })
            .unwrap_or(Value::Null)
    }

    pub fn unit_defaults(&self) -> impl Iterator<Item = &Value> {
        self.unit_statuses
            .as_array()
            .into_iter()
            .flatten()
            .filter(|row| row["status"] == "can_not_read")
    }

    pub fn live_start(&self, music: u64, vocal: u64, deck: &[u64; 5]) -> Option<(Value, Value)> {
        let template = self
            .live_starts
            .iter()
            .find(|start| start.music == music && start.vocal == vocal)?;
        let roster: BTreeSet<_> = template
            .skills
            .as_array()?
            .iter()
            .filter_map(|row| row["cardId"].as_u64())
            .collect();
        (roster == deck.iter().copied().collect())
            .then(|| (template.skills.clone(), template.cutins.clone()))
    }

    pub fn matched_solo(
        &self,
        start: &Value,
        finish: &Value,
        deck: &[u64; 5],
    ) -> Option<&SoloResult> {
        let result = self.solo.as_ref()?;
        let captured_deck = &result.display["userDeck"];
        (start == &result.start
            && finish == &result.finish
            && ["member1", "member2", "member3", "member4", "member5"]
                .iter()
                .zip(deck)
                .all(|(field, id)| captured_deck[*field].as_u64() == Some(*id)))
        .then_some(result)
    }

    pub fn solo_display(&self, result: &SoloResult, player: u64) -> Value {
        self.materialize(&result.display, player)
    }

    pub fn solo_resources(&self, output: &mut Value, player: u64, state: &PlayerState) {
        let Some(solo) = self.solo.as_ref().filter(|_| state.captured_live_completed) else {
            return;
        };
        for key in SOLO_FIELDS.iter().copied().filter(|key| {
            !matches!(
                *key,
                "userGamedata"
                    | "userBeginnerMissionV2s"
                    | "userBoost"
                    | "userCards"
                    | "userLiveCharacterArchiveVoice"
                    | "unreadUserTopics"
            )
        }) {
            if let (Some(current), Some(template)) = (output.get_mut(key), solo.resources.get(key))
            {
                let mut value = self.materialize(template, player);
                if matches!(key, "userMissionStatuses" | "userEventMissionStatuses")
                    && let Some(rows) = value.as_array_mut()
                {
                    if key == "userMissionStatuses" {
                        rows.retain(|row| row["missionType"] != "beginner_mission_v2");
                    }
                    for row in rows.iter_mut() {
                        if let Some(id) = row["missionId"].as_u64() {
                            let kind = row["missionType"].as_str().unwrap_or("event_mission");
                            if state.captured_missions.contains(&format!("{kind}:{id}")) {
                                row["missionStatus"] = json!("received");
                            }
                        }
                    }
                    for existing in current.as_array().into_iter().flatten() {
                        if let Some(row) = rows.iter_mut().find(|row| {
                            existing["missionType"] == row["missionType"]
                                && existing["missionId"] == row["missionId"]
                        }) {
                            *row = existing.clone();
                        } else {
                            rows.push(existing.clone());
                        }
                    }
                }
                *current = value;
            }
        }
    }

    pub fn post_claim_lists(&self, output: &mut Value, player: u64) {
        for key in [
            "userCharacterMissionV2s",
            "userCharacterMissionV2Statuses",
            "userHonorMissions",
        ] {
            if let (Some(current), Some(recorded)) =
                (output.get_mut(key), self.claim_resources.get(key))
            {
                *current = self.materialize(recorded, player);
            }
        }
    }

    pub fn progression_lists(
        &self,
        output: &mut Value,
        player: u64,
        state: &PlayerState,
        voices: &BTreeSet<u64>,
    ) {
        if !state.captured_presents_completed
            && output.get("userCharacterMissionV2s").is_some()
            && let Some(rows) = self
                .archive_missions
                .iter()
                .find(|(id, _)| voices.contains(id))
                .map(|(_, rows)| rows)
        {
            output["userCharacterMissionV2s"] = self.materialize(rows, player);
        }
        if output.get("userHonorMissions").is_some()
            && state.captured_missions.contains("weekly_mission_gl:1")
            && self.weekly_honor_missions.is_array()
        {
            output["userHonorMissions"] = self.materialize(&self.weekly_honor_missions, player);
        }
    }

    pub fn mission_rewards(&self, kind: &str, ids: &BTreeSet<u64>) -> Option<&Value> {
        self.mission_claims
            .iter()
            .find(|claim| claim.kind == kind && &claim.ids == ids)
            .map(|claim| &claim.rewards)
    }
    pub fn enabled(&self) -> bool {
        self.captured_at > 0
    }

    pub fn validate(&self) -> Result<()> {
        let mut keys = BTreeSet::new();
        ensure!(
            self.presents.iter().all(|gift| !gift.key.is_empty()
                && keys.insert(&gift.key)
                && store::segment(&gift.resource)
                && (1..=i32::MAX as u64).contains(&gift.quantity)),
            "invalid or duplicate welcome gift in EN seed"
        );
        ensure!(
            self.present_order
                .values()
                .flatten()
                .chain(&self.history_order)
                .all(|index| *index < self.presents.len()),
            "EN seed contains an invalid welcome gift order"
        );
        Ok(())
    }

    pub fn prepare(mut seed: Self, bootstrap: Bootstrap, started_at: u64) -> Self {
        seed.started_at = started_at;
        seed.bootstrap = bootstrap;
        for gift in seed.presents.iter_mut().filter(|gift| {
            gift.phase == Phase::Gameplay && gift.reason.as_deref().is_none_or(str::is_empty)
        }) {
            let mut reasons = seed
                .bootstrap
                .presents
                .iter()
                .filter(|row| {
                    row.resource_type == gift.resource
                        && row.resource_id == gift.id
                        && row.resource_quantity == gift.quantity
                })
                .filter_map(|row| row.reason.as_ref().filter(|reason| !reason.is_empty()));
            if let Some(reason) = reasons
                .next()
                .filter(|first| reasons.all(|other| other == *first))
            {
                gift.reason = Some(reason.clone());
            }
        }
        if let Some(order) = seed.present_order.get_mut(&Phase::Gameplay)
            && order.len() == seed.bootstrap.presents.len()
        {
            let mut remaining = order.clone();
            let mut observed = Vec::with_capacity(order.len());
            for row in &seed.bootstrap.presents {
                let Some(position) = remaining.iter().position(|index| {
                    seed.presents.get(*index).is_some_and(|gift| {
                        gift.resource == row.resource_type
                            && gift.id == row.resource_id
                            && gift.quantity == row.resource_quantity
                            && gift.reason == row.reason
                    })
                }) else {
                    break;
                };
                observed.push(remaining.remove(position));
            }
            if remaining.is_empty() {
                *order = observed;
            }
        }
        seed
    }

    pub fn shared(&self, output: &mut Value, player: u64, state: &PlayerState) {
        for &name in SHARED {
            let initial = self.bootstrap.initial(name);
            let mut value =
                if !state.home_seen && !state.captured_live_completed && !initial.is_null() {
                    let mut value = initial.clone();
                    walk(&mut value, &mut |key, value| {
                        if key == "userId" {
                            *value = json!(player);
                        }
                    });
                    value
                } else if let Some(template) = self.shared.get(name) {
                    let template = if name == "unreadUserTopics" && state.captured_live_completed {
                        self.solo
                            .as_ref()
                            .and_then(|solo| solo.resources.get(name))
                            .unwrap_or(template)
                    } else {
                        template
                    };
                    self.materialize(template, player)
                } else {
                    continue;
                };
            if name == "unreadUserTopics"
                && let Some(topics) = value.as_array_mut()
            {
                topics.retain(|row| {
                    row["topicId"]
                        .as_u64()
                        .is_none_or(|id| !state.topics_read.contains(&id))
                });
            }
            output[name] = value;
        }
    }

    pub fn later(&self, output: &mut Value, player: u64) {
        for (key, template) in &self.later {
            let Some(rows) = output.get_mut(key).and_then(Value::as_array_mut) else {
                continue;
            };
            if key == "userSpecialEpisodeStatuses" {
                let template = self.materialize(template, player);
                let existing: BTreeSet<_> = rows
                    .iter()
                    .filter_map(|row| row["episodeId"].as_u64())
                    .collect();
                rows.extend(
                    template
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|row| {
                            row["episodeId"]
                                .as_u64()
                                .is_some_and(|id| !existing.contains(&id))
                        })
                        .cloned(),
                );
            } else if key != "userOffers" && rows.is_empty() {
                output[key] = self.materialize(template, player);
            }
        }
    }

    pub fn home_bonuses(&self, player: u64, after_tutorial: bool) -> Value {
        self.materialize_array(
            if after_tutorial {
                &self.later_home_bonuses
            } else {
                &self.first_home_bonuses
            },
            player,
        )
    }

    pub fn home_lists(&self, output: &mut Value, player: u64, state: &PlayerState) {
        for (key, template) in [
            (
                "userAreas",
                self.later_home_areas
                    .range(..=state.live_start_count)
                    .next_back()
                    .map_or(&self.home_areas, |(_, rows)| rows),
            ),
            ("userHonorMissions", &self.home_honor_missions),
        ] {
            if output.get(key).is_some() && template.is_array() {
                output[key] = self.materialize(template, player);
            }
        }
        if state.home_after_tutorial
            && output.get("userLoginBonuses").is_some()
            && self.later_home_login_state.is_array()
        {
            output["userLoginBonuses"] = self.materialize(&self.later_home_login_state, player);
        }
    }

    fn materialize_array(&self, rows: &Value, player: u64) -> Value {
        if rows.is_array() {
            self.materialize(rows, player)
        } else {
            json!([])
        }
    }

    pub fn informations(&self) -> Value {
        self.shared
            .get("userInformations")
            .map_or_else(|| json!([]), |rows| self.materialize(rows, 0))
    }

    pub fn notice_title(&self, path: &str) -> Option<&str> {
        self.shared
            .get("userInformations")?
            .as_array()?
            .iter()
            .find(|row| row["path"] == path)?["title"]
            .as_str()
    }

    pub fn music_gift_reason(&self, music: u64) -> Option<&str> {
        self.presents
            .iter()
            .find(|p| p.resource == "music" && p.id == Some(music))?
            .reason
            .as_deref()
    }

    pub fn offers(
        &self,
        player: u64,
        read: &BTreeMap<u64, bool>,
        received_presents: bool,
    ) -> Value {
        let Some(template) = self.later.get("userOffers") else {
            return json!([]);
        };
        let mut value = self.materialize(template, player);
        if let Some(rows) = value.as_array_mut() {
            rows.sort_by_key(|row| row["offerId"].as_u64());
            if !received_presents {
                rows.retain(|row| {
                    row["offerId"]
                        .as_u64()
                        .is_none_or(|id| !self.offers_after_claim.contains(&id))
                });
            }
            for row in rows {
                if let Some(hide) = row["offerId"].as_u64().and_then(|id| read.get(&id)) {
                    row["readAlready"] = json!(1);
                    row["hideDialog"] = json!(u8::from(*hide));
                }
            }
        }
        value
    }

    pub fn has_topic(&self, id: u64) -> bool {
        self.shared
            .get("unreadUserTopics")
            .and_then(Value::as_array)
            .is_some_and(|rows| rows.iter().any(|row| row["topicId"].as_u64() == Some(id)))
            || self
                .solo
                .as_ref()
                .and_then(|solo| solo.resources["unreadUserTopics"].as_array())
                .is_some_and(|rows| rows.iter().any(|row| row["topicId"].as_u64() == Some(id)))
    }

    pub fn has_offer(&self, id: u64) -> bool {
        self.later
            .get("userOffers")
            .and_then(Value::as_array)
            .is_some_and(|rows| rows.iter().any(|row| row["offerId"].as_u64() == Some(id)))
    }

    pub fn inventory(&self, output: &mut Value, player: u64, state: &PlayerState) {
        for (kind, field, id_field) in INVENTORY_FIELDS {
            if !output.get(*field).is_some_and(Value::is_array) {
                continue;
            }
            let Some(items) = state.inventory.get(*kind) else {
                continue;
            };
            output[*field] = json!(
                items
                    .iter()
                    .map(|(id, item)| {
                        let mut row = json!({});
                        row[*id_field] = json!(id);
                        if *kind != "avatar_motion" {
                            row["quantity"] = json!(item.quantity);
                        }
                        if matches!(*kind, "practice_ticket" | "boost_item") {
                            row["userId"] = json!(player);
                        }
                        if matches!(*kind, "mysekai_item" | "mysekai_tool") {
                            row["lastObtainedAt"] = json!(item.obtained_at);
                        }
                        if *kind == "mysekai_tool" {
                            row["durability"] =
                                json!(self.tool_durability.get(id).copied().unwrap_or(150));
                        }
                        row
                    })
                    .collect::<Vec<_>>()
            );
        }
    }

    fn materialize(&self, template: &Value, player: u64) -> Value {
        let mut value = template.clone();
        let shift = i128::from(self.started_at) - i128::from(self.captured_at);
        walk(&mut value, &mut |key, value| {
            if key == "userId" {
                *value = json!(player);
            } else if TIMES.contains(&key)
                && let Some(at) = value.as_u64().filter(|at| *at > 0)
            {
                *value = json!((i128::from(at) + shift).clamp(0, i128::from(NO_EXPIRY_MS)) as u64);
            }
        });
        value
    }
}

pub(crate) fn walk(value: &mut Value, apply: &mut impl FnMut(&str, &mut Value)) {
    match value {
        Value::Object(fields) => {
            for (key, value) in fields {
                apply(key, value);
                walk(value, apply);
            }
        }
        Value::Array(values) => {
            for value in values {
                walk(value, apply);
            }
        }
        _ => {}
    }
}

fn template(name: &str, value: &Value) -> Value {
    let mut value = value.clone();
    walk(&mut value, &mut |key, value| match key {
        "userId" => *value = json!(0),
        "readAlready" | "hideDialog" | "count" if name == "userOffers" => *value = json!(0),
        "status" if name == "userSpecialEpisodeStatuses" && *value == "already_read" => {
            *value = json!("unreleased")
        }
        "isNotSkipped" if name == "userSpecialEpisodeStatuses" => *value = json!(false),
        _ => {}
    });
    value
}

pub fn import(source: &Path, data: &Path) -> Result<()> {
    let input =
        BufReader::new(File::open(source).with_context(|| format!("open {}", source.display()))?);
    let mut seed = Seed::default();
    let mut capture_presents = BTreeMap::<String, usize>::new();
    let mut occurrences = BTreeMap::new();
    let mut live_requests = BTreeMap::new();
    let mut last_live_start = None;
    let mut live_finishes = BTreeMap::new();
    let mut claim_routes = BTreeMap::new();
    let mut pending_claims = BTreeMap::new();
    let mut pending_archive_voice = BTreeMap::new();
    let (mut prior_jewels, mut prior_coins) = (0u64, 0u64);
    let mut registration_at = 0;
    let mut claimed_presents = false;
    let mut phase = Phase::Gameplay;
    let mut tutorial_ended = false;
    let mut document = String::new();
    let mut collecting = None;
    for line in input.lines() {
        let line = line?;
        if collecting.is_none() && line.contains(" service=api request_bytes=") {
            let mut fields = line.split_whitespace().skip(3);
            if let (Some(id), Some("PUT"), Some(path)) =
                (fields.next(), fields.next(), fields.next())
            {
                let kind = path.rsplit('/').next().unwrap_or_default();
                if matches!(
                    kind,
                    "honor_mission" | "weekly_mission_gl" | "event-mission"
                ) {
                    claim_routes.insert(
                        id.to_owned(),
                        if kind == "event-mission" {
                            "event_mission"
                        } else {
                            kind
                        }
                        .to_owned(),
                    );
                }
            }
        }
        if let Some((prefix, request)) = line
            .strip_suffix(" response decrypted payload:")
            .map(|prefix| (prefix, false))
            .or_else(|| {
                line.strip_suffix(" request decrypted payload:")
                    .map(|prefix| (prefix, true))
            })
        {
            document.clear();
            collecting = prefix
                .split_whitespace()
                .last()
                .map(|id| (id.to_owned(), request));
            continue;
        }
        if collecting.is_none() {
            continue;
        }
        ensure!(
            document.len() + line.len() <= 32 * 1024 * 1024,
            "captured response exceeds 32 MiB"
        );
        document.push_str(&line);
        document.push('\n');
        if line != "}" && line != "]" {
            continue;
        }
        let (request_id, is_request) = collecting.take().unwrap();
        let Ok(value) = serde_json::from_str::<Value>(&document) else {
            continue;
        };
        if is_request {
            if let Some(group) = value["liveResultCharacterArchiveVoiceGroupId"].as_u64() {
                pending_archive_voice.insert(request_id.clone(), group);
            }
            if let (Some(music), Some(vocal), Some(_)) = (
                value["musicId"].as_u64(),
                value["musicVocalId"].as_u64(),
                value["musicDifficultyId"].as_u64(),
            ) {
                let start = select(
                    &value,
                    &[
                        "musicId",
                        "musicVocalId",
                        "musicDifficultyId",
                        "deckId",
                        "boostCount",
                        "isAuto",
                        "musicCategoryName",
                    ],
                );
                live_requests.insert(request_id.clone(), (music, vocal, start));
            } else if value["score"].is_number()
                && value["perfectCount"].is_number()
                && value["life"].is_number()
            {
                let finish = select(
                    &value,
                    &[
                        "score",
                        "perfectCount",
                        "greatCount",
                        "goodCount",
                        "badCount",
                        "missCount",
                        "maxCombo",
                        "life",
                        "tapCount",
                        "musicCategoryName",
                        "isMirrored",
                        "ingameCutinCharacterArchiveVoiceGroupIds",
                    ],
                );
                live_finishes.insert(request_id.clone(), finish);
            }
            if let Some(kind) = claim_routes.remove(&request_id) {
                let ids: BTreeSet<_> = value["missionIds"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_u64)
                    .chain(
                        value["eventMissions"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|row| row["missionId"].as_u64()),
                    )
                    .collect();
                if !ids.is_empty() {
                    pending_claims.insert(request_id, (kind, ids));
                }
            }
            continue;
        }
        if !seed.app_versions.is_array()
            && value["serverDate"].is_number()
            && value["appVersions"].is_array()
        {
            seed.app_versions = value["appVersions"].clone();
        }
        if let Some((music, vocal, start)) = live_requests.remove(&request_id)
            && value["skills"].is_array()
            && value["comboCutins"].is_array()
        {
            seed.live_starts.push(LiveStart {
                music,
                vocal,
                skills: value["skills"].clone(),
                cutins: value["comboCutins"].clone(),
            });
            last_live_start = Some(start);
        }
        let resources = &value["updatedResources"];
        if let Some(group) = pending_archive_voice.remove(&request_id)
            && resources["userCharacterMissionV2s"].is_array()
        {
            seed.archive_missions.insert(
                group,
                template(
                    "userCharacterMissionV2s",
                    &resources["userCharacterMissionV2s"],
                ),
            );
        }
        if seed.solo.is_none()
            && value["scoreRank"].is_string()
            && let Some(finish) = live_finishes.remove(&request_id)
            && let Some(start) = &last_live_start
        {
            let mut fields = select(resources, SOLO_FIELDS);
            fields["userGamedata"] =
                select(&resources["userGamedata"], &["rank", "exp", "totalExp"]);
            let mut display = value.clone();
            display.as_object_mut().unwrap().remove("updatedResources");
            seed.solo = Some(SoloResult {
                start: start.clone(),
                finish,
                display: template("solo", &display),
                resources: template("solo", &fields),
                jewels: resources["userChargedCurrency"]["free"]
                    .as_u64()
                    .unwrap_or(prior_jewels)
                    .saturating_sub(prior_jewels),
                coins: resources["userGamedata"]["coin"]
                    .as_u64()
                    .unwrap_or(prior_coins)
                    .saturating_sub(prior_coins),
            });
        }
        prior_jewels = resources["userChargedCurrency"]["free"]
            .as_u64()
            .unwrap_or(prior_jewels);
        prior_coins = resources["userGamedata"]["coin"]
            .as_u64()
            .unwrap_or(prior_coins);
        if let Some((kind, ids)) = pending_claims.remove(&request_id)
            && value["obtainedRewards"]
                .as_array()
                .is_some_and(|rows| !rows.is_empty())
        {
            if kind == "weekly_mission_gl"
                && ids.contains(&1)
                && resources["userHonorMissions"].is_array()
            {
                seed.weekly_honor_missions =
                    template("userHonorMissions", &resources["userHonorMissions"]);
            }
            seed.mission_claims.push(MissionClaim {
                kind,
                ids,
                rewards: value["obtainedRewards"].clone(),
            });
        }
        if registration_at == 0
            && let Some(at) = resources["userRegistration"]["registeredAt"].as_u64()
        {
            registration_at = at;
        }
        if seed.captured_at == 0 {
            if resources["userTutorial"]["tutorialStatus"] != "gameplay" {
                continue;
            }
            seed.captured_at = resources["now"]
                .as_u64()
                .context("gameplay response missing its timestamp")?;
            for key in SHARED {
                let value = resources
                    .get(*key)
                    .with_context(|| format!("gameplay response missing {key}"))?;
                seed.shared.insert((*key).into(), template(key, value));
            }
            if registration_at == 0 {
                registration_at = resources["userPresents"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|row| row["grantedAt"].as_u64())
                    .min()
                    .unwrap_or(seed.captured_at);
            }
        }
        if let Some(rows) = value["receivedUserPresents"]
            .as_array()
            .filter(|rows| !rows.is_empty())
        {
            claimed_presents = true;
            if seed.claim_resources.is_null() {
                seed.claim_resources = template(
                    "claim",
                    &select(
                        resources,
                        &[
                            "userMusics",
                            "userMusicVocals",
                            "userAvatarMotions",
                            "userCharacterMissionV2s",
                            "userCharacterMissionV2Statuses",
                            "userHonorMissions",
                        ],
                    ),
                );
                for card in resources["userCards"].as_array().into_iter().flatten() {
                    if let Some(id) = card["cardId"].as_u64() {
                        seed.card_episodes
                            .entry(id)
                            .or_insert_with(|| card["episodes"].clone());
                    }
                }
            }
            for row in rows {
                if let (Some(index), Some(received), Some(expired)) = (
                    row["presentId"]
                        .as_str()
                        .and_then(|id| capture_presents.get(id)),
                    row["receivedAt"].as_u64(),
                    row["expiredAt"].as_u64(),
                ) {
                    seed.presents[*index].history_ttl_ms = expired.checked_sub(received);
                }
            }
        }
        if resources["userTutorial"]["tutorialStatus"] == "summary" {
            seed.deck_name = resources["userDecks"][0]["name"]
                .as_str()
                .map(str::to_owned);
            seed.unit_statuses = resources["userUnitEpisodeStatuses"].clone();
            for card in resources["userCards"].as_array().into_iter().flatten() {
                if let Some(id) = card["cardId"].as_u64() {
                    seed.card_episodes.insert(id, card["episodes"].clone());
                }
            }
        }
        if resources["userTutorial"]["tutorialStatus"] == "end" {
            tutorial_ended = true;
        }
        if value["userLoginBonuses"].is_array() {
            if phase == Phase::Gameplay {
                seed.first_home_bonuses = template("userLoginBonuses", &value["userLoginBonuses"]);
                seed.home_areas = template("userAreas", &resources["userAreas"]);
                seed.home_honor_missions =
                    template("userHonorMissions", &resources["userHonorMissions"]);
            }
            if tutorial_ended && phase != Phase::AfterTutorialHome {
                seed.later_home_bonuses = template("userLoginBonuses", &value["userLoginBonuses"]);
                seed.later_home_login_state =
                    template("userLoginBonuses", &resources["userLoginBonuses"]);
            }
            phase = if tutorial_ended {
                Phase::AfterTutorialHome
            } else {
                Phase::Home
            };
        }
        if phase == Phase::AfterTutorialHome && resources["userAreas"].is_array() {
            seed.later_home_areas
                .entry(seed.live_starts.len())
                .or_insert_with(|| template("userAreas", &resources["userAreas"]));
        }
        if let Some(history) = value["userPresentHistories"]
            .as_array()
            .filter(|rows| rows.len() > seed.history_order.len())
        {
            seed.history_order = history
                .iter()
                .filter_map(|row| capture_presents.get(row["presentId"].as_str()?).copied())
                .collect();
        }
        for tool in resources["userMysekaiTools"]
            .as_array()
            .into_iter()
            .flatten()
        {
            if let (Some(id), Some(durability)) =
                (tool["mysekaiToolId"].as_u64(), tool["durability"].as_u64())
            {
                seed.tool_durability.entry(id).or_insert(durability);
            }
        }
        for key in LATER {
            let Some(rows) = resources[*key].as_array().filter(|rows| !rows.is_empty()) else {
                continue;
            };
            let entry = seed.later.entry((*key).into());
            if *key == "userOffers" {
                let all = entry.or_insert_with(|| json!([])).as_array_mut().unwrap();
                for row in rows {
                    if !all.iter().any(|old| old["offerId"] == row["offerId"]) {
                        if claimed_presents && let Some(id) = row["offerId"].as_u64() {
                            seed.offers_after_claim.insert(id);
                        }
                        all.push(template(key, row));
                    }
                }
            } else {
                entry.or_insert_with(|| template(key, &resources[*key]));
            }
        }
        for row in resources["userPresents"].as_array().into_iter().flatten() {
            let Some(present_id) = row["presentId"].as_str() else {
                continue;
            };
            let reason = row["reason"].as_str().filter(|reason| !reason.is_empty());
            if let Some(&index) = capture_presents.get(present_id) {
                if seed.presents[index].reason.is_none() {
                    seed.presents[index].reason = reason.map(str::to_owned);
                }
                continue;
            }
            let Some(resource) = row["resourceType"]
                .as_str()
                .filter(|name| store::segment(name))
            else {
                continue;
            };
            let Some(quantity) = row["resourceQuantity"]
                .as_u64()
                .filter(|quantity| (1..=i32::MAX as u64).contains(quantity))
            else {
                continue;
            };
            let id = row["resourceId"].as_u64();
            let prefix = format!("{resource}:{}:{quantity}", id.unwrap_or(0));
            let count = occurrences.entry(prefix.clone()).or_insert(0u32);
            *count += 1;
            let granted = row["grantedAt"].as_u64().unwrap_or(registration_at);
            capture_presents.insert(present_id.to_owned(), seed.presents.len());
            seed.presents.push(Present {
                key: format!("{prefix}:{count}"),
                resource: resource.into(),
                id,
                quantity,
                phase,
                reason: reason.map(str::to_owned),
                level: row["resourceLevel"].as_u64(),
                grant_offset_ms: granted.saturating_sub(registration_at),
                pending_ttl_ms: row["expiredAt"]
                    .as_u64()
                    .and_then(|expired| expired.checked_sub(granted)),
                history_ttl_ms: None,
            });
        }
        if let Some(rows) = resources["userPresents"]
            .as_array()
            .filter(|rows| !rows.is_empty())
        {
            let order = seed.present_order.entry(phase).or_default();
            if rows.len() > order.len() {
                *order = rows
                    .iter()
                    .filter_map(|row| capture_presents.get(row["presentId"].as_str()?).copied())
                    .collect();
            }
        }
    }
    ensure!(
        seed.captured_at > 0 && !seed.presents.is_empty(),
        "no decoded EN gameplay bootstrap found in the log"
    );
    store::write(&data.join(FILE), &serde_json::to_vec(&seed)?)?;
    println!(
        "Imported {} shared resource lists, {} later lists and {} welcome gifts to {}",
        seed.shared.len(),
        seed.later.len(),
        seed.presents.len(),
        data.join(FILE).display()
    );
    Ok(())
}

fn select(value: &Value, fields: &[&str]) -> Value {
    Value::Object(
        fields
            .iter()
            .filter_map(|key| Some(((*key).into(), value.get(*key)?.clone())))
            .collect(),
    )
}
