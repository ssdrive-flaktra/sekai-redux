use crate::account::{self, Catalog, GameError, GameResult, Player, Reply};
use crate::progression::{append_row, num, put_rows, rows};
use crate::{Shared, cards, encrypted, live, show_progress, store};
use axum::{
    Router,
    extract::{Path, Request, State},
    http::HeaderMap,
    routing::{post, put},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

const DAY: u64 = 86_400_000;
const RESET_HOUR: u64 = 4 * 3_600_000;

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Progress {
    decks: BTreeMap<u64, Deck>,
    force_released: bool,
    active: Option<Active>,
    receipt: Option<live::Receipt>,
    highs: BTreeMap<u64, u64>,
    stages: BTreeMap<u64, BTreeMap<u64, Value>>,
    high_rewards: BTreeMap<u64, Value>,
    play_day: Option<PlayDay>,
}

impl Progress {
    pub fn active_music(&self) -> Option<u64> {
        self.active
            .as_ref()
            .filter(|live| live.ended.is_none())
            .map(|live| live.start.music_id)
    }

    pub fn resources(&self, output: &mut Value) {
        if !self.decks.is_empty() {
            put_rows(
                output,
                "userChallengeLiveSoloDecks",
                self.decks.values().map(Deck::wire),
            );
        }
        if let Some(active) = &self.active {
            output["userChallengeLivePlayStatuses"] = json!([active.wire()]);
        }
        if !self.highs.is_empty() {
            put_rows(
                output,
                "userChallengeLiveSoloResults",
                self.highs.iter().map(|(id, score)| {
                    json!({
                        "characterId":id,"highScore":score
                    })
                }),
            );
        }
        if !self.stages.is_empty() {
            put_rows(
                output,
                "userChallengeLiveSoloStages",
                self.stages.values().flat_map(BTreeMap::values).cloned(),
            );
        }
        if !self.high_rewards.is_empty() {
            put_rows(
                output,
                "userChallengeLiveSoloHighScoreRewards",
                self.high_rewards.values().cloned(),
            );
        }
        if let Some(day) = &self.play_day
            && account::now() < day.reset_at
        {
            output["userChallengeLivePlayDay"] = day.wire();
        }
    }

    fn delta(&self, output: &mut Value) {
        for name in [
            "userChallengeLiveSoloDecks",
            "userChallengeLivePlayStatuses",
            "userChallengeLiveSoloResults",
            "userChallengeLiveSoloStages",
            "userChallengeLiveSoloHighScoreRewards",
        ] {
            output[name] = json!([]);
        }
        self.resources(output);
    }

    pub fn behavior(&self, id: u64, output: &mut Value) {
        if self.force_released
            && !rows(&output["userOneTimeBehaviors"])
                .any(|row| row["oneTimeBehaviorType"] == "challenge_live_character_force_release")
        {
            append_row(
                output,
                "userOneTimeBehaviors",
                json!({"userId":id,
                "oneTimeBehaviorType":"challenge_live_character_force_release"}),
            );
        }
    }
}

#[derive(Clone, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct Deck {
    character_id: u64,
    leader: u64,
    support1: Option<u64>,
    support2: Option<u64>,
    support3: Option<u64>,
    support4: Option<u64>,
}

impl Deck {
    fn members(&self) -> impl Iterator<Item = u64> {
        [
            Some(self.leader),
            self.support1,
            self.support2,
            self.support3,
            self.support4,
        ]
        .into_iter()
        .flatten()
    }

    fn wire(&self) -> Value {
        let mut out = json!({"characterId":self.character_id, "leader":self.leader});
        for (key, value) in [
            ("support1", self.support1),
            ("support2", self.support2),
            ("support3", self.support3),
            ("support4", self.support4),
        ] {
            if let Some(card) = value {
                out[key] = json!(card);
            }
        }
        out
    }

    fn validate(&self, catalog: &Catalog, player: &Player) -> GameResult<()> {
        let mut seen = BTreeSet::new();
        if catalog
            .gameplay
            .id("challengeLiveCharacters", self.character_id)
            .is_none()
            || !self.members().all(|card| {
                player.cards.contains(&card)
                    && seen.insert(card)
                    && catalog
                        .card_master
                        .get(&card)
                        .is_some_and(|row| row["characterId"] == self.character_id)
            })
        {
            return Err(GameError::invalid());
        }
        Ok(())
    }
}

#[derive(Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct Start {
    #[serde(flatten)]
    deck: Deck,
    music_id: u64,
    music_difficulty_id: u64,
    music_vocal_id: u64,
    music_category_name: String,
    is_auto: bool,
}

#[derive(Deserialize, Serialize)]
struct Active {
    id: String,
    start: Start,
    started: u64,
    notes: u64,
    difficulty: String,
    level: u64,
    ended: Option<u64>,
    cleared: bool,
}

impl Active {
    fn wire(&self) -> Value {
        let mut out = json!({"userChallengeLiveId":self.id,"musicId":self.start.music_id,
            "musicDifficultyId":self.start.music_difficulty_id,"musicVocalId":self.start.music_vocal_id,
            "characterId":self.start.deck.character_id,
            "liveStatus":if self.ended.is_none() {"start"} else if self.cleared {"cleared"} else {"failed"},
            "playCount":u64::from(self.ended.is_some()),"isAuto":self.start.is_auto,"playStartAt":self.started});
        if let Some(ended) = self.ended {
            out["playEndAt"] = json!(ended);
        }
        out
    }
}

#[derive(Deserialize, Serialize)]
struct PlayDay {
    days: u64,
    reset_at: u64,
    last_play_at: u64,
}

impl PlayDay {
    fn wire(&self) -> Value {
        json!({"playDays":self.days,"challengeLivePlayDayRewardStatus":"received",
            "playDaysResetAt":self.reset_at,"lastPlayStartAt":self.last_play_at})
    }
}

pub fn router() -> Router<Shared> {
    Router::new()
        .route(
            "/api/user/{id}/challenge-live-solo-deck/{character}",
            put(save_deck),
        )
        .route(
            "/api/user/{id}/challenge-live-character/{character}",
            post(release_character),
        )
        .route("/api/user/{id}/challenge-live/solo", post(start))
        .route("/api/user/{id}/challenge-live/solo/{live}", put(finish))
}

async fn save_deck(
    State(app): State<Shared>,
    Path((id, character)): Path<(u64, u64)>,
    headers: HeaderMap,
    request: Request,
) -> Reply {
    let input: Deck = account::body(request).await?;
    if input.character_id != character {
        return Err(GameError::invalid());
    }
    let catalog = account::catalog(&app).await?;
    let seed = app.seed();
    let _guard = app.players.lock().await;
    let mut player = Player::authenticated(&app, id, &headers)?;
    input.validate(&catalog, &player)?;
    let deck = input.wire();
    player.challenge.decks.insert(character, input);
    let mut delta = player.delta(&seed);
    player.challenge.delta(&mut delta);
    player.save(&app)?;
    Ok(encrypted(
        &json!({"userChallengeLiveSoloDeck":deck,"updatedResources":delta}),
    ))
}

async fn release_character(
    State(app): State<Shared>,
    Path((id, character)): Path<(u64, u64)>,
    headers: HeaderMap,
) -> Reply {
    let catalog = account::catalog(&app).await?;
    let seed = app.seed();
    let unlock = catalog
        .gameplay
        .id("challengeLiveCharacters", character)
        .and_then(|row| row["orReleaseConditionId"].as_u64())
        .ok_or_else(GameError::invalid)?;
    let _guard = app.players.lock().await;
    let mut player = Player::authenticated(&app, id, &headers)?;
    if !player.challenge.force_released {
        player.release_conditions.insert(unlock, account::now());
        player.challenge.force_released = true;
        player.save(&app)?;
    } else if !player.release_conditions.contains_key(&unlock) {
        return Err(GameError::conflict(
            "challenge_character_force_release_used",
        ));
    }
    let mut delta = player.delta(&seed);
    delta["userReleaseConditions"] = player.release_rows(&seed, &Value::Null);
    if let Some(value) =
        seed.bootstrap
            .suite_field("userOneTimeBehaviors", id, player.registered_at())
    {
        delta["userOneTimeBehaviors"] = value;
    }
    player.challenge.behavior(id, &mut delta);
    Ok(encrypted(&json!({"updatedResources":delta})))
}

fn start_response(player: &Player, active: &Active, seed: &crate::seed::Seed) -> Value {
    let mut delta = player.delta(seed);
    delta["userChallengeLivePlayStatuses"] = json!([active.wire()]);
    let deck = &active.start.deck;
    let skills: Vec<_> = deck
        .members()
        .chain(std::iter::once(deck.leader))
        .enumerate()
        .map(|(index, card)| json!({"seq":index+1,"cardId":card}))
        .collect();
    json!({"updatedResources":delta,"userChallengeLiveId":active.id,"skills":skills})
}

async fn start(
    State(app): State<Shared>,
    Path(id): Path<u64>,
    headers: HeaderMap,
    request: Request,
) -> Reply {
    let input: Start = account::body(request).await?;
    let catalog = account::catalog(&app).await?;
    let seed = app.seed();
    let _guard = app.players.lock().await;
    let mut player = Player::authenticated(&app, id, &headers)?;
    if let Some(active) = player
        .challenge
        .active
        .as_ref()
        .filter(|active| active.ended.is_none() && active.start == input)
    {
        return Ok(encrypted(&start_response(&player, active, &seed)));
    }
    input.deck.validate(&catalog, &player)?;
    let now = account::now();
    let day = |at: u64| at.saturating_sub(RESET_HOUR) / DAY;
    if player
        .challenge
        .play_day
        .as_ref()
        .is_some_and(|last| day(last.last_play_at) == day(now))
    {
        return Err(GameError::conflict("challenge_live_already_played"));
    }
    let character = catalog
        .gameplay
        .id("challengeLiveCharacters", input.deck.character_id)
        .ok_or_else(GameError::invalid)?;
    if !["releaseConditionId", "orReleaseConditionId"]
        .into_iter()
        .any(|key| {
            let id = num(character, key);
            player.release_conditions.contains_key(&id)
                || rows(&player.release_rows(&seed, &Value::Null))
                    .any(|row| row["releaseConditionId"] == id)
        })
    {
        return Err(GameError::conflict("challenge_character_locked"));
    }
    let song = catalog
        .songs
        .get(&input.music_id)
        .ok_or_else(GameError::invalid)?;
    let chart = catalog
        .charts
        .get(&input.music_difficulty_id)
        .filter(|row| row["musicId"] == input.music_id)
        .ok_or_else(GameError::invalid)?;
    if !player.music.contains(&input.music_id)
        || !rows(&song["categories"]).any(|category| category == &input.music_category_name)
        || catalog
            .vocals
            .get(&input.music_vocal_id)
            .is_none_or(|vocal| vocal["musicId"] != input.music_id)
    {
        return Err(GameError::invalid());
    }
    let active = Active {
        id: Uuid::new_v4().to_string(),
        start: input,
        started: now,
        notes: chart["totalNoteCount"]
            .as_u64()
            .filter(|count| *count > 0)
            .ok_or_else(GameError::invalid)?,
        difficulty: chart["musicDifficulty"]
            .as_str()
            .ok_or_else(GameError::invalid)?
            .to_owned(),
        level: num(chart, "playLevel"),
        ended: None,
        cleared: false,
    };
    let response = start_response(&player, &active, &seed);
    player.challenge.active = Some(active);
    player.save(&app)?;
    Ok(encrypted(&response))
}

#[derive(Deserialize, Serialize)]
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
    continue_count: u64,
    music_category_name: String,
    is_mirrored: bool,
}

async fn finish(
    State(app): State<Shared>,
    Path((id, live_id)): Path<(u64, String)>,
    headers: HeaderMap,
    request: Request,
) -> Reply {
    let input: Finish = account::body(request).await?;
    let hash = store::revision(&serde_json::to_vec(&input).map_err(anyhow::Error::new)?);
    let catalog = account::catalog(&app).await?;
    let seed = app.seed();
    let _guard = app.players.lock().await;
    let mut player = Player::authenticated(&app, id, &headers)?;
    if let Some(receipt) = player
        .challenge
        .receipt
        .as_ref()
        .filter(|receipt| receipt.id == live_id)
    {
        if receipt.request_hash != hash {
            return Err(GameError::conflict("live_already_finished"));
        }
        return Ok(encrypted(&receipt.response));
    }
    let mut active = player
        .challenge
        .active
        .take()
        .filter(|active| active.id == live_id && active.ended.is_none())
        .ok_or_else(|| GameError::conflict("live_not_active"))?;
    let counts = [
        input.perfect_count,
        input.great_count,
        input.good_count,
        input.bad_count,
        input.miss_count,
    ];
    active.cleared = input.life > 0;
    if input.music_category_name != active.start.music_category_name
        || input.score > i32::MAX as u64
        || input.max_combo > active.notes
        || counts.iter().any(|count| *count > active.notes)
        || counts.iter().sum::<u64>() > active.notes
        || active.cleared && counts.iter().sum::<u64>() != active.notes
    {
        return Err(GameError::invalid());
    }
    let rank_row = catalog
        .gameplay
        .list("playLevelScores")
        .iter()
        .find(|row| row["playLevel"] == active.level && row["liveType"] == "challenge_live");
    let rank = if let Some(row) = rank_row {
        [
            ("s", "rank_s"),
            ("a", "rank_a"),
            ("b", "rank_b"),
            ("c", "rank_c"),
        ]
        .into_iter()
        .find(|(key, _)| input.score >= num(row, key))
        .map_or("rank_d", |(_, rank)| rank)
    } else {
        "rank_d"
    };
    let now = account::now();
    active.ended = Some(now);
    let character = active.start.deck.character_id;
    let members: Vec<_> = active.start.deck.members().collect();
    let grant = active.cleared && !active.start.is_auto;
    let full_combo = grant && input.perfect_count + input.great_count == active.notes;
    let full_perfect = grant && input.perfect_count == active.notes;
    let before_score = player
        .challenge
        .highs
        .get(&character)
        .copied()
        .unwrap_or_default();
    let after_score = if grant {
        before_score.max(input.score)
    } else {
        before_score
    };
    let high_score = after_score > before_score;
    let mut high_rewards = Vec::new();
    if high_score {
        player.challenge.highs.insert(character, after_score);
        for row in catalog
            .gameplay
            .list("challengeLiveHighScoreRewards")
            .iter()
            .filter(|row| {
                row["characterId"] == character
                    && (before_score + 1..=after_score).contains(&num(row, "highScore"))
            })
        {
            let rewards = player.grant_box(
                &catalog,
                "challenge_live_high_score",
                num(row, "resourceBoxId"),
                now,
            )?;
            high_rewards.extend(rewards);
            player.challenge.high_rewards.insert(
                num(row, "id"),
                json!({
                    "characterId":character,"challengeLiveHighScoreRewardId":row["id"]
                }),
            );
        }
    }
    let (exp, rank_rewards, mut unlocked) =
        show_progress::player_exp(&mut player, &catalog, if grant { 4000 } else { 0 }, now)?;
    let mut card_exp = Vec::new();
    for (index, &card) in members.iter().enumerate() {
        let (exp, release_conditions) =
            cards::gain_exp(&mut player, &catalog, card, if grant { 12000 } else { 0 })?;
        card_exp.push(json!({"index":index+1,"expResult":exp}));
        unlocked.extend(release_conditions);
    }
    let score_rewards = if grant {
        show_rewards(&mut player, &catalog, rank, now)?
    } else {
        Vec::new()
    };
    let add_point = if grant {
        catalog.gameplay.config("challenge_base_point", 200)
            + input.score
                / catalog
                    .gameplay
                    .config("challenge_point_calc_value", 8000)
                    .max(1)
    } else {
        0
    };
    let stage = stage_progress(&mut player, &catalog, character, add_point, now)?;
    let mut play_day_rewards = Vec::new();
    let show = if grant {
        player.onboarding.challenge_clears += 1;
        live::record_challenge_result(
            &mut player,
            active.start.music_id,
            &active.difficulty,
            full_combo,
            full_perfect,
        );
        player.onboarding.live_clears += 1;
        player.onboarding.highest_clear = player.onboarding.highest_clear.max(active.level);
        if full_combo {
            player.onboarding.highest_full_combo =
                player.onboarding.highest_full_combo.max(active.level);
        }
        let start_week = show_progress::week(active.started);
        let days = player
            .challenge
            .play_day
            .as_ref()
            .filter(|p| p.reset_at > active.started)
            .map_or(1, |p| p.days + 1);
        if let Some(period) =
            catalog
                .gameplay
                .active("challengeLivePlayDayRewardPeriods", "endAt", now)
        {
            for row in
                rows(&period["challengeLivePlayDayRewards"]).filter(|row| row["playDays"] == days)
            {
                play_day_rewards.extend(player.grant_box(
                    &catalog,
                    "challenge_live_play_day_reward",
                    num(row, "resourceBoxId"),
                    now,
                )?);
            }
        }
        player.challenge.play_day = Some(PlayDay {
            days,
            reset_at: start_week + 7 * DAY,
            last_play_at: active.started,
        });
        Some(
            player.progression.shows.record(
                &catalog,
                show_progress::Clear {
                    music: active.start.music_id,
                    difficulty: &active.difficulty,
                    score: input.score,
                    combo: input.max_combo,
                    combo_notes: input.perfect_count + input.great_count,
                    full_combo,
                    good: input.good_count,
                    bad: input.bad_count,
                    miss: input.miss_count,
                    is_challenge: true,
                    life: input.life,
                    deck: &members,
                    boost: 0,
                    event_rate: catalog
                        .gameplay
                        .config("challenge_live_event_point_rate", 120),
                    point_rate: catalog
                        .gameplay
                        .config("obtain_live_point_for_challenge_live", 30),
                },
                now,
            ),
        )
    } else {
        None
    };
    let mut delta = player.delta(&seed);
    delta["userGamedata"] = player.gamedata();
    delta["userChargedCurrency"] = player.charged_currency();
    player.restore_boost(now);
    delta["userBoost"] = player.boost_data();
    delta["userCards"] = player.card_rows(&catalog, &seed);
    delta["userMusicResults"] = json!(player.results.values().collect::<Vec<_>>());
    delta["userMaterials"] = json!([]);
    delta["userPracticeTickets"] = json!([]);
    delta["userReleaseConditions"] = player.release_rows(&seed, &Value::Null);
    delta["newReleaseConditions"] = json!(unlocked);
    player.onboarding.mission_resources(&mut delta, &catalog);
    player.seeded_lists(&seed, &mut delta);
    let summary = crate::dashboard::Show {
        music_id: active.start.music_id,
        difficulty: active.difficulty.clone(),
        mode: crate::dashboard::ShowMode::Challenge,
        score: input.score,
        score_rank: rank.to_owned(),
        cleared: active.cleared,
        auto: active.start.is_auto,
        completed_at: now,
    };
    crate::dashboard::remember(&mut player.recent_shows, summary.clone());
    player.challenge.active = Some(active);
    player.progression_resources(&catalog, &seed, &mut delta);
    player.character_ranks(&catalog, &mut delta);
    player.honor_resources(&catalog, &mut delta);
    player.character_statuses(&catalog, &seed, &mut delta);
    delta
        .as_object_mut()
        .unwrap()
        .remove("userCharacterMissionV2Statuses");
    player.challenge.delta(&mut delta);
    let mut response = json!({"updatedResources":delta,"scoreRank":rank,"highScoreFlg":high_score,
        "fullComboFlg":full_combo,"fullPerfectFlg":full_perfect,"userExpResult":exp,"deckCardExpResults":card_exp,
        "unitExpResults":[],"scoreRankRewards":score_rewards,"limitedTermScoreRankRewards":[],"playerRankRewards":rank_rewards,
        "userChallengeLiveStageResult":stage,"userChallengeLiveHighScoreResult":{"beforeHighScore":before_score,"afterHighScore":after_score,"rewards":high_rewards},
        "musicAchievementRewards":[],"beforeEventPoint":0,"afterEventPoint":0,"beforeEventItemQuantity":0,"afterEventItemQuantity":0,
        "isActiveColorfulPass":false,"isActiveSubscription":false,
        "challengeLivePlayDayRewardStatus":if grant {"received"} else {"none"},
        "challengeLivePlayDays":player.challenge.play_day.as_ref().map_or(0, |day| day.days),
        "challengeLivePlayDayRewards":play_day_rewards,"userEventDeviceTransferRestrict":{"isRestrictDeviceTransfer":false},
        "userLivePoint":{"addNormalProgress":0,"addDailyBonusProgress":0,"livePointBonusRemaining":3,"liveMissionPeriodId":0},
        "isEventMaintenance":false});
    if let Some(show) = show {
        show.write(&mut response);
    }
    player.challenge.receipt = Some(live::Receipt {
        id: live_id,
        request_hash: hash,
        response: response.clone(),
    });
    player.save(&app)?;
    app.dashboard.finished(id, summary);
    Ok(encrypted(&response))
}

fn stage_progress(
    player: &mut Player,
    catalog: &Catalog,
    character: u64,
    add: u64,
    now: u64,
) -> GameResult<Value> {
    let (before_rank, before_point) = player
        .challenge
        .stages
        .get(&character)
        .and_then(|stages| stages.last_key_value())
        .map_or((1, 0), |(&rank, row)| (rank, num(row, "point")));
    let mut rank = before_rank;
    let already_at_cap = player
        .challenge
        .stages
        .get(&character)
        .and_then(|stages| stages.get(&rank))
        .is_some_and(|stage| stage["challengeLiveStageStatus"] == "complete");
    let mut point = if already_at_cap {
        before_point
    } else {
        before_point.saturating_add(add)
    };
    let mut exp = 0;
    let mut rewards = Vec::new();
    while !already_at_cap
        && let Some(stage) = catalog
            .gameplay
            .list("challengeLiveStages")
            .iter()
            .find(|row| row["characterId"] == character && row["rank"] == rank)
    {
        let goal = num(stage, "nextStageChallengePoint");
        let done = goal > 0 && point >= goal;
        player.challenge.stages.entry(character).or_default().insert(rank, json!({
            "challengeLiveStageType":"normal","characterId":character,"challengeLiveStageId":stage["id"],"rank":rank,
            "challengeLiveStageStatus":if done {"complete"} else {"in_progress"},"point":if done {goal} else {point}
        }));
        if !done {
            break;
        }
        rewards.extend(player.grant_box(
            catalog,
            "challenge_live_stage",
            num(stage, "completeStageResourceBoxId"),
            now,
        )?);
        exp += num(stage, "completeStageCharacterExp");
        point -= goal;
        let has_next = catalog
            .gameplay
            .list("challengeLiveStages")
            .iter()
            .any(|row| row["characterId"] == character && row["rank"] == rank + 1);
        if !has_next {
            point = goal;
            break;
        }
        rank += 1;
    }
    let (character_exp, character_rewards) =
        player.gain_character_exp(catalog, character, exp, now)?;
    Ok(
        json!({"addPoint":add,"beforeRank":before_rank,"afterRank":rank,"beforePoint":before_point,
        "afterPoint":point,"challengeStageRewards":rewards,"characterExpResult":character_exp,
        "characterRankUpRewards":character_rewards}),
    )
}

fn show_rewards(
    player: &mut Player,
    catalog: &Catalog,
    rank: &str,
    now: u64,
) -> GameResult<Vec<Value>> {
    let coin_box = match rank {
        "rank_s" => 5,
        "rank_a" => 4,
        "rank_b" => 3,
        "rank_c" => 2,
        _ => 1,
    };
    let mut rewards = Vec::new();
    for id in [coin_box, 6, 16, 9, 43, 38, 39, 37, 40] {
        rewards.extend(player.grant_box(
            catalog,
            "challenge_live_score_rank_reward_detail",
            id,
            now,
        )?);
    }
    Ok(rewards)
}
