use crate::account::{self, Catalog, GameError, GameResult, Player, Reply};
use crate::{Shared, cards, encrypted};
use axum::{
    Router,
    extract::{Path, Query, Request, State},
    http::HeaderMap,
    routing::{get, post, put},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Tables {
    tables: BTreeMap<&'static str, Vec<Value>>,
    configs: BTreeMap<String, String>,
    pub music_units: BTreeMap<u64, BTreeSet<String>>,
    voices: BTreeMap<u64, u64>,
}

impl Tables {
    pub fn read(&mut self, split: &Value) {
        for row in rows(&split["configs"]) {
            if let (Some(key), Some(value)) = (row["configKey"].as_str(), row["value"].as_str()) {
                self.configs.insert(key.to_owned(), value.to_owned());
            }
        }
        for row in rows(&split["musicTags"]) {
            if let (Some(id), Some(unit)) = (row["musicId"].as_u64(), row["musicTag"].as_str())
                && !matches!(unit, "all" | "other")
            {
                self.music_units
                    .entry(id)
                    .or_default()
                    .insert(unit.to_owned());
            }
        }
        for row in rows(&split["characterArchiveVoices"]) {
            if let (Some(id), Some(character)) =
                (row["groupId"].as_u64(), row["gameCharacterId"].as_u64())
            {
                self.voices.insert(id, character);
            }
        }
        for key in [
            "bondsRewards",
            "challengeLiveCharacters",
            "challengeLiveHighScoreRewards",
            "challengeLivePlayDayRewardPeriods",
            "challengeLiveStages",
            "characterMissionV2s",
            "characterMissionV2ParameterGroups",
            "characterRanks",
            "eventDeckBonuses",
            "eventItems",
            "eventMissions",
            "events",
            "eventStories",
            "goldTicketGls",
            "goldTicketPeriodGls",
            "liveMissionPeriods",
            "liveMissions",
            "playLevelScores",
            "shopItems",
            "weeklyMissionPeriodGls",
        ] {
            if let Some(Value::Array(rows)) = split.get(key) {
                self.tables
                    .entry(key)
                    .or_default()
                    .extend(rows.iter().cloned());
            }
        }
    }

    pub fn config(&self, key: &str, fallback: u64) -> u64 {
        self.configs
            .get(key)
            .and_then(|value| value.parse().ok())
            .unwrap_or(fallback)
    }

    pub fn voice_character(&self, group: u64) -> Option<u64> {
        self.voices.get(&group).copied()
    }

    pub fn list(&self, key: &str) -> &[Value] {
        self.tables.get(key).map(Vec::as_slice).unwrap_or_default()
    }

    pub fn id(&self, key: &str, id: u64) -> Option<&Value> {
        self.list(key).iter().find(|row| row["id"] == id)
    }

    pub fn active(&self, key: &str, end: &str, at: u64) -> Option<&Value> {
        self.list(key)
            .iter()
            .filter(|row| {
                row["startAt"].as_u64().is_some_and(|start| start <= at)
                    && row[end].as_u64().is_some_and(|end| at <= end)
            })
            .max_by_key(|row| (num(row, "priority"), num(row, "startAt")))
    }

    pub fn episode(&self, kind: &str, episode: u64) -> Option<u64> {
        self.list("eventStories")
            .iter()
            .flat_map(|s| rows(&s["eventStoryEpisodes"]))
            .find(|row| row["id"] == episode)
            .and_then(|row| rows(&row["episodeRewards"]).find(|r| r["storyType"] == kind))
            .and_then(|row| row["resourceBoxId"].as_u64())
    }
}

pub fn rows(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

pub fn num(row: &Value, key: &str) -> u64 {
    row[key].as_u64().unwrap_or_default()
}

pub fn put_rows(output: &mut Value, key: &str, values: impl IntoIterator<Item = Value>) {
    output[key] = Value::Array(values.into_iter().collect());
}

pub fn append_row(output: &mut Value, key: &str, row: Value) {
    if !output[key].is_array() {
        output[key] = json!([]);
    }
    output[key].as_array_mut().unwrap().push(row);
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Progress {
    profile: Option<Value>,
    profile_honors: Option<Vec<ProfileHonor>>,
    inherit: Option<Transfer>,
    pub honors: BTreeMap<u64, u64>,
    pub shop_music: BTreeSet<u64>,
    shop_purchases: BTreeSet<u64>,
    character_exp: BTreeMap<u64, u64>,
    character_claims: BTreeMap<u64, BTreeSet<u64>>,
    pub bonds_exp: BTreeMap<u64, (u64, u64, u64)>,
    pub bonds_rewards: BTreeSet<u64>,
    pub shows: crate::show_progress::Progress,
}

impl Progress {
    pub fn profile_resources(&self, id: u64, output: &mut Value) {
        if let Some(profile) = &self.profile {
            output["userProfile"] = profile.clone();
        }
        if let Some(honors) = &self.profile_honors {
            output["userProfileHonors"] = json!(honors);
        }
        if !self.honors.is_empty() {
            let mut existing = output["userHonors"].as_array().cloned().unwrap_or_default();
            existing.retain(|row| {
                row["honorId"]
                    .as_u64()
                    .is_none_or(|id| !self.honors.contains_key(&id))
            });
            existing.extend(self.honors.iter().map(|(honor, at)| {
                json!({
                    "userId":id,"honorId":honor,"level":1,"obtainedAt":at
                })
            }));
            output["userHonors"] = json!(existing);
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProfileHonor {
    seq: u64,
    profile_honor_type: String,
    honor_id: u64,
    honor_level: u64,
    bonds_honor_view_type: String,
    bonds_honor_word_id: u64,
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct Transfer {
    id: String,
    salt: String,
    password_hash: String,
}

impl Transfer {
    const ITERATIONS: std::num::NonZeroU32 = std::num::NonZeroU32::new(600_000).unwrap();

    pub fn verifies(&self, password: &str) -> bool {
        let (Ok(salt), Ok(hash)) = (hex::decode(&self.salt), hex::decode(&self.password_hash))
        else {
            return false;
        };
        salt.len() == 16
            && hash.len() == 32
            && ring::pbkdf2::verify(
                ring::pbkdf2::PBKDF2_HMAC_SHA256,
                Self::ITERATIONS,
                &salt,
                password.as_bytes(),
                &hash,
            )
            .is_ok()
    }
}

impl Progress {
    pub fn transfer_id(&self) -> Option<&str> {
        self.inherit.as_ref().map(|transfer| transfer.id.as_str())
    }

    pub(crate) fn transfer_for_verification(&self) -> Option<Transfer> {
        self.inherit.clone()
    }

    pub fn profile_word(&self) -> Option<&str> {
        self.profile
            .as_ref()
            .and_then(|profile| profile["word"].as_str())
    }
}

pub fn router() -> Router<Shared> {
    Router::new()
        .route("/api/user/{id}/profile", put(save_profile))
        .route("/api/user/{id}/profile-honor", put(save_honors))
        .route("/api/user/{id}/restrict-info", get(restrict_info))
        .route("/api/user/{id}/inherit", put(inherit))
        .route("/api/user/{id}/story/recommend", get(story_recommend))
        .route("/api/user/{id}/event/{event}/ranking", get(ranking))
        .route(
            "/api/user/{id}/character/{character}/mission",
            put(character_mission),
        )
        .route("/api/user/{id}/shop/{shop}/item/{item}", post(buy))
        .route("/api/module-maintenance/MULTI_LIVE", get(multi_status))
        .route("/api/user/{id}/diarkis-auth", get(diarkis_auth))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Profile {
    user_id: u64,
    word: Option<String>,
    twitter_id: Option<String>,
    profile_image_type: String,
    profile_image_id: Option<u64>,
}

async fn save_profile(
    State(app): State<Shared>,
    Path(id): Path<u64>,
    headers: HeaderMap,
    request: Request,
) -> Reply {
    let input: Profile = account::body(request).await?;
    if input.user_id != id
        || input.word.as_ref().is_some_and(|s| s.len() > 512)
        || input.twitter_id.as_ref().is_some_and(|s| s.len() > 64)
        || !crate::store::segment(&input.profile_image_type)
    {
        return Err(GameError::invalid());
    }
    let seed = app.seed();
    let _guard = app.players.lock().await;
    let mut player = Player::authenticated(&app, id, &headers)?;
    let mut profile = json!({"userId":id,"profileImageType":input.profile_image_type,
        "word":input.word.unwrap_or_default(),"twitterId":input.twitter_id.unwrap_or_default()});
    if let Some(image) = input.profile_image_id {
        profile["profileImageId"] = json!(image);
    }
    player.progression.profile = Some(profile);
    player.save(&app)?;
    Ok(encrypted(&json!({"updatedResources":player.delta(&seed)})))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProfileHonors {
    profile_honors: Vec<ProfileHonor>,
}

async fn save_honors(
    State(app): State<Shared>,
    Path(id): Path<u64>,
    headers: HeaderMap,
    request: Request,
) -> Reply {
    let mut input: ProfileHonors = account::body(request).await?;
    let mut slots = BTreeSet::new();
    if input.profile_honors.len() > 3
        || !input.profile_honors.iter().all(|h| {
            (1..=3).contains(&h.seq)
                && slots.insert(h.seq)
                && h.honor_id > 0
                && h.honor_level > 0
                && crate::store::segment(&h.profile_honor_type)
                && crate::store::segment(&h.bonds_honor_view_type)
        })
    {
        return Err(GameError::invalid());
    }
    input.profile_honors.sort_by_key(|h| h.seq);
    let seed = app.seed();
    let catalog = account::catalog(&app).await?;
    let _guard = app.players.lock().await;
    let mut player = Player::authenticated(&app, id, &headers)?;
    player.onboarding.profile_honors_set |= input.profile_honors.len() == 3;
    player.progression.profile_honors = Some(input.profile_honors);
    let mut delta = player.delta(&seed);
    player.onboarding.mission_resources(&mut delta, &catalog);
    player.save(&app)?;
    Ok(encrypted(&json!({"updatedResources":delta})))
}

async fn restrict_info(
    State(app): State<Shared>,
    Path(id): Path<u64>,
    headers: HeaderMap,
) -> Reply {
    Player::authenticated(&app, id, &headers)?;
    Ok(encrypted(&json!({"isRestrictDeviceTransfer":false})))
}

#[derive(Deserialize)]
struct Inherit {
    password: String,
}

async fn inherit(
    State(app): State<Shared>,
    Path(id): Path<u64>,
    headers: HeaderMap,
    request: Request,
) -> Reply {
    let input: Inherit = account::body(request).await?;
    if !(4..=128).contains(&input.password.len()) {
        return Err(GameError::invalid());
    }
    let seed = app.seed();
    let catalog = account::catalog(&app).await?;
    Player::authenticated(&app, id, &headers)?;
    let transfer = tokio::task::spawn_blocking(move || {
        let mut salt = [0u8; 16];
        getrandom::fill(&mut salt).map_err(anyhow::Error::msg)?;
        let mut digest = [0u8; 32];
        ring::pbkdf2::derive(
            ring::pbkdf2::PBKDF2_HMAC_SHA256,
            Transfer::ITERATIONS,
            &salt,
            input.password.as_bytes(),
            &mut digest,
        );
        Ok::<_, anyhow::Error>(Transfer {
            id: uuid::Uuid::new_v4().simple().to_string()[..16].to_owned(),
            salt: hex::encode(salt),
            password_hash: hex::encode(digest),
        })
    })
    .await
    .map_err(anyhow::Error::new)??;
    let _guard = app.players.lock().await;
    let mut player = Player::authenticated(&app, id, &headers)?;
    let wire = json!({"inheritId":transfer.id});
    player.progression.inherit = Some(transfer);
    player.onboarding.inherit_set = true;
    let mut delta = player.delta(&seed);
    player.onboarding.mission_resources(&mut delta, &catalog);
    delta["userInherit"] = wire.clone();
    player.save(&app)?;
    if let Some(transfer) = player.progression.transfer_id() {
        app.dashboard.transfer_changed(id, transfer);
    }
    Ok(encrypted(
        &json!({"userInherit":wire,"updatedResources":delta}),
    ))
}

async fn story_recommend(
    State(app): State<Shared>,
    Path(id): Path<u64>,
    headers: HeaderMap,
) -> Reply {
    Player::authenticated(&app, id, &headers)?;
    let catalog = account::catalog(&app).await?;
    let content = app.public_content.lock().await;
    Ok(encrypted(
        &json!({"userStoryRecommends":content.story_recommends(&catalog)}),
    ))
}

async fn ranking(
    State(app): State<Shared>,
    Path((id, event)): Path<(u64, u64)>,
    headers: HeaderMap,
) -> Reply {
    Player::authenticated(&app, id, &headers)?;
    let catalog = account::catalog(&app).await?;
    let event = catalog
        .gameplay
        .id("events", event)
        .ok_or_else(GameError::invalid)?;
    let aggregated = account::now() >= num(event, "aggregateAt");
    Ok(encrypted(
        &json!({"rankings":[],"userRankingStatus":"out_of_ranking",
        "isEventAggregate":aggregated,"userWorldBloomChapterRankings":[]}),
    ))
}

impl Player {
    pub fn progression_resources(
        &self,
        catalog: &Catalog,
        seed: &crate::seed::Seed,
        output: &mut Value,
    ) {
        self.progression.profile_resources(self.id, output);
        self.challenge.resources(output);
        self.challenge.behavior(self.id, output);
        if self.stories.contains_key("event_story")
            || self.stories.contains_key("archive_event_story")
        {
            self.event_story_resources(catalog, seed, output);
        }
        if !self.progression.character_exp.is_empty() {
            self.character_ranks(catalog, output);
        }
        if !self.progression.character_claims.is_empty() {
            self.character_statuses(catalog, seed, output);
        }
        if !self.progression.shop_purchases.is_empty() {
            self.shop_rows(catalog, seed, output);
        }
        self.progression
            .shows
            .resources(catalog, output, account::now());
    }

    pub fn event_story_resources(
        &self,
        catalog: &Catalog,
        seed: &crate::seed::Seed,
        output: &mut Value,
    ) {
        let stories = catalog.gameplay.list("eventStories");
        for (key, kind) in [
            ("userEventEpisodeStatuses", "event_story"),
            ("userArchiveEventEpisodeStatuses", "archive_event_story"),
        ] {
            let read = self.stories.get(kind);
            let mut episodes = BTreeMap::new();
            for row in rows(seed.bootstrap.initial(key)) {
                episodes.insert(num(row, "episodeId"), row.clone());
            }
            for story in stories {
                let visible = catalog
                    .gameplay
                    .id("events", num(story, "eventId"))
                    .is_some_and(|event| {
                        let boundary = if kind == "event_story" {
                            "startAt"
                        } else {
                            "closedAt"
                        };
                        account::now() >= num(event, boundary)
                    });
                let mut previous_read = false;
                for (index, episode) in rows(&story["eventStoryEpisodes"]).enumerate() {
                    let episode_id = num(episode, "id");
                    let finished = read.is_some_and(|list| list.contains(&episode_id));
                    if finished || previous_read {
                        let condition = num(episode, "releaseConditionId");
                        let unlocked =
                            condition <= 1 || self.release_conditions.contains_key(&condition);
                        let status = if finished {
                            "already_read"
                        } else if unlocked {
                            "unreleased"
                        } else {
                            "can_not_read"
                        };
                        episodes.insert(
                            episode_id,
                            json!({"storyType":kind,"episodeId":episode_id,
                            "status":status,"isNotSkipped":false}),
                        );
                    } else if index == 0 && visible && seed.bootstrap.initial(key).is_null() {
                        episodes.insert(episode_id, json!({"storyType":kind,"episodeId":episode_id,"status":"unreleased","isNotSkipped":false}));
                    }
                    previous_read = finished;
                }
            }
            put_rows(output, key, episodes.into_values());
        }
        let defaults = seed
            .bootstrap
            .initial("userEventArchiveCompleteReadRewards");
        if defaults.is_array() {
            put_rows(
                output,
                "userEventArchiveCompleteReadRewards",
                rows(defaults).map(|row| {
                    let mut row = row.clone();
                    if let Some(story) = catalog
                        .gameplay
                        .id("eventStories", num(&row, "eventStoryId"))
                        && let Some(event) = catalog.gameplay.id("events", num(story, "eventId"))
                        && (num(event, "startAt")..num(event, "closedAt")).contains(&account::now())
                    {
                        row["isDisplayEventArchiveCompleteReadProgress"] = json!(false);
                    }
                    row
                }),
            );
        } else {
            put_rows(
                output,
                "userEventArchiveCompleteReadRewards",
                stories.iter().map(|story| {
                    json!({
                        "eventStoryId":story["id"],"isDisplayEventArchiveCompleteReadProgress":true
                    })
                }),
            );
        }
    }

    fn shop_rows(&self, catalog: &Catalog, seed: &crate::seed::Seed, output: &mut Value) {
        let area_shops: BTreeMap<_, _> = rows(seed.bootstrap.initial("userShops"))
            .filter(|row| rows(&row["userShopItems"]).any(|item| item.get("level").is_some()))
            .map(|row| {
                (
                    num(row, "shopId"),
                    rows(&row["userShopItems"]).cloned().collect(),
                )
            })
            .collect();
        let mut shops: BTreeMap<u64, Vec<Value>> = BTreeMap::new();
        let now = account::now();
        for row in catalog
            .gameplay
            .list("shopItems")
            .iter()
            .filter(|row| available(row, now))
        {
            let shop = num(row, "shopId");
            if area_shops.contains_key(&shop) {
                continue;
            }
            let id = num(row, "id");
            let box_id = num(row, "resourceBoxId");
            let owned = rows(
                catalog
                    .reward_boxes
                    .get(&("shop_item".into(), box_id))
                    .unwrap_or(&Value::Null),
            )
            .any(|r| r["resourceType"] == "music" && self.music.contains(&num(r, "resourceId")));
            let purchased = self.progression.shop_purchases.contains(&id) || owned;
            shops.entry(shop).or_default().push(json!({
                "shopItemId":id,"status":if purchased {"sold_out"} else {"sale"}
            }));
        }
        shops.extend(area_shops);
        put_rows(
            output,
            "userShops",
            shops.into_iter().map(|(id, items)| {
                json!({
                    "shopId":id,"userShopItems":items
                })
            }),
        );
    }

    pub fn character_rank(&self, catalog: &Catalog, character: u64) -> (u64, u64, u64) {
        let total = self
            .progression
            .character_exp
            .get(&character)
            .copied()
            .unwrap_or_default();
        cards::advance((1, 0, 0), total, catalog.levels.get("character"), u64::MAX)
    }

    pub fn gain_character_exp(
        &mut self,
        catalog: &Catalog,
        character: u64,
        exp: u64,
        at: u64,
    ) -> GameResult<(Value, Vec<Value>)> {
        let before = self.character_rank(catalog, character);
        let after = cards::advance(before, exp, catalog.levels.get("character"), u64::MAX);
        self.progression.character_exp.insert(character, after.2);
        let mut rewards = Vec::new();
        for row in catalog
            .gameplay
            .list("characterRanks")
            .iter()
            .filter(|row| {
                row["characterId"] == character
                    && (before.0 + 1..=after.0).contains(&num(row, "characterRank"))
            })
        {
            for id in rows(&row["rewardResourceBoxIds"]).filter_map(Value::as_u64) {
                rewards.extend(self.grant_box(catalog, "character_rank_reward", id, at)?);
            }
            for unlock in rows(&row["characterRankAchieveResources"]) {
                self.release_conditions
                    .entry(num(unlock, "releaseConditionId"))
                    .or_insert(at);
                for resource in rows(&unlock["resources"]) {
                    if self.grant_recorded(resource, catalog, at)? {
                        rewards.push(resource.clone());
                    }
                }
            }
        }
        Ok((cards::exp_result(before, after), rewards))
    }

    pub fn honor_progress(&self, catalog: &Catalog, kind: &str) -> u64 {
        match kind {
            "player_rank" => self.seed_state.rank.max(1),
            "character_rank_all" => catalog
                .gameplay
                .list("challengeLiveCharacters")
                .iter()
                .map(|row| self.character_rank(catalog, num(row, "characterId")).0)
                .min()
                .unwrap_or(1),
            _ => self
                .onboarding
                .honor_progress(kind)
                .max(self.progression.shows.honor_metric(kind)),
        }
    }

    pub fn honor_resources(&self, catalog: &Catalog, output: &mut Value) {
        let mut missions: BTreeMap<String, Value> = rows(&output["userHonorMissions"])
            .filter_map(|row| Some((row["honorMissionType"].as_str()?.to_owned(), row.clone())))
            .collect();
        let mut statuses: BTreeMap<u64, Value> = BTreeMap::new();
        for (&id, definition) in &catalog.honor_missions {
            let Some(kind) = definition["honorMissionType"].as_str() else {
                continue;
            };
            let progress = self.honor_progress(catalog, kind);
            if progress == 0 {
                continue;
            }
            let entry = missions.entry(kind.to_owned()).or_insert_with(|| {
                json!({
                    "honorMissionType":kind,"progress":progress,"achievedMissionIds":[]
                })
            });
            entry["progress"] = json!(progress.max(num(entry, "progress")));
            let received = self
                .seed_state
                .captured_missions
                .contains(&format!("honor_mission:{id}"));
            if received || progress >= num(definition, "requirement") {
                statuses.insert(
                    id,
                    json!({"missionType":"honor_mission","missionId":id,
                    "missionStatus":if received {"received"}else{"achieved"}}),
                );
                if let Some(list) = entry["achievedMissionIds"].as_array_mut() {
                    list.retain(|row| row != &json!(id));
                    if !received {
                        list.push(json!(id));
                    }
                }
            }
        }
        if !missions.is_empty() {
            put_rows(output, "userHonorMissions", missions.into_values());
        }
        if !statuses.is_empty() {
            let mut items = output["userMissionStatuses"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            items.retain(|row| {
                row["missionType"] != "honor_mission"
                    || !statuses.contains_key(&num(row, "missionId"))
            });
            items.extend(statuses.into_values());
            output["userMissionStatuses"] = json!(items);
        }
    }

    pub fn character_ranks(&self, catalog: &Catalog, output: &mut Value) {
        let characters: BTreeSet<_> = catalog
            .gameplay
            .list("characterRanks")
            .iter()
            .filter_map(|row| row["characterId"].as_u64())
            .collect();
        put_rows(
            output,
            "userCharacters",
            characters.into_iter().map(|id| {
                let (rank, exp, total_exp) = self.character_rank(catalog, id);
                json!({"characterId":id,"characterRank":rank,"exp":exp,"totalExp":total_exp})
            }),
        );
    }

    fn character_metric(
        &self,
        catalog: &Catalog,
        seed: &crate::seed::Seed,
        character: u64,
        kind: &str,
    ) -> u64 {
        let owned = self.cards.iter().filter(|id| {
            catalog
                .card_master
                .get(id)
                .is_some_and(|row| row["characterId"] == character)
        });
        let starter = rows(seed.bootstrap.initial("userCharacterMissionV2s"))
            .find(|row| row["characterId"] == character && row["characterMissionType"] == kind)
            .map_or(0, |row| num(row, "progress"));
        let current = match kind {
            "collect_character_archive_voice" => self
                .archive_voices
                .iter()
                .filter(|&&voice| catalog.gameplay.voice_character(voice) == Some(character))
                .count() as u64,
            "collect_member" => owned.count() as u64,
            "play_live" | "play_live_ex" => self
                .live_usage
                .get("leader")
                .and_then(|r| r.get(&character))
                .copied()
                .unwrap_or_default(),
            "special_training" => owned
                .filter(|id| self.card_progress.get(id).is_some_and(|p| p.trained))
                .count() as u64,
            "waiting_room" | "waiting_room_ex" => owned
                .filter_map(|id| self.card_progress.get(id))
                .map(|p| p.duplicates)
                .sum(),
            "master_rank_up_standard" | "master_rank_up_rare" => owned
                .filter(|id| {
                    let rarity = catalog.card_master[id]["cardRarityType"].as_str();
                    (kind == "master_rank_up_standard")
                        == matches!(rarity, Some("rarity_1" | "rarity_2"))
                })
                .filter_map(|id| self.card_progress.get(id))
                .map(|p| p.master_rank)
                .sum(),
            _ => 0,
        };
        if kind == "collect_member" {
            current
        } else {
            starter.max(current)
        }
    }

    pub fn character_statuses(
        &self,
        catalog: &Catalog,
        seed: &crate::seed::Seed,
        output: &mut Value,
    ) {
        let mut statuses = Vec::new();
        let mut progress = Vec::new();
        for mission in catalog.gameplay.list("characterMissionV2s") {
            let id = num(mission, "id");
            let character = num(mission, "characterId");
            let kind = mission["characterMissionType"].as_str().unwrap_or_default();
            let metric = self.character_metric(catalog, seed, character, kind);
            let claimed = self.progression.character_claims.get(&id);
            let mut achieved = Vec::new();
            for parameter in catalog
                .gameplay
                .list("characterMissionV2ParameterGroups")
                .iter()
                .filter(|p| p["id"] == mission["parameterGroupId"])
            {
                let seq = num(parameter, "seq");
                let received = claimed.is_some_and(|list| list.contains(&seq));
                if received || metric >= num(parameter, "requirement") {
                    let row = json!({"userId":self.id,"missionId":id,"parameterGroupId":mission["parameterGroupId"],
                        "seq":seq,"characterId":character,"missionStatus":if received {"received"} else {"achieved"}});
                    if !received {
                        achieved.push(row.clone());
                    }
                    statuses.push(row);
                }
            }
            if metric > 0 || claimed.is_some() {
                progress.push(json!({"characterMissionType":kind,"characterId":character,
                    "progress":metric,"achievedMissions":achieved}));
            }
        }
        output["userCharacterMissionV2s"] = json!(progress);
        output["userCharacterMissionV2Statuses"] = json!(statuses);
    }
}

async fn character_mission(
    State(app): State<Shared>,
    Path((id, character)): Path<(u64, u64)>,
    headers: HeaderMap,
) -> Reply {
    let seed = app.seed();
    let catalog = account::catalog(&app).await?;
    let missions = catalog.gameplay.list("characterMissionV2s");
    if !missions.iter().any(|row| row["characterId"] == character) {
        return Err(GameError::invalid());
    }
    let _guard = app.players.lock().await;
    let mut player = Player::authenticated(&app, id, &headers)?;
    let now = account::now();
    let mut exp = 0;
    let mut reported = Vec::new();
    for mission in missions.iter().filter(|r| r["characterId"] == character) {
        let id = num(mission, "id");
        let group = num(mission, "parameterGroupId");
        let metric = player.character_metric(
            &catalog,
            &seed,
            character,
            mission["characterMissionType"].as_str().unwrap_or_default(),
        );
        for parameter in catalog
            .gameplay
            .list("characterMissionV2ParameterGroups")
            .iter()
            .filter(|p| p["id"] == group && num(p, "requirement") <= metric)
        {
            let seq = num(parameter, "seq");
            if player
                .progression
                .character_claims
                .entry(id)
                .or_default()
                .insert(seq)
            {
                exp += num(parameter, "exp");
                reported.push(json!({"missionId":id,"parameterGroupId":group,"seq":seq,
                    "characterId":character,"missionStatus":"received"}));
            }
        }
    }
    player.gain_character_exp(&catalog, character, exp, now)?;
    let mut delta = player.delta(&seed);
    for key in [
        "userMaterials",
        "userProfileHonors",
        "userHonors",
        "userHonorMissions",
    ] {
        if delta.get(key).is_none() {
            delta[key] = json!([]);
        }
    }
    if delta.get("userProfile").is_none() {
        delta["userProfile"] = json!({"userId":id,"profileImageType":"leader"});
    }
    delta["userChargedCurrency"] = player.charged_currency();
    for key in ["userVirtualShops", "userAvatarCostumes"] {
        if let Some(value) = seed.bootstrap.suite_field(key, id, player.registered_at()) {
            delta[key] = value;
        }
    }
    player.seeded_lists(&seed, &mut delta);
    player.character_ranks(&catalog, &mut delta);
    player.honor_resources(&catalog, &mut delta);
    delta.as_object_mut().unwrap().remove("userMissionStatuses");
    player.character_statuses(&catalog, &seed, &mut delta);
    delta
        .as_object_mut()
        .unwrap()
        .remove("userCharacterMissionV2s");
    player.save(&app)?;
    Ok(encrypted(
        &json!({"updatedResources":delta,"reportedMissionStatuses":reported}),
    ))
}

fn available(item: &Value, at: u64) -> bool {
    item["startAt"].as_u64().is_none_or(|start| start <= at)
        && item["endAt"].as_u64().is_none_or(|end| at <= end)
}

async fn buy(
    State(app): State<Shared>,
    Path((id, shop, item)): Path<(u64, u64, u64)>,
    headers: HeaderMap,
) -> Reply {
    let seed = app.seed();
    let catalog = account::catalog(&app).await?;
    let now = account::now();
    let row = catalog
        .gameplay
        .id("shopItems", item)
        .filter(|row| row["shopId"] == shop && available(row, now))
        .ok_or_else(GameError::invalid)?;
    let box_id = row["resourceBoxId"]
        .as_u64()
        .ok_or_else(GameError::invalid)?;
    let _guard = app.players.lock().await;
    let mut player = Player::authenticated(&app, id, &headers)?;
    let rewards = catalog
        .reward_boxes
        .get(&("shop_item".into(), box_id))
        .ok_or_else(GameError::invalid)?;
    let song = rows(rewards)
        .find(|r| r["resourceType"] == "music")
        .and_then(|r| r["resourceId"].as_u64());
    if !player.progression.shop_purchases.contains(&item)
        && !song.is_some_and(|song| player.music.contains(&song))
    {
        for entry in rows(&row["costs"]) {
            let cost = &entry["cost"];
            let kind = cost["resourceType"]
                .as_str()
                .ok_or_else(GameError::invalid)?;
            let id = cost["resourceId"].as_u64().ok_or_else(GameError::invalid)?;
            let quantity = cost["quantity"].as_u64().ok_or_else(GameError::invalid)?;
            player.spend_item(kind, id, quantity)?;
        }
        if player
            .grant_box(&catalog, "shop_item", box_id, now)?
            .is_empty()
        {
            return Err(GameError::invalid());
        }
        player.progression.shop_purchases.insert(item);
        if let Some(song) = song {
            player.progression.shop_music.insert(song);
        }
        player.onboarding.shop_purchases += 1;
        player.save(&app)?;
    }
    let mut delta = player.delta(&seed);
    let (music, vocals, _) = player.music_rows(player.music.iter().copied(), &catalog, &seed);
    delta["userMusics"] = music;
    delta["userMusicVocals"] = vocals;
    delta["userMaterials"] = json!([]);
    player.shop_rows(&catalog, &seed, &mut delta);
    player.onboarding.mission_resources(&mut delta, &catalog);
    player.seeded_lists(&seed, &mut delta);
    Ok(encrypted(&json!({"updatedResources":delta})))
}

async fn multi_status(State(app): State<Shared>) -> Reply {
    let disabled = app.config.game.diarkis_ticket_url.is_none()
        || app.public_content.lock().await.multi_live_maintenance;
    Ok(encrypted(
        &json!({"moduleMaintenanceType":"multi_live","isOngoing":disabled}),
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiarkisQuery {
    diarkis_server_type: String,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Ticket {
    user_id: u64,
    udp_host: String,
    udp_port: u16,
    sid: String,
    encryption_key: String,
    encryption_iv: String,
    encryption_mac_key: String,
}

async fn diarkis_auth(
    State(app): State<Shared>,
    Path(id): Path<u64>,
    Query(query): Query<DiarkisQuery>,
    headers: HeaderMap,
) -> Reply {
    Player::authenticated(&app, id, &headers)?;
    if query.diarkis_server_type != "multi" {
        return Err(GameError::invalid());
    }
    let unavailable = || GameError::conflict("multi_live_unavailable");
    let url = app
        .config
        .game
        .diarkis_ticket_url
        .as_ref()
        .ok_or_else(unavailable)?;
    if app.public_content.lock().await.multi_live_maintenance {
        return Err(unavailable());
    }
    let payload = json!({"userId":id,"diarkisServerType":query.diarkis_server_type});
    let mut request = app
        .client
        .post(url.clone())
        .header("content-type", "application/json")
        .timeout(std::time::Duration::from_secs(8))
        .body(payload.to_string());
    if let Ok(token) = std::env::var("SEKAI_REDUX_DIARKIS_TOKEN") {
        request = request.bearer_auth(token);
    }
    let mut response = request
        .send()
        .await
        .map_err(|_| unavailable())?
        .error_for_status()
        .map_err(|_| unavailable())?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| unavailable())? {
        if chunk.len() > 8192 - bytes.len() {
            return Err(unavailable());
        }
        bytes.extend_from_slice(&chunk);
    }
    let ticket: Ticket = serde_json::from_slice(&bytes).map_err(|_| unavailable())?;
    if ticket.user_id != id
        || ticket.udp_host.is_empty()
        || ticket.udp_port == 0
        || [
            &ticket.sid,
            &ticket.encryption_key,
            &ticket.encryption_iv,
            &ticket.encryption_mac_key,
        ]
        .iter()
        .any(|value| value.is_empty())
    {
        return Err(unavailable());
    }
    Ok(encrypted(
        &serde_json::to_value(ticket).map_err(anyhow::Error::new)?,
    ))
}
