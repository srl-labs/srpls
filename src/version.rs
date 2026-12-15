//! Versions as the models are named by: `25.10.R1`, `25.10.1` or `25.10`.

/// Ordered by major, minor and revision; a version without a revision comes before those with.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Version {
    major: u64,
    minor: u64,
    revision: Option<u64>,
}

fn parse(version: &str) -> Option<Version> {
    let number = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit()).then(|| part.parse().ok()).flatten();
    let mut parts = version.split('.');
    let (major, minor) = (number(parts.next()?)?, number(parts.next()?)?);
    let revision = match parts.next() {
        Some(revision) => Some(number(revision.strip_prefix('R').unwrap_or(revision))?),
        None => None,
    };
    parts.next().is_none().then_some(Version { major, minor, revision })
}

/// The newest of `candidates`; the first of those that are as new.
pub fn latest<'a>(candidates: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let versions = candidates.into_iter().filter_map(|candidate| Some((parse(candidate)?, candidate)));
    versions.fold(None, |best: Option<(Version, &str)>, found| if best.is_some_and(|best| best.0 >= found.0) { best } else { Some(found) }).map(|best| best.1)
}

/// The candidate to use in place of `requested`: the newest of its major and minor that is no
/// newer than it.
pub fn nearest<'a>(requested: &str, candidates: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let requested = parse(requested)?;
    let fits = |version: &Version| (version.major, version.minor) == (requested.major, requested.minor) && version.revision <= requested.revision;
    let versions = candidates.into_iter().filter_map(|candidate| Some((parse(candidate).filter(fits)?, candidate)));
    versions.max_by_key(|found| found.0.revision).map(|found| found.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_ordered_by_their_numbers() {
        assert_eq!(latest(["25.7.R2", "26.3.R1", "25.10.R3", "x", "26.3"]), Some("26.3.R1"));
        assert_eq!(latest(["25.10.1", "25.10.R1"]), Some("25.10.1"));
        assert_eq!(latest(["new", "1.2.3.4", "1..2", "1.2.r3"]), None);
        assert_eq!(nearest("25.10.R3", ["25.10.R1", "25.10.R2", "25.10.R4", "25.7.R3"]), Some("25.10.R2"));
        assert_eq!(nearest("25.10.R3", ["25.10", "26.3.R1"]), Some("25.10"));
        assert_eq!(nearest("25.10", ["25.10.R1"]), None);
        assert_eq!(nearest("25.10.2", ["25.10.2", "25.10.R2"]), Some("25.10.R2"));
        assert_eq!(nearest("latest", ["25.10.R1"]), None);
    }
}
