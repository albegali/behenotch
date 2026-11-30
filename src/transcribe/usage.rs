//! Monthly session time and cost (AssemblyAI bills streaming by session time).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Default, Serialize, Deserialize, Debug, Clone)]
pub struct UsageTracker {
    /// "YYYY-MM" → seconds of session time (all streams).
    pub months: BTreeMap<String, f64>,
    /// "YYYY-MM" → dollars, each stream at its own rate (the microphone has no speaker labels).
    #[serde(default)]
    pub costs: BTreeMap<String, f64>,
    #[serde(skip)]
    path: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Budget {
    Ok,
    /// 80 % or more of the monthly budget used.
    Warning,
    /// The budget is used up: Start is blocked unless overridden for one session.
    Reached,
}

pub fn month_key(t: chrono::DateTime<chrono::Local>) -> String {
    t.format("%Y-%m").to_string()
}

impl UsageTracker {
    pub fn load(dir: &Path) -> Self {
        let path = dir.join("transcription-usage.json");
        let mut u: UsageTracker = std::fs::read_to_string(&path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        u.path = Some(path);
        u
    }

    fn save(&self) {
        if let Some(p) = &self.path {
            if let Ok(t) = serde_json::to_string_pretty(self) {
                let tmp = p.with_extension("tmp");
                if std::fs::write(&tmp, t).is_ok() {
                    let _ = std::fs::rename(tmp, p);
                }
            }
        }
    }

    pub fn add(&mut self, month: &str, seconds: f64, rate_per_hour: f64) {
        if seconds > 0.0 {
            // Months recorded before costs were kept get their cost at today's rate.
            if !self.costs.contains_key(month) {
                let before = self.months.get(month).copied().unwrap_or(0.0) / 3600.0 * rate_per_hour;
                self.costs.insert(month.to_string(), before);
            }
            *self.months.entry(month.to_string()).or_default() += seconds;
            *self.costs.entry(month.to_string()).or_default() += seconds / 3600.0 * rate_per_hour;
            self.save();
        }
    }

    pub fn hours(&self, month: &str) -> f64 {
        self.months.get(month).copied().unwrap_or(0.0) / 3600.0
    }

    pub fn cost(&self, month: &str, rate_per_hour: f64) -> f64 {
        self.costs.get(month).copied().unwrap_or_else(|| self.hours(month) * rate_per_hour)
    }

    pub fn budget(&self, month: &str, rate_per_hour: f64, budget: f64) -> Budget {
        let c = self.cost(month, rate_per_hour);
        if budget <= 0.0 || c >= budget {
            Budget::Reached
        } else if c >= budget * 0.8 {
            Budget::Warning
        } else {
            Budget::Ok
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn usage_is_saved_and_old_months_get_a_cost() {
        let dir = std::env::temp_dir().join(format!("bn-usage-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let _ = std::fs::remove_file(dir.join("transcription-usage.json"));
        let mut u = UsageTracker::load(&dir);
        u.add("2026-10", 0.0, 0.42); // nothing to count
        assert!(u.months.is_empty());
        u.add("2026-10", 1800.0, 0.42);
        let back = UsageTracker::load(&dir);
        assert!((back.cost("2026-10", 1.0) - 0.21).abs() < 1e-9);
        // A file from before costs were kept: the first new session prices the old hours too.
        std::fs::write(dir.join("transcription-usage.json"), r#"{"months":{"2026-09":3600.0}}"#).unwrap();
        let mut old = UsageTracker::load(&dir);
        assert!((old.cost("2026-09", 0.30) - 0.30).abs() < 1e-9);
        old.add("2026-09", 3600.0, 0.42);
        assert!((old.cost("2026-09", 0.0) - 0.84).abs() < 1e-9);
        assert_eq!(old.budget("2026-09", 0.42, 0.0), Budget::Reached, "no budget means blocked");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn months_roll_over_and_budget_thresholds() {
        let mut u = UsageTracker::default();
        let nov = month_key(chrono::Local.with_ymd_and_hms(2026, 11, 30, 23, 59, 0).unwrap());
        let dec = month_key(chrono::Local.with_ymd_and_hms(2026, 12, 1, 0, 1, 0).unwrap());
        assert_eq!(nov, "2026-11");
        assert_eq!(dec, "2026-12");
        u.add(&nov, 31.2 * 3600.0, 0.27);
        assert!((u.cost(&nov, 0.27) - 8.424).abs() < 1e-9);
        assert_eq!(u.hours(&dec), 0.0, "a new month starts at zero");
        assert_eq!(u.budget(&nov, 0.27, 15.0), Budget::Ok);
        u.add(&nov, 14.0 * 3600.0, 0.27); // 45.2 h ≈ $12.20 (81 %)
        assert_eq!(u.budget(&nov, 0.27, 15.0), Budget::Warning);
        u.add(&nov, 12.0 * 3600.0, 0.27); // 57.2 h ≈ $15.44
        assert_eq!(u.budget(&nov, 0.27, 15.0), Budget::Reached);
        assert_eq!(u.budget(&dec, 0.27, 0.01), Budget::Ok);
        u.add(&dec, 60.0, 0.42);
        assert_eq!(u.budget(&dec, 0.42, 0.001), Budget::Reached);
        // Two streams at different rates: microphone $0.30/h, call audio $0.42/h.
        let jan = "2027-01";
        u.add(jan, 3600.0, 0.30);
        u.add(jan, 3600.0, 0.42);
        assert!((u.cost(jan, 0.42) - 0.72).abs() < 1e-9);
        assert!((u.hours(jan) - 2.0).abs() < 1e-9);
    }
}
