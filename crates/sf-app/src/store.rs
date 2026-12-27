//! Named scenarios in one JSON file, shared by every client of the server.

use crate::scenario::{MatchMode, Scenario, SendMode, Step};
use sf_core::{Error, Result};
use std::{
    io::ErrorKind,
    path::PathBuf,
    sync::{Mutex, MutexGuard},
};

const MAX_SCENARIOS: usize = 500;
const MAX_NAME_CHARS: usize = 100;

/// Keeps scenarios in memory only when it has no file.
pub struct ScenarioStore {
    path: Option<PathBuf>,
    /// Used without a file. The lock also serializes changes to the file.
    memory: Mutex<Vec<Scenario>>,
}

impl ScenarioStore {
    pub fn new(path: Option<PathBuf>) -> Self {
        Self {
            path,
            memory: Mutex::new(vec![example()]),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Vec<Scenario>> {
        self.memory.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn read(&self, memory: &[Scenario]) -> Result<Vec<Scenario>> {
        let Some(path) = &self.path else {
            return Ok(memory.to_vec());
        };
        match std::fs::read(path) {
            // An unreadable file is reported, never replaced.
            Ok(json) => serde_json::from_slice(&json)
                .map_err(|e| Error::Backend(format!("{}: {e}", path.display()))),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(vec![example()]),
            Err(e) => Err(e.into()),
        }
    }

    fn write(&self, memory: &mut Vec<Scenario>, scenarios: Vec<Scenario>) -> Result<()> {
        let Some(path) = &self.path else {
            *memory = scenarios;
            return Ok(());
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json =
            serde_json::to_vec_pretty(&scenarios).map_err(|e| Error::Backend(e.to_string()))?;
        // Renaming replaces the file in one step, so a crash leaves the old or the new content.
        let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
        std::fs::write(&temporary, json)?;
        Ok(std::fs::rename(&temporary, path)?)
    }

    /// In the order they were first saved.
    pub fn list(&self) -> Result<Vec<Scenario>> {
        self.read(&self.lock())
    }

    pub fn get(&self, name: &str) -> Result<Option<Scenario>> {
        Ok(self.list()?.into_iter().find(|s| s.name == name))
    }

    /// Adds the scenario or replaces the one with the same name. Returns whether it is new.
    pub fn save(&self, scenario: Scenario) -> Result<bool> {
        let name = &scenario.name;
        if name.trim() != name || name.is_empty() || name.chars().count() > MAX_NAME_CHARS {
            return Err(Error::Config(format!(
                "a scenario name has 1 to {MAX_NAME_CHARS} characters and no space around it"
            )));
        }
        let mut memory = self.lock();
        let mut scenarios = self.read(&memory)?;
        let known = scenarios.iter().position(|s| s.name == *name);
        match known {
            Some(index) => scenarios[index] = scenario,
            None if scenarios.len() >= MAX_SCENARIOS => {
                return Err(Error::Config(format!(
                    "limit of {MAX_SCENARIOS} scenarios reached"
                )));
            }
            None => scenarios.push(scenario),
        }
        self.write(&mut memory, scenarios)?;
        Ok(known.is_none())
    }

    /// Returns whether there was such a scenario.
    pub fn delete(&self, name: &str) -> Result<bool> {
        let mut memory = self.lock();
        let mut scenarios = self.read(&memory)?;
        let before = scenarios.len();
        scenarios.retain(|s| s.name != name);
        if scenarios.len() == before {
            return Ok(false);
        }
        self.write(&mut memory, scenarios)?;
        Ok(true)
    }
}

/// What a new installation starts with; passes against any echo peer.
fn example() -> Scenario {
    let send = |mode, payload: &str| Step::Send {
        mode,
        payload: payload.into(),
        to: String::new(),
        checksum: None,
        repeat: 0,
        interval_ms: 0,
    };
    let expect = |pattern: &str| Step::Expect {
        mode: MatchMode::Text,
        pattern: pattern.into(),
        timeout: 1500,
        from: String::new(),
        topic: String::new(),
    };
    Scenario {
        name: "루프백 기본 검증".into(),
        proto: Some("tcp".into()),
        steps: vec![
            send(SendMode::Text, "PING_01"),
            expect("PING_01"),
            Step::Delay { ms: 150 },
            send(SendMode::Json, r#"{"id":7,"name":"신호","active":true}"#),
            expect(r#""active":true"#),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(store: &ScenarioStore) {
        let named = |name: &str| Scenario {
            name: name.into(),
            proto: None,
            steps: vec![Step::Loop {
                count: 2,
                steps: 0,
                interval_ms: 0,
            }],
        };
        assert_eq!(store.list().unwrap(), [example()]);
        assert!(store.save(named("가/나 ../x")).unwrap());
        assert!(!store.save(named("가/나 ../x")).unwrap());
        assert!(store.get("가/나 ../x").unwrap().is_some());
        for bad in ["", " x", &"x".repeat(101)] {
            assert!(store.save(named(bad)).is_err());
        }
        assert!(store.delete(&example().name).unwrap());
        assert!(!store.delete(&example().name).unwrap());
        assert_eq!(store.list().unwrap(), [named("가/나 ../x")]);
    }

    #[test]
    fn scenarios_are_saved_replaced_and_deleted() {
        check(&ScenarioStore::new(None));

        let dir = std::env::temp_dir().join(format!("horai-store-{}", std::process::id()));
        let path = dir.join("deep/scenarios.json");
        check(&ScenarioStore::new(Some(path.clone())));
        // Another instance sees the same, and a damaged file is not overwritten.
        let store = ScenarioStore::new(Some(path.clone()));
        assert_eq!(store.list().unwrap().len(), 1);
        std::fs::write(&path, "{").unwrap();
        assert!(store.save(example()).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"{");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
