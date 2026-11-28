//! Listening statistics and the self-adjusting rating model.
//!
//! Every time a song stops playing we store one "play" row: how much of the song was really
//! heard (seeking does not count), and why it ended (finished / skipped / app stopped).
//!
//! * A play counts as a **listen** when at least 80% of the song was heard.
//! * A **skip** is moving on to another song before reaching 80%.
//! * The **rating** (1–5 stars) is a time-weighted average of how each play went: full listens
//!   push it up, early skips pull it down, and older plays slowly matter less (90-day
//!   half-life), so ratings follow how your taste changes over time. A manual rating acts as
//!   the starting point that listening behaviour then nudges.

use serde::{Deserialize, Serialize};

pub const LISTEN_THRESHOLD: f64 = 0.8;
const HALF_LIFE_DAYS: f64 = 90.0;
const NEUTRAL_PRIOR: f64 = 0.5; // = 3 stars
const NEUTRAL_PRIOR_WEIGHT: f64 = 1.5;
const MANUAL_PRIOR_WEIGHT: f64 = 4.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    /// Played to the end of the file.
    Complete,
    /// User moved on to something else.
    Skip,
    /// Playback stopped without a decision (app closed, queue cleared…).
    Stop,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Complete => "complete",
            Outcome::Skip => "skip",
            Outcome::Stop => "stop",
        }
    }
    pub fn parse(s: &str) -> Outcome {
        match s {
            "complete" => Outcome::Complete,
            "skip" => Outcome::Skip,
            _ => Outcome::Stop,
        }
    }
}

#[derive(Debug, Clone)]
pub struct PlayRec {
    pub started_at: i64,
    pub listened: f64,
    pub fraction: f64,
    pub outcome: Outcome,
    pub manual: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackStats {
    /// Number of times the song was started.
    pub plays: u32,
    /// Plays where ≥ 80% was heard.
    pub listens: u32,
    /// Plays abandoned before 80%.
    pub skips: u32,
    /// Average share of the song that was heard (0..1), over decided plays.
    pub avg_fraction: f64,
    /// Total seconds listened.
    pub listen_time: f64,
    pub last_played: Option<i64>,
    pub first_played: Option<i64>,
    /// Effective rating 1..5 (manual rating adjusted by behaviour, or learned).
    pub rating: f64,
    /// Rating learned purely from behaviour (ignores the manual rating).
    pub auto_rating: f64,
    pub manual_rating: Option<f64>,
    /// How much evidence the rating is based on (sum of play weights).
    pub confidence: f64,
}

/// How good a single play was for the song, 0..1 — or `None` if it says nothing.
fn play_signal(p: &PlayRec) -> Option<f64> {
    if p.fraction >= LISTEN_THRESHOLD {
        return Some(1.0);
    }
    match p.outcome {
        // Closing the app mid-song is not a judgement on the song.
        Outcome::Stop => None,
        // Skipped (or seeked to the end): 0 if dropped in the first 10%, rising to 1 at 80%.
        _ => Some(((p.fraction - 0.1) / (LISTEN_THRESHOLD - 0.1)).clamp(0.0, 1.0)),
    }
}

fn score(plays: &[PlayRec], prior: f64, prior_weight: f64, now: i64) -> (f64, f64) {
    let mut num = prior * prior_weight;
    let mut den = prior_weight;
    let mut evidence = 0.0;
    for p in plays {
        let Some(signal) = play_signal(p) else { continue };
        let age_days = ((now - p.started_at).max(0) as f64) / 86_400.0;
        let mut w = 0.5f64.powf(age_days / HALF_LIFE_DAYS);
        // Choosing a song yourself and hearing it out is a stronger "I like this".
        if p.manual && signal >= 1.0 {
            w *= 1.25;
        }
        num += w * signal;
        den += w;
        evidence += w;
    }
    (num / den, evidence)
}

fn to_stars(score: f64) -> f64 {
    let stars = 1.0 + 4.0 * score.clamp(0.0, 1.0);
    (stars * 100.0).round() / 100.0
}

pub fn compute(plays: &[PlayRec], manual: Option<f64>, now: i64) -> TrackStats {
    let mut s = TrackStats { manual_rating: manual, ..Default::default() };
    let mut frac_sum = 0.0;
    let mut frac_n = 0u32;
    for p in plays {
        s.plays += 1;
        s.listen_time += p.listened.max(0.0);
        if p.fraction >= LISTEN_THRESHOLD {
            s.listens += 1;
        } else if p.outcome == Outcome::Skip {
            s.skips += 1;
        }
        if p.outcome != Outcome::Stop || p.fraction >= LISTEN_THRESHOLD {
            frac_sum += p.fraction.clamp(0.0, 1.0);
            frac_n += 1;
        }
        s.last_played = Some(s.last_played.map_or(p.started_at, |x| x.max(p.started_at)));
        s.first_played = Some(s.first_played.map_or(p.started_at, |x| x.min(p.started_at)));
    }
    s.avg_fraction = if frac_n > 0 { frac_sum / frac_n as f64 } else { 0.0 };

    let (auto, evidence) = score(plays, NEUTRAL_PRIOR, NEUTRAL_PRIOR_WEIGHT, now);
    s.auto_rating = to_stars(auto);
    s.confidence = (evidence * 100.0).round() / 100.0;
    s.rating = match manual {
        Some(m) => {
            let prior = ((m - 1.0) / 4.0).clamp(0.0, 1.0);
            to_stars(score(plays, prior, MANUAL_PRIOR_WEIGHT, now).0)
        }
        None => s.auto_rating,
    };
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = 86_400;

    fn play(days_ago: i64, fraction: f64, outcome: Outcome) -> PlayRec {
        PlayRec {
            started_at: 1_000 * DAY - days_ago * DAY,
            listened: fraction * 200.0,
            fraction,
            outcome,
            manual: false,
        }
    }

    #[test]
    fn unplayed_is_neutral() {
        let s = compute(&[], None, 1_000 * DAY);
        assert_eq!(s.rating, 3.0);
        assert_eq!(s.plays, 0);
    }

    #[test]
    fn listens_raise_and_skips_lower() {
        let now = 1_000 * DAY;
        let loved = compute(&[play(1, 1.0, Outcome::Complete), play(2, 0.95, Outcome::Complete), play(3, 1.0, Outcome::Complete)], None, now);
        assert!(loved.rating > 4.0, "{}", loved.rating);
        assert_eq!(loved.listens, 3);

        let hated = compute(&[play(1, 0.03, Outcome::Skip), play(2, 0.05, Outcome::Skip), play(3, 0.08, Outcome::Skip)], None, now);
        assert!(hated.rating < 2.0, "{}", hated.rating);
        assert_eq!(hated.skips, 3);
        assert_eq!(hated.listens, 0);
    }

    #[test]
    fn eighty_percent_counts_as_listen_even_if_skipped() {
        let s = compute(&[play(0, 0.85, Outcome::Skip)], None, 1_000 * DAY);
        assert_eq!(s.listens, 1);
        assert_eq!(s.skips, 0);
    }

    #[test]
    fn stopping_the_app_is_not_a_skip() {
        let s = compute(&[play(0, 0.3, Outcome::Stop)], None, 1_000 * DAY);
        assert_eq!(s.skips, 0);
        assert_eq!(s.rating, 3.0);
    }

    #[test]
    fn old_behaviour_fades() {
        let now = 1_000 * DAY;
        // Loved a year ago, skipped lately.
        let mut plays: Vec<_> = (0..6).map(|i| play(365 + i, 1.0, Outcome::Complete)).collect();
        plays.extend((0..3).map(|i| play(i, 0.05, Outcome::Skip)));
        let s = compute(&plays, None, now);
        assert!(s.rating < 3.0, "{}", s.rating);
    }

    #[test]
    fn manual_rating_is_a_starting_point() {
        let now = 1_000 * DAY;
        let s = compute(&[], Some(5.0), now);
        assert_eq!(s.rating, 5.0);
        let skipped: Vec<_> = (0..8).map(|i| play(i, 0.02, Outcome::Skip)).collect();
        let s = compute(&skipped, Some(5.0), now);
        assert!(s.rating < 4.0, "{}", s.rating);
    }
}
