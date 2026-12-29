use std::cmp::Ordering;
use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

/// One level of a keyword: trimmed, composed (NFC), non-empty, and free of control and
/// invisible characters, of the characters other apps use to separate keywords (`,` `;`) or
/// levels (`|`), and of the `>` the panel shows between levels.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Keyword {
    spelling: Box<str>,
    lowercase: Box<str>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeywordError {
    Empty,
    Forbidden(char),
    /// The text starts with a combining mark, which has nothing to combine with.
    LeadingMark,
}

impl fmt::Display for KeywordError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            KeywordError::Empty => f.write_str("a keyword cannot be empty"),
            KeywordError::Forbidden(c) if c.is_control() => {
                f.write_str("a keyword cannot hold a control character")
            }
            KeywordError::Forbidden(c) if is_invisible(*c) => {
                f.write_str("a keyword cannot hold an invisible character")
            }
            KeywordError::Forbidden(c) => write!(f, "a keyword cannot hold {c:?}"),
            KeywordError::LeadingMark => f.write_str("a keyword cannot start with an accent mark"),
        }
    }
}

impl std::error::Error for KeywordError {}

/// Format and separator characters that leave no mark on screen: zero-width spaces and
/// joiners, direction marks and overrides, the soft hyphen, the byte order mark, and the
/// line and paragraph separators.
pub fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{200B}'..='\u{200F}'
            | '\u{2028}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206F}'
            | '\u{FEFF}'
    )
}

impl Keyword {
    pub fn new(text: &str) -> Result<Keyword, KeywordError> {
        let text: String = text.trim().nfc().collect();
        if text.is_empty() {
            return Err(KeywordError::Empty);
        }
        if let Some(c) = text
            .chars()
            .find(|&c| matches!(c, '|' | ',' | ';' | '>') || c.is_control() || is_invisible(c))
        {
            return Err(KeywordError::Forbidden(c));
        }
        if text.chars().next().is_some_and(is_combining_mark) {
            return Err(KeywordError::LeadingMark);
        }
        Ok(Keyword {
            lowercase: text.to_lowercase().into_boxed_str(),
            spelling: text.into_boxed_str(),
        })
    }

    pub fn as_str(&self) -> &str {
        &self.spelling
    }

    /// Lowercase spelling for matching keyword levels as the user types.
    pub fn lowercase(&self) -> &str {
        &self.lowercase
    }
}

impl fmt::Display for Keyword {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Case-insensitive, with the exact spelling breaking ties, so `apple` and `Apple` sit
/// together but stay distinct.
impl Ord for Keyword {
    fn cmp(&self, other: &Keyword) -> Ordering {
        self.lowercase
            .cmp(&other.lowercase)
            .then_with(|| self.spelling.cmp(&other.spelling))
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
pub struct KeywordPath(Arc<[Keyword]>);

impl KeywordPath {
    pub fn flat(keyword: Keyword) -> KeywordPath {
        KeywordPath(Arc::from([keyword]))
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
        Ok(KeywordPath(levels.into()))
    }

    /// `Animals|Dog`, the form `lr:hierarchicalSubject` stores.
    pub fn lightroom(&self) -> String {
        self.join("|")
    }

    pub fn levels(&self) -> &[Keyword] {
        &self.0
    }

    pub fn is_hierarchical(&self) -> bool {
        self.0.len() > 1
    }

    /// Whether this is `ancestor` or a keyword below it: `Animals > Dog` is within
    /// `Animals`.
    pub fn is_within(&self, ancestor: &KeywordPath) -> bool {
        self.0.starts_with(&ancestor.0)
    }

    /// This path with each level spelled as `known` already spells that name, ignoring case,
    /// so adding `animals > dog` to a library that has `Animals` and `Dog` does not create
    /// second spellings. Lightroom treats keyword names case-insensitively.
    pub fn respelled<'a>(
        mut self,
        known: impl IntoIterator<Item = &'a KeywordPath>,
    ) -> KeywordPath {
        let known: Vec<&Keyword> = known.into_iter().flat_map(KeywordPath::levels).collect();
        for level in Arc::make_mut(&mut self.0) {
            if let Some(spelling) = known.iter().find(|k| k.lowercase == level.lowercase) {
                *level = (*spelling).clone();
            }
        }
        self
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
        assert_eq!(Keyword::new("café bar").unwrap().as_str(), "café bar");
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
            ("a > b", '>'),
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
        assert_eq!(dog.levels().last().unwrap().as_str(), "Dog");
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
    }

    #[test]
    fn lightroom_paths_split_only_on_the_bar() {
        let stored = KeywordPath::from_lightroom("Signs|Stop, Look").unwrap_err();
        assert_eq!(stored, KeywordError::Forbidden(','));
        let stored = KeywordPath::from_lightroom("Signs|Stop sign").unwrap();
        assert_eq!(stored.levels().len(), 2);
        assert_eq!(stored.lightroom(), "Signs|Stop sign");
    }

    /// The panel shows a path with ` > ` between levels and parses what a person types the
    /// same way, so a level can never hold `>`: every path survives the round trip.
    #[test]
    fn shown_paths_parse_back_to_the_same_path() {
        assert_eq!(
            KeywordPath::from_lightroom("Signs|A > B"),
            Err(KeywordError::Forbidden('>'))
        );
        assert_eq!(Keyword::new("A > B"), Err(KeywordError::Forbidden('>')));
        for text in [
            "Dog",
            "Animals|Dog",
            "Places|USA|San Francisco",
            "Salt & Pepper",
        ] {
            let path = KeywordPath::from_lightroom(text).unwrap();
            assert_eq!(
                KeywordPath::parse(&path.to_string()),
                Ok(path.clone()),
                "{text}"
            );
            assert_eq!(
                KeywordPath::from_lightroom(&path.lightroom()),
                Ok(path),
                "{text}"
            );
        }
    }

    #[test]
    fn invisible_characters_and_lone_marks_are_refused() {
        for (text, c) in [
            ("\u{200b}", '\u{200b}'),
            ("\u{feff}x", '\u{feff}'),
            ("a\u{2028}b", '\u{2028}'),
            ("a\u{2029}b", '\u{2029}'),
            ("a\u{200d}b", '\u{200d}'),
            ("a\u{202e}b", '\u{202e}'),
            ("soft\u{ad}hyphen", '\u{ad}'),
            ("word\u{2060}joiner", '\u{2060}'),
        ] {
            assert_eq!(
                Keyword::new(text),
                Err(KeywordError::Forbidden(c)),
                "{text:?}"
            );
        }
        assert_eq!(
            KeywordError::Forbidden('\u{200b}').to_string(),
            "a keyword cannot hold an invisible character"
        );
        assert_eq!(
            Keyword::new("\u{a0}"),
            Err(KeywordError::Empty),
            "no-break space"
        );
        assert_eq!(Keyword::new("\u{301}"), Err(KeywordError::LeadingMark));
        assert_eq!(Keyword::new("\u{301}abc"), Err(KeywordError::LeadingMark));
        assert_eq!(
            KeywordError::LeadingMark.to_string(),
            "a keyword cannot start with an accent mark"
        );
        assert_eq!(Keyword::new("naïve").unwrap().as_str(), "naïve");
    }

    /// macOS file dialogs and some keyboards produce decomposed text; Lightroom and most
    /// files hold composed text. One keyword, one spelling.
    #[test]
    fn keywords_are_composed_so_normalization_variants_are_one_keyword() {
        let nfd = Keyword::new("Cafe\u{301}").unwrap();
        let nfc = Keyword::new("Caf\u{e9}").unwrap();
        assert_eq!(nfd, nfc);
        assert_eq!(nfd.as_str(), "Caf\u{e9}");
        let set: BTreeSet<KeywordPath> = ["Places > Cafe\u{301}", "Places > Caf\u{e9}"]
            .into_iter()
            .map(path)
            .collect();
        assert_eq!(set.len(), 1);
    }

    #[test]
    fn respelling_takes_each_levels_known_spelling() {
        let known: BTreeSet<KeywordPath> = ["Animals > Dog", "Places", "Beach"]
            .into_iter()
            .map(path)
            .collect();
        assert_eq!(
            path("animals > DOG").respelled(&known).to_string(),
            "Animals > Dog"
        );
        assert_eq!(path("dog").respelled(&known).to_string(), "Dog");
        assert_eq!(
            path("places > beach > Dog").respelled(&known).to_string(),
            "Places > Beach > Dog"
        );
        assert_eq!(path("Cat").respelled(&known).to_string(), "Cat");
        assert_eq!(
            path("animals").respelled(std::iter::empty()).to_string(),
            "animals"
        );
    }

    #[test]
    fn respelling_a_copy_preserves_the_original_path_and_unicode_case_order() {
        let original = path("İstanbul > ΟΣ");
        let known = path("i\u{307}stanbul > ος");
        let changed = original.clone().respelled([&known]);
        assert_eq!(changed, known);
        assert_eq!(original.lightroom(), "İstanbul|ΟΣ");
        assert_eq!(original.levels()[1].lowercase(), "ος");
        assert_eq!(original.cmp(&known), Ordering::Greater);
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
