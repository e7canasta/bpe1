//! Schmitt-trigger debounce for occupancy count.

/// Returns `Some(new_count)` when the occupancy count has been stable
/// for `confirm_ticks` and differs from `emitted_count`.
pub fn debounce_occupancy(
    current: u32,
    pending: &mut u32,
    stable_ticks: &mut u32,
    confirm_ticks: u32,
    emitted: u32,
) -> Option<u32> {
    if current == *pending {
        *stable_ticks += 1;
    } else {
        *pending = current;
        *stable_ticks = 1;
    }
    if *stable_ticks < confirm_ticks {
        return None;
    }
    let confirmed = *pending;
    if confirmed == emitted {
        return None;
    }
    Some(confirmed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debounce_stable_same_count_no_emit() {
        let mut pending = 1u32;
        let mut ticks = 3u32;
        assert_eq!(debounce_occupancy(1, &mut pending, &mut ticks, 3, 1), None);
        assert_eq!(pending, 1);
        assert_eq!(ticks, 4);
    }

    #[test]
    fn debounce_stable_new_count_emits() {
        let mut pending = 0u32;
        let mut ticks = 0u32;
        assert_eq!(debounce_occupancy(1, &mut pending, &mut ticks, 3, 0), None);
        assert_eq!(debounce_occupancy(1, &mut pending, &mut ticks, 3, 0), None);
        assert_eq!(
            debounce_occupancy(1, &mut pending, &mut ticks, 3, 0),
            Some(1)
        );
    }

    #[test]
    fn debounce_resets_on_change() {
        let mut pending = 0u32;
        let mut ticks = 2u32;
        assert_eq!(debounce_occupancy(1, &mut pending, &mut ticks, 3, 0), None);
        assert_eq!(pending, 1);
        assert_eq!(ticks, 1);
        assert_eq!(debounce_occupancy(2, &mut pending, &mut ticks, 3, 1), None);
        assert_eq!(pending, 2);
        assert_eq!(ticks, 1);
    }

    #[test]
    fn debounce_confirms_after_n_ticks() {
        let mut pending = 0u32;
        let mut ticks = 0u32;
        assert_eq!(debounce_occupancy(1, &mut pending, &mut ticks, 3, 0), None);
        assert_eq!(debounce_occupancy(1, &mut pending, &mut ticks, 3, 0), None);
        assert_eq!(
            debounce_occupancy(1, &mut pending, &mut ticks, 3, 0),
            Some(1)
        );
    }
}
