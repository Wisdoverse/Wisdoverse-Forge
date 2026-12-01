//! Single source of truth for the signed-envelope replay window shared by the
//! event, orchestration-result, and credential consumers.
//!
//! The bound is skew tolerance (applied on BOTH sides of `now`), not expiry: an
//! envelope is accepted when its timestamp is within ±[`TIMESTAMP_REPLAY_WINDOW_SECS`]
//! of the consumer's clock. Keeping the rule in one pure, clock-injected
//! function lets the exact boundary be tested deterministically instead of
//! racing `Utc::now()` from a test (which made the per-consumer edge tests
//! flaky: stamping an event at exactly `now - WINDOW` and then re-reading the
//! clock one second later pushed it outside the window).

/// Accept signed envelopes whose `timestamp` is within ±5 minutes of the
/// consumer's clock. Same window across every signed-envelope consumer.
pub const TIMESTAMP_REPLAY_WINDOW_SECS: i64 = 300;

/// `true` when `timestamp` is within ±[`TIMESTAMP_REPLAY_WINDOW_SECS`] of
/// `now_secs` (inclusive on both edges). Pure and clock-injected so the
/// boundary is deterministically testable — callers pass `Utc::now().timestamp()`.
///
/// `timestamp` is unauthenticated input (checked before the HMAC), so the
/// distance is computed with `abs_diff`: it cannot overflow for any pair of
/// `i64` values, where `(now - timestamp).abs()` panics or wraps.
pub fn within_replay_window(now_secs: i64, timestamp: i64) -> bool {
    now_secs.abs_diff(timestamp) <= TIMESTAMP_REPLAY_WINDOW_SECS as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// Any `i64`, biased toward the values where overflow and off-by-one bugs live.
    fn edge_biased_i64() -> impl Strategy<Value = i64> {
        prop_oneof![Just(i64::MIN), Just(i64::MAX), Just(0), Just(1), Just(-1), any::<i64>()]
    }

    /// A timestamp for a given `now`: the window edges, the type edges, or anything.
    fn timestamp_near(now: i64) -> impl Strategy<Value = i64> {
        let w = TIMESTAMP_REPLAY_WINDOW_SECS;
        prop_oneof![
            Just(now.saturating_sub(w)),
            Just(now.saturating_add(w)),
            Just(now.saturating_sub(w + 1)),
            Just(now.saturating_add(w + 1)),
            edge_biased_i64(),
        ]
    }

    proptest! {
        #[test]
        fn prop_parsing_bounds_replay_window_matches_wide_arithmetic(
            (now, timestamp) in edge_biased_i64().prop_flat_map(|now| (Just(now), timestamp_near(now)))
        ) {
            let reference =
                (i128::from(now) - i128::from(timestamp)).abs() <= i128::from(TIMESTAMP_REPLAY_WINDOW_SECS);
            prop_assert_eq!(within_replay_window(now, timestamp), reference);
        }
    }

    #[test]
    fn boundary_is_inclusive_and_symmetric() {
        // A fixed reference instant: no wall-clock read, so the exact edge is
        // pinned deterministically.
        let now = 1_700_000_000;

        // Exactly WINDOW seconds old, and exactly WINDOW ahead (clock skew):
        // both inclusive, both accepted.
        assert!(within_replay_window(now, now - TIMESTAMP_REPLAY_WINDOW_SECS));
        assert!(within_replay_window(now, now + TIMESTAMP_REPLAY_WINDOW_SECS));

        // One second past the bound on either side: rejected.
        assert!(!within_replay_window(now, now - TIMESTAMP_REPLAY_WINDOW_SECS - 1));
        assert!(!within_replay_window(now, now + TIMESTAMP_REPLAY_WINDOW_SECS + 1));

        // Dead centre.
        assert!(within_replay_window(now, now));
    }
}
