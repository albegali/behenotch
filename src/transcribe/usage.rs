//! Monthly session time and cost (AssemblyAI bills streaming by session time).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Default, Serialize, Deserialize, Debug, Clone)]
pub struct UsageTracker {
    /// "YYYY-MM" → seconds of session time.
    pub months: BTreeMap<String, f64>,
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

    pub fn add(&mut self, month: &str, seconds: f64) {
        if seconds > 0.0 {
            *self.months.entry(month.to_string()).or_default() += seconds;
            self.save();
        }
    }

    pub fn hours(&self, month: &str) -> f64 {
        self.months.get(month).copied().unwrap_or(0.0) / 3600.0
    }

    pub fn cost(&self, month: &str, rate_per_hour: f64) -> f64 {
        self.hours(month) * rate_per_hour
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
    fn months_roll_over_and_budget_thresholds() {
        let mut u = UsageTracker::default();
        let nov = month_key(chrono::Local.with_ymd_and_hms(2026, 11, 30, 23, 59, 0).unwrap());
        let dec = month_key(chrono::Local.with_ymd_and_hms(2026, 12, 1, 0, 1, 0).unwrap());
        assert_eq!(nov, "2026-11");
        assert_eq!(dec, "2026-12");
        u.add(&nov, 31.2 * 3600.0);
        assert!((u.cost(&nov, 0.27) - 8.424).abs() < 1e-9);
        assert_eq!(u.hours(&dec), 0.0, "a new month starts at zero");
        assert_eq!(u.budget(&nov, 0.27, 15.0), Budget::Ok);
        u.add(&nov, 14.0 * 3600.0); // 45.2 h ≈ $12.20 (81 %)
        assert_eq!(u.budget(&nov, 0.27, 15.0), Budget::Warning);
        u.add(&nov, 12.0 * 3600.0); // 57.2 h ≈ $15.44
        assert_eq!(u.budget(&nov, 0.27, 15.0), Budget::Reached);
        assert_eq!(u.budget(&dec, 0.27, 0.01), Budget::Ok);
        u.add(&dec, 60.0);
        assert_eq!(u.budget(&dec, 0.42, 0.001), Budget::Reached);
    }
}
