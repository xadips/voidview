//! Shared text formatting for published data.

use crate::worldstate::data::Reward;

/// `1h 02m` style age of `then` at `now`, both Unix seconds.
pub fn age(now: u64, then: u64) -> String {
    let seconds = now.saturating_sub(then);
    match seconds {
        0..=59 => format!("{seconds}s"),
        60..=3_599 => format!("{}m {:02}s", seconds / 60, seconds % 60),
        3_600..=86_399 => format!("{}h {:02}m", seconds / 3_600, seconds % 3_600 / 60),
        _ => format!("{}d {:02}h", seconds / 86_400, seconds % 86_400 / 3_600),
    }
}

/// Surface-specific countdown precision.
#[derive(Clone, Copy)]
pub enum CountdownStyle {
    Seconds,
    Minutes,
}

/// Format a duration in milliseconds, rounding up to avoid showing zero early.
pub fn countdown(ms: i64, style: CountdownStyle) -> String {
    match style {
        CountdownStyle::Seconds => {
            let seconds = ms.max(0).saturating_add(999) / 1_000;
            let (days, hours, minutes, secs) = (
                seconds / 86_400,
                seconds % 86_400 / 3_600,
                seconds % 3_600 / 60,
                seconds % 60,
            );
            if days > 0 {
                format!("{days}d {hours}h {minutes}m")
            } else if hours > 0 {
                format!("{hours}h {minutes}m {secs}s")
            } else if minutes > 0 {
                format!("{minutes}m {secs}s")
            } else {
                format!("{secs}s")
            }
        }
        CountdownStyle::Minutes => {
            let minutes = ms.max(0).saturating_add(59_999) / 60_000;
            if minutes >= 1_440 {
                let hours = minutes.saturating_add(59) / 60;
                format!("{}d {}h", hours / 24, hours % 24)
            } else if minutes >= 60 {
                format!("{}h {}m", minutes / 60, minutes % 60)
            } else {
                format!("{minutes}m")
            }
        }
    }
}

/// Format a reward with surface-specific credit and empty labels.
pub fn reward_text(reward: &Reward, credit_label: &str, empty: &str) -> String {
    let mut parts = Vec::new();
    if reward.credits > 0 {
        parts.push(format!("{} {credit_label}", reward.credits));
    }
    parts.extend(reward.items.iter().cloned());
    if parts.is_empty() {
        empty.to_owned()
    } else {
        parts.join(", ")
    }
}

/// Format the elapsed fetch time from millisecond timestamps.
pub fn fetched_age(now_ms: i64, fetched_ms: i64, style: CountdownStyle) -> String {
    match style {
        CountdownStyle::Seconds => countdown(now_ms.saturating_sub(fetched_ms), style),
        CountdownStyle::Minutes => {
            let seconds = now_ms.saturating_sub(fetched_ms).max(0) / 1_000;
            if seconds < 60 {
                format!("{seconds}s")
            } else {
                format!("{}m", seconds / 60)
            }
        }
    }
}
