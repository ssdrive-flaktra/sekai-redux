use crate::{
    Shared,
    account::{self, Catalog, GameError, GameResult, Player, Reply},
    encrypted,
};
use axum::{
    Router,
    extract::{Path, Query, Request, State},
    http::HeaderMap,
    routing::{post, put},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Progress {
    pub trained: bool,
    pub master_rank: u64,
    pub duplicates: u64,
    pub created_at: Option<u64>,
}

pub fn router() -> Router<Shared> {
    Router::new()
        .route("/api/user/{id}/card/{card}/practice-ticket", post(practice))
        .route("/api/user/{id}/card/{card}", put(train))
        .route(
            "/api/user/{id}/card/{card}/master-lesson",
            post(master_lesson),
        )
}

fn owned_card<'a>(player: &Player, catalog: &'a Catalog, card: u64) -> GameResult<&'a str> {
    if !player.cards.contains(&card) {
        return Err(GameError::conflict("card_not_owned"));
    }
    catalog
        .card_master
        .get(&card)
        .and_then(|row| row["cardRarityType"].as_str())
        .filter(|rarity| catalog.card_rarities.contains_key(*rarity))
        .ok_or_else(GameError::invalid)
}

pub fn advance(
    before: (u64, u64, u64),
    gain: u64,
    levels: Option<&BTreeMap<u64, u64>>,
    cap: u64,
) -> (u64, u64, u64) {
    let Some(levels) = levels else { return before };
    let target = before.2.saturating_add(gain);
    let total = levels
        .get(&cap)
        .map_or(target, |max| target.min(*max))
        .max(before.2);
    let Some((&level, &threshold)) = levels.range(..=cap).rev().find(|(_, exp)| **exp <= total)
    else {
        return before;
    };
    if level < before.0 {
        return before;
    }
    (level, total - threshold, total)
}

pub fn exp_result(before: (u64, u64, u64), after: (u64, u64, u64)) -> Value {
    json!({"beforeLevel":before.0,"beforeExp":before.1,"beforeTotalExp":before.2,
        "afterLevel":after.0,"afterExp":after.1,"afterTotalExp":after.2})
}

pub fn is_trained(player: &Player, card: u64, rarity: &Value) -> bool {
    rarity["trainingMaxLevel"].is_u64()
        && player
            .card_progress
            .get(&card)
            .is_some_and(|progress| progress.trained)
}

pub fn experience(
    player: &Player,
    catalog: &Catalog,
    card: u64,
    cap: Option<u64>,
) -> (u64, u64, u64) {
    let before = player
        .seed_state
        .card_exp
        .get(&card)
        .copied()
        .unwrap_or((1, 0, 0));
    if let Some(cap) = cap
        && let Some(&max) = catalog
            .levels
            .get("card")
            .and_then(|levels| levels.get(&cap))
        && (before.0 > cap || before.2 > max)
    {
        return (cap, 0, max);
    }
    before
}

pub fn rarity(catalog: &Catalog, card: u64) -> &Value {
    catalog
        .card_master
        .get(&card)
        .and_then(|row| catalog.card_rarities.get(row["cardRarityType"].as_str()?))
        .unwrap_or(&Value::Null)
}

pub fn level_cap(rarity: &Value, trained: bool) -> Option<u64> {
    rarity[if trained {
        "trainingMaxLevel"
    } else {
        "maxLevel"
    }]
    .as_u64()
}

pub fn gain_exp(
    player: &mut Player,
    catalog: &Catalog,
    card: u64,
    gain: u64,
) -> GameResult<(Value, Vec<Value>)> {
    let kind = owned_card(player, catalog, card)?;
    let rarity = &catalog.card_rarities[kind];
    let cap = level_cap(rarity, is_trained(player, card, rarity)).ok_or_else(GameError::invalid)?;
    let before = experience(player, catalog, card, Some(cap));
    let after = advance(before, gain, catalog.levels.get("card"), cap);
    player.seed_state.card_exp.insert(card, after);
    let mut unlocked = Vec::new();
    let now = account::now();
    if after.0 > before.0 {
        player.progression.shows.practice(after.0 - before.0, now);
    }
    for &(level, condition) in catalog.card_conditions.get(&card).into_iter().flatten() {
        if level <= after.0 && !player.release_conditions.contains_key(&condition) {
            player.release_conditions.insert(condition, now);
            unlocked.push(json!({"releaseConditionId":condition,"createdAt":now}));
        }
    }
    Ok((exp_result(before, after), unlocked))
}

fn resources(
    player: &Player,
    seed: &crate::seed::Seed,
    catalog: &Catalog,
    inventory: &str,
) -> Value {
    let mut delta = player.delta(seed);
    delta["userCards"] = player.card_rows(catalog, seed);
    delta[inventory] = json!([]);
    player.onboarding.mission_resources(&mut delta, catalog);
    player.seeded_lists(seed, &mut delta);
    player
        .onboarding
        .play_missions(&mut delta, catalog, &player.seed_state.captured_missions);
    player
        .progression
        .shows
        .resources(catalog, &mut delta, account::now());
    delta
}

async fn practice(
    State(app): State<Shared>,
    Path((id, card)): Path<(u64, u64)>,
    headers: HeaderMap,
    request: Request,
) -> Reply {
    let seed = app.seed();
    let input: Value = account::body(request).await?;
    let costs = input["costs"]
        .as_array()
        .filter(|costs| !costs.is_empty() && costs.len() <= 100)
        .ok_or_else(GameError::invalid)?;
    let catalog = account::catalog(&app).await?;
    let _guard = app.players.lock().await;
    let mut player = Player::authenticated(&app, id, &headers)?;
    owned_card(&player, &catalog, card)?;
    let mut gain = 0u64;
    for cost in costs {
        let ticket = cost["resourceId"]
            .as_u64()
            .filter(|_| cost["resourceType"] == "practice_ticket")
            .ok_or_else(GameError::invalid)?;
        let quantity = cost["quantity"]
            .as_u64()
            .filter(|quantity| (1..=100_000).contains(quantity))
            .ok_or_else(GameError::invalid)?;
        let entry = catalog
            .practice_tickets
            .get(&ticket)
            .filter(|entry| {
                entry.get("characterId").is_none()
                    || entry["characterId"] == catalog.card_master[&card]["characterId"]
            })
            .ok_or_else(GameError::invalid)?;
        let exp = entry["exp"]
            .as_u64()
            .and_then(|exp| exp.checked_mul(quantity))
            .ok_or_else(GameError::invalid)?;
        gain = gain.checked_add(exp).ok_or_else(GameError::invalid)?;
        player.spend_item("practice_ticket", ticket, quantity)?;
    }
    let (exp, unlocked) = gain_exp(&mut player, &catalog, card, gain)?;
    if exp["beforeTotalExp"] == exp["afterTotalExp"] {
        return Err(GameError::conflict("card_max_level"));
    }
    let levels = exp["afterLevel"]
        .as_u64()
        .unwrap_or(0)
        .saturating_sub(exp["beforeLevel"].as_u64().unwrap_or(0));
    player.onboarding.practice_levels = player.onboarding.practice_levels.saturating_add(levels);
    let mut delta = resources(&player, &seed, &catalog, "userPracticeTickets");
    if !unlocked.is_empty() {
        delta["userReleaseConditions"] = player.release_rows(&seed, &Value::Null);
        delta["newReleaseConditions"] = json!(unlocked);
    }
    player.save(&app)?;
    Ok(encrypted(
        &json!({"updatedResources":delta,"updateExpResult":exp}),
    ))
}

async fn train(
    State(app): State<Shared>,
    Path((id, card)): Path<(u64, u64)>,
    Query(query): Query<BTreeMap<String, String>>,
    headers: HeaderMap,
    request: Request,
) -> Reply {
    let input: Value = account::body(request).await?;
    if query.get("behavior").map(String::as_str) != Some("special_training")
        || input["specialTrainingStatus"] != "done"
    {
        return Err(GameError::invalid());
    }
    let catalog = account::catalog(&app).await?;
    let _guard = app.players.lock().await;
    let mut player = Player::authenticated(&app, id, &headers)?;
    let kind = owned_card(&player, &catalog, card)?;
    let rarity = &catalog.card_rarities[kind];
    let costs = catalog.card_master[&card]["specialTrainingCosts"]
        .as_array()
        .filter(|rows| !rows.is_empty())
        .ok_or_else(GameError::invalid)?;
    let base_cap = level_cap(rarity, false);
    if !rarity["trainingMaxLevel"].is_u64()
        || is_trained(&player, card, rarity)
        || Some(experience(&player, &catalog, card, base_cap).0) != base_cap
    {
        return Err(GameError::conflict("special_training_unavailable"));
    }
    for row in costs {
        spend_cost(&mut player, &row["cost"])?;
    }
    player.card_progress.entry(card).or_default().trained = true;
    let delta = resources(&player, &app.seed(), &catalog, "userMaterials");
    player.save(&app)?;
    Ok(encrypted(
        &json!({"updatedResources":delta,"obtainedResources":[]}),
    ))
}

fn spend_cost(player: &mut Player, cost: &Value) -> GameResult<()> {
    let kind = cost["resourceType"]
        .as_str()
        .ok_or_else(GameError::invalid)?;
    let id = cost["resourceId"].as_u64().ok_or_else(GameError::invalid)?;
    let count = cost["quantity"]
        .as_u64()
        .filter(|count| *count > 0)
        .ok_or_else(GameError::invalid)?;
    player.spend_item(kind, id, count)?;
    Ok(())
}

async fn master_lesson(
    State(app): State<Shared>,
    Path((id, card)): Path<(u64, u64)>,
    headers: HeaderMap,
    request: Request,
) -> Reply {
    let input: Value = account::body(request).await?;
    let choices = input["masterLessonCostIds"]
        .as_array()
        .filter(|ids| (1..=5).contains(&ids.len()))
        .ok_or_else(GameError::invalid)?;
    let catalog = account::catalog(&app).await?;
    let _guard = app.players.lock().await;
    let mut player = Player::authenticated(&app, id, &headers)?;
    let kind = owned_card(&player, &catalog, card)?;
    let mut rank = player
        .card_progress
        .get(&card)
        .map_or(0, |progress| progress.master_rank);
    let mut rewards = Vec::new();
    for cost in choices {
        rank += 1;
        let cost = cost
            .as_u64()
            .and_then(|cost| catalog.master_lesson_costs.get(&cost))
            .filter(|cost| {
                cost["cardRarityType"] == kind
                    && cost["masterRank"] == rank
                    && (cost.get("characterId").is_none()
                        || cost["characterId"] == catalog.card_master[&card]["characterId"])
            })
            .filter(|_| rank <= 5)
            .ok_or_else(GameError::invalid)?;
        spend_cost(&mut player, cost)?;
        for &box_id in catalog
            .master_lesson_rewards
            .get(&(card, rank))
            .into_iter()
            .flatten()
        {
            rewards.extend(player.grant_box(
                &catalog,
                "master_lesson_reward",
                box_id,
                account::now(),
            )?);
        }
    }
    player.card_progress.entry(card).or_default().master_rank = rank;
    let delta = resources(&player, &app.seed(), &catalog, "userMaterials");
    player.save(&app)?;
    Ok(encrypted(
        &json!({"updatedResources":delta,"obtainedRewards":rewards}),
    ))
}
