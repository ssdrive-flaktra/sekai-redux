use crate::{assets, master};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};

fn rows<'a>(data: &'a Value, table: &str) -> &'a [Value] {
    data[table]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
}

pub fn profiles(directory: &Path) -> Result<Value> {
    let files = master::files(directory)?;
    if files.is_empty() {
        return Ok(json!({"units":[]}));
    }
    let profile_split = master::numbered_split(directory, "01")?;
    let member_split = master::numbered_split(directory, "02")?;
    let (profile_revision, profiles) = master::read(directory, &profile_split)?;
    let (member_revision, members) = master::read(directory, &member_split)?;
    let characters: BTreeMap<_, _> = rows(&profiles, "gameCharacters")
        .iter()
        .filter_map(|character| {
            let id = character["id"].as_u64()?;
            let name = ["firstName", "givenName"]
                .into_iter()
                .filter_map(|field| character[field].as_str())
                .collect::<Vec<_>>()
                .join(" ");
            Some((id, (&character["unit"], name)))
        })
        .collect();
    let mut units = Vec::new();
    for (row, profile) in rows(&profiles, "unitProfiles").iter().enumerate() {
        let unit = &profile["unit"];
        let asset_id = rows(&profiles, "unitAssets")
            .iter()
            .find(|asset| asset["unit"] == *unit)
            .and_then(|asset| asset["id"].as_u64());
        let unit_rows: BTreeMap<_, _> = rows(&members, "gameCharacterUnits")
            .iter()
            .enumerate()
            .filter(|(_, member)| member["unit"] == *unit)
            .filter_map(|(row, member)| Some((member["gameCharacterId"].as_u64()?, (row, member))))
            .collect();
        let list: Vec<_> = characters
            .iter()
            .filter_map(|(id, (primary, name))| {
                let primary = *primary == unit;
                let palette = unit_rows.get(id);
                (primary || palette.is_some()).then(|| {
                    json!({"id":id,"name":name,"primary":primary,
                        "row":palette.map(|(row, _)| row),"value":palette.map(|(_, value)| value)})
                })
            })
            .collect();
        units.push(json!({"row":row,"profile":profile,"asset_id":asset_id,"members":list}));
    }
    units.sort_by_key(|unit| unit["profile"]["seq"].as_u64().unwrap_or(u64::MAX));
    Ok(json!({
        "units":units,
        "profile_table":{"name":"unitProfiles","split":profile_split,"revision":profile_revision},
        "member_table":{"name":"gameCharacterUnits","split":member_split,"revision":member_revision}
    }))
}

pub fn bundle_slots(
    data: &Path,
    platform: &str,
    unit: &str,
    index: Option<&assets::Index>,
) -> Result<Value> {
    let (profile, story, icon, art, background) = match unit {
        "light_sound" => ("leoneed", "lightsound", "02_ln", "unit_ln", "light_sound"),
        "idol" => ("moremorejump", "idol", "03_mj", "unit_mj", "idol"),
        "street" => ("vividBadSquad", "street", "04_vb", "unit_vb", "street"),
        "theme_park" => ("wonderLands", "themepark", "05_ws", "unit_ws", "theme_park"),
        "school_refusal" => (
            "25nightcode",
            "schoolrefusal",
            "06_25",
            "unit_25",
            "school_refusal",
        ),
        "piapro" => ("virtualSinger", "", "01_vs", "", "virtual_singer"),
        _ => ("", "", "", "", ""),
    };
    ensure!(crate::store::segment(unit), "invalid unit key");
    let mut candidates = Vec::new();
    if !profile.is_empty() {
        candidates.push((
            "custom_profile/other/logo".into(),
            "Custom Profile logos",
            format!("Shared bundle. Replace profile_logo_{profile}."),
        ));
        candidates.push((
            format!("mysekai/icon/category_icon/logo_unit_s_outline_{icon}"),
            "MySEKAI category icon",
            format!("Replace logo_unit_s_outline_{icon}."),
        ));
        candidates.push((
            "unit_background".into(),
            "Unit background",
            format!("Shared bundle. Replace bg_{background}."),
        ));
    }
    if !story.is_empty() {
        for (suffix, label) in [
            ("", "Unit Story screen"),
            ("_piapro", "Unit Story Virtual Singer screen"),
        ] {
            candidates.push((
                format!("unit_story/main_{story}{suffix}/screen_image"),
                label,
                "Replace logo_unit_story or banner_unit_story.".into(),
            ));
        }
    }
    if !art.is_empty() {
        candidates.push((
            "unit/set_image".into(),
            "Tutorial unit selection artwork",
            format!("Shared bundle. Replace {art} or {art}_shadow."),
        ));
    }
    let slots = candidates
        .into_iter()
        .map(|(path, label, note): (String, _, _)| {
            let entry = index.and_then(|index| index.bundles.get(&path));
            let cached = entry
                .map(|entry| {
                    assets::object_path(data, platform, entry).map(|file| assets::is_cached(&file))
                })
                .transpose()?
                .unwrap_or(false);
            Ok(json!({"path":path,"label":label,"note":note,"entry":entry,"cached":cached}))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(json!({"slots":slots,"indexed":index.is_some()}))
}
