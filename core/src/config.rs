//! Persistent settings and state (`config.json` in the config dir, D8).

use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::api::{GameFilterMode, IpsetMode, Settings, StrategyResult, UserLists};

pub const CONFIG_VERSION: u32 = 2;
pub const DEFAULT_GAME_PORTS: &str = "1024-65535";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub config_version: u32,
    /// Bundle version in use.
    pub current_version: Option<String>,
    /// The user picked an older version: update checks don't switch away from it (D26).
    pub pinned: bool,
    pub active_strategy: Option<String>,
    pub game_filter: GameFilterMode,
    /// Last non-off mode, restored by the tray toggle.
    pub last_game_filter: GameFilterMode,
    pub game_tcp_ports: String,
    pub game_udp_ports: String,
    /// Adds Minecraft's port (TCP 25565) on top of the strategy, independent of the game filter.
    pub minecraft: bool,
    /// Extra ports to bypass, in `validate_port_ranges` form; empty = none.
    pub custom_tcp_ports: String,
    pub custom_udp_ports: String,
    pub ipset_mode: IpsetMode,
    /// Chosen fake per slot (file name without `.bin`); `None` = the bundle's own `ACTIVE_*` file.
    pub fake_discord_udp: Option<String>,
    pub fake_game_udp: Option<String>,
    /// Upstream 2.x YouTube WS mode name; ignored by 1.x bundles.
    pub youtube_ws_mode: String,
    pub user_lists: UserLists,
    pub settings: Settings,
    /// Key: `<bundle version>/<strategy name>`.
    pub strategy_results: BTreeMap<String, StrategyResult>,
    pub first_run_done: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            config_version: CONFIG_VERSION,
            current_version: None,
            pinned: false,
            active_strategy: None,
            game_filter: GameFilterMode::Off,
            last_game_filter: GameFilterMode::All,
            game_tcp_ports: DEFAULT_GAME_PORTS.into(),
            game_udp_ports: DEFAULT_GAME_PORTS.into(),
            minecraft: false,
            custom_tcp_ports: String::new(),
            custom_udp_ports: String::new(),
            ipset_mode: IpsetMode::Loaded,
            fake_discord_udp: None,
            fake_game_udp: None,
            youtube_ws_mode: crate::upstream::youtube_ws::DEFAULT_MODE.into(),
            user_lists: UserLists::default(),
            settings: Settings::default(),
            strategy_results: BTreeMap::new(),
            first_run_done: false,
        }
    }
}

pub fn result_key(bundle_version: &str, strategy_name: &str) -> String {
    format!("{bundle_version}/{strategy_name}")
}

impl Config {
    /// Loads the config. A missing file gives defaults; a corrupt one is moved aside and defaults are used.
    pub fn load(path: &Path) -> Self {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Self::default(),
            Err(error) => {
                tracing::warn!("cannot read config {}: {error}", path.display());
                return Self::default();
            }
        };
        let parsed = serde_json::from_str::<serde_json::Value>(&text)
            .map(migrate)
            .and_then(serde_json::from_value::<Config>);
        match parsed {
            Ok(mut config) => {
                if config.config_version > CONFIG_VERSION {
                    tracing::warn!(
                        "config version {} is newer than supported {CONFIG_VERSION}",
                        config.config_version
                    );
                }
                config.config_version = CONFIG_VERSION;
                config
            }
            Err(error) => {
                tracing::warn!("corrupt config {}: {error}; using defaults", path.display());
                let _ = std::fs::rename(path, path.with_extension("json.corrupt"));
                Self::default()
            }
        }
    }

    /// Atomic save (write temp + rename).
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
        let temp_path = path.with_extension("json.tmp");
        std::fs::write(&temp_path, text)?;
        std::fs::rename(&temp_path, path)
    }
}

/// Upgrades an older config JSON to the current shape, keyed on `config_version`.
fn migrate(mut json: serde_json::Value) -> serde_json::Value {
    let version = json
        .get("config_version")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(1);
    if version < 2 {
        // v1 stored user lists as plain strings; v2 entries are `{ value, enabled }`.
        if let Some(lists) = json
            .get_mut("user_lists")
            .and_then(serde_json::Value::as_object_mut)
        {
            for entries in lists
                .values_mut()
                .filter_map(serde_json::Value::as_array_mut)
            {
                for entry in entries.iter_mut() {
                    if let Some(value) = entry.as_str() {
                        *entry = serde_json::json!({ "value": value, "enabled": true });
                    }
                }
            }
        }
    }
    json
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::ListEntry;

    #[test]
    fn round_trip_and_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        assert_eq!(Config::load(&path), Config::default());

        let mut config = Config {
            active_strategy: Some("general (ALT)".into()),
            ..Default::default()
        };
        config
            .user_lists
            .general
            .push(ListEntry::new("example.com"));
        config.save(&path).unwrap();
        assert_eq!(Config::load(&path), config);
    }

    #[test]
    fn partial_and_corrupt_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        std::fs::write(&path, r#"{"config_version":1,"pinned":true}"#).unwrap();
        let config = Config::load(&path);
        assert!(config.pinned);
        assert_eq!(config.game_tcp_ports, DEFAULT_GAME_PORTS);
        assert!(!config.minecraft);
        assert!(config.custom_tcp_ports.is_empty());

        std::fs::write(
            &path,
            r#"{"config_version":1,"user_lists":{"general":["a.com"],"ipset_exclude":["1.2.3.4"]}}"#,
        )
        .unwrap();
        let config = Config::load(&path);
        assert_eq!(config.config_version, CONFIG_VERSION);
        assert_eq!(config.user_lists.general, vec![ListEntry::new("a.com")]);
        assert_eq!(
            config.user_lists.ipset_exclude,
            vec![ListEntry::new("1.2.3.4")]
        );

        std::fs::write(&path, "{not json").unwrap();
        assert_eq!(Config::load(&path), Config::default());
        assert!(path.with_extension("json.corrupt").exists());
    }
}
