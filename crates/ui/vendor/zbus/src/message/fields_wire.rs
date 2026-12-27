//! Bounded parser for the dynamic header fields.
use super::Fields;
use crate::{Error, Result};
use std::{borrow::Cow, num::NonZeroU32};
use zvariant::{Endian, Signature, serialized::Format};

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
    base: usize,
    endian: Endian,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.pos.checked_add(n).ok_or(Error::InvalidField)?;
        let out = self.bytes.get(self.pos..end).ok_or(Error::InvalidField)?;
        self.pos = end;
        Ok(out)
    }
    fn align(&mut self, n: usize) -> Result<()> {
        let absolute = self.base.checked_add(self.pos).ok_or(Error::InvalidField)?;
        let padding = (n - absolute % n) % n;
        if self.take(padding)?.iter().any(|b| *b != 0) {
            return Err(Error::InvalidField);
        }
        Ok(())
    }
    fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32> {
        self.align(4)?;
        let bytes: [u8; 4] = self.take(4)?.try_into().map_err(|_| Error::InvalidField)?;
        Ok(match self.endian {
            Endian::Little => u32::from_le_bytes(bytes),
            Endian::Big => u32::from_be_bytes(bytes),
        })
    }
    fn terminated(&mut self, n: usize) -> Result<&'a [u8]> {
        let bytes = self.take(n)?;
        if self.byte()? != 0 {
            return Err(Error::InvalidField);
        }
        Ok(bytes)
    }
    fn signature(&mut self) -> Result<Signature> {
        let len = self.byte()? as usize;
        if len == 0 {
            return Err(Error::InvalidField);
        }
        let bytes = self.terminated(len)?;
        if bytes.contains(&b'm') {
            return Err(Error::InvalidField);
        }
        let signature = Signature::try_from(bytes).map_err(|_| Error::InvalidField)?;
        if matches!(signature, Signature::Unit) || signature.to_string().as_bytes() != bytes {
            return Err(Error::InvalidField);
        }
        Ok(signature)
    }
    fn skip(&mut self, sig: &Signature, depth: u8) -> Result<()> {
        if depth > 64 {
            return Err(Error::InvalidField);
        }
        let alignment = sig.alignment(Format::DBus);
        self.align(alignment)?;
        match sig {
            Signature::Str | Signature::ObjectPath => {
                let len = self.u32()? as usize;
                self.terminated(len)?;
            }
            Signature::Signature => {
                let len = self.byte()? as usize;
                self.terminated(len)?;
            }
            Signature::Variant => {
                let inner = self.signature()?;
                self.skip(&inner, depth + 1)?;
            }
            Signature::Array(child) => {
                let len = self.u32()? as usize;
                self.align(child.signature().alignment(Format::DBus))?;
                self.take(len)?;
            }
            Signature::Dict { .. } => {
                let len = self.u32()? as usize;
                self.align(8)?;
                self.take(len)?;
            }
            Signature::Structure(fields) => {
                for field in fields.iter() {
                    self.skip(field, depth + 1)?;
                }
            }
            Signature::Unit => return Err(Error::InvalidField),
            _ => {
                self.take(alignment)?;
            }
        }
        Ok(())
    }
    fn string(&mut self) -> Result<&'a str> {
        let len = self.u32()? as usize;
        std::str::from_utf8(self.terminated(len)?).map_err(|_| Error::InvalidField)
    }
}

pub(crate) fn read_fields(bytes: &[u8], endian: Endian) -> Result<Fields<'_>> {
    let mut c = Cursor {
        bytes,
        pos: 0,
        base: 12,
        endian,
    };
    let len = c.u32()? as usize;
    if len > c.bytes.len().saturating_sub(c.pos) {
        return Err(Error::InvalidField);
    }
    c.bytes = &c.bytes[..c.pos + len];
    let mut fields = Fields::new();
    while c.pos < c.bytes.len() {
        c.align(8)?;
        let code = c.byte()?;
        if code == 0 {
            return Err(Error::InvalidField);
        }
        let sig = c.signature()?;
        match code {
            1 if sig == Signature::ObjectPath => {
                fields.path = Some(c.string()?.try_into().map_err(|_| Error::InvalidField)?)
            }
            2 if sig == Signature::Str => {
                fields.interface = Some(c.string()?.try_into().map_err(|_| Error::InvalidField)?)
            }
            3 if sig == Signature::Str => {
                fields.member = Some(c.string()?.try_into().map_err(|_| Error::InvalidField)?)
            }
            4 if sig == Signature::Str => {
                fields.error_name = Some(c.string()?.try_into().map_err(|_| Error::InvalidField)?)
            }
            5 if sig == Signature::U32 => {
                fields.reply_serial = Some(NonZeroU32::new(c.u32()?).ok_or(Error::InvalidField)?)
            }
            6 if sig == Signature::Str => {
                fields.destination = Some(c.string()?.try_into().map_err(|_| Error::InvalidField)?)
            }
            7 if sig == Signature::Str => {
                fields.sender = Some(c.string()?.try_into().map_err(|_| Error::InvalidField)?)
            }
            8 if sig == Signature::Signature => {
                let len = c.byte()? as usize;
                let bytes = c.terminated(len)?;
                if bytes.contains(&b'm') {
                    return Err(Error::InvalidField);
                }
                fields.signature =
                    Cow::Owned(Signature::try_from(bytes).map_err(|_| Error::InvalidField)?);
            }
            9 if sig == Signature::U32 => fields.unix_fds = Some(c.u32()?),
            1..=9 => return Err(Error::InvalidField),
            _ => c.skip(&sig, 2)?,
        }
    }
    Ok(fields)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zvariant::{Value, serialized::Context, to_bytes};

    #[test]
    fn skips_unknown_arrays_and_fd_before_known_fields() {
        for endian in [Endian::Little, Endian::Big] {
            let big = vec![7_u8; 1024 * 1024];
            let entries = vec![
                (42_u8, Value::from(big)),
                (3, Value::from("Hello")),
                (9, Value::from(1_u32)),
            ];
            let data = to_bytes(Context::new_dbus(endian, 12), &entries).unwrap();
            let fields = read_fields(data.bytes(), endian).unwrap();
            assert_eq!(fields.member.unwrap().as_str(), "Hello");
            assert_eq!(fields.unix_fds, Some(1));

            // The h value is an index, with no descriptor table supplied at this stage.
            let mut fd = vec![0_u8; 20];
            fd[..4].copy_from_slice(&match endian {
                Endian::Little => 16_u32.to_le_bytes(),
                Endian::Big => 16_u32.to_be_bytes(),
            });
            fd[4..8].copy_from_slice(&[42, 1, b'h', 0]);
            fd[12..16].copy_from_slice(&[9, 1, b'u', 0]);
            fd[16..20].copy_from_slice(&match endian {
                Endian::Little => 1_u32.to_le_bytes(),
                Endian::Big => 1_u32.to_be_bytes(),
            });
            assert_eq!(read_fields(&fd, endian).unwrap().unix_fds, Some(1));
            fd[0..4].copy_from_slice(&match endian {
                Endian::Little => 17_u32.to_le_bytes(),
                Endian::Big => 17_u32.to_be_bytes(),
            });
            assert!(read_fields(&fd, endian).is_err());
        }
    }

    #[test]
    fn parses_message_with_unknown_array_and_preserves_known_fields() {
        use crate::message::Message;
        let original = Message::method_call("/org/example/Test", "Ping")
            .unwrap()
            .build(&())
            .unwrap();
        let endian = original.data().context().endian();
        let entries = vec![
            (42_u8, Value::from(vec![1_u8; 100_000])),
            (
                1,
                Value::from(zvariant::ObjectPath::try_from("/org/example/Test").unwrap()),
            ),
            (3, Value::from("Ping")),
        ];
        let data = to_bytes(Context::new_dbus(endian, 12), &entries).unwrap();
        let mut bytes = original.data().bytes()[..12].to_vec();
        bytes.extend_from_slice(data.bytes());
        while bytes.len() % 8 != 0 {
            bytes.push(0);
        }
        let data = zvariant::serialized::Data::new(bytes, Context::new_dbus(endian, 0));
        let decoded = Message::from_raw_parts(data, 0).unwrap();
        assert_eq!(
            decoded.header().path().unwrap().as_str(),
            "/org/example/Test"
        );
        assert_eq!(decoded.header().member().unwrap().as_str(), "Ping");
    }

    #[test]
    fn skips_structure_and_rejects_invalid_lengths_and_signatures() {
        for endian in [Endian::Little, Endian::Big] {
            let mut field = vec![0_u8; 20];
            field[..4].copy_from_slice(&match endian {
                Endian::Little => 16_u32.to_le_bytes(),
                Endian::Big => 16_u32.to_be_bytes(),
            });
            field[4..11].copy_from_slice(&[42, 4, b'(', b'u', b'u', b')', 0]);
            assert!(read_fields(&field, endian).is_ok());
            field[6] = b'm';
            assert!(read_fields(&field, endian).is_err());
            field[6] = b'(';
            field.truncate(19);
            assert!(read_fields(&field, endian).is_err());
        }
    }

    #[test]
    fn ignores_nested_unknown_values_and_rejects_bad_codes() {
        for endian in [Endian::Little, Endian::Big] {
            let entries = vec![
                (42_u8, Value::new(Value::from(42_u32))),
                (3, Value::from("Hello")),
            ];
            let data = to_bytes(Context::new_dbus(endian, 12), &entries).unwrap();
            assert_eq!(
                read_fields(data.bytes(), endian)
                    .unwrap()
                    .member
                    .unwrap()
                    .as_str(),
                "Hello"
            );
            let mut bytes = data.bytes().to_vec();
            bytes[4] = 0;
            assert!(read_fields(&bytes, endian).is_err());
        }
    }
}
