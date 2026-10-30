use crema_core::EditParams;

/// Why a `crema:Edits` value could not be read. Callers treat any of these as default edits;
/// the stored value is left in the sidecar untouched until Crema writes new edits.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum EditsError {
    #[error("crema:Edits holds markup, not text")]
    NotText,
    #[error("crema:Edits is not valid: {0}")]
    Malformed(#[from] toml::de::Error),
}

/// The text stored in `crema:Edits`. TOML today; this and `decode_edits` are the only two
/// places that know it.
pub fn encode_edits(edits: &EditParams) -> Result<String, toml::ser::Error> {
    toml::to_string(edits)
}

pub fn decode_edits(text: &str) -> Result<EditParams, EditsError> {
    Ok(toml::from_str(text)?)
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
