use crate::{
    Shared,
    account::{self, Catalog, GameError, GameResult, Player, Reply},
    encrypted,
};
use anyhow::Context;
use axum::{
    Router,
    extract::{Path, Query, Request, State},
    http::HeaderMap,
    routing::put,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Progress {
    spins: BTreeMap<u64, BTreeMap<u64, Spin>>,
    ceiling: BTreeMap<u64, u64>,
    points: BTreeMap<u64, f64>,
    receipt: Option<Receipt>,
    completed_requests: BTreeSet<Uuid>,
}

#[derive(Default, Serialize, Deserialize)]
struct Spin {
    count: u64,
    at: u64,
}

#[derive(Serialize, Deserialize)]
struct Receipt {
    id: Uuid,
    gacha: u64,
    behavior: u64,
    paid_first: bool,
    response: Value,
}

fn spin_row(player: u64, gacha: u64, behavior: u64, spin: &Spin) -> Value {
    json!({"userId":player,"gachaId":gacha,"gachaBehaviorId":behavior,"count":spin.count,"lastSpinAt":spin.at})
}

impl Progress {
    pub fn clear_pulls(&mut self) {
        self.spins.clear();
        self.ceiling.clear();
        self.points.clear();
        self.receipt = None;
    }

    pub fn resources(&self, output: &mut Value, player: u64) {
        output["userGachas"] = json!(
            self.spins
                .iter()
                .flat_map(|(gacha, rows)| {
                    rows.iter()
                        .map(move |(behavior, row)| spin_row(player, *gacha, *behavior, row))
                })
                .collect::<Vec<_>>()
        );
        output["userGachaCeilItems"] = json!(
            self.ceiling
                .iter()
                .map(|(id, count)| { json!({"gachaCeilItemId":id,"quantity":count}) })
                .collect::<Vec<_>>()
        );
        output["userGachaBonusPoints"] = json!(self.points.iter().map(|(id, points)| {
            json!({"userId":player,"gachaId":id,"gachaBonusPoint":points,"totalGachaBonusPoint":points})
        }).collect::<Vec<_>>());
    }
}

fn ongoing(banner: &Value, at: u64, registered_at: Option<u64>) -> bool {
    let Some(start) = banner["startAt"].as_u64() else {
        return false;
    };
    let Some(end) = banner["endAt"].as_u64() else {
        return false;
    };
    let eligible = registered_at
        .zip(banner["drawableGachaHour"].as_u64())
        .is_none_or(|(registered, hours)| {
            at < registered.saturating_add(hours.saturating_mul(3_600_000))
        });
    start <= at && at < end && eligible
}

pub fn dashboard_rows(catalog: &Catalog, at: u64, registered_at: Option<u64>) -> Vec<Value> {
    let mut current: Vec<_> = catalog
        .gachas
        .values()
        .filter(|banner| ongoing(banner, at, registered_at))
        .collect();
    current.sort_by_key(|banner| (banner["endAt"].as_u64(), banner["id"].as_u64()));
    current
        .into_iter()
        .map(|banner| {
            let options: Vec<_> = banner["gachaBehaviors"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|item| {
                    Some(json!({"draws":item["spinCount"].as_u64()?,
                "currency":item["costResourceType"],"quantity":item["costResourceQuantity"],
                "requires_pass":item["gachaSpinnableType"]=="colorful_pass"}))
                })
                .collect();
            let featured: Vec<_> = banner["gachaPickups"]
                .as_array()
                .into_iter()
                .flatten()
                .take(6)
                .filter_map(|row| {
                    catalog
                        .card_master
                        .get(&row["cardId"].as_u64()?)
                        .and_then(|card| card["prefix"].as_str())
                })
                .collect();
            json!({"id":banner["id"],"name":banner["name"],"end_at":banner["endAt"],
            "new_account":banner["drawableGachaHour"].is_u64(),"options":options,
            "featured":featured})
        })
        .collect()
}

pub fn router() -> Router<Shared> {
    Router::new().route(
        "/api/user/{id}/gacha/{gacha}/gachaBehaviorId/{behavior}",
        put(roll),
    )
}

fn sample<'a, T>(items: impl Iterator<Item = (&'a T, u64)> + Clone) -> GameResult<&'a T> {
    let total = items
        .clone()
        .try_fold(0u64, |sum, (_, weight)| sum.checked_add(weight))
        .filter(|sum| *sum > 0)
        .ok_or_else(GameError::invalid)?;
    let upper = u64::MAX - u64::MAX % total;
    let mut bytes = [0; 8];
    let mut draw = loop {
        getrandom::fill(&mut bytes)
            .ok()
            .context("generate gacha draw")?;
        let value = u64::from_ne_bytes(bytes);
        if value < upper {
            break value % total;
        }
    };
    for (item, weight) in items {
        if draw < weight {
            return Ok(item);
        }
        draw -= weight;
    }
    Err(GameError::invalid())
}

pub fn rarity_tier(name: &str) -> u8 {
    match name {
        "rarity_1" => 1,
        "rarity_2" => 2,
        "rarity_3" => 3,
        "rarity_4" | "rarity_birthday" => 4,
        _ => 0,
    }
}

fn prize_cards(
    catalog: &Catalog,
    banner: &Value,
    count: u64,
    minimum_rarity: Option<u8>,
) -> GameResult<Vec<u64>> {
    let rarity = |card: &Value| {
        card["cardId"]
            .as_u64()
            .and_then(|id| catalog.card_master.get(&id))
            .and_then(|card| card["cardRarityType"].as_str())
    };
    let rates = banner["gachaCardRarityRates"]
        .as_array()
        .ok_or_else(GameError::invalid)?;
    let cards = banner["gachaDetails"]
        .as_array()
        .ok_or_else(GameError::invalid)?;
    let uses_wishlist = [
        "wishSelectCount",
        "wishFixedSelectCount",
        "wishLimitedSelectCount",
    ]
    .iter()
    .any(|key| banner[*key].as_u64().is_some_and(|count| count > 0));
    let mut pools: BTreeMap<&str, Vec<(&Value, u64)>> = BTreeMap::new();
    for card in cards {
        if uses_wishlist && card["isWish"] == true {
            continue;
        }
        if let Some((kind, weight)) = rarity(card)
            .zip(card["weight"].as_u64())
            .filter(|(_, weight)| *weight > 0)
        {
            pools.entry(kind).or_default().push((card, weight));
        }
    }
    let chances: Vec<_> = rates
        .iter()
        .filter_map(|rate| {
            let kind = rate["cardRarityType"].as_str()?;
            if rate["lotteryType"] != "normal" || !pools.contains_key(kind) {
                return None;
            }
            let weight = (rate["rate"].as_f64()? * 1_000_000.0) as u64;
            Some((kind, weight))
        })
        .collect();
    let mut max_tier = 0;
    let mut prizes = Vec::with_capacity(count as usize);
    for index in 0..count {
        let required = minimum_rarity
            .filter(|minimum| max_tier < *minimum && index + 1 == count)
            .unwrap_or(0);
        let kind = sample(
            chances
                .iter()
                .filter(|(kind, _)| rarity_tier(kind) >= required)
                .map(|(kind, weight)| (kind, *weight)),
        )?;
        let card = sample(pools[kind].iter().map(|(card, weight)| (*card, *weight)))?["cardId"]
            .as_u64()
            .ok_or_else(GameError::invalid)?;
        max_tier = max_tier.max(rarity_tier(kind));
        prizes.push(card);
    }
    Ok(prizes)
}

fn spend(
    player: &mut Player,
    kind: &str,
    id: Option<u64>,
    cost: u64,
    paid_first: bool,
) -> GameResult<Vec<Value>> {
    let mut costs = Vec::new();
    let mut balance = |kind, remaining| {
        costs.push(json!({"resourceType":kind,"resourceLevel":0,"quantity":remaining}))
    };
    match kind {
        "jewel" if cost > 0 => {
            let (free, paid) = (
                &mut player.balances.free_crystals,
                &mut player.balances.paid_crystals,
            );
            if free.saturating_add(*paid) < cost {
                return Err(GameError::conflict("insufficient_jewel"));
            }
            let paid_used = if paid_first {
                cost.min(*paid)
            } else {
                cost.saturating_sub(*free)
            };
            let free_used = cost - paid_used;
            if free_used > 0 {
                *free -= free_used;
                balance("jewel", *free);
            }
            if paid_used > 0 {
                *paid -= paid_used;
                balance("paid_jewel", *paid);
            }
        }
        "jewel" if cost == 0 => {}
        "paid_jewel" => {
            let paid = &mut player.balances.paid_crystals;
            *paid = paid
                .checked_sub(cost)
                .ok_or_else(|| GameError::conflict("insufficient_jewel"))?;
            balance("paid_jewel", *paid);
        }
        "gacha_ticket" if cost > 0 => {
            let id = id.ok_or_else(GameError::invalid)?;
            let quantity = player.spend_item(kind, id, cost)?;
            costs.push(
                json!({"resourceType":kind,"resourceLevel":0,"resourceId":id,"quantity":quantity}),
            );
        }
        _ => return Err(GameError::invalid()),
    }
    Ok(costs)
}

async fn roll(
    State(app): State<Shared>,
    Path((id, gacha, behavior)): Path<(u64, u64, u64)>,
    Query(query): Query<BTreeMap<String, String>>,
    headers: HeaderMap,
    request: Request,
) -> Reply {
    let seed = app.seed();
    let paid_first = match query
        .get("isPriorityUsePaidJewel")
        .map(|v| v.to_ascii_lowercase())
        .as_deref()
    {
        None | Some("false") => false,
        Some("true") => true,
        _ => return Err(GameError::invalid()),
    };
    // EN clients can send an encrypted empty body or MessagePack nil.
    let body = axum::body::to_bytes(request.into_body(), 1024)
        .await
        .map_err(|_| GameError::invalid())?;
    if !crate::codec::decode_optional(body.to_vec()).is_ok_and(|value| value.is_null()) {
        return Err(GameError::invalid());
    }
    let request_id = headers
        .get("x-request-id")
        .and_then(|id| Uuid::parse_str(id.to_str().ok()?).ok());
    let catalog = account::catalog(&app).await?;
    let _guard = app.players.lock().await;
    let mut player = Player::authenticated(&app, id, &headers)?;
    if let Some(receipt) = player
        .gacha
        .receipt
        .as_ref()
        .filter(|r| Some(r.id) == request_id)
    {
        if (receipt.gacha, receipt.behavior, receipt.paid_first) != (gacha, behavior, paid_first) {
            return Err(GameError::invalid());
        }
        return Ok(encrypted(&receipt.response));
    }
    if request_id.is_some_and(|id| player.gacha.completed_requests.contains(&id)) {
        return Err(GameError::conflict("gacha_request_already_processed"));
    }
    let banner = catalog.gachas.get(&gacha).ok_or_else(GameError::invalid)?;
    let option = banner["gachaBehaviors"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["id"].as_u64() == Some(behavior)))
        .filter(|row| row["gachaSpinnableType"] == "any")
        .ok_or_else(GameError::invalid)?;
    let at = account::now();
    if !ongoing(banner, at, Some(player.registered_at())) {
        return Err(GameError::conflict("gacha_unavailable"));
    }
    let old = player
        .gacha
        .spins
        .get(&gacha)
        .and_then(|group| group.get(&behavior));
    let behavior_type = option["gachaBehaviorType"]
        .as_str()
        .ok_or_else(GameError::invalid)?;
    let mut used = old.map_or(0, |row| row.count);
    if behavior_type == "once_a_day"
        && let Some(old) = old
    {
        let day = |timestamp: u64| timestamp.saturating_sub(4 * 3_600_000) / 86_400_000;
        if day(at) != day(old.at) {
            used = 0;
        }
    }
    if option["executeLimit"]
        .as_u64()
        .is_some_and(|limit| used >= limit)
    {
        return Err(GameError::conflict("gacha_limit_reached"));
    }
    let count = option["spinCount"]
        .as_u64()
        .filter(|count| (1..=10).contains(count))
        .ok_or_else(GameError::invalid)?;
    let kind = option["costResourceType"]
        .as_str()
        .ok_or_else(GameError::invalid)?;
    let cost = option["costResourceQuantity"]
        .as_u64()
        .ok_or_else(GameError::invalid)?;
    let costs = spend(
        &mut player,
        kind,
        option["costResourceId"].as_u64(),
        cost,
        paid_first,
    )?;
    let cards = prize_cards(
        &catalog,
        banner,
        count,
        match behavior_type {
            "over_rarity_3_once" => Some(3),
            "over_rarity_4_once" => Some(4),
            _ => None,
        },
    )?;
    let mut prizes = Vec::new();
    for card in cards {
        let new = !player.cards.contains(&card);
        let progress = player.card_progress.entry(card).or_default();
        if new {
            player.cards.push(card);
            progress.created_at = Some(at);
        } else {
            progress.duplicates = progress.duplicates.saturating_add(1);
        }
        prizes.push(
            json!({"card":{"resourceId":card,"resourceType":"card","resourceLevel":1,"quantity":1},
            "newFlg":new,"gachaLotteryType":"normal","costume3d":[],"cardExtra":[]}),
        );
    }
    player.cards.sort_unstable();
    let spin = Spin {
        count: used + 1,
        at,
    };
    let row = spin_row(id, gacha, behavior, &spin);
    player
        .gacha
        .spins
        .entry(gacha)
        .or_default()
        .insert(behavior, spin);
    let mut ceiling = Vec::new();
    if let Some(item) = banner["gachaCeilItemId"].as_u64() {
        *player.gacha.ceiling.entry(item).or_default() += count;
        ceiling.push(json!({"resourceId":item,"resourceType":"gacha_ceil_item","resourceLevel":0,"quantity":count}));
    }
    if banner["gachaBonusId"].is_u64() {
        *player.gacha.points.entry(gacha).or_default() += catalog
            .gacha_bonus_points
            .get(kind)
            .copied()
            .unwrap_or_default()
            * count as f64;
    }
    let extras = option["gachaExtraId"]
        .as_u64()
        .and_then(|extra| catalog.gacha_extras.get(&extra))
        .and_then(|extra| extra["resourceBoxId"].as_u64())
        .map(|id| player.grant_box(&catalog, "gacha_extra", id, at))
        .transpose()?
        .unwrap_or_default();
    let mut updated = player.delta(&seed);
    updated["userChargedCurrency"] = player.charged_currency();
    updated["userCards"] = player.card_rows(&catalog, &seed);
    updated["userCharacterMissionV2s"] = json!([]);
    for (_, field, _) in crate::seed::INVENTORY_FIELDS {
        if kind == "gacha_ticket" && *field == "userGachaTickets" || !extras.is_empty() {
            updated[*field] = json!([]);
        }
    }
    player.seeded_lists(&seed, &mut updated);
    player.character_statuses(&catalog, &seed, &mut updated);
    player.gacha.resources(&mut updated, id);
    let response = json!({"updatedResources":updated,"consumedCosts":costs,"obtainPrizes":prizes,
        "obtainGachaCeilItems":ceiling,"obtainGachaExtras":extras,"userGacha":row,
        "obtainGachaBonusItems":[],"obtainGachaFreebies":[]});
    if let Some(id) = request_id {
        player.gacha.completed_requests.insert(id);
    }
    player.gacha.receipt = request_id.map(|id| Receipt {
        id,
        gacha,
        behavior,
        paid_first,
        response: response.clone(),
    });
    player.save(&app)?;
    Ok(encrypted(&response))
}
