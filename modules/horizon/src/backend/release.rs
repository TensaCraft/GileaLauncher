//! Horizon's signed nightly builds, the newest and the dated ones: their checksums (`SHA256SUMS`),
//! the signature over them, the Minecraft version their `sdk.json` names and the archive of this
//! computer's platform.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use ring::signature::{ED25519, UnparsedPublicKey};
use serde_json::Value;

/// Where the newest nightly's files are (a tag that moves to each new nightly).
pub const NIGHTLY: &str = "https://github.com/horizon-rust/horizon/releases/download/nightly";
/// The newest nightly's release, whose title names its build.
pub const NIGHTLY_RELEASE: &str = "https://api.github.com/repos/horizon-rust/horizon/releases/tags/nightly";
/// The tag the channel's signature (`SHA256SUMS.sig`) names.
pub const NIGHTLY_TAG: &str = "nightly";
/// Where a dated nightly's files are, under its tag.
pub const DOWNLOAD: &str = "https://github.com/horizon-rust/horizon/releases/download";
/// The tags of the dated nightlies Horizon still keeps (a week of them).
pub const DATED_REFS: &str =
    "https://api.github.com/repos/horizon-rust/horizon/git/matching-refs/tags/nightly-2";
/// The most dated nightlies looked at.
const MOST_DATED: usize = 8;

/// The public keys Horizon signs its releases with (their `crates/horizon-release-sign/release-keys.txt`).
const RELEASE_KEYS: [&str; 2] = [
    // 2026-10-19: GitHub's release environment.
    "MU4oiIQcCxkZvbwSjjXs7SySCuM6ywRQ3nGaJYZG0gw=",
    // 2026-12-06: GitLab's release environment.
    "m++JJAsVOqwwVfOArWR4yvwctB7mxJbeapvFs2ZcUfw=",
];

/// Whether one of Horizon's keys signed checksums `sums` of release `tag`: `sig` is the base64
/// Ed25519 signature over `horizon release <tag>\n` followed by the checksums.
pub fn signed(tag: &str, sums: &[u8], sig: &str) -> bool {
    let Ok(sig) = STANDARD.decode(sig.trim()) else { return false };
    let mut message = format!("horizon release {tag}\n").into_bytes();
    message.extend_from_slice(sums);
    RELEASE_KEYS
        .iter()
        .filter_map(|key| STANDARD.decode(key).ok())
        .any(|key| UnparsedPublicKey::new(&ED25519, key).verify(&message, &sig).is_ok())
}

/// The build a nightly's release title names, strictly (their `nightly_title_version`):
/// `Nightly 2026-11-05 · 66f3981` is `nightly-2026-11-05-66f3981`.
pub fn title_version(title: &str) -> Option<String> {
    let (date, commit) = title.strip_prefix("Nightly ")?.split_once(" · ")?;
    let commit_ok = (7..=40).contains(&commit.len()) && lower_hex(commit);
    (is_date(date) && commit_ok).then(|| format!("nightly-{date}-{commit}"))
}

/// `YYYY-MM-DD`, by its shape.
fn is_date(date: &str) -> bool {
    date.len() == 10
        && date
            .bytes()
            .enumerate()
            .all(|(i, b)| if i == 4 || i == 7 { b == b'-' } else { b.is_ascii_digit() })
}

fn lower_hex(text: &str) -> bool {
    text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// `nightly-YYYY-MM-DD`, a dated nightly's tag.
fn dated_tag(tag: &str) -> bool {
    tag.strip_prefix("nightly-").is_some_and(is_date)
}

/// Whether Horizon signed the checksums `sums` of the dated nightly `tag` built from `commit`
/// (its signature, `SHA256SUMS.v2.sig`, names the tag and the commit's first seven digits).
pub fn dated_signed(tag: &str, commit: &str, sums: &[u8], sig: &str) -> bool {
    dated_tag(tag)
        && commit.len() == 40
        && lower_hex(commit)
        && signed(&format!("{tag}-{}", &commit[..7]), sums, sig)
}

/// Whether `version` is a plain dotted Minecraft version (`26.3`, `26.4.1`): nothing else may
/// become part of a path.
pub fn game_version(version: &str) -> bool {
    let parts: Vec<&str> = version.split('.').collect();
    (2..=4).contains(&parts.len())
        && parts.iter().all(|p| (1..=4).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()))
}

/// The Minecraft version and the commit a build's `sdk.json` names.
pub fn sdk_game(sdk: &[u8]) -> Option<(String, String)> {
    let sdk: Value = serde_json::from_slice(sdk).ok()?;
    let game = sdk["build"]["game"].as_str().filter(|g| game_version(g))?;
    let commit = sdk["build"]["commit"].as_str().filter(|c| c.len() == 40 && lower_hex(c))?;
    Some((game.to_string(), commit.to_string()))
}

/// The dated nightlies' tags in GitHub's `matching-refs` answer, newest first.
pub fn dated_tags(refs: &Value) -> Vec<String> {
    let mut tags: Vec<String> = refs
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| r["ref"].as_str()?.strip_prefix("refs/tags/"))
        .filter(|tag| dated_tag(tag))
        .map(str::to_string)
        .collect();
    // The dates' shape makes their text order their order.
    tags.sort_unstable_by(|a, b| b.cmp(a));
    tags.dedup();
    tags.truncate(MOST_DATED);
    tags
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

/// Whether Horizon signed the checksums `sums` of the nightly titled `title`. Its own build's
/// signature (`v2`, `SHA256SUMS.v2.sig`) is checked when the title names the build and it has one,
/// so an older nightly cannot pass for tonight's. Otherwise the channel's (`v1`, `SHA256SUMS.sig`)
/// is checked: nightlies before 2026-11-04 carry only that one, and Horizon drops it around
/// January 2027 (their `docs/security.md`).
pub fn nightly_signed(title: Option<&str>, sums: &[u8], v2: Option<&str>, v1: Option<&str>) -> bool {
    match (title.and_then(title_version), v2) {
        (Some(build), Some(sig)) => signed(&build, sums, sig),
        _ => v1.is_some_and(|sig| signed(NIGHTLY_TAG, sums, sig)),
    }
}

/// The SHA-256 the checksums `sums` give file `name` (`<sha256>  <name>` lines).
pub fn checksum(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let (hash, file) = line.split_once(char::is_whitespace)?;
        let ok = file.trim_start_matches([' ', '*']) == name
            && hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit());
        ok.then(|| hash.to_ascii_lowercase())
    })
}

/// The archive of the game for platform `os` / `arch` (as `std::env::consts` names them).
pub fn archive_for(os: &str, arch: &str) -> Option<&'static str> {
    match (os, arch) {
        ("windows", "x86_64") => Some("horizon-windows-x64.zip"),
        ("windows", "aarch64") => Some("horizon-windows-arm64.zip"),
        ("linux", "x86_64") => Some("horizon-linux-x86_64.tar.gz"),
        ("macos", "aarch64") => Some("horizon-macos-arm64.zip"),
        ("macos", "x86_64") => Some("horizon-macos-x64.zip"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Nightly 2026-11-05 · 66f3981, as published.
    const SUMS: &[u8] = include_bytes!("../../fixtures/SHA256SUMS");
    const SIG: &str = include_str!("../../fixtures/SHA256SUMS.sig");
    const SIG_V2: &str = include_str!("../../fixtures/SHA256SUMS.v2.sig");
    const TITLE: &str = "Nightly 2026-11-05 · 66f3981";

    #[test]
    fn a_nightly_s_title_names_its_build() {
        assert_eq!(title_version(TITLE).as_deref(), Some("nightly-2026-11-05-66f3981"));
        let long = format!("Nightly 2026-11-05 · {}", "a".repeat(40));
        assert_eq!(title_version(&long), Some(format!("nightly-2026-11-05-{}", "a".repeat(40))));
        for wrong in [
            "Nightly 2026-11-05",
            "Nightly 2026-11-05 · 66F3981",
            "Nightly 2026-11-05 · 66f39",
            "Nightly 26-11-05 · 66f3981",
            "nightly 2026-11-05 · 66f3981",
            "Nightly 2026-11-05 · 66f3981 extra",
        ] {
            assert_eq!(title_version(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn a_nightly_is_taken_by_its_own_build_s_signature_else_by_the_channel_s() {
        assert!(nightly_signed(Some(TITLE), SUMS, Some(SIG_V2), None), "its build's signature");
        assert!(
            !nightly_signed(Some("Nightly 2026-11-04 · 66f3981"), SUMS, Some(SIG_V2), Some(SIG)),
            "another night's title: the channel's signature does not stand in"
        );
        assert!(!nightly_signed(Some(TITLE), SUMS, Some(SIG), Some(SIG)), "a v2 that is no v2");
        assert!(nightly_signed(None, SUMS, Some(SIG_V2), Some(SIG)), "no title: the channel's");
        assert!(nightly_signed(Some(TITLE), SUMS, None, Some(SIG)), "a nightly from before v2");
        assert!(!nightly_signed(None, SUMS, Some(SIG_V2), None));
        assert!(!nightly_signed(Some(TITLE), SUMS, None, None));
    }

    #[test]
    fn a_nightly_s_checksums_are_taken_only_as_horizon_signed_them() {
        assert!(signed(NIGHTLY_TAG, SUMS, SIG));
        assert!(!signed("nightly-2026-11-01", SUMS, SIG), "the signature names its tag");
        let mut tampered = SUMS.to_vec();
        tampered[0] ^= 1;
        assert!(!signed(NIGHTLY_TAG, &tampered, SIG));
        assert!(!signed(NIGHTLY_TAG, SUMS, "not base64!"));
        assert!(!signed(NIGHTLY_TAG, SUMS, ""));
    }

    #[test]
    fn an_archive_s_checksum_is_read_by_its_name() {
        let sums = std::str::from_utf8(SUMS).unwrap();
        assert_eq!(
            checksum(sums, "horizon-windows-x64.zip").as_deref(),
            Some("0e3157a74c56249573f42624d64bc87774324dec1cd20ba6518c784b7293eda0")
        );
        assert_eq!(checksum(sums, "horizon-windows-x64"), None, "the whole name");
        assert_eq!(checksum("zz  a.zip\n", "a.zip"), None, "a hash is 64 hex digits");
        assert_eq!(checksum(&format!("{}  *a.zip", "A".repeat(64)), "a.zip"), Some("a".repeat(64)));
    }

    #[test]
    fn each_platform_has_its_archive() {
        assert_eq!(archive_for("windows", "x86_64"), Some("horizon-windows-x64.zip"));
        assert_eq!(archive_for("linux", "x86_64"), Some("horizon-linux-x86_64.tar.gz"));
        assert_eq!(archive_for("macos", "aarch64"), Some("horizon-macos-arm64.zip"));
        assert_eq!(archive_for("windows", "aarch64"), Some("horizon-windows-arm64.zip"));
        assert_eq!(archive_for("linux", "aarch64"), None);
    }

    /// The dated nightly-2026-12-20 (commit c666da0), as published; `sdk.json` cut.
    const DATED_SUMS: &[u8] = include_bytes!("../../fixtures/nightly-2026-12-20.sums");
    const DATED_SIG: &str = include_str!("../../fixtures/nightly-2026-12-20.v2.sig");
    const SDK: &[u8] = include_bytes!("../../fixtures/sdk.json");
    const COMMIT: &str = "c666da0ce8ba97d5542e9d321d40f9df10455e29";

    #[test]
    fn a_dated_nightly_is_taken_only_for_its_own_date_and_commit() {
        let tag = "nightly-2026-12-20";
        assert!(dated_signed(tag, COMMIT, DATED_SUMS, DATED_SIG));
        assert!(
            !dated_signed("nightly-2026-12-19", COMMIT, DATED_SUMS, DATED_SIG),
            "the tag, never build.date"
        );
        let other = format!("fe2aeab{}", &COMMIT[7..]);
        assert!(!dated_signed(tag, &other, DATED_SUMS, DATED_SIG), "another commit");
        assert!(!dated_signed(tag, "c666da0", DATED_SUMS, DATED_SIG), "a commit is 40 hex digits");
        assert!(!dated_signed(tag, &COMMIT.to_uppercase(), DATED_SUMS, DATED_SIG));
        assert!(!dated_signed("nightly", COMMIT, DATED_SUMS, DATED_SIG));
        assert!(!dated_signed(tag, COMMIT, SUMS, DATED_SIG), "another release's checksums");
        assert_eq!(checksum(&String::from_utf8_lossy(DATED_SUMS), "sdk.json").map(|h| h.len()), Some(64));
    }

    #[test]
    fn a_build_s_sdk_names_its_version_and_commit_strictly() {
        assert_eq!(sdk_game(SDK), Some(("26.3".into(), COMMIT.into())));
        let of = |game: &str, commit: &str| {
            sdk_game(serde_json::json!({"build": {"game": game, "commit": commit}}).to_string().as_bytes())
        };
        assert_eq!(of("26.4.1", COMMIT).map(|g| g.0).as_deref(), Some("26.4.1"));
        for wrong in ["../x", "26", "", "26.4.1-rc", "26..4", ".3", "26.", "26.4/1", "1.2.3.4.5"] {
            assert_eq!(of(wrong, COMMIT), None, "{wrong}");
        }
        assert_eq!(of("26.3", "c666da0"), None);
        assert_eq!(of("26.3", &"z".repeat(40)), None);
        assert_eq!(sdk_game(b"not json"), None);
    }

    #[test]
    fn dated_tags_are_read_strictly_newest_first() {
        let refs = |names: &[&str]| {
            serde_json::Value::Array(names.iter().map(|n| serde_json::json!({"ref": n})).collect())
        };
        let found = dated_tags(&refs(&[
            "refs/tags/nightly-2026-12-19",
            "refs/tags/nightly-2026-12-20",
            "refs/tags/nightly-2026-12-20",
            "refs/tags/nightly-2026-12-20-x",
            "refs/tags/nightly-2026-1-20",
            "refs/tags/nightly-20261220",
            "refs/heads/nightly-2026-12-21",
            "refs/tags/nightly",
        ]));
        assert_eq!(found, ["nightly-2026-12-20", "nightly-2026-12-19"]);
        let many: Vec<String> = (10..30).map(|d| format!("refs/tags/nightly-2026-11-{d}")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        let found = dated_tags(&refs(&many));
        assert_eq!((found.len(), found[0].as_str()), (8, "nightly-2026-11-29"));
        assert!(dated_tags(&serde_json::json!({"message": "rate limit"})).is_empty());
    }

    #[test]
    fn versions_are_compared_by_their_numbers() {
        for (a, b) in [("26.10", "26.9"), ("26.4.1", "26.4"), ("27.1", "26.9.9"), ("26.4", "26.3")] {
            assert!(newer(a, b), "{a} > {b}");
            assert!(!newer(b, a), "{b} < {a}");
        }
        assert!(!newer("26.3", "26.3"));
        assert!(!newer("26.4", ""), "nothing to compare with");
        assert!(!newer("x", "26.3"));
    }
}
