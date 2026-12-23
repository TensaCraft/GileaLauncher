//! Minecraft version numbers, as the backend and the UI compare them.

/// Whether `version` is a plain dotted Minecraft version (`26.3`, `26.4.1`): nothing else may
/// become part of a path.
pub fn game_version(version: &str) -> bool {
    let parts: Vec<&str> = version.split('.').collect();
    (2..=4).contains(&parts.len())
        && parts.iter().all(|p| (1..=4).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()))
}

/// A version's numbers, to compare by (empty when it is no version).
pub fn numbers(version: &str) -> Vec<u32> {
    if !game_version(version) {
        return Vec::new();
    }
    version.split('.').filter_map(|p| p.parse().ok()).collect()
}

/// Whether version `a` comes after `b`, number by number (26.10 after 26.9, 26.4.1 after 26.4);
/// false when either is no version.
pub fn newer(a: &str, b: &str) -> bool {
    let (a, b) = (numbers(a), numbers(b));
    !b.is_empty() && a > b
}
