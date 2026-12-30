//! The search for spelling errors.

/// The part of a name that can differ. A larger part connects unrelated names.
const MAX_DIFFERENT_PART: usize = 4;

/// Returns the candidate that looks most like a name. Returns `None` if no candidate
/// is similar.
pub(crate) fn closest<'a>(
    name: &str,
    candidates: impl IntoIterator<Item = &'a str>,
) -> Option<&'a str> {
    // Names in a cluster are ASCII, so the number of bytes is the number of characters.
    let limit = name.len() / MAX_DIFFERENT_PART;
    let lower = name.to_lowercase();
    candidates
        .into_iter()
        .filter(|candidate| *candidate != name && candidate.len().abs_diff(name.len()) <= limit)
        // A difference between capital and small letters is always an error.
        .map(|candidate| (distance(&lower, &candidate.to_lowercase()), candidate))
        .filter(|(distance, _)| *distance <= limit)
        .min()
        .map(|(_, candidate)| candidate)
}

/// Returns the number of characters to insert, remove, replace, or swap with the next
/// one.
fn distance(left: &str, right: &str) -> usize {
    let left: Vec<char> = left.chars().collect();
    let right: Vec<char> = right.chars().collect();
    // Each row contains the distances from a start of `left` to all starts of `right`.
    // The rows change their roles, because a new row for each character takes time.
    let mut before = vec![0; right.len() + 1];
    let mut previous: Vec<usize> = (0..=right.len()).collect();
    let mut current = before.clone();
    for row in 1..=left.len() {
        current[0] = row;
        for column in 1..=right.len() {
            let is_different = left[row - 1] != right[column - 1];
            let mut best = (previous[column - 1] + usize::from(is_different))
                .min(previous[column] + 1)
                .min(current[column - 1] + 1);
            let is_swapped = row > 1
                && column > 1
                && left[row - 1] == right[column - 2]
                && left[row - 2] == right[column - 1];
            if is_swapped {
                best = best.min(before[column - 2] + 1);
            }
            current[column] = best;
        }
        std::mem::swap(&mut before, &mut previous);
        std::mem::swap(&mut previous, &mut current);
    }
    previous[right.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_distance_counts_the_changes() {
        for (left, right, expected) in [
            ("", "", 0),
            ("abc", "", 3),
            ("", "abc", 3),
            ("kitten", "sitting", 3),
            ("settings", "setings", 1),
            ("fast", "fats", 1),
            ("ab", "ba", 1),
        ] {
            assert_eq!(distance(left, right), expected, "{left} {right}");
        }
    }

    #[test]
    fn only_a_small_change_is_a_spelling_error() {
        let names = ["api-settings", "web-settings", "tls"];
        assert_eq!(closest("api-setings", names), Some("api-settings"));
        assert_eq!(closest("api-config", names), None);
        assert_eq!(closest("tl", names), None);
        assert_eq!(closest("TLS", names), Some("tls"));
        // The same name is not a spelling error.
        assert_eq!(closest("api-settings", ["api-settings"]), None);
    }
}
