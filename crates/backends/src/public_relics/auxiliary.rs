//! Bounded streaming access to the columns used from auxiliary DE exports.
use serde::de::{self, DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use std::fmt;

const MAX_ROWS: usize = 100_000;
const MAX_RETAINED_BYTES: usize = 16 * 1024 * 1024;
const MAX_STRING_BYTES: usize = 4096;

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Row {
    #[serde(default, deserialize_with = "optional_string")]
    pub unique_name: Option<String>,
    #[serde(default, deserialize_with = "optional_string")]
    pub name: Option<String>,
    #[serde(default, deserialize_with = "optional_string")]
    pub result_type: Option<String>,
}

// DE occasionally omits columns or uses null. Other types were ignored by the
// previous lookup too; consume them without retaining their contents.
fn optional_string<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    struct StringVisitor;
    impl<'de> Visitor<'de> for StringVisitor {
        type Value = Option<String>;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a string or other JSON value")
        }
        fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
            if value.len() > MAX_STRING_BYTES {
                return Err(E::custom("auxiliary string too long"));
            }
            Ok(Some(value.to_owned()))
        }
        fn visit_string<E: de::Error>(self, value: String) -> Result<Self::Value, E> {
            if value.len() > MAX_STRING_BYTES {
                return Err(E::custom("auxiliary string too long"));
            }
            Ok(Some(value))
        }
        fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            while seq.next_element::<IgnoredAny>()?.is_some() {}
            Ok(None)
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
            Ok(None)
        }
    }
    deserializer.deserialize_any(StringVisitor)
}

pub(super) fn read_rows<F>(bytes: &[u8], key: &str, mut consume: F) -> Result<(), serde_json::Error>
where
    F: FnMut(Row),
{
    read_rows_with_limits(bytes, key, MAX_ROWS, MAX_RETAINED_BYTES, &mut consume)
}

fn read_rows_with_limits<F>(
    bytes: &[u8],
    key: &str,
    max_rows: usize,
    max_bytes: usize,
    consume: &mut F,
) -> Result<(), serde_json::Error>
where
    F: FnMut(Row),
{
    struct Export<'a, F> {
        key: &'a str,
        max_rows: usize,
        max_bytes: usize,
        consume: &'a mut F,
    }
    impl<'de, F: FnMut(Row)> DeserializeSeed<'de> for Export<'_, F> {
        type Value = ();
        fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
            struct ExportVisitor<'a, F>(Export<'a, F>);
            impl<'de, F: FnMut(Row)> Visitor<'de> for ExportVisitor<'_, F> {
                type Value = ();
                fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    f.write_str("an export object")
                }
                fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
                    let mut found = false;
                    while let Some(key) = map.next_key::<String>()? {
                        if key == self.0.key {
                            if found {
                                return Err(de::Error::custom("duplicate export"));
                            }
                            found = true;
                            map.next_value_seed(Rows {
                                max_rows: self.0.max_rows,
                                max_bytes: self.0.max_bytes,
                                consume: &mut *self.0.consume,
                            })?;
                        } else {
                            map.next_value::<IgnoredAny>()?;
                        }
                    }
                    if !found {
                        return Err(de::Error::custom("missing export"));
                    }
                    Ok(())
                }
            }
            d.deserialize_map(ExportVisitor(self))
        }
    }
    struct Rows<'a, F> {
        max_rows: usize,
        max_bytes: usize,
        consume: &'a mut F,
    }
    impl<'de, F: FnMut(Row)> Visitor<'de> for Rows<'_, F> {
        type Value = ();
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("an export array")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
            let mut count = 0usize;
            let mut bytes = 0usize;
            while let Some(row) = seq.next_element::<Row>()? {
                count += 1;
                bytes = bytes
                    .saturating_add(row.unique_name.as_ref().map_or(0, String::len))
                    .saturating_add(row.name.as_ref().map_or(0, String::len))
                    .saturating_add(row.result_type.as_ref().map_or(0, String::len));
                if count > self.max_rows || bytes > self.max_bytes {
                    return Err(de::Error::custom("auxiliary export limit exceeded"));
                }
                (self.consume)(row);
            }
            Ok(())
        }
    }

    impl<'de, F: FnMut(Row)> DeserializeSeed<'de> for Rows<'_, F> {
        type Value = ();
        fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
            d.deserialize_seq(self)
        }
    }
    let mut deserializer = serde_json::Deserializer::from_slice(bytes);
    Export {
        key,
        max_rows,
        max_bytes,
        consume,
    }
    .deserialize(&mut deserializer)?;
    deserializer.end()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounds_rows_and_retained_strings_and_skips_unused_fields() {
        let data = br#"{"ExportResources":[{"uniqueName":"/a","name":"A","unused":{"nested":[1,2]}},{"uniqueName":"/b","name":"B"}]}"#;
        let mut rows = Vec::new();
        assert!(
            read_rows_with_limits(data, "ExportResources", 2, 6, &mut |row| rows.push(row)).is_ok()
        );
        assert_eq!(rows.len(), 2);
        assert!(read_rows_with_limits(data, "ExportResources", 1, 100, &mut |_| {}).is_err());
        assert!(read_rows_with_limits(data, "ExportResources", 2, 5, &mut |_| {}).is_err());
        assert!(read_rows(data, "ExportWeapons", |_| {}).is_err());
    }
}
