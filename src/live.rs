use crate::{
    Shared,
    account::{self, Catalog, GameError, GameResult, Player, Reply},
    encrypted, store,
};
use axum::{
    Router,
    extract::{Path as Route, Query, Request, State},
    http::HeaderMap,
    routing::{get, post, put},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use uuid::Uuid;

#[derive(Clone, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Start {
    music_id: u64,
    music_difficulty_id: u64,
    music_vocal_id: u64,
    deck_id: u64,
    boost_count: u64,
    is_auto: bool,
    music_category_name: String,
}

#[derive(Deserialize, Serialize)]
pub struct Active {
    id: String,
    request: Start,
    difficulty: String,
    notes: u64,
    level: u64,
    thresholds: Option<[u64; 4]>,
    boost: Value,
    deck: Value,
    #[serde(default)]
    multi: Option<MultiContext>,
    #[serde(default = "already_joined")]
    multi_joined: bool,
}

fn already_joined() -> bool {
    true
}

#[derive(Clone, PartialEq, Deserialize, Serialize)]
struct MultiContext {
    room: String,
    members: Vec<u64>,
    lobby: u64,
    private: bool,
}

#[derive(Deserialize, Serialize)]
struct MultiSession {
    context: MultiContext,
    music_id: u64,
}

fn save_multi_session(app: &Shared, active: &Active) -> GameResult<()> {
    if let Some(context) = &active.multi {
        let bytes = serde_json::to_vec(&MultiSession {
            context: context.clone(),
            music_id: active.request.music_id,
        })
        .map_err(anyhow::Error::new)?;
        store::write(
            &app.data()
                .join("multi-lives")
                .join(format!("{}.json", active.id)),
            &bytes,
        )?;
    }
    Ok(())
}

impl Active {
    pub fn music_id(&self) -> u64 {
        self.request.music_id
    }
}

#[derive(Deserialize, Serialize)]
pub struct Receipt {
    pub id: String,
    pub request_hash: String,
    pub response: Value,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicResult {
    music_id: u64,
    music_difficulty_type: String,
    play_type: PlayType,
    play_result: Outcome,
    high_score: u64,
    full_combo_flg: bool,
    full_perfect_flg: bool,
    mvp_count: u64,
    super_star_count: u64,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum PlayType {
    Solo,
}

#[derive(Clone, Copy, Ord, PartialOrd, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    NotClear,
    Clear,
    FullCombo,
    FullPerfect,
}

pub fn record_challenge_result(
    player: &mut Player,
    music: u64,
    difficulty: &str,
    combo: bool,
    perfect: bool,
) {
    let key = format!("{music}/{difficulty}");
    let outcome = if perfect {
        Outcome::FullPerfect
    } else if combo {
        Outcome::FullCombo
    } else {
        Outcome::Clear
    };
    let result = player.results.entry(key).or_insert_with(|| MusicResult {
        music_id: music,
        music_difficulty_type: difficulty.to_owned(),
        play_type: PlayType::Solo,
        play_result: Outcome::NotClear,
        high_score: 0,
        full_combo_flg: false,
        full_perfect_flg: false,
        mvp_count: 0,
        super_star_count: 0,
    });
    result.play_result = result.play_result.max(outcome);
    result.full_combo_flg |= combo;
    result.full_perfect_flg |= perfect;
}

pub fn router() -> Router<Shared> {
    Router::new()
        .route("/api/user/{id}/ingame-cutin", get(coop_cutins))
        .route("/api/multi-live", post(coop_start))
        .route("/api/user/{id}/multi-live/{live}", post(coop_join))
        .route("/api/user/{id}/live", post(start))
        .route("/api/user/{id}/live/{live}", put(finish))
        .route(
            "/api/user/{id}/live-character-archive-voice/live-result",
            post(archive_voice),
        )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CutinQuery {
    user_id2: Option<u64>,
    user_id3: Option<u64>,
    user_id4: Option<u64>,
    user_id5: Option<u64>,
}

async fn coop_cutins(
    State(app): State<Shared>,
    Route(id): Route<u64>,
    Query(query): Query<CutinQuery>,
    headers: HeaderMap,
) -> Reply {
    let seed = app.seed();
    let catalog = account::catalog(&app).await?;
    let _guard = app.players.lock().await;
    let caller = Player::authenticated(&app, id, &headers)?;
    let slots = [
        Some(id),
        query.user_id2,
        query.user_id3,
        query.user_id4,
        query.user_id5,
    ];
    let mut seen = BTreeSet::new();
    let mut leaders = Vec::new();
    for (slot, user) in slots.into_iter().enumerate() {
        let Some(user) = user.filter(|user| *user != 0) else {
            continue;
        };
        if !seen.insert(user) {
            return Err(GameError::invalid());
        }
        let peer;
        let player = if user == id {
            &caller
        } else {
            peer = Player::load(&app, user)
                .map_err(|_| GameError::conflict("multi_player_not_found"))?;
            &peer
        };
        let deck_id = player.gamedata()["deck"].as_u64().unwrap_or(1);
        let card = player
            .deck_data(&seed, deck_id)
            .and_then(|deck| deck["leader"].as_u64())
            .filter(|card| player.cards.contains(card) && catalog.card_unit(*card).is_some())
            .ok_or_else(|| GameError::conflict("incomplete_deck"))?;
        leaders.push((slot, user, card));
    }
    let mut response = json!({"user1Cutins":[],"user2Cutins":[],"user3Cutins":[],"user4Cutins":[],"user5Cutins":[]});
    for &(slot, user, card) in &leaders {
        let mut candidates = Vec::new();
        for &(_, other_user, other_card) in &leaders {
            if user == other_user {
                continue;
            }
            for &cutin in catalog.live_cutin_ids(card, other_card).unwrap_or_default() {
                candidates.push(json!({"userId1":user,"cardId1":card,"userId2":other_user,
                    "cardId2":other_card,"ingameCutinCharacterId":cutin}));
            }
        }
        let mut selected = Vec::new();
        let mut pool = candidates.clone();
        while !candidates.is_empty() && selected.len() < 5 {
            if pool.is_empty() {
                pool.clone_from(&candidates);
            }
            let mut random = [0; 8];
            getrandom::fill(&mut random).map_err(anyhow::Error::new)?;
            let index = (u64::from_le_bytes(random) % pool.len() as u64) as usize;
            let mut row = pool.swap_remove(index);
            row["seq"] = json!(selected.len());
            selected.push(row);
        }
        response[format!("user{}Cutins", slot + 1)] = json!(selected);
    }
    Ok(encrypted(&response))
}

async fn coop_start(State(app): State<Shared>, headers: HeaderMap, request: Request) -> Reply {
    let input: Value = account::body(request).await?;
    let number = |key: &str| input[key].as_u64().ok_or_else(GameError::invalid);
    let id = number("userId")?;
    let room = input["photonRoomName"]
        .as_str()
        .filter(|room| room.len() <= 256 && store::segment(room))
        .ok_or_else(GameError::invalid)?
        .to_owned();
    let mut members = Vec::new();
    for slot in 1..=5 {
        if let Some(user) = input[format!("userId{slot}")]
            .as_u64()
            .filter(|user| *user != 0)
        {
            if members.contains(&user) {
                return Err(GameError::invalid());
            }
            members.push(user);
        }
    }
    if !members.contains(&id) {
        return Err(GameError::invalid());
    }
    let music_id = number("musicId")?;
    let catalog = account::catalog(&app).await?;
    let category = catalog
        .songs
        .get(&music_id)
        .and_then(|song| song["categories"].as_array())
        .and_then(|categories| {
            categories
                .iter()
                .filter_map(Value::as_str)
                .find(|category| *category == "original")
                .or_else(|| categories.first().and_then(Value::as_str))
        })
        .ok_or_else(GameError::invalid)?
        .to_owned();
    let start = Start {
        music_id,
        music_difficulty_id: number("musicDifficultyId")?,
        music_vocal_id: number("musicVocalId")?,
        deck_id: number("deckId")?,
        boost_count: number("boostCount")?,
        is_auto: false,
        music_category_name: category,
    };
    let context = MultiContext {
        room,
        members,
        lobby: number("multiLiveLobbyId")?,
        private: input["privateFlg"]
            .as_bool()
            .ok_or_else(GameError::invalid)?,
    };
    Ok(encrypted(
        &begin(&app, id, &headers, start, Some(context), None).await?,
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MultiJoin {
    photon_room_name: String,
    private_flg: bool,
    multi_live_lobby_id: u64,
    music_id: u64,
    deck_id: u64,
    music_difficulty_id: u64,
    music_vocal_id: u64,
    boost_count: u64,
    music_category_name: String,
}

async fn coop_join(
    State(app): State<Shared>,
    Route((id, live_id)): Route<(u64, String)>,
    headers: HeaderMap,
    request: Request,
) -> Reply {
    let input: MultiJoin = account::body(request).await?;
    if Uuid::parse_str(&live_id).is_err() {
        return Err(GameError::invalid());
    }
    let player = Player::authenticated(&app, id, &headers)?;
    let path = app
        .data()
        .join("multi-lives")
        .join(format!("{live_id}.json"));
    if !path.exists() {
        if let Some(active) = player
            .active
            .as_ref()
            .filter(|active| active.id == live_id && active.multi.is_some())
        {
            save_multi_session(&app, active)?;
        }
    }
    let bytes = std::fs::read(path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            GameError::conflict("multi_live_not_found")
        } else {
            anyhow::Error::new(error).into()
        }
    })?;
    let session: MultiSession = serde_json::from_slice(&bytes).map_err(anyhow::Error::new)?;
    if !session.context.members.contains(&id)
        || session.context.room != input.photon_room_name
        || session.context.private != input.private_flg
        || session.context.lobby != input.multi_live_lobby_id
        || session.music_id != input.music_id
    {
        return Err(GameError::invalid());
    }
    let start = Start {
        music_id: input.music_id,
        deck_id: input.deck_id,
        music_difficulty_id: input.music_difficulty_id,
        music_vocal_id: input.music_vocal_id,
        boost_count: input.boost_count,
        music_category_name: input.music_category_name,
        is_auto: false,
    };
    let response = begin(
        &app,
        id,
        &headers,
        start,
        Some(session.context),
        Some(live_id),
    )
    .await?;
    Ok(encrypted(
        &json!({"updatedResources":response["updatedResources"]}),
    ))
}

fn started(player: &Player, live: &Active, seed: &crate::seed::Seed, catalog: &Catalog) -> Value {
    let resources = player.delta(seed);
    let roster = deck_members(&live.deck);
    let leader = live.deck["leader"].as_u64().unwrap_or_default();
    if let Some((skills, cutins)) =
        seed.live_start(live.request.music_id, live.request.music_vocal_id, &roster)
        && skills
            .as_array()
            .and_then(|rows| rows.last())
            .and_then(|row| row["cardId"].as_u64())
            == Some(leader)
    {
        let cutins: Vec<_> = cutins
            .as_array()
            .into_iter()
            .flatten()
            .filter(|row| {
                match (
                    row["cardId1"].as_u64(),
                    row["cardId2"].as_u64(),
                    row["ingameCutinCharacterId"].as_u64(),
                ) {
                    (Some(first), Some(second), Some(id)) => catalog
                        .live_cutin_ids(first, second)
                        .is_some_and(|ids| ids.contains(&id)),
                    _ => false,
                }
            })
            .collect();
        return json!({"updatedResources":resources,"userLiveId":live.id,"skills":skills,"comboCutins":cutins});
    }
    let skills: Vec<_> = roster
        .into_iter()
        .chain([leader])
        .filter(|id| *id > 0)
        .enumerate()
        .map(|(index, card)| json!({"seq":index+1,"cardId":card}))
        .collect();
    let cutins = catalog.live_cutins(&roster);
    json!({"updatedResources":resources,"userLiveId":live.id,"skills":skills,"comboCutins":cutins})
}

fn deck_members(deck: &Value) -> [u64; 5] {
    ["member1", "member2", "member3", "member4", "member5"]
        .map(|key| deck[key].as_u64().unwrap_or_default())
}

async fn start(
    State(app): State<Shared>,
    Route(id): Route<u64>,
    headers: HeaderMap,
    request: Request,
) -> Reply {
    let input: Start = account::body(request).await?;
    Ok(encrypted(
        &begin(&app, id, &headers, input, None, None).await?,
    ))
}

async fn begin(
    app: &Shared,
    id: u64,
    headers: &HeaderMap,
    input: Start,
    multi: Option<MultiContext>,
    expected_live: Option<String>,
) -> GameResult<Value> {
    let seed = app.seed();
    if !store::segment(&input.music_category_name) || input.boost_count > 10 {
        return Err(GameError::invalid());
    }
    let catalog = account::catalog(&app).await?;
    let _guard = app.players.lock().await;
    let mut player = Player::authenticated(&app, id, &headers)?;
    if let Some(active) = &player.active
        && active.request == input
        && active.multi == multi
        && expected_live.as_ref().is_none_or(|id| id == &active.id)
        && (expected_live.is_none() || active.multi_joined)
    {
        save_multi_session(app, active)?;
        return Ok(start_response(&player, active, &seed, &catalog));
    }
    if let Some(active) = &player.active
        && expected_live.as_ref() == Some(&active.id)
        && active.multi_joined
    {
        return Err(GameError::conflict("multi_live_already_joined"));
    }
    let deck = player
        .deck_data(&seed, input.deck_id)
        .ok_or_else(GameError::invalid)?;
    if !deck_members(&deck)
        .iter()
        .all(|id| *id != 0 && player.cards.contains(id))
    {
        return Err(GameError::conflict("incomplete_deck"));
    }
    let song = catalog
        .songs
        .get(&input.music_id)
        .ok_or_else(GameError::invalid)?;
    if multi.is_none() && !player.music.contains(&input.music_id) {
        return Err(GameError::conflict("music_not_owned"));
    }
    if !song["categories"].as_array().is_some_and(|list| {
        list.iter()
            .any(|category| category == &input.music_category_name)
    }) {
        return Err(GameError::invalid());
    }
    let chart = catalog
        .charts
        .get(&input.music_difficulty_id)
        .filter(|row| row["musicId"].as_u64() == Some(input.music_id))
        .ok_or_else(GameError::invalid)?;
    if catalog
        .vocals
        .get(&input.music_vocal_id)
        .is_none_or(|row| row["musicId"].as_u64() != Some(input.music_id))
    {
        return Err(GameError::invalid());
    }
    let boost = match catalog.boosts.get(&input.boost_count) {
        Some(value) => value.clone(),
        None if input.boost_count == 0 => {
            json!({"id":1,"costBoost":0,"isEventOnly":false,"expRate":1,"rewardRate":1,
            "livePointRate":1,"eventPointRate":1,"bondsExpRate":1})
        }
        _ => return Err(GameError::invalid()),
    };
    let level = chart["playLevel"].as_u64().ok_or_else(GameError::invalid)?;
    let spend_boost = multi.is_none() || expected_live.is_some();
    if spend_boost {
        player.use_boost(input.boost_count, account::now())?;
    }
    let active = Active {
        id: expected_live.unwrap_or_else(|| Uuid::new_v4().to_string()),
        request: input,
        difficulty: chart["musicDifficulty"]
            .as_str()
            .ok_or_else(GameError::invalid)?
            .to_owned(),
        notes: chart["totalNoteCount"]
            .as_u64()
            .filter(|notes| *notes > 0)
            .ok_or_else(GameError::invalid)?,
        level,
        thresholds: catalog.ranks.get(&level).copied(),
        boost,
        deck,
        multi,
        multi_joined: spend_boost,
    };
    save_multi_session(app, &active)?;
    let response = start_response(&player, &active, &seed, &catalog);
    player.active = Some(active);
    if spend_boost {
        player.seed_state.live_start_count = player.seed_state.live_start_count.saturating_add(1);
    }
    player.save(&app)?;
    Ok(response)
}

fn start_response(
    player: &Player,
    active: &Active,
    seed: &crate::seed::Seed,
    catalog: &Catalog,
) -> Value {
    if active.multi.is_some() {
        json!({"updatedResources":player.delta(seed),"liveId":active.id})
    } else {
        started(player, active, seed, catalog)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Finish {
    score: u64,
    perfect_count: u64,
    great_count: u64,
    good_count: u64,
    bad_count: u64,
    miss_count: u64,
    max_combo: u64,
    life: u64,
    tap_count: u64,
    music_category_name: String,
    is_mirrored: bool,
    ingame_cutin_character_archive_voice_group_ids: Option<Vec<u64>>,
}

async fn finish(
    State(app): State<Shared>,
    Route((id, live_id)): Route<(u64, String)>,
    headers: HeaderMap,
    request: Request,
) -> Reply {
    let seed = app.seed();
    let input: Finish = account::body(request).await?;
    let catalog = account::catalog(&app).await?;
    let hash = store::revision(&serde_json::to_vec(&input).map_err(anyhow::Error::new)?);
    let _guard = app.players.lock().await;
    let mut player = Player::authenticated(&app, id, &headers)?;
    if let Some(receipt) = player
        .receipt
        .as_ref()
        .filter(|receipt| receipt.id == live_id)
    {
        if receipt.request_hash != hash {
            return Err(GameError::conflict("live_already_finished"));
        }
        return Ok(encrypted(&receipt.response));
    }
    let Some(live) = player.active.take().filter(|live| live.id == live_id) else {
        return Err(GameError::conflict("live_not_active"));
    };
    if live.multi.is_some() {
        return Err(GameError::conflict("multi_live_requires_coop_completion"));
    }
    if input.music_category_name != live.request.music_category_name {
        return Err(GameError::invalid());
    }
    let judged = [
        input.perfect_count,
        input.great_count,
        input.good_count,
        input.bad_count,
        input.miss_count,
    ];
    if judged.iter().any(|count| *count > live.notes)
        || judged.iter().sum::<u64>() > live.notes
        || input.max_combo > live.notes
        || input.score > i32::MAX as u64
        || (input.life > 0 && judged.iter().sum::<u64>() != live.notes)
    {
        return Err(GameError::invalid());
    }
    let perfect = input.life > 0 && input.perfect_count == live.notes;
    let combo = input.life > 0 && input.perfect_count + input.great_count == live.notes;
    let outcome = if input.life == 0 {
        Outcome::NotClear
    } else if perfect {
        Outcome::FullPerfect
    } else if combo {
        Outcome::FullCombo
    } else {
        Outcome::Clear
    };
    let key = format!("{}/{}", live.request.music_id, live.difficulty);
    let previous_score = player.results.get(&key).map(|result| result.high_score);
    let high_score =
        !live.request.is_auto && previous_score.is_none_or(|score| input.score > score);
    if !live.request.is_auto {
        let result = player
            .results
            .entry(key.clone())
            .or_insert_with(|| MusicResult {
                music_id: live.request.music_id,
                music_difficulty_type: live.difficulty.clone(),
                play_type: PlayType::Solo,
                play_result: Outcome::NotClear,
                high_score: 0,
                full_combo_flg: false,
                full_perfect_flg: false,
                mvp_count: 0,
                super_star_count: 0,
            });
        result.high_score = result.high_score.max(input.score);
        result.play_result = result.play_result.max(outcome);
        result.full_combo_flg |= combo;
        result.full_perfect_flg |= perfect;
    }
    let rank = live
        .thresholds
        .and_then(|thresholds| {
            ["rank_s", "rank_a", "rank_b", "rank_c"]
                .into_iter()
                .zip(thresholds)
                .find(|(_, minimum)| input.score >= *minimum)
        })
        .map(|(rank, _)| rank)
        .unwrap_or("rank_d");
    let recorded = if player.seed_state.captured_live_completed
        || previous_score.is_some()
        || player.seed_state.total_exp > 0
    {
        None
    } else {
        seed.matched_solo(
            &serde_json::to_value(&live.request).map_err(anyhow::Error::new)?,
            &serde_json::to_value(&input).map_err(anyhow::Error::new)?,
            &deck_members(&live.deck),
        )
        .filter(|record| {
            ["leader", "subLeader"]
                .iter()
                .all(|key| record.display["userDeck"][*key] == live.deck[*key])
        })
    };
    if let Some(recorded) = recorded {
        player.apply_recorded_solo(recorded, &catalog)?;
    }
    let reward_rate = live.boost["rewardRate"].as_u64().unwrap_or(1);
    let exp_rate = live.boost["expRate"].as_u64().unwrap_or(1);
    let before = (
        player.seed_state.rank.max(1),
        player.seed_state.exp,
        player.seed_state.total_exp,
    );
    let mut after = before;
    let mut card_exp = Vec::new();
    let mut unlocked = Vec::new();
    let mut score_rewards = Vec::new();
    let mut rank_rewards = Vec::new();
    let mut achievement_rewards = Vec::new();
    let mut achievements = Vec::new();
    let mut bonds_results = Vec::new();
    let show_progress = if input.life > 0 && !live.request.is_auto {
        Some(
            player.progression.shows.record(
                &catalog,
                crate::show_progress::Clear {
                    music: live.request.music_id,
                    difficulty: &live.difficulty,
                    score: input.score,
                    combo: input.max_combo,
                    combo_notes: input.perfect_count + input.great_count,
                    full_combo: combo,
                    good: input.good_count,
                    bad: input.bad_count,
                    miss: input.miss_count,
                    is_challenge: false,
                    life: input.life,
                    deck: &deck_members(&live.deck),
                    boost: live.request.boost_count,
                    event_rate: live.boost["eventPointRate"].as_u64().unwrap_or(1),
                    point_rate: live.boost["livePointRate"]
                        .as_u64()
                        .unwrap_or(1)
                        .saturating_mul(catalog.gameplay.config("obtain_live_point", 1)),
                },
                account::now(),
            ),
        )
    } else {
        None
    };
    if input.life > 0 && live.request.is_auto {
        player.onboarding.auto_live_clears = player.onboarding.auto_live_clears.saturating_add(1);
    }
    if input.life > 0 && !live.request.is_auto {
        player.onboarding.live_clears = player.onboarding.live_clears.saturating_add(1);
        player.onboarding.highest_clear = player.onboarding.highest_clear.max(live.level);
        if combo {
            player.onboarding.highest_full_combo =
                player.onboarding.highest_full_combo.max(live.level);
        }
        if recorded.is_none() {
            after = crate::cards::advance(
                before,
                200u64.saturating_mul(exp_rate),
                catalog.levels.get("user"),
                800,
            );
            (
                player.seed_state.rank,
                player.seed_state.exp,
                player.seed_state.total_exp,
            ) = after;
            let now = account::now();
            for &(level, condition) in &catalog.rank_conditions {
                if level > before.0
                    && level <= after.0
                    && !player.release_conditions.contains_key(&condition)
                {
                    player.release_conditions.insert(condition, now);
                    unlocked.push(json!({"releaseConditionId":condition,"createdAt":now}));
                }
            }
            for rank in before.0 + 1..=after.0 {
                for &id in catalog.rank_rewards.get(&rank).into_iter().flatten() {
                    rank_rewards.extend(player.grant_box(
                        &catalog,
                        "player_rank_reward",
                        id,
                        now,
                    )?);
                }
            }
            let reward = |kind, id, amount: u64| -> Value {
                let mut row =
                    json!({"resourceType":kind,"quantity":amount.saturating_mul(reward_rate)});
                if let Some(id) = id {
                    row["resourceId"] = json!(id);
                }
                row
            };
            let coin = match rank {
                "rank_s" => 200,
                "rank_a" => 180,
                "rank_b" => 160,
                "rank_c" => 150,
                _ => 100,
            };
            for row in [
                reward("coin", None::<u64>, coin),
                reward("practice_ticket", Some(1), 2),
                reward("material", Some(1), 2),
                reward("material", Some(3), 1),
                reward("material", Some(10), 1),
            ] {
                if player.grant_recorded(&row, &catalog, now)? {
                    score_rewards.push(row);
                }
            }
            let rank_order = ["rank_d", "rank_c", "rank_b", "rank_a", "rank_s"];
            let current_rank = rank_order.iter().position(|value| *value == rank);
            let music = live.request.music_id;
            for (&id, achievement) in &catalog.music_achievements {
                let passed = match achievement["musicAchievementType"].as_str() {
                    Some("score_rank") => achievement["musicAchievementTypeValue"]
                        .as_str()
                        .and_then(|value| {
                            rank_order
                                .iter()
                                .position(|rank| rank.eq_ignore_ascii_case(value))
                        })
                        .zip(current_rank)
                        .is_some_and(|(target, current)| current >= target),
                    Some("combo") if achievement["musicDifficultyType"] == live.difficulty => {
                        achievement["musicAchievementTypeValue"]
                            .as_str()
                            .and_then(|s| s.parse::<f64>().ok())
                            .is_some_and(|target| {
                                input.max_combo as f64 / live.notes as f64 >= target
                            })
                    }
                    _ => false,
                };
                if passed
                    && player
                        .music_achievements
                        .entry(music)
                        .or_default()
                        .insert(id)
                {
                    achievements.push(json!({"musicId":music,"musicAchievementId":id}));
                    if let Some(box_id) = achievement["resourceBoxId"].as_u64() {
                        achievement_rewards.extend(player.grant_box(
                            &catalog,
                            "music_achievement",
                            box_id,
                            now,
                        )?);
                    }
                }
            }
            let characters: Vec<_> = ["member1", "member2", "member3", "member4", "member5"]
                .iter()
                .filter_map(|slot| {
                    catalog.card_master.get(&live.deck[*slot].as_u64()?)?["characterId"].as_u64()
                })
                .collect();
            if let Some(leader) = live.deck["leader"]
                .as_u64()
                .and_then(|id| catalog.card_master.get(&id))
                .and_then(|card| card["characterId"].as_u64())
            {
                let count = player
                    .live_usage
                    .entry("leader".into())
                    .or_default()
                    .entry(leader)
                    .or_default();
                *count = count.saturating_add(1);
                let mut pairs = BTreeSet::new();
                for &member in &characters {
                    let count = player
                        .live_usage
                        .entry("member".into())
                        .or_default()
                        .entry(member)
                        .or_default();
                    *count = count.saturating_add(1);
                    if let Some(&group) = catalog
                        .bonds_groups
                        .get(&(leader.min(member), leader.max(member)))
                        && pairs.insert(group)
                    {
                        let cap = player
                            .character_rank(&catalog, leader)
                            .0
                            .min(player.character_rank(&catalog, member).0);
                        let base = if live.deck["subLeader"]
                            .as_u64()
                            .and_then(|card| catalog.card_master.get(&card))
                            .is_some_and(|card| card["characterId"] == member)
                        {
                            100
                        } else {
                            10
                        };
                        let rate = live.boost["bondsExpRate"].as_u64().unwrap_or(1);
                        let before = player
                            .progression
                            .bonds_exp
                            .get(&group)
                            .copied()
                            .unwrap_or((1, 0, 0));
                        let after = crate::cards::advance(
                            before,
                            base * rate,
                            catalog.levels.get("bonds"),
                            cap,
                        );
                        player.bonds.insert(group);
                        player.progression.bonds_exp.insert(group, after);
                        let mut rewards = Vec::new();
                        for row in catalog.gameplay.list("bondsRewards").iter().filter(|row| {
                            row["bondsGroupId"] == group
                                && (before.0 + 1..=after.0)
                                    .contains(&crate::progression::num(row, "rank"))
                        }) {
                            if let Some(id) = row["resourceBoxId"].as_u64() {
                                let reward = player.grant_box(&catalog, "bonds_reward", id, now)?;
                                if !reward.is_empty() {
                                    player
                                        .progression
                                        .bonds_rewards
                                        .insert(crate::progression::num(row, "id"));
                                    rewards.extend(reward);
                                }
                            }
                        }
                        bonds_results.push(json!({"bondsGroupId":group,
                            "expResult":crate::cards::exp_result(before,after),"grantedBondsRewards":rewards}));
                    }
                }
            }
        } else {
            player
                .music_achievements
                .entry(live.request.music_id)
                .or_insert_with(BTreeSet::new)
                .extend(
                    recorded.unwrap().display["userMusicAchievements"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|row| row["musicAchievementId"].as_u64()),
                );
        }
    }
    if recorded.is_none() {
        for (index, name) in ["member1", "member2", "member3", "member4", "member5"]
            .iter()
            .enumerate()
        {
            let Some(card) = live.deck[*name].as_u64().filter(|id| *id > 0) else {
                continue;
            };
            let gain = if input.life > 0 && !live.request.is_auto {
                600u64.saturating_mul(exp_rate)
            } else {
                0
            };
            let (exp, learned) = crate::cards::gain_exp(&mut player, &catalog, card, gain)?;
            unlocked.extend(learned);
            card_exp.push(json!({"index":index+1,"expResult":exp}));
        }
    }
    let mut updated = player.delta(&seed);
    updated["userGamedata"] = player.gamedata();
    updated["userChargedCurrency"] = player.charged_currency();
    updated["userCards"] = player.card_rows(&catalog, &seed);
    player.restore_boost(account::now());
    updated["userBoost"] = player.boost_data();
    updated["userMusicResults"] = if live.request.is_auto {
        json!([])
    } else {
        json!(player.results.values().collect::<Vec<_>>())
    };
    updated["userMusicAchievements"] = json!([]);
    for key in [
        "userPracticeTickets",
        "userMaterials",
        "userReleaseConditions",
        "userCharacterMissionV2s",
        "userBonds",
        "userEventMissionStatuses",
        "userLiveMissions",
        "userEventMissions",
        "userWeeklyMissionGls",
        "userGoldTicketPeriodLivePlays",
        "userHonorMissions",
        "userCharacterLiveUsageCounts",
        "userEvents",
        "userEventItems",
        "newReleaseConditions",
        "userOffers",
    ] {
        updated[key] = json!([]);
    }
    player.onboarding.mission_resources(&mut updated, &catalog);
    player.onboarding.panel_resources(&mut updated);
    updated
        .as_object_mut()
        .unwrap()
        .remove("userPanelMissionSheets");
    updated["userLiveCharacterArchiveVoice"] =
        json!({"characterArchiveVoiceGroupIds":player.archive_voices});
    player.seeded_lists(&seed, &mut updated);
    player
        .onboarding
        .play_missions(&mut updated, &catalog, &player.seed_state.captured_missions);
    if recorded.is_none() {
        updated["userReleaseConditions"] =
            player.release_rows(&seed, &updated["userReleaseConditions"]);
        updated["newReleaseConditions"] = json!(unlocked);
        updated["userMusicAchievements"] = player.achievement_rows();
        player.live_character_rows(&mut updated);
    }
    player
        .progression
        .shows
        .resources(&catalog, &mut updated, account::now());
    if !player.stories.is_empty() {
        player.event_story_resources(&catalog, &seed, &mut updated);
    }
    if recorded.is_none() {
        player.character_statuses(&catalog, &seed, &mut updated);
        updated
            .as_object_mut()
            .unwrap()
            .remove("userCharacterMissionV2Statuses");
    }
    player.honor_resources(&catalog, &mut updated);
    let exp = crate::cards::exp_result(before, after);
    let mut response = json!({"updatedResources":updated,"scoreRank":rank,"score":input.score,"perfectCount":input.perfect_count,
        "greatCount":input.great_count,"goodCount":input.good_count,"badCount":input.bad_count,"missCount":input.miss_count,
        "maxCombo":input.max_combo,"highScoreFlg":high_score,"fullComboFlg":combo,"fullPerfectFlg":perfect,
        "userExpResult":exp,"deckCardExpResults":card_exp,"unitExpResults":[],"userDeck":live.deck,
        "userMusicAchievements":achievements,"scoreRankRewards":score_rewards,"limitedTermScoreRankRewards":[],"playerRankRewards":rank_rewards,
        "musicAchievementRewards":achievement_rewards,"boost":live.boost,"beforeEventPoint":0,"afterEventPoint":0,"beforeEventItemQuantity":0,"afterEventItemQuantity":0,
        "isPreliminaryTournament":false,"bondsUpdateExpResults":bonds_results,"userEventDeviceTransferRestrict":{"isRestrictDeviceTransfer":false},
        "userLivePoint":{"addNormalProgress":0,"addDailyBonusProgress":0,"livePointBonusRemaining":0,"liveMissionPeriodId":0},"isEventMaintenance":false});
    if let Some(progress) = show_progress {
        progress.write(&mut response);
    }
    if let Some(recorded) = recorded {
        let updated = std::mem::take(&mut response["updatedResources"]);
        let deck = std::mem::take(&mut response["userDeck"]);
        response = seed.solo_display(recorded, id);
        response["updatedResources"] = updated;
        response["userDeck"] = deck;
    }
    let summary = crate::dashboard::Show {
        music_id: live.request.music_id,
        difficulty: live.difficulty,
        mode: crate::dashboard::ShowMode::Solo,
        score: input.score,
        score_rank: rank.to_owned(),
        cleared: input.life > 0,
        auto: live.request.is_auto,
        completed_at: account::now(),
    };
    crate::dashboard::remember(&mut player.recent_shows, summary.clone());
    player.receipt = Some(Receipt {
        id: live_id,
        request_hash: hash,
        response: response.clone(),
    });
    player.save(&app)?;
    app.dashboard.finished(id, summary);
    Ok(encrypted(&response))
}

async fn archive_voice(
    State(app): State<Shared>,
    Route(id): Route<u64>,
    headers: HeaderMap,
    request: Request,
) -> Reply {
    let seed = app.seed();
    let input: Value = account::body(request).await?;
    let group = input["liveResultCharacterArchiveVoiceGroupId"]
        .as_u64()
        .ok_or_else(GameError::invalid)?;
    let catalog = account::catalog(&app).await?;
    if catalog.gameplay.voice_character(group).is_none() {
        return Err(GameError::invalid());
    }
    let _guard = app.players.lock().await;
    let mut player = Player::authenticated(&app, id, &headers)?;
    if player
        .receipt
        .as_ref()
        .is_none_or(|receipt| input["userLiveId"].as_str() != Some(receipt.id.as_str()))
    {
        return Err(GameError::conflict("live_not_finished"));
    }
    player.archive_voices.insert(group);
    player.save(&app)?;
    let mut delta = player.delta(&seed);
    delta["userCharacterMissionV2s"] = json!([]);
    delta["userLiveCharacterArchiveVoice"] =
        json!({"characterArchiveVoiceGroupIds":player.archive_voices});
    player.seeded_lists(&seed, &mut delta);
    player.character_statuses(&catalog, &seed, &mut delta);
    delta
        .as_object_mut()
        .unwrap()
        .remove("userCharacterMissionV2Statuses");
    Ok(encrypted(&json!({"updatedResources":delta})))
}
