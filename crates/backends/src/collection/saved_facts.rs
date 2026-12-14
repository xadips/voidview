//! Rollback-compatible serialization of private inventory evidence.

use warframe_acquisition::MasteryFacts;

type EncodedFacts = (Vec<u8>, Option<Vec<u8>>, Option<Vec<u8>>);
type SavedFacts = (i64, Vec<u8>, Option<Vec<u8>>, Option<Vec<u8>>);

pub(super) fn encode(facts: MasteryFacts) -> Option<EncodedFacts> {
    let base = facts.encode_legacy_snapshot()?;
    let extra = facts.encode_modular_equipment();
    let extended = facts
        .encode_snapshot()
        .filter(|bytes| *bytes != base || extra.is_some());
    Some((base, extended, extra))
}

pub(super) fn decode(
    (audit_id, bytes, extended, extra): SavedFacts,
) -> Option<(i64, MasteryFacts)> {
    let mut facts = extended
        .and_then(|bytes| MasteryFacts::decode_snapshot(&bytes))
        .or_else(|| MasteryFacts::decode_snapshot(&bytes))?;
    if let Some(extra) = extra {
        let _ = facts.apply_modular_equipment(&extra);
    }
    Some((audit_id, facts))
}
