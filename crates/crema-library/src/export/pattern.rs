use std::fmt;

use super::{NAME_MAX, forbidden, visible_start};
use crema_core::{CaptureTime, Rating};

// All export formats use three-byte extensions. Duplicate names can gain a u32 suffix.
const ROOM: usize = NAME_MAX - ".jpg".len();
const WITH_SUFFIX: usize = ROOM - "-4294967295".len();

/// An output file name without its extension. Expansion always produces one visible stem.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct NamePattern {
    text: String,
    pieces: Vec<Piece>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Piece {
    Text(String),
    Name,
    Folder,
    Index(u8),
    Date,
    Time,
    Rating,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PatternError {
    #[error("the file name is empty")]
    Empty,
    #[error("use {{n:01}} through {{n:09}} for a minimum number of digits")]
    IndexWidth,
    #[error(
        "unknown token {{{0}}}. Use {{name}}, {{folder}}, {{n}}, {{date}}, {{time}}, or {{rating}}"
    )]
    UnknownToken(String),
    #[error("a {{ is not closed")]
    Unclosed,
    #[error("a file name cannot contain {0:?}")]
    Forbidden(char),
    #[error("a file name starting with a dot is hidden")]
    Hidden,
}

/// What a name pattern fills its tokens from.
#[derive(Clone, Copy, Debug)]
pub struct NameFields<'a> {
    /// The immediate source folder, without its ancestors.
    pub folder: &'a str,
    pub stem: &'a str,
    /// One-based.
    pub index: usize,
    /// How many files the batch writes; `{n}` is padded to its width.
    pub count: usize,
    pub captured: Option<CaptureTime>,
    pub rating: Rating,
}

impl NamePattern {
    pub fn parse(text: &str) -> Result<NamePattern, PatternError> {
        if text.trim().is_empty() {
            return Err(PatternError::Empty);
        }
        if let Some(c) = text.chars().find(|c| matches!(c, '/' | '\\' | '\0')) {
            return Err(PatternError::Forbidden(c));
        }
        if text.starts_with('.') {
            return Err(PatternError::Hidden);
        }
        let literal = |part: &str| {
            if part.contains(':') {
                Err(PatternError::Forbidden(':'))
            } else {
                Ok(Piece::Text(part.to_owned()))
            }
        };
        let mut pieces = Vec::new();
        let mut rest = text;
        while let Some(open) = rest.find('{') {
            if open > 0 {
                pieces.push(literal(&rest[..open])?);
            }
            let close = rest[open..].find('}').ok_or(PatternError::Unclosed)? + open;
            pieces.push(match &rest[open + 1..close] {
                "name" => Piece::Name,
                "folder" => Piece::Folder,
                "n" => Piece::Index(0),
                token if token.starts_with("n:") => match token.as_bytes() {
                    [b'n', b':', b'0', width @ b'1'..=b'9'] => Piece::Index(width - b'0'),
                    _ => return Err(PatternError::IndexWidth),
                },
                "date" => Piece::Date,
                "time" => Piece::Time,
                "rating" => Piece::Rating,
                other => return Err(PatternError::UnknownToken(other.to_owned())),
            });
            rest = &rest[close + 1..];
        }
        if !rest.is_empty() {
            pieces.push(literal(rest)?);
        }
        Ok(NamePattern {
            text: text.to_owned(),
            pieces,
        })
    }

    /// The visible stem that fits on disk.
    pub fn expand(&self, fields: &NameFields<'_>) -> String {
        let mut out = String::with_capacity(self.text.len().max(fields.stem.len()).min(ROOM));
        self.fill(fields, ROOM, &mut out);
        if out.len() > WITH_SUFFIX
            && (2..=WITH_SUFFIX).contains(&self.pieces.len())
            && let Some(limit) = self.name_limit(fields)
        {
            out.clear();
            self.fill(fields, limit, &mut out);
        }
        out
    }

    /// One byte per source token lets the usual formatter measure the fixed parts,
    /// including punctuation immediately after a name.
    fn name_limit(&self, fields: &NameFields<'_>) -> Option<usize> {
        let (mut names, mut folders) = (0, 0);
        for piece in &self.pieces {
            match piece {
                Piece::Name => names += 1,
                Piece::Folder => folders += 1,
                _ => {}
            }
        }
        let count = names + folders;
        if count == 0 {
            return None;
        }
        let mut sample = String::with_capacity(ROOM);
        self.fill(
            &NameFields {
                stem: "x",
                folder: "x",
                ..*fields
            },
            ROOM,
            &mut sample,
        );
        let spare = WITH_SUFFIX.checked_sub(sample.len())? + count;
        let share = spare / count;
        // If one field is short, keep it whole and give the rest to the other.
        let limit = if fields.stem.len() < share && folders > 0 {
            (spare - fields.stem.len() * names) / folders
        } else if fields.folder.len() < share && names > 0 {
            (spare - fields.folder.len() * folders) / names
        } else {
            share
        };
        (limit >= char::MAX.len_utf8()).then_some(limit)
    }

    fn fill(&self, fields: &NameFields<'_>, limit: usize, out: &mut String) {
        use std::fmt::Write as _;

        'pieces: for piece in &self.pieces {
            if out.len() >= ROOM {
                break;
            }
            let text: &str = match piece {
                Piece::Text(text) => text,
                Piece::Name => fields.stem,
                Piece::Folder => fields.folder,
                Piece::Index(minimum) => {
                    let digits = fields.count.max(1).ilog10() as usize + 1;
                    let width = digits.max(usize::from(*minimum));
                    write!(out, "{:0width$}", fields.index).unwrap();
                    continue;
                }
                Piece::Date => match fields.captured {
                    Some(time) => {
                        let (y, m, d, ..) = time.civil();
                        write!(out, "{y:04}-{m:02}-{d:02}").unwrap();
                        continue;
                    }
                    None => "undated",
                },
                Piece::Time => match fields.captured {
                    Some(time) => {
                        let (_, _, _, h, m, s) = time.civil();
                        write!(out, "{h:02}-{m:02}-{s:02}").unwrap();
                        continue;
                    }
                    None => "unknown-time",
                },
                Piece::Rating => {
                    write!(out, "{}", fields.rating.stars()).unwrap();
                    continue;
                }
            };
            let text = if out.is_empty() {
                visible_start(text)
            } else {
                text
            };
            let text = if limit < ROOM && matches!(piece, Piece::Name | Piece::Folder) {
                &text[..text.floor_char_boundary(limit)]
            } else {
                text
            };
            if text.len() <= ROOM - out.len() && !text.contains(forbidden) {
                out.push_str(text);
                continue;
            }
            for c in text.chars() {
                let c = if forbidden(c) { '_' } else { c };
                if out.len() + c.len_utf8() > ROOM {
                    break 'pieces;
                }
                out.push(c);
            }
        }
        out.truncate(out.floor_char_boundary(ROOM));
        if out.is_empty() {
            out.push_str("export");
        }
    }
}

impl Default for NamePattern {
    fn default() -> NamePattern {
        NamePattern::parse("{name}").expect("a valid pattern")
    }
}

impl fmt::Display for NamePattern {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

impl TryFrom<String> for NamePattern {
    type Error = PatternError;

    fn try_from(text: String) -> Result<NamePattern, PatternError> {
        NamePattern::parse(&text)
    }
}

impl From<NamePattern> for String {
    fn from(pattern: NamePattern) -> String {
        pattern.text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extension;
    use crema_io::ExportFormat;

    fn fields(stem: &str, index: usize, count: usize) -> NameFields<'_> {
        NameFields {
            folder: "Trips",
            stem,
            index,
            count,
            captured: CaptureTime::from_civil(2026, 9, 2, 10, 15, 30),
            rating: Rating::new(3).unwrap(),
        }
    }

    #[test]
    fn every_token_expands() {
        let pattern = NamePattern::parse("{date}_{time}_{name}-{n} ({rating}★)").unwrap();
        assert_eq!(
            pattern.expand(&fields("DSC00294", 7, 120)),
            "2026-09-02_10-15-30_DSC00294-007 (3★)"
        );
        assert_eq!(pattern.to_string(), "{date}_{time}_{name}-{n} ({rating}★)");
    }

    #[test]
    fn the_export_clock_follows_the_camera_across_midnight() {
        let pattern = NamePattern::parse("{date}_{time}_{n}").unwrap();
        let mut item = fields("photo", 3, 10);
        item.captured = CaptureTime::from_civil(2026, 1, 1, 0, 5, 7)
            .unwrap()
            .at_offset(540);
        assert_eq!(pattern.expand(&item), "2026-01-01_00-05-07_03");
        item.captured = None;
        assert_eq!(pattern.expand(&item), "undated_unknown-time_03");
    }

    #[test]
    fn a_source_cannot_hide_the_export_extension_or_split_the_file_name_across_lines() {
        let pattern = NamePattern::default();
        for (name, expected) in [
            ("safe\u{202e}gnp.jpg", "safe_gnp.jpg"),
            (" . .\u{2066}旅行\u{2069}", "_旅行_"),
            ("رحلة", "رحلة"),
            ("a\rb\nc\u{2028}d", "a_b_c_d"),
            ("a:b\\c/d", "a_b_c_d"),
            ("   ", "export"),
        ] {
            assert_eq!(pattern.expand(&fields(name, 1, 1)), expected);
        }
        let pattern = NamePattern::parse("Trip\u{202e}{name}").unwrap();
        assert_eq!(pattern.expand(&fields("秋", 1, 1)), "Trip_秋");
    }

    #[test]
    fn a_folder_name_is_one_safe_piece_of_text() {
        let pattern = NamePattern::parse("{folder}-{name}").unwrap();
        let mut photo = fields("Lake", 1, 1);
        photo.folder = ".Trips:秋/Day\u{202e}2";
        assert_eq!(pattern.expand(&photo), "Trips_秋_Day_2-Lake");
        photo.folder = "{n:04}";
        assert_eq!(pattern.expand(&photo), "{n_04}-Lake");
    }

    #[test]
    fn requested_padding_never_cuts_short_the_original_batch_number() {
        let pattern = NamePattern::parse("{folder}-{n:04}-{n}").unwrap();
        assert_eq!(pattern.expand(&fields("x", 1, 1)), "Trips-0001-1");
        assert_eq!(pattern.expand(&fields("x", 7, 15)), "Trips-0007-07");
        assert_eq!(pattern.expand(&fields("x", 7, 10000)), "Trips-00007-00007");
        assert_eq!(
            pattern.expand(&fields("x", 12345, 20000)),
            "Trips-12345-12345"
        );
        assert_eq!(
            NamePattern::parse("{n:09}")
                .unwrap()
                .expand(&fields("x", 1, 1)),
            "000000001"
        );
        for text in [
            "{n:}",
            "{n:00}",
            "{n:4}",
            "{n:010}",
            "{n:0a}",
            "{n:9999999999999999999}",
        ] {
            assert_eq!(
                NamePattern::parse(text),
                Err(PatternError::IndexWidth),
                "{text}"
            );
        }
        for text in ["bad:{n:02}", "{n:02}:bad"] {
            assert_eq!(NamePattern::parse(text), Err(PatternError::Forbidden(':')));
        }
    }

    #[test]
    fn the_index_pads_to_the_batch_width() {
        let pattern = NamePattern::parse("{n}").unwrap();
        assert_eq!(pattern.expand(&fields("a", 1, 1)), "1");
        assert_eq!(pattern.expand(&fields("a", 3, 9)), "3");
        assert_eq!(pattern.expand(&fields("a", 3, 10)), "03");
        assert_eq!(pattern.expand(&fields("a", 1000, 1000)), "1000");
    }

    #[test]
    fn the_stem_shown_before_export_is_visible_and_leaves_room_for_the_extension() {
        let plain = NamePattern::default();
        assert_eq!(plain.expand(&fields("..", 1, 1)), "export");
        assert_eq!(plain.expand(&fields(".trip", 1, 1)), "trip");
        let prefix = "秋".repeat(83);
        for (token, end) in [("{n}", "00"), ("{date}", "20"), ("{name}", "")] {
            let pattern = NamePattern::parse(&format!("{prefix}{token}-tail")).unwrap();
            let result = pattern.expand(&fields("旅", 1, 1234));
            assert_eq!(result, format!("{prefix}{end}"));
            for format in [
                ExportFormat::Png,
                ExportFormat::Jpeg(crema_io::JpegQuality::new(90).unwrap()),
                ExportFormat::Tiff16,
            ] {
                assert!(result.len() + 1 + extension(format).len() <= NAME_MAX);
            }
        }
    }

    #[test]
    fn long_folders_and_photo_names_leave_space_for_numbers_dates_and_ratings() {
        let folder = "海辺".repeat(42);
        let name = "sunset".repeat(41);
        let f = NameFields {
            folder: &folder,
            ..fields(&name, 43, 1234)
        };
        for pattern in [
            "{name}-{n:06}-{date}-{time}-{rating}",
            "{folder}-{n:06}-{date}-{time}-{rating}",
            "{folder}_{name}-{n:06}-{date}-{time}-{rating}",
        ] {
            let result = NamePattern::parse(pattern).unwrap().expand(&f);
            assert!(
                result.ends_with("-000043-2026-09-02-10-15-30-3"),
                "{result}"
            );
            if pattern.contains("{name}") {
                assert!(result.contains("sunset"));
            }
            if pattern.contains("{folder}") {
                assert!(result.contains("海辺"));
            }
            assert!(result.len() + "-4294967295.jpg".len() <= NAME_MAX);
        }
        let result = NamePattern::parse("{folder}-{n:04}-{name}")
            .unwrap()
            .expand(&f);
        assert!(result.contains("-0043-sunset"), "{result}");
        assert!(result.starts_with("海辺"));
    }

    #[test]
    fn a_long_name_leaves_short_folder_and_number_tokens_intact_in_either_order() {
        let name = "🌊".repeat(61);
        for pattern in ["{name}-{folder}-{n:04}", "{name}-{n:04}-{folder}"] {
            let result = NamePattern::parse(pattern)
                .unwrap()
                .expand(&fields(&name, 8, 9));
            assert!(
                result.ends_with("-Trips-0008") || result.ends_with("-0008-Trips"),
                "{result}"
            );
            assert!(result.starts_with(&"🌊".repeat(55)));
        }
        assert_eq!(NamePattern::default().expand(&fields(&name, 8, 9)), name);
    }

    #[test]
    fn repeated_source_tokens_share_the_space_left_after_the_fixed_parts() {
        let name = " ...".to_owned() + &"🌊".repeat(60);
        let pattern = NamePattern::parse("{name}_{folder}_{name}_{n:04}").unwrap();
        let result = pattern.expand(&fields(&name, 2, 3));
        let parts = result.split('_').collect::<Vec<_>>();
        assert_eq!(parts.len(), 4);
        assert!(parts[0].starts_with("🌊"));
        assert_eq!(parts[1], "Trips");
        assert!(parts[2].starts_with(" ...🌊"));
        assert_eq!(parts[3], "0002");
        assert!(result.len() <= WITH_SUFFIX);
    }

    #[test]
    fn an_undated_asset_says_so() {
        let pattern = NamePattern::parse("{date}").unwrap();
        let undated = NameFields {
            captured: None,
            ..fields("a", 1, 1)
        };
        assert_eq!(pattern.expand(&undated), "undated");
    }

    #[test]
    fn plain_text_and_the_default_pattern() {
        assert_eq!(
            NamePattern::parse("holiday")
                .unwrap()
                .expand(&fields("x", 1, 2)),
            "holiday"
        );
        assert_eq!(
            NamePattern::default().expand(&fields("IMG_4002", 1, 1)),
            "IMG_4002"
        );
    }

    #[test]
    fn bad_patterns_are_rejected_with_a_reason() {
        assert_eq!(NamePattern::parse(""), Err(PatternError::Empty));
        assert_eq!(NamePattern::parse("  "), Err(PatternError::Empty));
        assert_eq!(
            NamePattern::parse("{size}"),
            Err(PatternError::UnknownToken("size".into()))
        );
        assert_eq!(NamePattern::parse("{name"), Err(PatternError::Unclosed));
        assert_eq!(
            NamePattern::parse("a/{name}"),
            Err(PatternError::Forbidden('/'))
        );
        assert_eq!(NamePattern::parse("a:b"), Err(PatternError::Forbidden(':')));
        for hidden in [".", "..", ".{name}", "..x"] {
            assert_eq!(
                NamePattern::parse(hidden),
                Err(PatternError::Hidden),
                "{hidden}"
            );
        }
        assert!(NamePattern::parse("{name}.").is_ok());
        assert!(
            PatternError::UnknownToken("x".into())
                .to_string()
                .contains("{name}")
        );
    }

    #[test]
    fn patterns_round_trip_through_toml_and_reject_bad_text() {
        #[derive(Debug, serde::Deserialize, serde::Serialize)]
        struct Doc {
            pattern: NamePattern,
        }
        let doc: Doc = toml::from_str("pattern = \"{name}-{n}\"").unwrap();
        assert_eq!(doc.pattern, NamePattern::parse("{name}-{n}").unwrap());
        assert_eq!(toml::to_string(&doc).unwrap(), "pattern = \"{name}-{n}\"\n");
        let numbered: Doc = toml::from_str("pattern = \"{folder}-{n:04}\"").unwrap();
        assert_eq!(
            toml::to_string(&numbered).unwrap(),
            "pattern = \"{folder}-{n:04}\"\n"
        );
        let err = toml::from_str::<Doc>("pattern = \"{nope}\"").unwrap_err();
        assert!(err.to_string().contains("unknown token"), "{err}");
    }
}
