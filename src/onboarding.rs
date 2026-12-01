use crate::{
    Shared,
    account::{self, Catalog, GameError, Player, Reply},
    encrypted,
};
use axum::{
    Router,
    extract::{Path, Request, State},
    http::HeaderMap,
    routing::{get, post, put},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub const OPENING_UNITS: [&str; 6] = [
    "light_sound",
    "idol",
    "street",
    "theme_park",
    "school_refusal",
    "piapro",
];

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Progress {
    pub tutorial_end_at: Option<u64>,
    pub opening_unit: Option<u64>,
    pub reached_summary: bool,
    claimed_beginner: BTreeSet<u64>,
    panel_sheets: BTreeMap<u64, BTreeSet<u64>>,
    pub live_clears: u64,
    pub auto_live_clears: u64,
    pub practice_levels: u64,
    pub highest_clear: u64,
    pub highest_full_combo: u64,
    pub profile_honors_set: bool,
    pub inherit_set: bool,
    pub challenge_clears: u64,
    pub shop_purchases: u64,
}

impl Progress {
    fn beginner_progress(&self, catalog: &Catalog) -> BTreeMap<u64, (u64, u64)> {
        let unit = self.opening_unit.filter(|_| self.reached_summary);
        catalog
            .beginner_missions
            .iter()
            .filter_map(|(&id, mission)| {
                let progress = match mission["beginnerMissionV2Type"].as_str()? {
                    "read_unit_story"
                        if unit.is_some() && mission["conditionValue"].as_u64() == unit =>
                    {
                        1
                    }
                    "any_live_clear" => self.live_clears.saturating_add(self.auto_live_clears),
                    "any_card_level_up" => self.practice_levels,
                    "set_profile_honors_full" => u64::from(self.profile_honors_set),
                    "set_inherit_platform" => u64::from(self.inherit_set),
                    "challenge_live_clear" => self.challenge_clears,
                    "exchange_any_music" => self.shop_purchases,
                    "achieve_all_missions" => self.claimed_beginner.len() as u64,
                    _ => 0,
                };
                (progress > 0).then_some((id, (progress, mission["requirement"].as_u64()?)))
            })
            .collect()
    }

    pub fn mission_resources(&self, resources: &mut Value, catalog: &Catalog) {
        let mut missions = self.beginner_progress(catalog);
        for &id in &self.claimed_beginner {
            let goal = catalog
                .beginner_missions
                .get(&id)
                .and_then(|row| row["requirement"].as_u64())
                .unwrap_or(1);
            missions.insert(id, (goal, goal));
        }
        resources["userBeginnerMissionV2s"] = json!(missions.iter().map(|(id, (progress, goal))| {
            json!({"beginnerMissionV2Id": id, "progress":(*progress).min(*goal), "isNewAchieved": progress >= goal && !self.claimed_beginner.contains(id)})
        }).collect::<Vec<_>>());

        resources["userMissionStatuses"] =
            json!(missions.iter().filter(|(_, (progress, goal))| progress >= goal).map(|(id, _)| {
            let status = if self.claimed_beginner.contains(id) { "received" } else { "achieved" };
            json!({"missionType": "beginner_mission_v2", "missionId": id, "missionStatus": status})
        }).collect::<Vec<_>>());
    }

    pub fn honor_progress(&self, kind: &str) -> u64 {
        match kind {
            "clear_live" => self.live_clears,
            "play_level_clear" => self.highest_clear,
            "play_level_full_combo_clear" => self.highest_full_combo,
            _ => 0,
        }
    }

    pub fn play_missions(&self, output: &mut Value, catalog: &Catalog, claims: &BTreeSet<String>) {
        let mut statuses = output["userMissionStatuses"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        for (kind, missions) in [
            ("honor_mission", &catalog.honor_missions),
            ("weekly_mission_gl", &catalog.weekly_missions),
        ] {
            for (&id, row) in missions {
                let progress = if kind == "honor_mission" {
                    self.honor_progress(row["honorMissionType"].as_str().unwrap_or_default())
                } else if id == 1 && row["weeklyMissionType"] == "card_level_up" {
                    self.practice_levels
                } else {
                    0
                };
                let target = row[if kind == "honor_mission" {
                    "requirement"
                } else {
                    "requirementValue"
                }]
                .as_u64();
                if target.is_some_and(|target| progress >= target)
                    && !statuses
                        .iter()
                        .any(|status| status["missionType"] == kind && status["missionId"] == id)
                {
                    let status = if claims.contains(&format!("{kind}:{id}")) {
                        "received"
                    } else {
                        "achieved"
                    };
                    statuses
                        .push(json!({"missionType":kind,"missionId":id,"missionStatus":status}));
                }
            }
        }
        if !statuses.is_empty() || output.get("userMissionStatuses").is_some() {
            output["userMissionStatuses"] = json!(statuses);
        }
    }

    pub fn panel_resources(&self, resources: &mut Value) {
        resources["userPanelMissionSheets"] = json!(self.panel_sheets.iter().flat_map(|(campaign, sheets)| {
            sheets.iter().map(move |id| json!({"panelMissionCampaignId":campaign,"panelMissionSheetId":id,"isNewAchieved":false}))
        }).collect::<Vec<_>>());
        resources["userPanelMissions"] = json!([]);
        resources["userPanelMissionAchievedElements"] = json!([]);
    }
}

pub fn router() -> Router<Shared> {
    Router::new()
        .route(
            "/api/user/{id}/panel-mission/{campaign}/select-sheets",
            post(select_sheets),
        )
        .route("/api/user/{id}/mission/{kind}", put(claim_missions))
        .route("/api/user/{id}/event-mission", put(claim_event_missions))
        .route("/api/user/{id}/topic/{topic}", put(read_topic))
        .route("/api/user/{id}/offer/", post(read_offers))
        .route("/api/user/{id}/offer", post(read_offers))
        .route(
            "/api/module-maintenance/GACHA",
            get(|| async {
                encrypted(&json!({"moduleMaintenanceType":"gacha","isOngoing":false}))
            }),
        )
        .route(
            "/api/module-maintenance/VIRTUAL_LIVE",
            get(|| async {
                encrypted(&json!({"moduleMaintenanceType":"virtual_live","isOngoing":false}))
            }),
        )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SheetSelection {
    panel_mission_campaign_id: u64,
    panel_mission_sheet_ids: BTreeSet<u64>,
}

async fn select_sheets(
    State(app): State<Shared>,
    Path((id, campaign)): Path<(u64, u64)>,
    headers: HeaderMap,
    request: Request,
) -> Reply {
    let seed = app.seed();
    let input: SheetSelection = account::body(request).await?;
    let _guard = app.players.lock().await;
    let mut player = Player::authenticated(&app, id, &headers)?;
    let catalog = account::catalog(&app).await?;
    let campaign_data = catalog
        .panel_campaigns
        .get(&campaign)
        .ok_or_else(GameError::invalid)?;
    let sheets = input.panel_mission_sheet_ids;
    if input.panel_mission_campaign_id != campaign
        || sheets.is_empty()
        || campaign_data["selectableLimit"]
            .as_u64()
            .is_none_or(|limit| sheets.len() as u64 > limit)
    {
        return Err(GameError::invalid());
    }

    let mut valid = 0;
    for group in rows(&campaign_data["panelMissionSheetGroups"]) {
        let selected = rows(&group["panelMissionSheets"])
            .filter_map(|sheet| sheet["id"].as_u64())
            .filter(|id| sheets.contains(id))
            .count();
        if group["selectableLimit"]
            .as_u64()
            .is_none_or(|limit| selected as u64 > limit)
        {
            return Err(GameError::invalid());
        }
        valid += selected;
    }
    if valid != sheets.len() {
        return Err(GameError::invalid());
    }
    player.onboarding.panel_sheets.insert(campaign, sheets);
    player.save(&app)?;
    let mut delta = player.delta(&seed);
    player.onboarding.panel_resources(&mut delta);
    Ok(encrypted(&json!({"updatedResources":delta})))
}

fn rows(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MissionClaim {
    mission_ids: BTreeSet<u64>,
}

async fn claim_missions(
    State(app): State<Shared>,
    Path((id, kind)): Path<(u64, String)>,
    headers: HeaderMap,
    request: Request,
) -> Reply {
    let seed = app.seed();
    let input: MissionClaim = account::body(request).await?;
    if !matches!(
        kind.as_str(),
        "beginner_mission_v2" | "weekly_mission_gl" | "honor_mission" | "live_mission"
    ) || input.mission_ids.len() > 256
        || input.mission_ids.contains(&0)
    {
        return Err(GameError::invalid());
    }
    let catalog = account::catalog(&app).await?;
    let _guard = app.players.lock().await;
    let mut player = Player::authenticated(&app, id, &headers)?;
    let mut obtained = Vec::new();
    let now = account::now();
    match kind.as_str() {
        "beginner_mission_v2" => {
            let progress = player.onboarding.beginner_progress(&catalog);
            for &id in &input.mission_ids {
                if progress.get(&id).is_some_and(|(value, goal)| value >= goal)
                    && !player.onboarding.claimed_beginner.contains(&id)
                {
                    let rewards =
                        grant_mission(&mut player, &catalog, &catalog.beginner_missions[&id], now)?;
                    if !rewards.is_empty() {
                        player.onboarding.claimed_beginner.insert(id);
                        obtained.extend(rewards);
                    }
                }
            }
        }
        "weekly_mission_gl" => {
            for &id in &input.mission_ids {
                if player.progression.shows.claim_weekly(&catalog, id, now) {
                    let rewards =
                        grant_mission(&mut player, &catalog, &catalog.weekly_missions[&id], now)?;
                    if !rewards.is_empty() {
                        player
                            .seed_state
                            .captured_missions
                            .insert(format!("{kind}:{id}"));
                        obtained.extend(rewards);
                    }
                }
            }
            if obtained.is_empty() {
                obtained = claim_recorded(&seed, &mut player, &catalog, &kind, &input.mission_ids)?;
                if !obtained.is_empty() {
                    player
                        .progression
                        .shows
                        .remember_weekly_claims(&input.mission_ids, now);
                }
            }
        }
        "live_mission" => {
            for &id in &input.mission_ids {
                if player.progression.shows.claim_live(&catalog, id, now)
                    && let Some(mission) = catalog.gameplay.id("liveMissions", id)
                {
                    obtained.extend(grant_mission(&mut player, &catalog, mission, now)?);
                }
            }
        }
        "honor_mission" => {
            obtained = claim_recorded(&seed, &mut player, &catalog, &kind, &input.mission_ids)?;
            for &id in &input.mission_ids {
                let key = format!("{kind}:{id}");
                let Some(mission) = catalog.honor_missions.get(&id) else {
                    continue;
                };
                let progress = player.honor_progress(
                    &catalog,
                    mission["honorMissionType"].as_str().unwrap_or_default(),
                );
                if mission["requirement"]
                    .as_u64()
                    .is_some_and(|target| progress >= target)
                    && !player.seed_state.captured_missions.contains(&key)
                {
                    let rewards = grant_mission(&mut player, &catalog, mission, now)?;
                    if !rewards.is_empty() {
                        player.seed_state.captured_missions.insert(key);
                        obtained.extend(rewards);
                    }
                }
            }
        }
        _ => unreachable!(),
    }
    if !obtained.is_empty() {
        player.save(&app)?;
    }
    let mut delta = player.delta(&seed);
    player.onboarding.mission_resources(&mut delta, &catalog);
    match kind.as_str() {
        "beginner_mission_v2" => {
            delta["userChargedCurrency"] = player.charged_currency();
            delta["userMaterials"] = json!([]);
        }
        "weekly_mission_gl" | "live_mission" => {
            delta["userGamedata"] = player.gamedata();
            delta["userHonorMissions"] = json!([]);
            delta
                .as_object_mut()
                .unwrap()
                .remove("userBeginnerMissionV2s");
        }
        "honor_mission" => {
            delta["userGachaTickets"] = json!([]);
            delta
                .as_object_mut()
                .unwrap()
                .remove("userBeginnerMissionV2s");
        }
        _ => unreachable!(),
    }
    player.seeded_lists(&seed, &mut delta);
    player
        .onboarding
        .play_missions(&mut delta, &catalog, &player.seed_state.captured_missions);
    player
        .progression
        .shows
        .resources(&catalog, &mut delta, now);
    Ok(encrypted(
        &json!({"updatedResources":delta,"obtainedRewards":obtained}),
    ))
}

fn grant_mission(
    player: &mut Player,
    catalog: &Catalog,
    row: &Value,
    at: u64,
) -> account::GameResult<Vec<Value>> {
    let mut rewards = Vec::new();
    for id in rows(&row["rewards"]).filter_map(|row| row["resourceBoxId"].as_u64()) {
        rewards.extend(player.grant_box(catalog, "mission_reward", id, at)?);
    }
    Ok(rewards)
}

fn claim_recorded(
    seed: &crate::seed::Seed,
    player: &mut Player,
    catalog: &Catalog,
    kind: &str,
    ids: &BTreeSet<u64>,
) -> account::GameResult<Vec<Value>> {
    if !player.seed_state.captured_live_completed {
        return Ok(Vec::new());
    }
    let Some(rewards) = seed.mission_rewards(kind, ids).and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    let tokens: Vec<_> = ids.iter().map(|id| format!("{kind}:{id}")).collect();
    if tokens
        .iter()
        .any(|token| player.seed_state.captured_missions.contains(token))
    {
        return Ok(Vec::new());
    }
    for reward in rewards {
        if !player.grant_recorded(reward, catalog, account::now())? {
            return Err(GameError::invalid());
        }
    }
    player.seed_state.captured_missions.extend(tokens);
    Ok(rewards.clone())
}

async fn claim_event_missions(
    State(app): State<Shared>,
    Path(id): Path<u64>,
    headers: HeaderMap,
    request: Request,
) -> Reply {
    let seed = app.seed();
    let input: Value = account::body(request).await?;
    let missions = input["eventMissions"]
        .as_array()
        .filter(|rows| rows.len() <= 256)
        .ok_or_else(GameError::invalid)?;
    let ids = missions
        .iter()
        .map(|row| row["missionId"].as_u64())
        .collect::<Option<BTreeSet<_>>>()
        .ok_or_else(GameError::invalid)?;
    let catalog = account::catalog(&app).await?;
    let _guard = app.players.lock().await;
    let mut player = Player::authenticated(&app, id, &headers)?;
    let now = account::now();
    let mut received = Vec::new();
    for mission in missions {
        let id = mission["missionId"]
            .as_u64()
            .ok_or_else(GameError::invalid)?;
        let category = mission["eventMissionCategory"]
            .as_str()
            .ok_or_else(GameError::invalid)?;
        let date = mission["targetDate"].as_u64().unwrap_or(0);
        if player
            .progression
            .shows
            .claim_event(&catalog, id, category, date, now)
            && let Some(row) = catalog.gameplay.id("eventMissions", id)
        {
            let rewards = grant_mission(&mut player, &catalog, row, now)?;
            if !rewards.is_empty() {
                player
                    .seed_state
                    .captured_missions
                    .insert(format!("event_mission:{id}"));
                received.extend(rewards);
            }
        }
    }
    if received.is_empty() {
        received = claim_recorded(&seed, &mut player, &catalog, "event_mission", &ids)?;
    }
    if !received.is_empty() {
        player.save(&app)?;
    }
    let mut delta = player.delta(&seed);
    delta["userEventMissionStatuses"] = json!([]);
    delta["userMaterials"] = json!([]);
    player.seeded_lists(&seed, &mut delta);
    player
        .progression
        .shows
        .resources(&catalog, &mut delta, now);
    Ok(encrypted(
        &json!({"updatedResources":delta,"obtainedRewards":received}),
    ))
}

async fn read_topic(
    State(app): State<Shared>,
    Path((id, topic)): Path<(u64, u64)>,
    headers: HeaderMap,
) -> Reply {
    let seed = app.seed();
    if topic == 0 {
        return Err(GameError::invalid());
    }
    let _guard = app.players.lock().await;
    let mut player = Player::authenticated(&app, id, &headers)?;
    if seed.has_topic(topic) && player.seed_state.topics_read.insert(topic) {
        player.save(&app)?;
    }
    Ok(encrypted(&json!({"updatedResources":player.delta(&seed)})))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReadOffer {
    offer_id: u64,
    hide_dialog: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReadOffers {
    read_offers: Vec<ReadOffer>,
}

async fn read_offers(
    State(app): State<Shared>,
    Path(id): Path<u64>,
    headers: HeaderMap,
    request: Request,
) -> Reply {
    let seed = app.seed();
    let input: ReadOffers = account::body(request).await?;
    if input.read_offers.len() > 256 {
        return Err(GameError::invalid());
    }
    let _guard = app.players.lock().await;
    let mut player = Player::authenticated(&app, id, &headers)?;
    let mut changed = false;
    for offer in input.read_offers {
        if seed.has_offer(offer.offer_id) {
            changed |= player
                .seed_state
                .offers_read
                .insert(offer.offer_id, offer.hide_dialog)
                != Some(offer.hide_dialog);
        }
    }
    if changed {
        player.save(&app)?;
    }
    Ok(encrypted(
        &json!({"userOffers":seed.offers(id, &player.seed_state.offers_read, !player.seed_state.claimed.is_empty())}),
    ))
}
