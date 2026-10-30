use std::cmp::Ordering;
use std::fmt;

use serde::{Deserialize, Serialize};

/// One level of a keyword: trimmed, non-empty, free of control characters, and free of the
/// characters other apps use to separate keywords (`,` `;`) or levels (`|`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Keyword(String);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeywordError {
    Empty,
    Forbidden(char),
}

impl fmt::Display for KeywordError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            KeywordError::Empty => f.write_str("a keyword cannot be empty"),
            KeywordError::Forbidden(c) if c.is_control() => {
                f.write_str("a keyword cannot hold a control character")
            }
            KeywordError::Forbidden(c) => write!(f, "a keyword cannot hold {c:?}"),
        }
    }
}

impl std::error::Error for KeywordError {}

impl Keyword {
    pub fn new(text: &str) -> Result<Keyword, KeywordError> {
        let text = text.trim();
        if text.is_empty() {
            return Err(KeywordError::Empty);
        }
        match text
            .chars()
            .find(|&c| matches!(c, '|' | ',' | ';') || c.is_control())
        {
            Some(c) => Err(KeywordError::Forbidden(c)),
            None => Ok(Keyword(text.to_string())),
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Keyword {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Case-insensitive, with the exact spelling breaking ties, so `apple` and `Apple` sit
/// together but stay distinct.
impl Ord for Keyword {
    fn cmp(&self, other: &Keyword) -> Ordering {
        self.0
            .to_lowercase()
            .cmp(&other.0.to_lowercase())
            .then_with(|| self.0.cmp(&other.0))
    }
}

impl PartialOrd for Keyword {
    fn partial_cmp(&self, other: &Keyword) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// A keyword with the levels above it, outermost first: `Animals > Dog` is two levels, and
/// a flat keyword is one. Never empty.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct KeywordPath(Vec<Keyword>);

impl KeywordPath {
    pub fn new(levels: Vec<Keyword>) -> Option<KeywordPath> {
        (!levels.is_empty()).then_some(KeywordPath(levels))
    }

    pub fn flat(keyword: Keyword) -> KeywordPath {
        KeywordPath(vec![keyword])
    }

    /// A keyword as a person types it, with levels separated by `>` or `|`:
    /// `Animals > Dog`.
    pub fn parse(text: &str) -> Result<KeywordPath, KeywordError> {
        KeywordPath::split(text, &['>', '|'])
    }

    /// A keyword as `lr:hierarchicalSubject` stores it: `Animals|Dog`.
    pub fn from_lightroom(text: &str) -> Result<KeywordPath, KeywordError> {
        KeywordPath::split(text, &['|'])
    }

    fn split(text: &str, separators: &[char]) -> Result<KeywordPath, KeywordError> {
        let levels = text
            .split(separators)
            .map(Keyword::new)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(KeywordPath(levels))
    }

    /// `Animals|Dog`, the form `lr:hierarchicalSubject` stores.
    pub fn lightroom(&self) -> String {
        self.join("|")
    }

    pub fn levels(&self) -> &[Keyword] {
        &self.0
    }

    pub fn leaf(&self) -> &Keyword {
        self.0.last().expect("a path is never empty")
    }

    pub fn is_hierarchical(&self) -> bool {
        self.0.len() > 1
    }

    /// Whether this is `ancestor` or a keyword below it: `Animals > Dog` is within
    /// `Animals`.
    pub fn is_within(&self, ancestor: &KeywordPath) -> bool {
        self.0.starts_with(&ancestor.0)
    }

    fn join(&self, separator: &str) -> String {
        let levels: Vec<&str> = self.0.iter().map(Keyword::as_str).collect();
        levels.join(separator)
    }
}

/// `Animals > Dog`.
impl fmt::Display for KeywordPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.join(" > "))
    }
}

impl TryFrom<String> for KeywordPath {
    type Error = KeywordError;

    fn try_from(text: String) -> Result<KeywordPath, KeywordError> {
        KeywordPath::from_lightroom(&text)
    }
}

impl From<KeywordPath> for String {
    fn from(path: KeywordPath) -> String {
        path.lightroom()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    fn path(text: &str) -> KeywordPath {
        KeywordPath::parse(text).unwrap()
    }

    #[test]
    fn a_keyword_is_trimmed() {
        assert_eq!(Keyword::new("  Dog \t").unwrap().as_str(), "Dog");
        assert_eq!(Keyword::new("Golden Gate").unwrap().as_str(), "Golden Gate");
        assert_eq!(Keyword::new("café > bar").unwrap().as_str(), "café > bar");
    }

    #[test]
    fn a_keyword_refuses_emptiness_separators_and_control_characters() {
        for text in ["", "   ", "\t\n"] {
            assert_eq!(Keyword::new(text), Err(KeywordError::Empty), "{text:?}");
        }
        for (text, c) in [
            ("a|b", '|'),
            ("Smith, John", ','),
            ("a;b", ';'),
            ("line\nbreak", '\n'),
            ("nul\0", '\0'),
        ] {
            assert_eq!(
                Keyword::new(text),
                Err(KeywordError::Forbidden(c)),
                "{text:?}"
            );
        }
        assert_eq!(
            KeywordError::Forbidden(',').to_string(),
            "a keyword cannot hold ','"
        );
        assert_eq!(
            KeywordError::Forbidden('\n').to_string(),
            "a keyword cannot hold a control character"
        );
    }

    #[test]
    fn typed_paths_split_on_either_separator_and_trim_each_level() {
        let dog = path("Animals > Dog");
        assert_eq!(dog.levels().len(), 2);
        assert_eq!(dog.leaf().as_str(), "Dog");
        assert!(dog.is_hierarchical());
        assert_eq!(path(" Animals|Dog "), dog);
        assert_eq!(path("Animals>Dog"), dog);
        assert_eq!(dog.to_string(), "Animals > Dog");
        assert_eq!(dog.lightroom(), "Animals|Dog");
        assert_eq!(path("Places > USA | California").levels().len(), 3);

        let flat = path("Dog");
        assert!(!flat.is_hierarchical());
        assert_eq!(flat, KeywordPath::flat(Keyword::new("Dog").unwrap()));
        assert_eq!(flat.lightroom(), "Dog");
    }

    #[test]
    fn a_path_with_an_empty_or_forbidden_level_is_refused() {
        for text in ["", "Animals >", "> Dog", "Animals >> Dog", "A | | B"] {
            assert_eq!(
                KeywordPath::parse(text),
                Err(KeywordError::Empty),
                "{text:?}"
            );
        }
        assert_eq!(
            KeywordPath::parse("Animals > Dog, Cat"),
            Err(KeywordError::Forbidden(','))
        );
        assert_eq!(KeywordPath::new(Vec::new()), None);
    }

    #[test]
    fn lightroom_paths_split_only_on_the_bar() {
        let stored = KeywordPath::from_lightroom("Signs|A > B").unwrap();
        assert_eq!(stored.levels().len(), 2);
        assert_eq!(stored.leaf().as_str(), "A > B");
        assert_eq!(stored.lightroom(), "Signs|A > B");
    }

    #[test]
    fn within_means_the_same_path_or_below_it() {
        let animals = path("Animals");
        let dog = path("Animals > Dog");
        let puppy = path("Animals > Dog > Puppy");
        assert!(dog.is_within(&animals));
        assert!(puppy.is_within(&animals));
        assert!(puppy.is_within(&dog));
        assert!(dog.is_within(&dog));
        assert!(!animals.is_within(&dog));
        assert!(!path("Dog").is_within(&dog));
        assert!(!path("Animalsx > Dog").is_within(&animals));
        assert!(
            !path("animals > Dog").is_within(&animals),
            "levels match exactly"
        );
    }

    #[test]
    fn paths_order_level_by_level_ignoring_case_then_exactly() {
        let set: BTreeSet<KeywordPath> = [
            "dog",
            "Cat",
            "Animals > Dog",
            "Dog",
            "animals",
            "Animals",
            "Animals > cat",
            "B",
        ]
        .into_iter()
        .map(path)
        .collect();
        let shown: Vec<String> = set.iter().map(ToString::to_string).collect();
        assert_eq!(
            shown,
            [
                "Animals",
                "Animals > cat",
                "Animals > Dog",
                "animals",
                "B",
                "Cat",
                "Dog",
                "dog"
            ]
        );
    }

    #[test]
    fn paths_round_trip_through_toml_in_lightroom_form() {
        #[derive(Debug, PartialEq, Serialize, Deserialize)]
        struct Holder {
            keywords: Vec<KeywordPath>,
        }
        let holder = Holder {
            keywords: vec![path("Animals > Dog"), path("Sunset")],
        };
        let text = toml::to_string(&holder).unwrap();
        assert_eq!(text, "keywords = [\"Animals|Dog\", \"Sunset\"]\n");
        assert_eq!(toml::from_str::<Holder>(&text).unwrap(), holder);
        assert!(toml::from_str::<Holder>("keywords = [\"a,b\"]").is_err());
        assert!(toml::from_str::<Holder>("keywords = [\"\"]").is_err());
    }
}
