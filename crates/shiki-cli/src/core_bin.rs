//! ADR 0334. Decode compiler/core_bin.shiki directly into the verified
//! bridge's Input. Field order and enum ordinals are part of the version.
use serde::de::{self, Deserialize, DeserializeSeed, Deserializer, Visitor, value::Error};

type Result<T> = std::result::Result<T, Error>;

fn invalid() -> Error {
    de::Error::custom("invalid or truncated binary Core")
}

pub(super) fn decode(bytes: &[u8]) -> Result<super::Input> {
    let mut r = Reader {
        extended: bytes.starts_with(b"SHKC\x02"),
        bytes: bytes
            .strip_prefix(b"SHKC\x01")
            .or_else(|| bytes.strip_prefix(b"SHKC\x02"))
            .ok_or_else(invalid)?,
        depth: 0,
    };
    let mut input = super::Input::deserialize(&mut r)?;
    if !r.bytes.is_empty() {
        return Err(invalid());
    }
    // Behind the self-hosted verifier, only the verifier of the host sees it.
    super::compiler_host::test_fault("decoded-main-result", &mut input.core);
    Ok(input)
}

struct Reader<'de> {
    extended: bool,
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

struct Program<'r, 'de> {
    reader: &'r mut Reader<'de>,
    left: usize,
}

impl<'de> de::SeqAccess<'de> for Program<'_, 'de> {
    type Error = Error;
    fn next_element_seed<T: DeserializeSeed<'de>>(&mut self, seed: T) -> Result<Option<T::Value>> {
        if self.left == 0 {
            return Ok(None);
        }
        self.left -= 1;
        if self.left == 0 {
            match self.reader.bytes.first() {
                None => return Ok(None),
                Some(0) => return Err(invalid()),
                Some(_) => {}
            }
        }
        seed.deserialize(&mut *self.reader).map(Some)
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
        name: &'static str,
        fields: &'static [&'static str],
        v: V,
    ) -> Result<V::Value> {
        if name == "Adt" && !self.extended {
            // SHKC-1 ends at affine. Serde supplies the default empty tag list.
            return self.deserialize_tuple(fields.len() - 1, v);
        }
        if name != "Program" {
            return self.deserialize_tuple(fields.len(), v);
        }
        // The last field of a program is the section of its effect groups. It
        // ends the input, and only a program with groups has it (ADR 0398).
        let mut items = Program {
            reader: self,
            left: fields.len(),
        };
        let value = v.visit_seq(&mut items)?;
        if items.left != 0 {
            return Err(invalid());
        }
        Ok(value)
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
            extended: false,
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
    fn named_variant_metadata_is_optional_in_legacy_core() {
        use shiki_interpreter::ir::Adt;
        // enum E { V {} } with synthetic spans, followed by one named tag.
        let bytes = b"\0\x01E\0\0\0\0\x01\x01\x01V\0\0\0\0\0\x01\0";
        for extended in [false, true] {
            let mut r = Reader {
                bytes,
                depth: 0,
                extended,
            };
            let adt = Adt::deserialize(&mut r).unwrap();
            assert_eq!(adt.named_variants, if extended { vec![0] } else { vec![] });
            assert_eq!(r.bytes.len(), if extended { 0 } else { 2 });
            let json = serde_json::to_string(&adt).unwrap();
            assert_eq!(json.contains("named_variants"), extended);
            assert_eq!(
                serde_json::from_str::<Adt>(&json).unwrap().named_variants,
                adt.named_variants
            );
        }
    }

    #[test]
    fn rejects_noncanonical_or_incomplete_input() {
        let mut input = b"SHKC\x01\x04\0\0\0\0\0\0\0\0\0\0".to_vec();
        assert_eq!(decode(&input).unwrap().abi, 4);
        for i in 0..input.len() {
            assert!(decode(&input[..i]).is_err());
        }
        input.push(0);
        assert!(decode(&input).is_err());
        // One group `S` of the operations 1 and 2 at synthetic positions.
        input.pop();
        let plain = input.len();
        input.extend_from_slice(b"\x01\x01S\0\0\0\x01\x02");
        let group = &decode(&input).unwrap().core.groups[0];
        assert_eq!(
            (group.item.name.as_str(), group.first.0, group.count),
            ("S", 1, 2)
        );
        for i in plain + 1..input.len() {
            assert!(decode(&input[..i]).is_err());
        }
        input.truncate(plain);
        input.push(0);
        input[4] = 3;
        assert!(decode(&input[..input.len() - 1]).is_err());
        for bytes in [
            &[64, 0][..],
            &[128],
            &[64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 16],
        ] {
            assert!(
                Reader {
                    bytes,
                    depth: 0,
                    extended: false
                }
                .num()
                .is_err()
            );
        }
    }

    #[test]
    fn binary_wire_preserves_adt_affine_flag_for_rust_verifier() {
        use shiki_interpreter::ir::{ViolationKind, verify};

        fn push_str(buf: &mut Vec<u8>, s: &str) {
            buf.push(s.len() as u8);
            buf.extend_from_slice(s.as_bytes());
        }
        fn push_span(buf: &mut Vec<u8>) {
            buf.extend_from_slice(&[0, 0, 0]);
        }
        fn push_named(buf: &mut Vec<u8>, s: &str) {
            push_str(buf, s);
            push_span(buf);
        }

        // Encode a minimal Core binary matching `compiler/core_bin.shiki`:
        //   record a0 m0 "Session" affine { id: Int }
        //   fn f0 m0 "leak"(local h: a0) -> a0 { return h }
        let mut buf = b"SHKC\x01\x04\0\0\0\0".to_vec(); // magic, v1, abi 4, profile(0,0), target(0), 0 sources
        // Core Program:
        buf.push(1); // source_file_count = 1
        // modules: [Named("main")]
        buf.push(1);
        push_named(&mut buf, "main");
        buf.push(0); // traits
        buf.push(0); // operations
        // adts: [Adt { module: 0, item: "Session", params: [], shape: Record([Field("id", Int)]), affine: true }]
        buf.push(1);
        buf.push(0); // module_id = 0
        push_named(&mut buf, "Session");
        buf.push(0); // params len = 0
        buf.push(0); // Shape::Record tag = 0
        buf.push(1); // 1 field
        push_named(&mut buf, "id");
        buf.push(2); // IrTy::Int tag = 2
        buf.push(1); // affine = true!
        // functions: [leak(local h: a0) -> a0 { return v0 }]
        buf.push(1);
        // Signature:
        buf.push(0); // module_id = 0
        push_named(&mut buf, "leak");
        buf.push(1); // 1 param
        push_named(&mut buf, "h");
        buf.extend_from_slice(&[8, 0, 0]); // IrTy::Adt(0, [])
        buf.push(1); // local = true
        buf.extend_from_slice(&[8, 0, 0]); // result = IrTy::Adt(0, [])
        buf.extend_from_slice(&[0, 0]); // Effects { operations: [], tail: None }
        buf.push(0); // provenance = None
        buf.push(0); // FunctionKind::Plain = 0
        buf.push(0); // declaration = None
        // blocks: [b0(v0: a0) { return v0 }]
        buf.push(1);
        push_span(&mut buf);
        buf.push(1); // 1 block param
        buf.push(0); // id = 0
        buf.extend_from_slice(&[8, 0, 0]); // ty = Adt(0, [])
        push_span(&mut buf);
        buf.push(0); // 0 instructions
        buf.push(1); // terminator = Some(...)
        push_span(&mut buf); // terminator.span
        buf.push(0); // Exit::Return tag = 0
        buf.push(0); // value = v0
        buf.push(0); // unwind = None
        buf.push(0); // instance = None
        buf.push(0); // captures = []
        buf.push(1); // next_value = 1

        let decoded = decode(&buf).expect("valid Core binary with affine ADT");
        assert!(decoded.core.adts[0].affine);
        let err = verify(&decoded.core).expect_err("Rust verifier must reject local affine return");
        assert!(
            err.iter()
                .any(|v| matches!(v.kind, ViolationKind::LocalEscape)),
            "expected LocalEscape, got: {err:?}"
        );
    }
}
