/// A star rating from 0 (unrated) to 5.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Rating(u8);

impl Rating {
    pub const UNRATED: Rating = Rating(0);
    pub const MAX: Rating = Rating(5);

    pub fn new(stars: u8) -> Option<Rating> {
        (stars <= Self::MAX.0).then_some(Rating(stars))
    }

    pub fn stars(self) -> u8 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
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

    #[test]
    fn orders_by_stars() {
        assert!(Rating::new(1) < Rating::new(2));
        assert!(Rating::UNRATED < Rating::MAX);
    }
}
