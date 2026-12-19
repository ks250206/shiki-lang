use super::abi::{Output, text};
use encoding_rs::{Encoding, UTF_16BE, UTF_16LE};

pub(super) fn run(op: &str, args: &[&[u8]]) -> Output {
    let [label, data] = args else { return None };
    let enc = Encoding::for_label_no_replacement(label)?;
    match op {
        "decode" => Some(
            enc.decode_without_bom_handling_and_without_replacement(data)?
                .into_owned()
                .into_bytes(),
        ),
        "encode" if enc == UTF_16LE || enc == UTF_16BE => {
            // encoding_rs uses UTF-8 as the output encoding for UTF-16 labels.
            Some(
                text(data)?
                    .encode_utf16()
                    .flat_map(if enc == UTF_16LE {
                        u16::to_le_bytes
                    } else {
                        u16::to_be_bytes
                    })
                    .collect(),
            )
        }
        "encode" => {
            let (bytes, _, errors) = enc.encode(text(data)?);
            (!errors).then(|| bytes.into_owned())
        }
        _ => None,
    }
}
