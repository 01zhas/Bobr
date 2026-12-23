//! Maven version ranges such as `[1.0,2.0)` or `(,1.5],[2,)`. Ported from `VersionRange` and
//! `Restriction` of the registry, which are Maven's own.

use std::cmp::Ordering;

use crate::version::Version;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Range {
    /// A version written without brackets, which allows every version.
    pub recommended: Option<String>,
    pub restrictions: Vec<Restriction>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Restriction {
    /// The bound and whether it is included.
    pub lower: Option<(String, bool)>,
    pub upper: Option<(String, bool)>,
}

/// `String.trim` of Java.
fn trim(text: &str) -> &str {
    text.trim_matches(|c| c <= ' ')
}

fn order(a: &str, b: &str) -> Ordering {
    Version::parse(a).cmp(&Version::parse(b))
}

impl Range {
    /// `None` when the text is not a version specification.
    pub fn parse(spec: &str) -> Option<Self> {
        let mut range = Self::default();
        let mut rest = spec;
        let mut upper: Option<String> = None;
        while rest.starts_with('[') || rest.starts_with('(') {
            let end = match (rest.find(')'), rest.find(']')) {
                (Some(round), Some(square)) => round.min(square),
                (round, square) => round.or(square)?,
            };
            let restriction = Restriction::parse(&rest[..=end])?;
            if let Some(upper) = &upper {
                let (lower, _) = restriction.lower.as_ref()?;
                if order(lower, upper) == Ordering::Less {
                    return None;
                }
            }
            upper = restriction.upper.as_ref().map(|(v, _)| v.clone());
            range.restrictions.push(restriction);
            rest = trim(&rest[end + 1..]);
            if let Some(next) = rest.strip_prefix(',') {
                rest = trim(next);
            }
        }
        if !rest.is_empty() {
            if !range.restrictions.is_empty() {
                return None;
            }
            range.recommended = Some(rest.to_owned());
            range.restrictions.push(Restriction::default());
        }
        Some(range)
    }

    pub fn contains(&self, version: &str) -> bool {
        self.restrictions.iter().any(|r| r.contains(version))
    }
}

impl Restriction {
    fn parse(spec: &str) -> Option<Self> {
        let (from, to) = (spec.starts_with('['), spec.ends_with(']'));
        let inner = trim(&spec[1..spec.len() - 1]);
        let Some((lower, upper)) = inner.split_once(',') else {
            return (from && to).then(|| Self {
                lower: Some((inner.to_owned(), true)),
                upper: Some((inner.to_owned(), true)),
            });
        };
        let (lower, upper) = (trim(lower), trim(upper));
        if lower == upper {
            return None;
        }
        let bound = |v: &str, included| (!v.is_empty()).then(|| (v.to_owned(), included));
        let restriction = Self {
            lower: bound(lower, from),
            upper: bound(upper, to),
        };
        match (&restriction.lower, &restriction.upper) {
            (Some((lower, _)), Some((upper, _))) if order(upper, lower) == Ordering::Less => None,
            _ => Some(restriction),
        }
    }

    fn contains(&self, version: &str) -> bool {
        let inside = |bound: &Option<(String, bool)>, outside: Ordering| {
            bound.as_ref().is_none_or(|(bound, included)| {
                let found = order(bound, version);
                found != outside && (*included || found != Ordering::Equal)
            })
        };
        inside(&self.lower, Ordering::Greater) && inside(&self.upper, Ordering::Less)
    }
}
