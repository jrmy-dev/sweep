use std::fs;
use std::io;

use serde::{Deserialize, Serialize};

use crate::State;

pub const GB: u64 = 1024 * 1024 * 1024;

const MAX_DAYS: u64 = 3650;
const MAX_GB: u64 = 1_000_000;

/// User settings, stored as `config.toml` in the state directory. Missing keys fall back to defaults,
/// so a config written by an older version keeps working.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// When false the daemon only scans and reports; nothing is cleaned without a manual run.
    pub auto_clean: bool,
    /// Labels of the candidates the daemon may clean (e.g. "Temp files"). Opt-in per rule: with an
    /// empty list `auto_clean` cleans nothing. A manual `sweep clean --apply` ignores this list.
    pub auto_clean_rules: Vec<String>,
    /// Most the daemon may quarantine or free in one pass, so a wrong verdict has a bounded cost.
    pub max_auto_bytes_per_tick_gb: u64,
    pub scan_interval_minutes: u64,
    pub quarantine_days: u64,
    /// Below this much free space the daemon raises an alert.
    pub alert_free_gb: u64,
    /// Below this much free space quarantined items are purged immediately instead of after `quarantine_days`.
    pub force_free_gb: u64,
    pub worktree_min_age_days: u64,
    pub temp_min_age_days: u64,
    pub transcript_min_age_days: u64,
    /// After Docker's data disk is compacted, start the containers that were running before it.
    /// Docker itself only brings back those with a restart policy.
    pub restart_containers: bool,
    /// Lets the desktop app send `review` items' metadata to the Claude API for a second
    /// opinion. Off by default; the opinion never changes a verdict or what gets cleaned.
    pub ai_review: bool,
    /// Lets the desktop app ask GitHub for a newer version shortly after it starts, then daily.
    pub check_updates: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            auto_clean: false,
            auto_clean_rules: Vec::new(),
            max_auto_bytes_per_tick_gb: 20,
            scan_interval_minutes: 30,
            quarantine_days: 7,
            alert_free_gb: 50,
            force_free_gb: 25,
            worktree_min_age_days: 3,
            temp_min_age_days: 7,
            transcript_min_age_days: 14,
            restart_containers: true,
            ai_review: false,
            check_updates: true,
        }
    }
}

impl Config {
    pub fn load(state: &State) -> io::Result<Self> {
        match fs::read_to_string(state.root.join("config.toml")) {
            Ok(text) => toml::from_str::<Self>(&text).map(Self::clamped).map_err(io::Error::other),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }

    /// A zero age would make everything "stale" the moment it is written, and a zero interval
    /// would spin the daemon; a hand-edited file must not be able to ask for either. The upper
    /// bounds keep every value far from overflowing once converted to seconds or bytes.
    fn clamped(self) -> Self {
        Self {
            max_auto_bytes_per_tick_gb: self.max_auto_bytes_per_tick_gb.min(MAX_GB),
            // At most a week between two passes.
            scan_interval_minutes: self.scan_interval_minutes.clamp(5, 10_080),
            quarantine_days: self.quarantine_days.clamp(1, MAX_DAYS),
            alert_free_gb: self.alert_free_gb.min(MAX_GB),
            force_free_gb: self.force_free_gb.min(MAX_GB),
            worktree_min_age_days: self.worktree_min_age_days.clamp(1, MAX_DAYS),
            temp_min_age_days: self.temp_min_age_days.clamp(1, MAX_DAYS),
            transcript_min_age_days: self.transcript_min_age_days.clamp(1, MAX_DAYS),
            ..self
        }
    }

    /// Writes the clamped values, so what is stored is what the next `load` returns.
    pub fn save(&self, state: &State) -> io::Result<()> {
        fs::create_dir_all(&state.root)?;
        let text = toml::to_string_pretty(&self.clone().clamped()).map_err(io::Error::other)?;
        fs::write(state.root.join("config.toml"), text)
    }

    pub fn apply_to(&self, scan: &mut sweep_core::ScanConfig) {
        let days = |d: u64| std::time::Duration::from_secs(d.saturating_mul(86_400));
        scan.worktree_min_age = days(self.worktree_min_age_days);
        scan.temp_min_age = days(self.temp_min_age_days);
        scan.transcript_min_age = days(self.transcript_min_age_days);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_file_keeps_defaults_for_missing_keys() {
        let config: Config = toml::from_str("auto_clean = true\nquarantine_days = 3\n").unwrap();
        assert!(config.auto_clean);
        assert_eq!(config.quarantine_days, 3);
        assert_eq!(config.alert_free_gb, Config::default().alert_free_gb);
        assert!(config.auto_clean_rules.is_empty());
        assert_eq!(config.max_auto_bytes_per_tick_gb, 20);
        assert!(config.check_updates);
    }

    #[test]
    fn an_older_config_turns_update_checks_on() {
        let older = "auto_clean = false\nauto_clean_rules = []\nscan_interval_minutes = 30\nai_review = true\n";
        assert!(toml::from_str::<Config>(older).unwrap().check_updates);
        assert!(!toml::from_str::<Config>("check_updates = false\n").unwrap().check_updates);
    }

    #[test]
    fn load_clamps_values_that_would_make_cleaning_immediate() {
        let root = std::env::temp_dir().join(format!("sweep-config-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let state = State { root: root.clone() };
        assert_eq!(Config::load(&state).unwrap(), Config::default());

        let zeros = "temp_min_age_days = 0\ntranscript_min_age_days = 0\nworktree_min_age_days = 0\nquarantine_days = 0\nscan_interval_minutes = 0\nauto_clean_rules = [\"Temp files\"]\n";
        fs::write(root.join("config.toml"), zeros).unwrap();
        let config = Config::load(&state).unwrap();
        assert_eq!(
            (config.temp_min_age_days, config.transcript_min_age_days, config.worktree_min_age_days, config.quarantine_days),
            (1, 1, 1, 1)
        );
        assert_eq!(config.scan_interval_minutes, 5);
        assert_eq!(config.auto_clean_rules, ["Temp files"]);

        fs::write(root.join("config.toml"), "temp_min_age_days = 30\nscan_interval_minutes = 60\n").unwrap();
        let config = Config::load(&state).unwrap();
        assert_eq!((config.temp_min_age_days, config.scan_interval_minutes), (30, 60));

        // `save` clamps too, and nothing derived from an absurd value overflows.
        let huge = Config {
            quarantine_days: u64::MAX,
            temp_min_age_days: u64::MAX,
            scan_interval_minutes: u64::MAX,
            force_free_gb: u64::MAX,
            alert_free_gb: u64::MAX,
            max_auto_bytes_per_tick_gb: u64::MAX,
            ..Config::default()
        };
        huge.apply_to(&mut sweep_core::ScanConfig::from_env().unwrap());
        huge.save(&state).unwrap();
        let config = Config::load(&state).unwrap();
        assert_eq!((config.quarantine_days, config.temp_min_age_days, config.scan_interval_minutes), (3650, 3650, 10_080));
        assert_eq!((config.force_free_gb, config.alert_free_gb, config.max_auto_bytes_per_tick_gb), (1_000_000, 1_000_000, 1_000_000));
        fs::remove_dir_all(&root).unwrap();
    }
}
