#[kani::proof]
fn reconciler_backoff() {
    let previous: u32 = kani::any();
    let (count, skip) = next_error_backoff(previous);
    let expected_count = (u64::from(previous) + 1).min(u64::from(u32::MAX));
    assert!(
        u64::from(count) == expected_count,
        "failure count advances or saturates"
    );
    let expected_skip = match previous {
        0 => 1,
        1 => 2,
        2 => 4,
        _ => 8,
    };
    assert!(
        skip == expected_skip,
        "error backoff follows capped doubling schedule"
    );
    assert!(backoff_ticks(0) == 0, "zero failures skip no ticks");
    kani::cover!(previous == u32::MAX, "u32 saturation boundary");
}
