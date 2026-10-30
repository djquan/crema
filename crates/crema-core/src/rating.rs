use serde::{Deserialize, Serialize};

/// A star rating from 0 (unrated) to 5.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(try_from = "u8", into = "u8")]
pub struct Rating(u8);

impl Rating {
    pub const UNRATED: Rating = Rating(0);
    pub const MAX: Rating = Rating(5);

    pub const fn new(stars: u8) -> Option<Rating> {
        if stars <= Self::MAX.0 {
            Some(Rating(stars))
        } else {
            None
        }
    }

    pub const fn stars(self) -> u8 {
        self.0
    }
}

impl TryFrom<u8> for Rating {
    type Error = String;

    fn try_from(stars: u8) -> Result<Rating, String> {
        Rating::new(stars).ok_or_else(|| format!("a rating is 0 to 5 stars, not {stars}"))
    }
}

impl From<Rating> for u8 {
    fn from(rating: Rating) -> u8 {
        rating.0
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Flag {
    #[default]
    None,
    Picked,
    Rejected,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_zero_through_five() {
        for stars in 0..=5 {
            assert_eq!(Rating::new(stars).map(Rating::stars), Some(stars));
        }
    }

    #[test]
    fn rejects_above_five() {
        for stars in [6, 7, 100, u8::MAX] {
            assert_eq!(Rating::new(stars), None, "{stars} stars");
        }
    }

    #[test]
    fn default_is_unrated() {
        assert_eq!(Rating::default(), Rating::UNRATED);
        assert_eq!(Rating::UNRATED.stars(), 0);
        assert_eq!(Flag::default(), Flag::None);
    }

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Doc {
        rating: Rating,
        flag: Flag,
    }

    #[test]
    fn serializes_as_stars_and_snake_case_flags() {
        let doc = Doc {
            rating: Rating::new(4).unwrap(),
            flag: Flag::Rejected,
        };
        let text = toml::to_string(&doc).unwrap();
        assert_eq!(text, "rating = 4\nflag = \"rejected\"\n");
        assert_eq!(toml::from_str::<Doc>(&text).unwrap(), doc);
    }

    #[test]
    fn deserializing_out_of_range_stars_fails() {
        let err = toml::from_str::<Doc>("rating = 6\nflag = \"none\"\n").unwrap_err();
        assert!(err.to_string().contains("0 to 5 stars"), "{err}");
    }

    #[test]
    fn orders_by_stars() {
        assert!(Rating::new(1) < Rating::new(2));
        assert!(Rating::UNRATED < Rating::MAX);
    }
}
