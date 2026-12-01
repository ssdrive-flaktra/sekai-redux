use crate::account::{Catalog, GameResult, Player};
use crate::progression::{num, put_rows};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const DAY: u64 = 86_400_000;
const WEEK: u64 = 7 * DAY;
const MONDAY_RESET_OFFSET: u64 = 4 * DAY + 4 * 3_600_000;

pub fn day(at: u64) -> u64 {
    at / DAY * DAY
}

pub fn week(at: u64) -> u64 {
    at.saturating_sub(MONDAY_RESET_OFFSET) / WEEK * WEEK + MONDAY_RESET_OFFSET
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Stats {
    clears: u64,
    high_difficulty: u64,
    combo: u64,
    full_combo: u64,
    few_good: u64,
    boost: u64,
    unit_clears: BTreeMap<String, u64>,
    character_clears: BTreeMap<u64, u64>,
}

impl Stats {
    fn record(
        &mut self,
        show: &Clear<'_>,
        units: Option<&BTreeSet<String>>,
        characters: &BTreeSet<u64>,
    ) {
        self.clears += 1;
        self.combo += show.combo_notes;
        self.full_combo += u64::from(show.full_combo);
        self.few_good += u64::from(show.good + show.bad + show.miss < 8);
        self.boost += show.boost;
        if matches!(show.difficulty, "expert" | "master" | "append") {
            self.high_difficulty += 1;
        }
        for unit in units.into_iter().flatten() {
            *self.unit_clears.entry(unit.clone()).or_default() += 1;
        }
        for &id in characters {
            *self.character_clears.entry(id).or_default() += 1;
        }
    }
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct EventProgress {
    points: u64,
    tokens: u64,
    all: Stats,
    daily: BTreeMap<u64, Stats>,
    claims: BTreeMap<u64, BTreeSet<u64>>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Weekly {
    start: u64,
    stats: Stats,
    practice_levels: u64,
    claims: BTreeSet<u64>,
    updated: u64,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Progress {
    events: BTreeMap<u64, EventProgress>,
    live_points: BTreeMap<u64, u64>,
    live_claims: BTreeSet<u64>,
    weekly: Weekly,
    max_combo: u64,
    max_life: u64,
    gold_ticket_counts: BTreeMap<u64, u64>,
}

pub struct Clear<'a> {
    pub music: u64,
    pub difficulty: &'a str,
    pub score: u64,
    pub combo: u64,
    pub combo_notes: u64,
    pub full_combo: bool,
    pub good: u64,
    pub bad: u64,
    pub miss: u64,
    pub is_challenge: bool,
    pub life: u64,
    pub deck: &'a [u64],
    pub boost: u64,
    pub event_rate: u64,
    pub point_rate: u64,
}

pub struct Result {
    points: (u64, u64),
    items: (u64, u64),
    live_period: u64,
    live_points: u64,
}

impl Result {
    pub fn write(self, output: &mut Value) {
        output["beforeEventPoint"] = json!(self.points.0);
        output["afterEventPoint"] = json!(self.points.1);
        output["beforeEventItemQuantity"] = json!(self.items.0);
        output["afterEventItemQuantity"] = json!(self.items.1);
        output["userLivePoint"] = json!({"addNormalProgress":self.live_points,"addDailyBonusProgress":0,
            "livePointBonusRemaining":3,"liveMissionPeriodId":self.live_period});
    }
}

impl Progress {
    fn weekly_mut(&mut self, at: u64) -> &mut Weekly {
        let start = week(at);
        if self.weekly.start != start {
            self.weekly = Weekly {
                start,
                ..Weekly::default()
            };
        }
        self.weekly.updated = at;
        &mut self.weekly
    }

    pub fn practice(&mut self, amount: u64, at: u64) {
        self.weekly_mut(at).practice_levels += amount;
    }

    pub fn record(&mut self, catalog: &Catalog, show: Clear<'_>, at: u64) -> Result {
        let mut result = Result {
            points: (0, 0),
            items: (0, 0),
            live_period: 0,
            live_points: 0,
        };
        let units = catalog.gameplay.music_units.get(&show.music);
        let characters = show
            .deck
            .iter()
            .filter_map(|id| catalog.card_master.get(id)?["characterId"].as_u64())
            .collect();
        self.weekly_mut(at).stats.record(&show, units, &characters);
        self.max_combo = self.max_combo.max(show.combo);
        self.max_life = self.max_life.max(show.life);
        if let Some(period) = catalog.gameplay.active("goldTicketPeriodGls", "endAt", at) {
            *self
                .gold_ticket_counts
                .entry(num(period, "id"))
                .or_default() += 1;
        }
        if let Some(period) = catalog.gameplay.active("liveMissionPeriods", "endAt", at) {
            result.live_period = num(period, "id");
            result.live_points = show.point_rate;
            *self.live_points.entry(result.live_period).or_default() += show.point_rate;
        }
        if let Some(event) = catalog.gameplay.active("events", "aggregateAt", at) {
            let event_id = num(event, "id");
            let progress = self.events.entry(event_id).or_default();
            progress.all.record(&show, units, &characters);
            progress
                .daily
                .entry(day(at))
                .or_default()
                .record(&show, units, &characters);
            let bonus: f64 = show
                .deck
                .iter()
                .map(|card| {
                    let Some(master) = catalog.card_master.get(card) else {
                        return 0.0;
                    };
                    let unit = catalog.card_unit(*card);
                    catalog
                        .gameplay
                        .list("eventDeckBonuses")
                        .iter()
                        .filter(|row| row["eventId"] == event_id)
                        .filter(|row| {
                            row["gameCharacterUnitId"]
                                .as_u64()
                                .is_none_or(|id| Some(id) == unit)
                                && row["cardAttr"]
                                    .as_str()
                                    .is_none_or(|attr| attr == "none" || master["attr"] == attr)
                        })
                        .filter_map(|row| row["bonusRate"].as_f64())
                        .fold(0.0, f64::max)
                })
                .sum();
            let score = show
                .score
                .min(catalog.gameplay.config("event_score_ceiling", 4_500_000));
            let bonus = if show.is_challenge { 0.0 } else { bonus };
            let base = ((100.0 + score as f64 / 20_000.0) * (1.0 + bonus / 100.0)) as u64;
            let earned = base.saturating_mul(show.event_rate);
            let items = earned / catalog.gameplay.config("event_item_reduction", 10).max(1);
            result.points = (progress.points, progress.points.saturating_add(earned));
            result.items = (progress.tokens, progress.tokens.saturating_add(items));
            progress.points = result.points.1;
            progress.tokens = result.items.1;
        }
        result
    }

    pub fn honor_metric(&self, kind: &str) -> u64 {
        match kind {
            "clear_live_combo" => self.max_combo,
            "clear_live_target_life" => self.max_life,
            _ => 0,
        }
    }

    fn live_eligible(&self, row: &Value) -> bool {
        row["liveMissionType"] == "free"
            && self
                .live_points
                .get(&num(row, "liveMissionPeriodId"))
                .is_some_and(|progress| *progress >= num(row, "requirement"))
    }

    pub fn claim_live(&mut self, catalog: &Catalog, id: u64, at: u64) -> bool {
        let same_period = |row: &Value| {
            catalog
                .gameplay
                .list("liveMissionPeriods")
                .iter()
                .any(|period| {
                    period["id"] == row["liveMissionPeriodId"]
                        && at >= num(period, "startAt")
                        && at <= num(period, "endAt").saturating_add(7 * DAY)
                })
        };
        if catalog
            .gameplay
            .id("liveMissions", id)
            .is_some_and(|row| same_period(row) && self.live_eligible(row))
        {
            return self.live_claims.insert(id);
        }
        false
    }

    fn weekly_progress(&self, row: &Value, at: u64) -> u64 {
        if self.weekly.start != week(at) {
            return 0;
        }
        match row["weeklyMissionType"].as_str() {
            Some("card_level_up") => self.weekly.practice_levels,
            Some("clear_live") => self.weekly.stats.clears,
            Some("accumulate_combo") => self.weekly.stats.combo,
            Some("clear_high_difficulty") => self.weekly.stats.high_difficulty,
            Some("clear_few_good") => self.weekly.stats.few_good,
            Some("full_combo") => self.weekly.stats.full_combo,
            Some("mission_complete") => self.weekly.claims.len() as u64,
            _ => 0,
        }
    }

    pub fn claim_weekly(&mut self, catalog: &Catalog, id: u64, at: u64) -> bool {
        catalog.weekly_missions.get(&id).is_some_and(|row| {
            catalog
                .gameplay
                .active("weeklyMissionPeriodGls", "endAt", at)
                .is_some_and(|period| period["id"] == row["weeklyMissionPeriodGlId"])
                && self.weekly_progress(row, at) >= num(row, "requirementValue")
                && self.weekly.claims.insert(id)
        })
    }

    pub fn remember_weekly_claims(&mut self, ids: &BTreeSet<u64>, at: u64) {
        self.weekly_mut(at).claims.extend(ids);
    }

    fn event_progress(
        &self,
        event: &EventProgress,
        row: &Value,
        date: u64,
        unit: Option<&str>,
    ) -> u64 {
        let daily = row["eventMissionCategory"] == "daily";
        let stats = if daily {
            event.daily.get(&date)
        } else {
            Some(&event.all)
        };
        let count_claimed = |date| event.claims.get(&date).map_or(0, |set| set.len() as u64);
        match row["eventMissionType"].as_str() {
            Some("clear_all_daily_mission") => count_claimed(date),
            Some("event_mission") => event.claims.values().map(|set| set.len() as u64).sum(),
            Some("chara_clear_live") => stats
                .and_then(|s| s.character_clears.get(&num(row, "missionTargetId")))
                .copied()
                .unwrap_or_default(),
            Some("music_clear_unit") => unit
                .and_then(|unit| stats.and_then(|s| s.unit_clears.get(unit)))
                .copied()
                .unwrap_or_default(),
            Some("live_bonus") => stats.map_or(0, |s| s.boost),
            Some("any_live_clear") => stats.map_or(0, |s| s.clears),
            _ => 0,
        }
    }

    pub fn claim_event(
        &mut self,
        catalog: &Catalog,
        id: u64,
        category: &str,
        date: u64,
        at: u64,
    ) -> bool {
        let Some(row) = catalog
            .gameplay
            .id("eventMissions", id)
            .filter(|row| row["eventMissionCategory"] == category)
        else {
            return false;
        };
        let event_id = num(row, "eventId");
        let Some(event) = self.events.get(&event_id) else {
            return false;
        };
        let Some(definition) = catalog
            .gameplay
            .id("events", event_id)
            .filter(|definition| {
                at <= num(definition, "closedAt") && at >= num(definition, "startAt")
            })
        else {
            return false;
        };
        if (category == "daily" && date != day(at))
            || (category != "daily" && date != 0)
            || self.event_progress(event, row, date, definition["unit"].as_str())
                < num(row, "requirement1")
        {
            return false;
        }
        self.events
            .get_mut(&event_id)
            .unwrap()
            .claims
            .entry(date)
            .or_default()
            .insert(id)
    }

    pub fn resources(&self, catalog: &Catalog, output: &mut Value, at: u64) {
        if self.live_points.is_empty() && self.events.is_empty() && self.weekly.start == 0 {
            return;
        }
        put_rows(
            output,
            "userEvents",
            self.events
                .iter()
                .map(|(id, event)| json!({"eventId":id,"eventPoint":event.points})),
        );
        put_rows(
            output,
            "userEventItems",
            catalog
                .gameplay
                .list("eventItems")
                .iter()
                .filter_map(|row| {
                    let event = self.events.get(&num(row, "eventId"))?;
                    Some(json!({"eventItemId":row["id"],"quantity":event.tokens}))
                }),
        );
        if let Some(period) = catalog
            .gameplay
            .active("goldTicketPeriodGls", "closedAt", at)
            && let Some(&count) = self.gold_ticket_counts.get(&num(period, "id"))
        {
            let id = num(period, "id");
            let achievements: Vec<_> = catalog
                .gameplay
                .list("goldTicketGls")
                .iter()
                .filter(|row| {
                    row["goldTicketPeriodGlId"] == id
                        && row["goldTicketType"] == "FREE"
                        && row["requirement"] == count
                })
                .map(|row| num(row, "id"))
                .collect();
            if !achievements.is_empty() {
                put_rows(
                    output,
                    "userGoldTicketStatuses",
                    catalog
                        .gameplay
                        .list("goldTicketGls")
                        .iter()
                        .filter(|row| {
                            row["goldTicketPeriodGlId"] == id
                                && row["goldTicketType"] == "FREE"
                                && num(row, "requirement") <= count
                        })
                        .map(|row| json!({"goldTicketId":row["id"],"goldTicketStatus":"achieved"})),
                );
            }
            output["userGoldTicketPeriodLivePlays"] = json!([{"goldTicketPeriodId":id,"count":count,
                "premium":false,"achievedGoldTicketIds":achievements}]);
        }
        put_rows(
            output,
            "userLiveMissions",
            self.live_points.iter().map(|(period, progress)| {
                let ids: Vec<_> = catalog
                    .gameplay
                    .list("liveMissions")
                    .iter()
                    .filter(|row| {
                        row["liveMissionPeriodId"] == *period
                            && self.live_eligible(row)
                            && !self.live_claims.contains(&num(row, "id"))
                    })
                    .map(|row| num(row, "id"))
                    .collect();
                json!({"liveMissionPeriodId":period,"liveMissionStatus":"free","progress":progress,
                "paidProgress":0,"achievedMissionIds":ids})
            }),
        );
        let mut statuses = output["userMissionStatuses"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        statuses.retain(|row| {
            row["missionType"] != "weekly_mission_gl" && row["missionType"] != "live_mission"
        });
        let weekly = catalog
            .gameplay
            .active("weeklyMissionPeriodGls", "endAt", at);
        put_rows(output, "userWeeklyMissionGls", catalog.weekly_missions.iter().filter_map(|(&id, row)| {
            if weekly.is_none_or(|period| period["id"] != row["weeklyMissionPeriodGlId"]) { return None; }
            let progress = self.weekly_progress(row, at);
            if progress == 0 { return None; }
            let received = self.weekly.claims.contains(&id);
            let achieved = progress >= num(row, "requirementValue");
            if achieved {
                statuses.push(json!({"missionType":"weekly_mission_gl","missionId":id,
                    "missionStatus":if received {"received"}else{"achieved"}}));
            }
            Some(json!({"weeklyMissionGlId":id,"progress":progress,"updatedAt":self.weekly.updated,
                "achievedMissionIds":if achieved && !received { vec![id] } else { vec![] }}))
        }));
        for row in catalog
            .gameplay
            .list("liveMissions")
            .iter()
            .filter(|row| self.live_eligible(row))
        {
            let id = num(row, "id");
            statuses.push(json!({"missionType":"live_mission","missionId":id,
                "missionStatus":if self.live_claims.contains(&id) {"received"}else{"achieved"}}));
        }
        output["userMissionStatuses"] = json!(statuses);
        let mut event_missions: BTreeMap<(u64, String, String), (u64, Vec<u64>)> = BTreeMap::new();
        let mut event_status = Vec::new();
        for row in catalog.gameplay.list("eventMissions") {
            let event_id = num(row, "eventId");
            let Some(event) = self.events.get(&event_id) else {
                continue;
            };
            let Some(definition) = catalog
                .gameplay
                .id("events", event_id)
                .filter(|event| at <= num(event, "closedAt"))
            else {
                continue;
            };
            let id = num(row, "id");
            let category = row["eventMissionCategory"].as_str().unwrap_or_default();
            let kind = row["eventMissionType"].as_str().unwrap_or_default();
            let date = if category == "daily" { day(at) } else { 0 };
            let progress = self.event_progress(event, row, date, definition["unit"].as_str());
            if progress == 0 {
                continue;
            }
            let entry = event_missions
                .entry((event_id, category.into(), kind.into()))
                .or_default();
            entry.0 = entry.0.max(progress);
            if progress >= num(row, "requirement1") {
                let received = event
                    .claims
                    .get(&date)
                    .is_some_and(|claims| claims.contains(&id));
                if !received {
                    entry.1.push(id);
                }
                let mut status = json!({"missionId":id,"missionStatus":if received {"received"}else{"achieved"}});
                if date > 0 {
                    status["targetDate"] = json!(date);
                }
                event_status.push(status);
            }
        }
        output["userEventMissionStatuses"] = json!(event_status);
        put_rows(output, "userEventMissions", event_missions.into_iter().map(|((id, category, kind), (progress, ids))| {
            json!({"eventId":id,"eventMissionCategory":category,"eventMissionType":kind,"progress":progress,
                "updatedAt":self.weekly.updated,"achievedMissionIds":ids})
        }));
    }
}

pub fn player_exp(
    player: &mut Player,
    catalog: &Catalog,
    gain: u64,
    at: u64,
) -> GameResult<(Value, Vec<Value>, Vec<Value>)> {
    let before = (
        player.seed_state.rank.max(1),
        player.seed_state.exp,
        player.seed_state.total_exp,
    );
    let after = crate::cards::advance(before, gain, catalog.levels.get("user"), 800);
    (
        player.seed_state.rank,
        player.seed_state.exp,
        player.seed_state.total_exp,
    ) = after;
    let mut unlocked = Vec::new();
    for &(level, condition) in &catalog.rank_conditions {
        if level > before.0
            && level <= after.0
            && !player.release_conditions.contains_key(&condition)
        {
            player.release_conditions.insert(condition, at);
            unlocked.push(json!({"releaseConditionId":condition,"createdAt":at}));
        }
    }
    let mut rewards = Vec::new();
    for rank in before.0 + 1..=after.0 {
        for &id in catalog.rank_rewards.get(&rank).into_iter().flatten() {
            rewards.extend(player.grant_box(catalog, "player_rank_reward", id, at)?);
        }
    }
    Ok((crate::cards::exp_result(before, after), rewards, unlocked))
}
