//! ADR 0334. Decode compiler/core_bin.shiki directly into the verified
//! bridge's Input. Field order and enum ordinals are part of the version.
use serde::de::{self, Deserialize, DeserializeSeed, Deserializer, Visitor, value::Error};

type Result<T> = std::result::Result<T, Error>;

fn invalid() -> Error {
    de::Error::custom("invalid or truncated binary Core")
}

pub(super) fn decode(bytes: &[u8]) -> Result<super::Input> {
    let mut r = Reader {
        bytes: bytes.strip_prefix(b"SHKC\x01").ok_or_else(invalid)?,
        depth: 0,
    };
    let mut input = super::Input::deserialize(&mut r)?;
    if !r.bytes.is_empty() {
        return Err(invalid());
    }
    // Tests break `main` behind the self-hosted verifier with this, to check
    // how every route reports what only this verifier can see.
    if std::env::var_os("SHIKI_TEST_CORE_FAULT").is_some_and(|v| v == "decoded-main-result") {
        for f in &mut input.core.functions {
            if matches!(f.signature.item.name.as_str(), "main" | "@::main") {
                f.signature.result = super::ir::IrTy::Bool;
            }
        }
    }
    Ok(input)
}

struct Reader<'de> {
    bytes: &'de [u8],
    depth: usize,
}

impl<'de> Reader<'de> {
    fn num(&mut self) -> Result<u64> {
        let mut n = 0;
        for shift in (0..=60).step_by(6) {
            let (&b, rest) = self.bytes.split_first().ok_or_else(invalid)?;
            self.bytes = rest;
            if b >= 128 || shift == 60 && b > 15 || shift != 0 && b == 0 {
                return Err(invalid());
            }
            n |= u64::from(b & 63) << shift;
            if b < 64 {
                return Ok(n);
            }
        }
        Err(invalid())
    }

    fn len(&mut self) -> Result<usize> {
        let n = usize::try_from(self.num()?).map_err(|_| invalid())?;
        if n > self.bytes.len() {
            return Err(invalid());
        }
        Ok(n)
    }

    fn string(&mut self) -> Result<&'de str> {
        let n = self.len()?;
        let (s, rest) = self.bytes.split_at(n);
        self.bytes = rest;
        std::str::from_utf8(s).map_err(|_| invalid())
    }
}

struct Items<'r, 'de>(&'r mut Reader<'de>, usize);

impl<'de> de::SeqAccess<'de> for Items<'_, 'de> {
    type Error = Error;
    fn next_element_seed<T: DeserializeSeed<'de>>(&mut self, seed: T) -> Result<Option<T::Value>> {
        if self.1 == 0 {
            return Ok(None);
        }
        self.1 -= 1;
        seed.deserialize(&mut *self.0).map(Some)
    }
    fn size_hint(&self) -> Option<usize> {
        Some(self.1)
    }
}

struct Tag<'r, 'de>(&'r mut Reader<'de>, u32);

impl<'de, 'r> de::EnumAccess<'de> for Tag<'r, 'de> {
    type Error = Error;
    type Variant = &'r mut Reader<'de>;
    fn variant_seed<V: DeserializeSeed<'de>>(self, seed: V) -> Result<(V::Value, Self::Variant)> {
        Ok((
            seed.deserialize(de::value::U32Deserializer::<Error>::new(self.1))?,
            self.0,
        ))
    }
}

impl<'de> de::VariantAccess<'de> for &mut Reader<'de> {
    type Error = Error;
    fn unit_variant(self) -> Result<()> {
        Ok(())
    }
    fn newtype_variant_seed<T: DeserializeSeed<'de>>(self, seed: T) -> Result<T::Value> {
        seed.deserialize(self)
    }
    fn tuple_variant<V: Visitor<'de>>(self, n: usize, v: V) -> Result<V::Value> {
        self.deserialize_tuple(n, v)
    }
    fn struct_variant<V: Visitor<'de>>(
        self,
        fields: &'static [&'static str],
        v: V,
    ) -> Result<V::Value> {
        self.deserialize_tuple(fields.len(), v)
    }
}

impl<'de> Deserializer<'de> for &mut Reader<'de> {
    type Error = Error;
    fn deserialize_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value> {
        Err(invalid())
    }
    serde::forward_to_deserialize_any! {
        i8 i16 i32 i128 u8 u16 u128 f32 f64 bytes byte_buf unit unit_struct
        tuple_struct map identifier ignored_any
    }
    fn deserialize_u32<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        v.visit_u32(self.num()?.try_into().map_err(|_| invalid())?)
    }
    fn deserialize_u64<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        v.visit_u64(self.num()?)
    }
    fn deserialize_i64<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        v.visit_i64(self.num()? as i64)
    }
    fn deserialize_bool<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        match self.num()? {
            0 => v.visit_bool(false),
            1 => v.visit_bool(true),
            _ => Err(invalid()),
        }
    }
    fn deserialize_char<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        let n = self.num()?.try_into().map_err(|_| invalid())?;
        v.visit_char(char::from_u32(n).ok_or_else(invalid)?)
    }
    fn deserialize_str<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        v.visit_borrowed_str(self.string()?)
    }
    fn deserialize_string<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        self.deserialize_str(v)
    }
    fn deserialize_option<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        match self.num()? {
            0 => v.visit_none(),
            1 => v.visit_some(self),
            _ => Err(invalid()),
        }
    }
    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        v: V,
    ) -> Result<V::Value> {
        v.visit_newtype_struct(self)
    }
    fn deserialize_seq<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        let len = self.len()?;
        self.deserialize_tuple(len, v)
    }
    fn deserialize_tuple<V: Visitor<'de>>(self, n: usize, v: V) -> Result<V::Value> {
        let mut items = Items(self, n);
        let value = v.visit_seq(&mut items)?;
        if items.1 != 0 {
            return Err(invalid());
        }
        Ok(value)
    }
    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        fields: &'static [&'static str],
        v: V,
    ) -> Result<V::Value> {
        self.deserialize_tuple(fields.len(), v)
    }
    fn deserialize_enum<V: Visitor<'de>>(
        self,
        name: &'static str,
        variants: &'static [&'static str],
        v: V,
    ) -> Result<V::Value> {
        let tag = if name == "Intrinsic" {
            let text = self.string()?;
            shiki_interpreter::ir::intrinsic::Intrinsic::ALL
                .iter()
                .position(|i| i.name() == text)
                .ok_or_else(invalid)?
        } else {
            usize::try_from(self.num()?).map_err(|_| invalid())?
        };
        if self.depth >= 256 || tag >= variants.len() {
            return Err(invalid());
        }
        self.depth += 1;
        let result = v.visit_enum(Tag(self, tag as u32));
        self.depth -= 1;
        result
    }
    fn is_human_readable(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn type_tags_are_append_only_and_intrinsics_are_named() {
        use shiki_interpreter::ir::{IrTy, intrinsic::Intrinsic};
        let mut r = Reader {
            bytes: b"\x0f\x03F32\x02\x02\x03\x10\x11\x0dtensor.matmul",
            depth: 0,
        };
        assert_eq!(
            IrTy::deserialize(&mut r).unwrap(),
            IrTy::Tensor("F32".into(), vec![2, 3])
        );
        assert_eq!(IrTy::deserialize(&mut r).unwrap(), IrTy::Octets);
        assert_eq!(IrTy::deserialize(&mut r).unwrap(), IrTy::F32);
        assert_eq!(
            Intrinsic::deserialize(&mut r).unwrap(),
            Intrinsic::TensorMatmul
        );
        assert!(r.bytes.is_empty());
    }

    #[test]
    fn rejects_noncanonical_or_incomplete_input() {
        let mut input = b"SHKC\x01\x03\0\0\0\0\0\0\0\0\0\0".to_vec();
        assert_eq!(decode(&input).unwrap().abi, 3);
        for i in 0..input.len() {
            assert!(decode(&input[..i]).is_err());
        }
        input.push(0);
        assert!(decode(&input).is_err());
        input[4] = 2;
        assert!(decode(&input[..input.len() - 1]).is_err());
        for bytes in [
            &[64, 0][..],
            &[128],
            &[64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 16],
        ] {
            assert!(Reader { bytes, depth: 0 }.num().is_err());
        }
    }
}
