use crate::{seed::walk, store};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{BufRead, BufReader},
    path::Path,
};

pub const FILE: &str = "en-bootstrap.json";
const LIMIT: usize = 32 * 1024 * 1024;

#[derive(Default, Deserialize, Serialize)]
pub struct Bootstrap {
    registered_at: u64,
    registration: Map<String, Value>,
    suite_extra: Map<String, Value>,
    suite_omitted: Vec<String>,
    #[serde(default)]
    pub presents: Vec<PresentIdentity>,
    pub app_versions: Option<Vec<Value>>,
    pub web: BTreeMap<String, Value>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PresentIdentity {
    pub resource_type: String,
    pub resource_id: Option<u64>,
    pub resource_quantity: u64,
    pub reason: Option<String>,
}

impl Bootstrap {
    pub fn initial(&self, field: &str) -> &Value {
        self.registration.get(field).unwrap_or(&Value::Null)
    }

    pub fn resources(&self, player: u64, registered_at: u64, suite: bool) -> Option<Value> {
        if self.registration.is_empty() {
            return None;
        }
        let mut fields = self.registration.clone();
        if suite {
            for name in &self.suite_omitted {
                fields.remove(name);
            }
            fields.extend(self.suite_extra.clone());
        }
        Some(self.materialize(Value::Object(fields), player, registered_at))
    }

    pub fn character_costumes(&self, output: &mut Value, player: u64, registered_at: u64) {
        for key in [
            "userCharacterCostume3ds",
            "userCostume3dStatuses",
            "userCostume3dShopItems",
            "userFixCostumes",
        ] {
            if let Some(rows) = self.suite_field(key, player, registered_at) {
                output[key] = rows;
            }
        }
    }

    pub fn suite_field(&self, key: &str, player: u64, registered_at: u64) -> Option<Value> {
        let template = self.suite_extra.get(key).or_else(|| {
            if self.suite_omitted.iter().any(|omitted| omitted == key) {
                return None;
            }
            self.registration.get(key)
        })?;
        Some(self.materialize(template.clone(), player, registered_at))
    }

    pub fn fill_missing(&self, output: &mut Value, player: u64, registered_at: u64) {
        if let Some(fields) = output.as_object_mut() {
            for (key, template) in self.registration.iter().chain(&self.suite_extra) {
                if !fields.contains_key(key) && !self.suite_omitted.contains(key) {
                    let template = self.suite_extra.get(key).unwrap_or(template);
                    fields.insert(
                        key.clone(),
                        self.materialize(template.clone(), player, registered_at),
                    );
                }
            }
        }
    }

    fn materialize(&self, mut value: Value, player: u64, registered_at: u64) -> Value {
        walk(&mut value, &mut |key, value| {
            if key == "userId" {
                *value = json!(player);
            } else if matches!(key, "createdAt" | "obtainedAt" | "updatedAt")
                && value.as_u64() == Some(self.registered_at)
            {
                *value = json!(registered_at);
            }
        });
        value
    }
}

pub fn import(source: &Path, data: &Path) -> Result<()> {
    let mut bootstrap = Bootstrap::default();
    let mut registration = None;
    let mut suite = None;
    let mut requests = BTreeMap::new();
    let mut reading = None;
    let mut document = String::new();
    for line in BufReader::new(File::open(source).context("open capture")?).lines() {
        let line = line?;
        if let Some(route) = reading {
            ensure!(
                document.len() + line.len() < LIMIT,
                "bootstrap body exceeds 32 MiB"
            );
            document.push_str(&line);
            document.push('\n');
            if line != "}" {
                continue;
            }
            let value: Value = serde_json::from_str(&document).context("decode bootstrap body")?;
            match route {
                "registration" => registration = Some(value),
                "suite" => suite = Some(value),
                "system" => bootstrap.app_versions = value["appVersions"].as_array().cloned(),
                path => {
                    bootstrap.web.insert(path.to_owned(), value);
                }
            }
            reading = None;
            document.clear();
            if registration.is_some() && suite.is_some() && bootstrap.app_versions.is_some() {
                break;
            }
            continue;
        }
        let mut fields = line.splitn(5, ' ').skip(3);
        let (Some(id), Some(event)) = (fields.next(), fields.next()) else {
            continue;
        };
        if matches!(event, "response decrypted payload:" | "response JSON body:") {
            reading = requests.remove(id);
            continue;
        }
        let mut parts = event.split_whitespace();
        let route = match (parts.next(), parts.next()) {
            (Some("POST"), Some("/api/user")) if registration.is_none() => Some("registration"),
            (Some("GET"), Some("/api/system")) if bootstrap.app_versions.is_none() => {
                Some("system")
            }
            (Some("GET"), Some(path)) if suite.is_none() => path
                .strip_prefix("/api/suite/user/")
                .filter(|id| id.parse::<u64>().ok().is_some())
                .map(|_| "suite")
                .or_else(|| web_route(path)),
            (Some("GET"), Some(path)) => web_route(path),
            _ => None,
        };
        if let Some(route) = route {
            requests.insert(id.to_owned(), route);
        }
    }
    let registration = registration.context("capture is missing decoded registration")?;
    let source_user = &registration["userRegistration"];
    let mut initial = registration["updatedResources"].clone();
    let mut suite = suite.context("capture is missing the initial user suite")?;
    ensure!(
        source_user["userId"].is_u64()
            && source_user["userId"] == suite["userRegistration"]["userId"]
            && initial["userTutorial"]["tutorialStatus"] == "start"
            && suite["userTutorial"]["tutorialStatus"] == "start",
        "capture must include registration and the first user suite for the same fresh EN account"
    );
    bootstrap.registered_at = source_user["registeredAt"]
        .as_u64()
        .context("missing registration timestamp")?;
    bootstrap.presents = serde_json::from_value(initial["userPresents"].clone())
        .context("decode registration present list")?;
    for resources in [&mut initial, &mut suite] {
        let fields = resources
            .as_object_mut()
            .context("expected user resources")?;
        for name in ["userRegistration", "userPresents", "now"] {
            fields.remove(name);
        }
        walk(resources, &mut |key, value| {
            if key == "userId" {
                *value = json!(0);
            }
        });
    }
    bootstrap.registration = initial.as_object_mut().map(std::mem::take).unwrap();
    let suite = suite.as_object_mut().map(std::mem::take).unwrap();
    bootstrap.suite_omitted = bootstrap
        .registration
        .keys()
        .filter(|key| !suite.contains_key(*key))
        .cloned()
        .collect();
    bootstrap.suite_extra = suite
        .into_iter()
        .filter(|(key, value)| bootstrap.registration.get(key) != Some(value))
        .collect();
    store::write(&data.join(FILE), &serde_json::to_vec(&bootstrap)?)?;
    println!(
        "Imported EN first-boot registration, user suite, and version data into {}",
        data.join(FILE).display()
    );
    Ok(())
}

fn web_route(path: &str) -> Option<&'static str> {
    match path {
        "/json/legals_version.json" => Some("/json/legals_version.json"),
        "/json/legals_us.json" => Some("/json/legals_us.json"),
        "/json/agegate.json" => Some("/json/agegate.json"),
        _ => None,
    }
}
