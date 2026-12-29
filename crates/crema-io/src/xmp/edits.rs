use crema_core::EditParams;

/// Why a `crema:Edits` value could not be read. Callers show default edits then, and a
/// write of edits is refused so the stored value is never replaced by what this version
/// could not read.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum EditsError {
    #[error("the sidecar has more than one crema:Edits property")]
    Multiple,
    #[error("crema:Edits holds markup, not text")]
    NotText,
    #[error("crema:Edits is not valid: {0}")]
    Malformed(#[from] toml::de::Error),
}

/// The text stored in `crema:Edits`. TOML today; this, `decode_edits`, and `merge_edits`
/// are the only places that know it.
pub fn encode_edits(edits: &EditParams) -> Result<String, toml::ser::Error> {
    toml::to_string(edits)
}

pub fn decode_edits(text: &str) -> Result<EditParams, EditsError> {
    Ok(toml::from_str(text)?)
}

/// `decode_edits` for an edit stored in a sidecar. An edit saved before Crema knew of the
/// lens (`before_lens`) that says nothing of it was made without the correction, and keeps
/// the picture as it looked: the lens reads as off. One with every section off is an unedited
/// picture, and has the lens on like any other.
pub(crate) fn decode_stored_edits(text: &str, before_lens: bool) -> Result<EditParams, EditsError> {
    let mut edits = decode_edits(text)?;
    if before_lens {
        let table: toml::Table = toml::from_str(text)?;
        if edits.any_enabled() && !table.contains_key("lens") {
            edits.lens.enabled = false;
        }
    }
    Ok(edits)
}

/// The text that stores `ours` in place of `stored`. Each of Crema's modules is replaced
/// whole; anything else in `stored`, a module a newer Crema added, is kept as it is. A
/// `stored` this version cannot read is an error, since replacing it would lose the edit it
/// holds.
pub fn merge_edits(stored: &str, ours: &EditParams) -> Result<String, MergeError> {
    decode_edits(stored)?;
    let mut table: toml::Table = toml::from_str(stored).map_err(EditsError::Malformed)?;
    for key in EditParams::MODULE_KEYS {
        table.remove(key);
    }
    if table.is_empty() {
        return Ok(encode_edits(ours)?);
    }
    table.extend(toml::Table::try_from(ours)?);
    Ok(toml::to_string(&table)?)
}

#[derive(Debug, thiserror::Error)]
pub enum MergeError {
    #[error(transparent)]
    Unreadable(#[from] EditsError),
    #[error(transparent)]
    Encode(#[from] toml::ser::Error),
}

#[cfg(test)]
mod tests {
    use crema_core::{
        Area, AreaKind, Brush, LinearGradient, Mask, MaskShape, Masks, Module, Stroke,
    };

    use super::*;

    fn masked(shapes: Vec<MaskShape>) -> EditParams {
        EditParams {
            masks: Module {
                enabled: true,
                params: Masks {
                    list: shapes.into_iter().map(Mask::new).collect(),
                },
            },
            ..EditParams::default()
        }
    }

    #[test]
    fn masks_round_trip_and_store_only_what_was_set() {
        let mut edits = masked(vec![
            MaskShape::Linear(LinearGradient {
                full: [0.5, 0.1],
                none: [0.5, 0.45],
            }),
            MaskShape::Brush(Brush {
                strokes: vec![Stroke {
                    erase: false,
                    radius: 0.05,
                    feather: 0.5,
                    strength: 1.0,
                    points: vec![[0.1234, 0.5], [0.2, 0.61]],
                }],
            }),
        ]);
        edits.masks.params.list[0].tone.exposure_ev = -0.7;
        edits.masks.params.list[1].inverted = true;
        let text = encode_edits(&edits).unwrap();
        assert_eq!(decode_edits(&text).unwrap(), edits);
        assert_eq!(text.matches(".tone]").count(), 1, "{text}");
        assert!(!text.contains("enhance"), "{text}");
        assert!(text.contains("0.1234"), "{text}");
        assert!(!text.contains("0.12340"), "{text}");
    }

    #[test]
    fn a_found_area_round_trips_and_one_of_an_unknown_part_is_refused() {
        let alpha: Vec<u8> = (0..64 * 48)
            .map(|at| (at % 64 * 5).min(255) as u8)
            .collect();
        let area = Area::new(AreaKind::Sky, 64, 48, &alpha).unwrap();
        let edits = masked(vec![MaskShape::Area(area)]);
        let text = encode_edits(&edits).unwrap();
        assert_eq!(decode_edits(&text).unwrap(), edits);
        assert!(text.contains("of = \"sky\""), "{text}");
        assert!(decode_edits(&text.replace("\"sky\"", "\"water\"")).is_err());
    }

    #[test]
    fn a_mask_of_a_kind_this_build_does_not_know_is_refused_not_dropped() {
        let stored = "[masks]\nenabled = true\n[[masks.params.list]]\n[masks.params.list.shape.subject]\nmodel = 1\n";
        assert!(decode_edits(stored).is_err());
        assert!(matches!(
            merge_edits(stored, &masked(Vec::new())),
            Err(MergeError::Unreadable(_))
        ));
    }

    #[test]
    fn round_trips_non_default_edits() {
        let mut edits = EditParams::default();
        edits.tone.enabled = true;
        edits.tone.params.exposure_ev = 0.7;
        edits.white_balance.params.temperature_k = 5200.0;
        let text = encode_edits(&edits).unwrap();
        assert_eq!(decode_edits(&text).unwrap(), edits);
    }

    #[test]
    fn default_edits_encode_empty_and_one_change_stays_small() {
        assert_eq!(encode_edits(&EditParams::default()).unwrap(), "");
        let mut edits = EditParams::default();
        edits.tone.enabled = true;
        edits.tone.params.exposure_ev = 1.0;
        let text = encode_edits(&edits).unwrap();
        assert!(text.len() < 128, "{} bytes: {text}", text.len());
        assert_eq!(decode_edits(&text).unwrap(), edits);
    }

    #[test]
    fn empty_text_is_default_edits() {
        assert_eq!(decode_edits("").unwrap(), EditParams::default());
    }

    #[test]
    fn garbage_is_a_typed_error() {
        for text in ["{\"tone\":1}", "tone = 3", "[tone\n"] {
            assert!(
                matches!(decode_edits(text), Err(EditsError::Malformed(_))),
                "{text:?}"
            );
        }
    }

    #[test]
    fn unknown_fields_are_ignored_for_forward_compatibility() {
        let edits = decode_edits("future_module = 1\n[tone]\nenabled = true\n").unwrap();
        assert!(edits.tone.enabled);
    }

    #[test]
    fn merging_replaces_our_modules_and_keeps_the_rest() {
        let stored = "[film_grain]\nenabled = true\n\n[film_grain.params]\namount = 0.3\n\n[tone]\nenabled = true\n\n[tone.params]\nexposure_ev = 1.0\n";
        let mut ours = decode_edits(stored).unwrap();
        assert_eq!(ours.tone.params.exposure_ev, 1.0);
        ours.white_balance.enabled = true;
        ours.white_balance.params.temperature_k = 6200.0;
        ours.tone.params.exposure_ev = 0.5;
        let merged = merge_edits(stored, &ours).unwrap();
        assert!(
            merged.contains("[film_grain.params]\namount = 0.3"),
            "{merged}"
        );
        assert!(merged.contains("exposure_ev = 0.5"), "{merged}");
        assert!(merged.contains("temperature_k = 6200.0"), "{merged}");
        assert!(!merged.contains("exposure_ev = 1.0"), "{merged}");
        assert_eq!(decode_edits(&merged).unwrap(), ours);

        let cleared = merge_edits(stored, &EditParams::default()).unwrap();
        assert!(cleared.contains("[film_grain]"), "{cleared}");
        assert!(!cleared.contains("[tone]"), "{cleared}");
        assert_eq!(decode_edits(&cleared).unwrap(), EditParams::default());
    }

    #[test]
    fn merging_into_a_document_with_only_our_modules_encodes_as_before() {
        let mut ours = EditParams::default();
        ours.tone.enabled = true;
        ours.tone.params.exposure_ev = 1.0;
        let stored = "[vignette]\nenabled = true\n";
        assert_eq!(
            merge_edits(stored, &ours).unwrap(),
            encode_edits(&ours).unwrap()
        );
        assert_eq!(
            merge_edits("", &ours).unwrap(),
            encode_edits(&ours).unwrap()
        );
    }

    #[test]
    fn merging_refuses_what_it_cannot_read() {
        let mut ours = EditParams::default();
        ours.tone.enabled = true;
        for stored in [
            "[tone\n",
            "[geometry]\nenabled = true\n[geometry.params]\nrotation = \"deg45\"\n",
            "tone = 3\n",
        ] {
            assert!(
                matches!(merge_edits(stored, &ours), Err(MergeError::Unreadable(_))),
                "{stored:?}"
            );
        }
    }
}
