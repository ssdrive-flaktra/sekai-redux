use crate::{account::Catalog, assets, master, store};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

const CARD_SLOTS: &[(&str, &str, bool)] = &[
    ("character/member", "Full card artwork", true),
    ("character/member_small", "Deck thumbnail", true),
    ("character/member_cutout", "Character cutout", true),
    ("character/member_cutout_trm", "Trimmed cutout", false),
    ("character/member_gacha", "Gacha reveal card", false),
    ("character/member_scenario", "Side story bundle", true),
    ("sound/gacha/get_voice", "Gacha reveal voice", false),
];

fn rows<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value[key].as_array().map(Vec::as_slice).unwrap_or_default()
}

fn rows_mut<'a>(value: &'a mut Value, key: &str) -> Result<&'a mut Vec<Value>> {
    value[key]
        .as_array_mut()
        .with_context(|| format!("missing master table {key}"))
}

fn id(row: &Value) -> u64 {
    row["id"].as_u64().unwrap_or_default()
}

fn record<'a>(value: &'a Value, table: &str, target: u64) -> Result<&'a Value> {
    rows(value, table)
        .iter()
        .find(|row| id(row) == target)
        .with_context(|| format!("{table} record {target} was not found"))
}

struct Split {
    path: PathBuf,
    revision: String,
    data: Value,
}

impl Split {
    fn read(directory: &Path, number: &str) -> Result<Self> {
        let name = master::numbered_split(directory, number)?;
        let (revision, data) = master::read(directory, &name)?;
        Ok(Self {
            path: directory.join(name),
            revision,
            data,
        })
    }

    fn check(&self, revision: &str) -> Result<()> {
        ensure!(
            self.revision == revision,
            "the master split changed; reopen the editor"
        );
        Ok(())
    }
}

fn publish(splits: &[Split]) -> Result<()> {
    master::publish(
        splits
            .iter()
            .map(|split| (split.path.as_path(), &split.data)),
    )
}

fn next(rows: impl Iterator<Item = u64>) -> Result<u64> {
    let value = rows
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .context("master IDs exhausted")?;
    ensure!(value <= i32::MAX as u64, "master IDs exhausted");
    Ok(value)
}

fn check_id(id: u64) -> Result<()> {
    ensure!(
        (1..=i32::MAX as u64).contains(&id),
        "enter an unused positive 32-bit ID"
    );
    Ok(())
}

fn check_name(name: &str, limit: usize, label: &str) -> Result<()> {
    ensure!(
        !name.trim().is_empty() && name.chars().count() <= limit,
        "{label} must be 1-{limit} characters"
    );
    Ok(())
}

fn check_asset(name: &str) -> Result<()> {
    ensure!(
        store::segment(name) && name.bytes().all(|b| !b.is_ascii_uppercase()),
        "use a lowercase bundle name without folder separators"
    );
    Ok(())
}

#[derive(Deserialize)]
pub struct CardFields {
    character_id: Option<u64>,
    rarity: Option<String>,
    name: String,
    skill_name: String,
    quote: String,
    flavor: String,
    attribute: String,
    asset_name: String,
    release_at: u64,
}

impl CardFields {
    fn apply(self, card: &mut Value, data: &Value) -> Result<Option<u64>> {
        check_name(&self.name, 160, "Card name")?;
        check_name(&self.skill_name, 160, "Skill name")?;
        check_asset(&self.asset_name)?;
        ensure!(
            matches!(
                self.attribute.as_str(),
                "cool" | "cute" | "happy" | "mysterious" | "pure"
            ),
            "invalid card attribute"
        );
        ensure!(
            self.quote.chars().count() <= 1000 && self.flavor.chars().count() <= 4000,
            "card text is too long"
        );
        card["prefix"] = json!(self.name.trim());
        card["cardSkillName"] = json!(self.skill_name.trim());
        card["gachaPhrase"] = json!(self.quote);
        card["flavorText"] = json!(self.flavor);
        card["attr"] = json!(self.attribute);
        card["assetbundleName"] = json!(self.asset_name);
        if card["releaseAt"] == card["archivePublishedAt"] {
            card["archivePublishedAt"] = json!(self.release_at);
        }
        card["releaseAt"] = json!(self.release_at);
        if let Some(character) = self.character_id {
            let selected = record(data, "gameCharacters", character)?;
            let previous = card["characterId"].as_u64().unwrap_or_default();
            if character != previous {
                if selected["unit"] != "piapro"
                    || record(data, "gameCharacters", previous)?["unit"] != "piapro"
                {
                    card["supportUnit"] = json!("none");
                }
                card["characterId"] = json!(character);
            }
        }
        let Some(rarity) = self
            .rarity
            .filter(|rarity| card["cardRarityType"] != *rarity)
        else {
            return Ok(None);
        };
        let definition = rows(data, "cardRarities")
            .iter()
            .find(|row| row["cardRarityType"] == rarity)
            .context("unknown card rarity")?;
        let trained_cap = definition["trainingMaxLevel"].as_u64();
        let cap = trained_cap
            .or_else(|| definition["maxLevel"].as_u64())
            .context("card rarity has no max level")?;
        let donor = rows(data, "cards")
            .iter()
            .filter(|row| {
                row["cardRarityType"] == rarity
                    && !rows(row, "cardParameters").is_empty()
                    && rows(row, "cardParameters")
                        .iter()
                        .filter_map(|param| param["cardLevel"].as_u64())
                        .max()
                        == Some(cap)
                    && (trained_cap.is_none() || !rows(row, "specialTrainingCosts").is_empty())
            })
            .min_by_key(|row| {
                (
                    row["attr"] != card["attr"],
                    row["characterId"] != card["characterId"],
                    row["supportUnit"] != card["supportUnit"],
                    id(row),
                )
            })
            .context("no card with complete stats and training data for this rarity")?;
        card["cardRarityType"] = json!(rarity);
        for field in [
            "cardParameters",
            "specialTrainingCosts",
            "specialTrainingPower1BonusFixed",
            "specialTrainingPower2BonusFixed",
            "specialTrainingPower3BonusFixed",
            "initialSpecialTrainingStatus",
        ] {
            card[field] = donor[field].clone();
        }
        Ok(Some(cap))
    }
}

fn rekey_card_stats(card: &mut Value, card_rows: &[Value]) -> Result<()> {
    let card_id = id(card);
    let mut param_id = next(
        card_rows
            .iter()
            .flat_map(|row| rows(row, "cardParameters"))
            .map(id),
    )?;
    for param in rows_mut(card, "cardParameters")? {
        check_id(param_id)?;
        param["id"] = json!(param_id);
        param["cardId"] = json!(card_id);
        param_id += 1;
    }
    for cost in rows_mut(card, "specialTrainingCosts")? {
        cost["cardId"] = json!(card_id);
    }
    Ok(())
}

fn set_episode_level(rule: &mut Value, cap: u64) {
    rule["releaseConditionTypeLevel"] = json!(cap);
    rule["sentence"] = json!(format!("View Part 1 and reach Level {cap} to unlock."));
}

#[derive(Deserialize)]
pub struct NewCard {
    id: u64,
    template_id: u64,
    revision: String,
    fields: CardFields,
}

#[derive(Deserialize)]
pub struct EditCard {
    revision: String,
    fields: CardFields,
}

pub fn add_card(directory: &Path, edit: NewCard) -> Result<u64> {
    check_id(edit.id)?;
    let mut cards = Split::read(directory, "01")?;
    cards.check(&edit.revision)?;
    let mut card = record(&cards.data, "cards", edit.template_id)?.clone();
    let episode_cap = edit.fields.apply(&mut card, &cards.data)?;
    let card_rows = rows_mut(&mut cards.data, "cards")?;
    ensure!(
        !card_rows.iter().any(|row| id(row) == edit.id),
        "card ID already exists"
    );
    card["id"] = json!(edit.id);
    card["seq"] = json!(next(
        card_rows.iter().filter_map(|row| row["seq"].as_u64())
    )?);
    rekey_card_stats(&mut card, card_rows)?;
    card["masterLessonAchieveResources"] = json!([]);
    card_rows.push(card);

    let mut episodes = Split::read(directory, "05")?;
    let mut conditions = Split::read(directory, "03")?;
    let links = rows_mut(&mut episodes.data, "cardEpisodes")?;
    let originals: Vec<_> = links
        .iter()
        .filter(|row| row["cardId"] == edit.template_id)
        .cloned()
        .collect();
    if originals.is_empty() {
        publish(&[cards])?;
        return Ok(edit.id);
    }
    let rules = rows_mut(&mut conditions.data, "releaseConditions")?;
    let mut episode_id = next(links.iter().map(id))?;
    let mut rule_id = next(rules.iter().map(id))?;
    let mut remapped = BTreeMap::new();
    let mut changed_rules = false;
    for mut episode in originals {
        check_id(episode_id)?;
        let condition = episode["releaseConditionId"].as_u64().unwrap_or_default();
        if let Some(rule) = rules.iter().find(|row| {
            id(row) == condition
                && row["releaseConditionType"] == "card_level"
                && row["releaseConditionTypeId"] == edit.template_id
        }) {
            let target = if let Some(&target) = remapped.get(&condition) {
                target
            } else {
                check_id(rule_id)?;
                let mut rule = rule.clone();
                rule["id"] = json!(rule_id);
                rule["releaseConditionTypeId"] = json!(edit.id);
                if let Some(cap) = episode_cap {
                    set_episode_level(&mut rule, cap);
                }
                rules.push(rule);
                remapped.insert(condition, rule_id);
                changed_rules = true;
                rule_id += 1;
                rule_id - 1
            };
            episode["releaseConditionId"] = json!(target);
        }
        episode["id"] = json!(episode_id);
        episode["cardId"] = json!(edit.id);
        episode_id += 1;
        links.push(episode);
    }
    // this took me an hour...
    let mut splits = Vec::new();
    if changed_rules {
        splits.push(conditions);
    }
    splits.extend([episodes, cards]);
    publish(&splits)?;
    Ok(edit.id)
}

pub fn edit_card(directory: &Path, target: u64, edit: EditCard) -> Result<()> {
    let mut split = Split::read(directory, "01")?;
    split.check(&edit.revision)?;
    let mut card = record(&split.data, "cards", target)?.clone();
    let episode_cap = edit.fields.apply(&mut card, &split.data)?;
    let all = rows_mut(&mut split.data, "cards")?;
    if episode_cap.is_some() {
        rekey_card_stats(&mut card, all)?;
    }
    *all.iter_mut()
        .find(|row| id(row) == target)
        .context("card not found")? = card;
    if let Some(cap) = episode_cap {
        let mut conditions = Split::read(directory, "03")?;
        let mut changed = false;
        for rule in rows_mut(&mut conditions.data, "releaseConditions")? {
            if rule["releaseConditionType"] == "card_level"
                && rule["releaseConditionTypeId"] == target
            {
                set_episode_level(rule, cap);
                changed = true;
            }
        }
        if changed {
            return publish(&[conditions, split]);
        }
    }
    publish(&[split])
}

#[derive(Deserialize)]
pub struct BannerFields {
    name: String,
    asset_name: String,
    start_at: u64,
    end_at: u64,
    show_period: bool,
    summary: String,
    description: String,
}

impl BannerFields {
    fn apply(self, banner: &mut Value) -> Result<()> {
        check_name(&self.name, 160, "Gacha name")?;
        check_asset(&self.asset_name)?;
        ensure!(
            self.start_at < self.end_at && self.end_at <= 253_402_300_799_999,
            "end time must follow start time"
        );
        ensure!(
            self.summary.chars().count() <= 16_000 && self.description.chars().count() <= 16_000,
            "gacha text is too long"
        );
        banner["name"] = json!(self.name.trim());
        banner["assetbundleName"] = json!(self.asset_name);
        banner["startAt"] = json!(self.start_at);
        banner["endAt"] = json!(self.end_at);
        banner["isShowPeriod"] = json!(self.show_period);
        let key = id(banner);
        let info = &mut banner["gachaInformation"];
        if !info.is_object() {
            *info = json!({"gachaId":key});
        }
        info["summary"] = json!(self.summary);
        info["description"] = json!(self.description);
        Ok(())
    }
}

#[derive(Clone, Deserialize)]
pub struct PoolCard {
    card_id: u64,
    weight: u64,
    featured: bool,
}

#[derive(Deserialize)]
pub struct NewBanner {
    pub id: u64,
    pub template_id: Option<u64>,
    revision: String,
    fields: BannerFields,
    pool: Vec<PoolCard>,
    rates: BTreeMap<String, f64>,
    single_cost: Option<u64>,
    ten_cost: Option<u64>,
}

#[derive(Deserialize)]
pub struct EditBanner {
    revision: String,
    fields: BannerFields,
    pool: Option<Vec<PoolCard>>,
    rates: Option<BTreeMap<String, f64>>,
    #[serde(default)]
    costs: BTreeMap<u64, u64>,
}

fn normal_rates(banner: &Value) -> BTreeMap<String, f64> {
    rows(banner, "gachaCardRarityRates")
        .iter()
        .filter(|row| row["lotteryType"] == "normal")
        .filter_map(|row| {
            Some((
                row["cardRarityType"].as_str()?.into(),
                row["rate"].as_f64()?,
            ))
        })
        .collect()
}

fn child_ids<'a>(all: &'a [Value], key: &'a str) -> impl Iterator<Item = u64> + 'a {
    all.iter().flat_map(move |row| rows(row, key)).map(id)
}

fn check_pool(
    catalog: &Catalog,
    pool: &[PoolCard],
    rates: &BTreeMap<String, f64>,
    banner: &Value,
) -> Result<()> {
    ensure!(
        (1..=2000).contains(&pool.len()),
        "add between 1 and 2000 cards"
    );
    let mut ids = BTreeSet::new();
    let mut populated = BTreeSet::new();
    for card in pool {
        ensure!(
            ids.insert(card.card_id) && card.weight <= 1_000_000_000,
            "duplicate card or invalid weight"
        );
        let row = catalog
            .card_master
            .get(&card.card_id)
            .with_context(|| format!("card {} is not in master data", card.card_id))?;
        if card.weight > 0 {
            populated.extend(row["cardRarityType"].as_str());
        }
    }
    let mut total = 0.0;
    for (kind, rate) in rates {
        ensure!(
            catalog.card_rarities.contains_key(kind) && (0.0..=100.0).contains(rate),
            "invalid rarity rate"
        );
        ensure!(
            *rate == 0.0 || populated.contains(kind.as_str()),
            "add a drawable card for {kind}"
        );
        total += rate;
    }
    ensure!(
        (total - 100.0).abs() < 0.0001,
        "rarity rates must total 100%"
    );
    for option in rows(banner, "gachaBehaviors") {
        let has_tier = |minimum| {
            rates
                .iter()
                .any(|(kind, rate)| *rate > 0.0 && crate::gacha::rarity_tier(kind) >= minimum)
        };
        let min = match option["gachaBehaviorType"].as_str() {
            Some("over_rarity_3_once") => 3,
            Some("over_rarity_4_once") => 4,
            _ => continue,
        };
        ensure!(
            has_tier(min),
            "a guaranteed {min}* pull needs a positive rate for an eligible rarity"
        );
    }
    Ok(())
}

fn pool_rows(banner: &Value) -> Vec<PoolCard> {
    let featured: BTreeSet<_> = rows(banner, "gachaPickups")
        .iter()
        .filter_map(|row| row["cardId"].as_u64())
        .collect();
    rows(banner, "gachaDetails")
        .iter()
        .filter_map(|row| {
            let card_id = row["cardId"].as_u64()?;
            Some(PoolCard {
                card_id,
                weight: row["weight"].as_u64()?,
                featured: featured.contains(&card_id),
            })
        })
        .collect()
}

fn set_pool(banner: &mut Value, all: &[Value], pool: Vec<PoolCard>) -> Result<()> {
    let existing: BTreeMap<_, _> = rows(banner, "gachaDetails")
        .iter()
        .filter_map(|row| Some((row["cardId"].as_u64()?, row.clone())))
        .collect();
    let pickups: BTreeMap<_, _> = rows(banner, "gachaPickups")
        .iter()
        .filter_map(|row| Some((row["cardId"].as_u64()?, row.clone())))
        .collect();
    let mut next_detail = next(child_ids(all, "gachaDetails"))?;
    let mut next_pickup = next(child_ids(all, "gachaPickups"))?;
    let mut details = Vec::new();
    let mut featured = Vec::new();
    let gacha = id(banner);
    for card in pool {
        let mut detail = if let Some(detail) = existing.get(&card.card_id) {
            detail.clone()
        } else {
            check_id(next_detail)?;
            let value =
                json!({"id":next_detail,"gachaId":gacha,"cardId":card.card_id,"isWish":false});
            next_detail += 1;
            value
        };
        detail["weight"] = json!(card.weight);
        details.push(detail);
        if card.featured {
            if let Some(row) = pickups.get(&card.card_id) {
                featured.push(row.clone());
            } else {
                check_id(next_pickup)?;
                featured.push(json!({"id":next_pickup,"gachaId":gacha,"cardId":card.card_id,"gachaPickupType":"normal"}));
                next_pickup += 1;
            }
        }
    }
    let featured_ids: BTreeSet<_> = featured
        .iter()
        .filter_map(|row| row["cardId"].as_u64())
        .collect();
    if let Some(costumes) = banner
        .get_mut("gachaPickupCostumes")
        .and_then(Value::as_array_mut)
    {
        costumes.retain(|row| {
            row["cardId"]
                .as_u64()
                .is_none_or(|card| featured_ids.contains(&card))
        });
    }
    banner["gachaDetails"] = json!(details);
    banner["gachaPickups"] = json!(featured);
    Ok(())
}

fn set_rates(banner: &mut Value, all: &[Value], rates: BTreeMap<String, f64>) -> Result<()> {
    let group = next(
        all.iter()
            .filter_map(|row| row["gachaCardRarityRateGroupId"].as_u64())
            .chain(
                all.iter()
                    .flat_map(|row| rows(row, "gachaCardRarityRates"))
                    .filter_map(|row| row["groupId"].as_u64()),
            ),
    )?;
    let mut rate_id = next(child_ids(all, "gachaCardRarityRates"))?;
    let other: Vec<_> = rows(banner, "gachaCardRarityRates")
        .iter()
        .filter(|row| row["lotteryType"] != "normal")
        .cloned()
        .collect();
    let new = rates
        .into_iter()
        .filter(|(_, rate)| *rate > 0.0)
        .map(|(kind, rate)| {
            json!({
                "cardRarityType":kind,"lotteryType":"normal","rate":rate
            })
        });
    let mut setting = Vec::new();
    for mut row in other.into_iter().chain(new) {
        check_id(rate_id)?;
        row["id"] = json!(rate_id);
        row["groupId"] = json!(group);
        rate_id += 1;
        setting.push(row);
    }
    banner["gachaCardRarityRateGroupId"] = json!(group);
    banner["gachaCardRarityRates"] = json!(setting);
    Ok(())
}

pub fn add_banner(directory: &Path, catalog: &Catalog, edit: NewBanner) -> Result<u64> {
    check_id(edit.id)?;
    let mut split = Split::read(directory, "04")?;
    split.check(&edit.revision)?;
    let all = rows_mut(&mut split.data, "gachas")?;
    ensure!(
        !all.iter().any(|row| id(row) == edit.id),
        "gacha ID already exists"
    );
    let seq = next(all.iter().filter_map(|row| row["seq"].as_u64()))?;
    let mut banner = json!({"id":edit.id,"seq":seq,"gachaType":"normal","wishSelectCount":0,
        "wishFixedSelectCount":0,"wishLimitedSelectCount":0,"gachaPickupCostumes":[]});
    edit.fields.apply(&mut banner)?;
    let mut behavior_id = next(child_ids(all, "gachaBehaviors"))?;
    let mut options = Vec::new();
    for (count, cost, kind) in [
        (1, edit.single_cost, "normal"),
        (10, edit.ten_cost, "over_rarity_3_once"),
    ] {
        let Some(cost) = cost else { continue };
        check_id(behavior_id)?;
        ensure!(cost <= i32::MAX as u64, "gacha cost exceeds 32-bit range");
        options.push(json!({"id":behavior_id,"gachaId":edit.id,"gachaBehaviorType":kind,
            "costResourceType":"jewel","costResourceQuantity":cost,"spinCount":count,
            "groupId":options.len()+1,"priority":1,"resourceCategory":"consume_resource","gachaSpinnableType":"any"}));
        behavior_id += 1;
    }
    ensure!(!options.is_empty(), "enable at least one pull option");
    banner["gachaBehaviors"] = json!(options);
    check_pool(catalog, &edit.pool, &edit.rates, &banner)?;
    set_pool(&mut banner, all, edit.pool)?;
    set_rates(&mut banner, all, edit.rates)?;
    all.push(banner);
    publish(&[split])?;
    Ok(edit.id)
}

pub fn edit_banner(
    directory: &Path,
    catalog: &Catalog,
    gacha: u64,
    edit: EditBanner,
) -> Result<()> {
    let mut split = Split::read(directory, "04")?;
    split.check(&edit.revision)?;
    let all = rows_mut(&mut split.data, "gachas")?;
    let index = all
        .iter()
        .position(|row| id(row) == gacha)
        .context("gacha not found")?;
    let mut banner = all[index].clone();
    edit.fields.apply(&mut banner)?;
    if edit.pool.is_some() || edit.rates.is_some() {
        let pool = edit
            .pool
            .as_ref()
            .cloned()
            .unwrap_or_else(|| pool_rows(&banner));
        let rates = edit
            .rates
            .as_ref()
            .cloned()
            .unwrap_or_else(|| normal_rates(&banner));
        check_pool(catalog, &pool, &rates, &banner)?;
        if edit.pool.is_some() {
            set_pool(&mut banner, all, pool)?;
        }
        if edit.rates.is_some() {
            set_rates(&mut banner, all, rates)?;
        }
    }
    if !edit.costs.is_empty() {
        let options = rows_mut(&mut banner, "gachaBehaviors")?;
        for (behavior_id, cost) in edit.costs {
            let option = options
                .iter_mut()
                .find(|row| id(row) == behavior_id)
                .filter(|row| {
                    matches!(
                        row["costResourceType"].as_str(),
                        Some("jewel" | "paid_jewel" | "gacha_ticket")
                    )
                })
                .context("pull option does not have an editable cost")?;
            ensure!(
                cost <= i32::MAX as u64 && (cost != 0 || option["costResourceType"] == "jewel"),
                "invalid pull cost"
            );
            option["costResourceQuantity"] = json!(cost);
        }
    }
    all[index] = banner;
    publish(&[split])
}

pub fn list(catalog: &Catalog, kind: &str, query: &str, offset: usize) -> Result<Value> {
    let make_card = |(&id, row): (&u64, &Value)| -> Value {
        json!({"id":id,"name":row["prefix"],"rarity":row["cardRarityType"],
            "character":row["characterId"].as_u64().and_then(|id| catalog.character_name(id))})
    };
    let make_banner = |(&id, row): (&u64, &Value)| -> Value {
        json!({"id":id,"name":row["name"],"asset_name":row["assetbundleName"],"start_at":row["startAt"],"end_at":row["endAt"]})
    };
    let all: Vec<_> = match kind {
        "cards" => catalog.card_master.iter().rev().map(make_card).collect(),
        "gachas" => catalog.gachas.iter().rev().map(make_banner).collect(),
        _ => anyhow::bail!("unknown master editor"),
    };
    let query = query.trim().to_lowercase();
    let results: Vec<_> = all
        .into_iter()
        .filter(|row| {
            query.is_empty()
                || [
                    row["name"].as_str().unwrap_or_default().to_lowercase(),
                    row["character"].as_str().unwrap_or_default().to_lowercase(),
                    row["id"].to_string(),
                ]
                .iter()
                .any(|text| text.contains(&query))
        })
        .collect();
    let total = results.len();
    Ok(json!({"rows":results.into_iter().skip(offset).take(40).collect::<Vec<_>>(),"total":total}))
}

pub fn inspect(
    data: &Path,
    kind: &str,
    target: u64,
    platform: &str,
    index: Option<&assets::Index>,
    template: Option<u64>,
) -> Result<Value> {
    let directory = data.join("master");
    let (table, number) = match kind {
        "cards" => ("cards", "01"),
        "gachas" => ("gachas", "04"),
        _ => anyhow::bail!("unknown master editor"),
    };
    let split = Split::read(&directory, number)?;
    let row = record(&split.data, table, target)?;
    let donor = template
        .map(|id| record(&split.data, table, id))
        .transpose()?
        .unwrap_or(row);
    let donor_name = donor["assetbundleName"].as_str().unwrap_or_default();
    let slots = bundle_slots(data, platform, index, kind, row, donor_name)?;
    let shared_assets = rows(&split.data, table)
        .iter()
        .filter(|other| other["assetbundleName"] == row["assetbundleName"])
        .count();
    let mut choices = Value::Null;
    let editable = if kind == "cards" {
        let characters: Vec<_> = rows(&split.data, "gameCharacters")
            .iter()
            .map(|row| {
                let name = ["firstName", "givenName"]
                    .into_iter()
                    .filter_map(|field| row[field].as_str())
                    .filter(|name| !name.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                json!({"id":id(row),"name":name})
            })
            .collect();
        choices = json!({"characters":characters,"rarities":rows(&split.data, "cardRarities")});
        json!({"name":row["prefix"],"skill_name":row["cardSkillName"],"quote":row["gachaPhrase"],
            "flavor":row["flavorText"],"attribute":row["attr"],"asset_name":row["assetbundleName"],"release_at":row["releaseAt"],
            "character_id":row["characterId"],"rarity":row["cardRarityType"]})
    } else {
        json!({"name":row["name"],"asset_name":row["assetbundleName"],"start_at":row["startAt"],"end_at":row["endAt"],
            "show_period":row["isShowPeriod"],"summary":row["gachaInformation"]["summary"],"description":row["gachaInformation"]["description"]})
    };
    let pool = if kind == "gachas" {
        let cards = Split::read(&directory, "01")?;
        let names: BTreeMap<_, _> = rows(&cards.data, "cards")
            .iter()
            .map(|card| (id(card), card))
            .collect();
        pool_rows(row)
            .into_iter()
            .map(|entry| {
                let card = names.get(&entry.card_id);
                json!({"card_id":entry.card_id,"weight":entry.weight,"featured":entry.featured,
                "name":card.map(|c| &c["prefix"]),"rarity":card.map(|c| &c["cardRarityType"])})
            })
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    Ok(
        json!({"id":target,"revision":split.revision,"fields":editable,"slots":slots,"indexed":index.is_some(),
        "character_id":row["characterId"],"rarity":row["cardRarityType"],"choices":choices,"type":row["gachaType"],"pool":pool,
        "rates":normal_rates(row),"options":row["gachaBehaviors"],"shared_assets":shared_assets,"suggested_id":next(rows(&split.data, table).iter().map(id))?}),
    )
}

fn bundle_slots(
    data: &Path,
    platform: &str,
    index: Option<&assets::Index>,
    kind: &str,
    row: &Value,
    donor: &str,
) -> Result<Vec<Value>> {
    let name = row["assetbundleName"].as_str().unwrap_or_default();
    let mut candidates = Vec::new();
    if kind == "cards" {
        for &(prefix, label, show_without_template) in CARD_SLOTS {
            candidates.push((
                format!("{prefix}/{name}"),
                format!("{prefix}/{donor}"),
                label,
                show_without_template,
            ));
        }
    } else {
        for (suffix, label) in [("logo", "Gacha logo"), ("screen", "Gacha screen")] {
            candidates.push((
                format!("gacha/{name}/{suffix}"),
                format!("gacha/{donor}/{suffix}"),
                label,
                true,
            ));
        }
    }
    candidates.into_iter().filter_map(|(path, source, label, show_without_template)| {
        if !store::bundle_path(&path) { return None; }
        let entry = index.and_then(|index| index.bundles.get(&path));
        let template = index.and_then(|index| index.bundles.get(&source)).or(entry);
        if !show_without_template && template.is_none() { return None; }
        Some((|| {
            let cached = entry.map(|entry| assets::object_path(data,platform,entry).map(|path| assets::is_cached(&path))).transpose()?.unwrap_or(false);
            let template_cached = template.map(|entry| assets::object_path(data,platform,entry).map(|path| assets::is_cached(&path))).transpose()?.unwrap_or(false);
            Ok(json!({"path":path,"label":label,"entry":entry,"cached":cached,"template":template,"template_cached":template_cached}))
        })())
    }).collect()
}

impl NewBanner {
    pub fn asset_name(&self) -> &str { &self.fields.asset_name }
}
pub fn banner_asset(directory: &Path, id: u64) -> Result<String> {
    let split = Split::read(directory, "04")?;
    let row = record(&split.data, "gachas", id)?;
    Ok(row["assetbundleName"].as_str().context("gacha asset name is missing")?.to_owned())
}