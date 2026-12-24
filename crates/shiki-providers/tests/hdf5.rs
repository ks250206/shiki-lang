//! ADR 0379: the HDF5 reader against files that h5py wrote, through the C
//! ABI. `scripts/hdf5_fixtures.py` writes the files and `expected.json`,
//! which holds what h5py reads back. The tests never run Python.
#![cfg(feature = "science")]
use serde_json::Value;
use shiki_providers::{Buffer, Input, shiki_provider_v1_free, shiki_provider_v1_science};
use std::{collections::BTreeMap, fs, path::Path, ptr, slice};

fn fixtures() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../shiki-interpreter/tests/fixtures/hdf5")
}

fn fixture(name: &str) -> Vec<u8> {
    fs::read(fixtures().join(name)).unwrap()
}

/// A provider result. A panic in the reader has another status.
fn call(op: &str, data: &[u8], path: Option<&str>) -> Result<Vec<u8>, String> {
    let mut packet = (data.len() as u64).to_le_bytes().to_vec();
    packet.extend(data);
    if let Some(path) = path {
        packet.extend((path.len() as u64).to_le_bytes());
        packet.extend(path.as_bytes());
    }
    let args = [op.as_bytes(), &packet].map(|s| Input {
        data: s.as_ptr(),
        len: s.len(),
    });
    let mut out = Buffer {
        data: ptr::null_mut(),
        len: 0,
    };
    let status = unsafe { shiki_provider_v1_science(args.as_ptr(), 2, &mut out) };
    assert_eq!(status, 0, "{op} {path:?} failed without a message");
    let bytes = unsafe { slice::from_raw_parts(out.data, out.len) }.to_vec();
    unsafe { shiki_provider_v1_free(&mut out) };
    if bytes[0] == 1 {
        return Err(Reader(&bytes[1..]).text());
    }
    Ok(bytes[1..].to_vec())
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn word(&mut self) -> u64 {
        let (head, tail) = self.0.split_first_chunk().unwrap();
        self.0 = tail;
        u64::from_le_bytes(*head)
    }
    fn text(&mut self) -> String {
        let n = self.word() as usize;
        let (head, tail) = self.0.split_at(n);
        self.0 = tail;
        String::from_utf8(head.to_vec()).unwrap()
    }
    fn many<T>(&mut self, read: impl Fn(&mut Self) -> T) -> Vec<T> {
        (0..self.word()).map(|_| read(self)).collect()
    }
    fn ints(&mut self) -> Vec<i64> {
        self.many(|r| r.word() as i64)
    }
    fn array(&mut self, dtype: String, shape: Vec<i64>) -> Elements {
        Elements {
            dtype,
            shape,
            floats: self.many(|r| f64::from_bits(r.word())),
            ints: self.ints(),
            texts: self.many(Self::text),
        }
    }
    fn node(&mut self) -> Node {
        let (path, kind, dtype) = (self.text(), self.text(), self.text());
        let (shape, limits, layout) = (self.ints(), self.ints(), self.text());
        let (chunk, filters) = (self.ints(), self.many(Self::text));
        let attributes = self.many(|r| {
            let (name, dtype, shape) = (r.text(), r.text(), r.ints());
            (name, (r.array(dtype, shape), r.text()))
        });
        Node {
            path,
            kind,
            dtype,
            shape,
            limits,
            layout,
            chunk,
            filters,
            attributes: attributes.into_iter().collect(),
            detail: self.text(),
        }
    }
}

#[derive(Debug)]
struct Elements {
    dtype: String,
    shape: Vec<i64>,
    floats: Vec<f64>,
    ints: Vec<i64>,
    texts: Vec<String>,
}

#[derive(Debug)]
struct Node {
    path: String,
    kind: String,
    dtype: String,
    shape: Vec<i64>,
    limits: Vec<i64>,
    layout: String,
    chunk: Vec<i64>,
    filters: Vec<String>,
    attributes: BTreeMap<String, (Elements, String)>,
    detail: String,
}

fn inspect(data: &[u8]) -> Result<Vec<Node>, String> {
    let out = call("SciFormat.hdf5_inspect", data, None)?;
    let mut r = Reader(&out);
    r.word();
    let nodes = r.many(Reader::node);
    assert!(r.0.is_empty());
    Ok(nodes)
}

fn decode(data: &[u8], path: &str) -> Result<(Node, Elements), String> {
    let out = call("SciFormat.hdf5_decode", data, Some(path))?;
    let mut r = Reader(&out);
    let node = r.node();
    let values = r.array(node.dtype.clone(), node.shape.clone());
    assert!(r.0.is_empty());
    Ok((node, values))
}

fn numbers(v: &Value) -> Vec<i64> {
    let items = v.as_array().unwrap();
    items.iter().map(|x| x.as_i64().unwrap()).collect()
}

/// Python's `float.hex`, `nan` and `inf`.
fn float(text: &str) -> f64 {
    let (sign, rest) = match text.strip_prefix('-') {
        Some(rest) => (-1.0, rest),
        None => (1.0, text),
    };
    let Some(hex) = rest.strip_prefix("0x") else {
        return text.parse().unwrap();
    };
    let (digits, exponent) = hex.split_once('p').unwrap();
    let digits = digits.replace('.', "");
    let fraction = 4 * (digits.len() as i32 - 1);
    let exponent = exponent.parse::<i32>().unwrap() - fraction;
    let mantissa = u64::from_str_radix(&digits, 16).unwrap() as f64;
    // Two steps, since 2^-1074 alone may already round to zero.
    sign * mantissa * 2f64.powi(exponent / 2) * 2f64.powi(exponent - exponent / 2)
}

fn compare(at: &str, got: &Elements, want: &Value) {
    assert_eq!(got.shape, numbers(&want["shape"]), "{at}");
    let want = want["values"].as_array().unwrap();
    let want: Vec<_> = want.iter().map(|v| v.as_str().unwrap()).collect();
    if got.dtype == "text" {
        assert_eq!(got.texts, want, "{at}");
    } else if got.dtype.starts_with("float") {
        let bits = |x: f64| if x.is_nan() { 1 } else { x.to_bits() };
        let got: Vec<_> = got.floats.iter().map(|&x| bits(x)).collect();
        let want: Vec<_> = want.iter().map(|x| bits(float(x))).collect();
        assert_eq!(got, want, "{at}");
    } else {
        let want: Vec<i64> = want.iter().map(|x| x.parse().unwrap()).collect();
        assert_eq!(got.ints, want, "{at}");
        let floats: Vec<_> = want.iter().map(|&x| x as f64).collect();
        assert_eq!(got.floats, floats, "{at}");
    }
}

#[test]
fn reads_what_h5py_reads() {
    let expected: Value = serde_json::from_slice(&fixture("expected.json")).unwrap();
    let mut seen = 0;
    for (file, objects) in expected.as_object().unwrap() {
        let data = fixture(file);
        let nodes = inspect(&data).unwrap_or_else(|e| panic!("{file}: {e}"));
        let mut objects = objects.as_object().unwrap().clone();
        for node in nodes {
            let at = format!("{file} {}", node.path);
            if !["group", "dataset", "datatype"].contains(&node.kind.as_str()) {
                assert_eq!(node.kind, "soft", "{at}");
                continue;
            }
            assert_eq!(node.detail, "", "{at}");
            let want = objects.remove(&node.path).unwrap_or_else(|| panic!("{at}"));
            let attributes = want["attributes"].as_object().unwrap();
            assert!(node.attributes.keys().eq(attributes.keys()), "{at}");
            for (name, value) in attributes {
                assert_eq!(node.attributes[name].1, "", "{at} {name}");
                compare(&format!("{at} {name}"), &node.attributes[name].0, value);
            }
            if node.kind != "dataset" {
                continue;
            }
            seen += 1;
            let (info, values) = decode(&data, &node.path).unwrap_or_else(|e| panic!("{at}: {e}"));
            assert_eq!(format!("{info:?}"), format!("{node:?}"));
            compare(&at, &values, &want);
            // h5py names an enumeration of int8 after bool.
            if node.path != "/types/flag" {
                assert_eq!(node.dtype, want["dtype"], "{at}");
            }
            assert_eq!(node.chunk, numbers(&want["chunk"]), "{at}");
            assert_eq!(node.limits, numbers(&want["limits"]), "{at}");
        }
        assert!(objects.is_empty(), "{file}: missing {objects:?}");
    }
    assert!(seen > 80, "{seen}");
}

#[test]
fn lists_layouts_filters_and_links() {
    for file in ["earliest.h5", "latest.h5"] {
        let nodes = inspect(&fixture(file)).unwrap();
        let find = |path: &str| nodes.iter().find(|n| n.path == path).unwrap();
        let x = find("/run/frames/positions");
        assert_eq!(
            (x.layout.as_str(), &x.chunk[..]),
            ("chunked", &[2, 2, 3][..])
        );
        assert_eq!(x.filters, ["shuffle", "deflate"]);
        assert_eq!(
            find("/run/frames/checked").filters,
            ["deflate", "fletcher32"]
        );
        assert_eq!(find("/run/frames/energy").layout, "contiguous");
        assert_eq!(find("/storage/compact").layout, "compact");
    }
    let nodes = inspect(&fixture("unsupported.h5")).unwrap();
    let link = |path: &str| {
        let n = nodes.iter().find(|n| n.path == path).unwrap();
        (n.kind.as_str(), n.detail.as_str())
    };
    assert_eq!(link("/soft"), ("soft", "/lzf"));
    assert_eq!(link("/external"), ("external", "other.h5:/x"));
}

#[test]
fn names_what_it_does_not_read() {
    let data = fixture("unsupported.h5");
    let nodes = inspect(&data).unwrap();
    for (path, why) in [
        ("/lzf", "lzf compression is unsupported"),
        ("/scaleoffset", "scaleoffset compression is unsupported"),
        ("/compound", "compound datatypes are unsupported"),
        ("/array", "array datatypes are unsupported"),
        ("/ragged", "variable-length sequences are unsupported"),
        ("/complex", "compound datatypes are unsupported"),
        ("/reference", "references are unsupported"),
        ("/opaque", "opaque datatypes are unsupported"),
        (
            "/float",
            "floating-point types other than IEEE 754 binary16, 32 and 64 are unsupported",
        ),
        ("/outside", "external data files are unsupported"),
        ("/virtual", "virtual datasets are unsupported"),
    ] {
        let node = nodes.iter().find(|n| n.path == path).unwrap();
        assert_eq!(node.detail, why, "{path}");
        let error = decode(&data, path).unwrap_err();
        assert_eq!(error, format!("HDF5 dataset {path}: {why}"));
    }
    // Listed as readable, since only the values show the problem.
    for (path, why) in [
        ("/large", "HDF5 dataset /large: uint64 value exceeds Int"),
        ("/huge", "HDF5 dataset /huge: element limit exceeded"),
        ("/wide", "HDF5 dataset /wide: dimensions are too large"),
        ("/soft", "HDF5 link soft to /lzf is not followed"),
        ("/external", "HDF5 external link external is unsupported"),
        ("/", "HDF5 object / is not a dataset"),
        ("/none", "unknown HDF5 dataset: /none"),
    ] {
        assert_eq!(decode(&data, path).unwrap_err(), why);
    }
    let lzf = nodes.iter().find(|n| n.path == "/lzf").unwrap();
    assert_eq!(
        lzf.attributes["pair"].1,
        "compound datatypes are unsupported"
    );
    assert_eq!(lzf.attributes["large"].1, "uint64 value exceeds Int");
}

/// Replace the only occurrence of `from`.
fn patched(data: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    let at: Vec<_> = data
        .windows(from.len())
        .enumerate()
        .filter(|(_, w)| *w == from)
        .map(|(i, _)| i)
        .collect();
    assert_eq!(at.len(), 1, "{from:?}");
    let mut out = data.to_vec();
    out[at[0]..at[0] + to.len()].copy_from_slice(to);
    out
}

#[test]
fn rejects_malformed_files() {
    let contains = |r: Result<Vec<Node>, String>, text: &str| {
        let error = r.unwrap_err();
        assert!(error.contains(text), "{error}");
    };
    contains(inspect(b""), "HDF5 signature not found");
    contains(inspect(b"CDF\x01"), "HDF5 signature not found");
    contains(inspect(b"\x89HDF\r\n\x1a\n"), "truncated data");
    contains(
        inspect(b"\x89HDF\r\n\x1a\n\x09"),
        "superblock version 9 is unsupported",
    );
    contains(
        inspect(&fixture("cycle.h5")),
        "group /a/b/up links back to one of its parents",
    );
    let old = fixture("earliest.h5");
    let new = fixture("latest.h5");
    for data in [&old, &new] {
        contains(inspect(&data[..data.len() - 1]), "file is truncated");
        contains(inspect(&data[..100]), "truncated");
    }
    // One bit in the root object header of the new format.
    let mut flipped = new.clone();
    flipped[60] ^= 1;
    contains(inspect(&flipped), "checksum mismatch at address 48");

    // The dataspace of /run/frames/energy: 2 by 2, contiguous.
    let words = |n: &[u64]| n.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<_>>();
    let shape = |n: &[u64]| [&[1, n.len() as u8 / 2, 1, 0, 0, 0, 0, 0][..], &words(n)].concat();
    let growing = shape(&[5, 4, u64::MAX, 4]);
    let read = |data: &[u8], path: &str| decode(data, path).unwrap_err();
    for (dims, why) in [
        (
            [1 << 40, 1 << 40, u64::MAX, 1 << 40],
            "dimensions are too large",
        ),
        ([1 << 20, 4, u64::MAX, 4], "element limit exceeded"),
        ([5, 5, u64::MAX, 4], "dimension exceeds its maximum"),
        ([u64::MAX, 4, u64::MAX, 4], "dimension is too large"),
    ] {
        let data = patched(&old, &growing, &shape(&dims));
        let error = read(&data, "/storage/growing");
        assert_eq!(error, format!("HDF5 dataset /storage/growing: {why}"));
    }
    // More rows than the one stored tree has chunks read as the fill value.
    let data = patched(&old, &growing, &shape(&[6, 4, u64::MAX, 4]));
    assert_eq!(
        decode(&data, "/storage/growing").unwrap().1.floats[20..],
        [0.0; 4]
    );

    // Chunk sizes 2, 2, 3 of float32 in the version 3 layout.
    let chunk = |n: [u32; 4]| n.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<_>>();
    for (dims, why) in [
        ([2, 2, 0, 4], "invalid chunk dimensions"),
        ([2, 2, 3, 8], "invalid chunk dimensions"),
        (
            [1 << 16, 1 << 16, 1 << 16, 4],
            "decoded size limit exceeded",
        ),
        ([2, 3, 3, 4], "chunk has the wrong size"),
        ([2, 1, 3, 4], "decompressed data exceeds limit"),
        ([2, 2, 6, 4], "chunk has the wrong size"),
    ] {
        let data = patched(&old, &chunk([2, 2, 3, 4]), &chunk(dims));
        let error = read(&data, "/run/frames/positions");
        assert_eq!(error, format!("HDF5 dataset /run/frames/positions: {why}"));
    }
}

fn assert_error<T: std::fmt::Debug>(result: Result<T, String>, path: &str, why: &str) {
    let error = result.unwrap_err();
    assert_eq!(error, format!("HDF5 dataset {path}: {why}"));
}

/// The root of /tree at 1400 has two leaves of 57 chunks each. A second use
/// of the first leaf once left zeros in place of the second one's values.
#[test]
fn rejects_shared_and_repeated_chunks() {
    let data = fixture("deep_v0.h5");
    let word = |at: usize| u64::from_le_bytes(data[at..at + 8].try_into().unwrap());
    // Two keys of 32 bytes, each before an address.
    let (first, second) = (1400 + 24 + 32, 1400 + 24 + 32 + 40);
    assert_eq!((word(first), word(second)), (8680, 6064));
    let mut bad = data.clone();
    bad.copy_within(first..first + 8, second);
    assert_error(decode(&bad, "/tree"), "/tree", "B-tree node is used twice");

    // The first leaf with the coordinates of its first chunk in the second.
    let mut bad = data.clone();
    let key = 8680 + 24 + 8;
    bad.copy_within(key..key + 24, key + 40);
    assert_error(decode(&bad, "/tree"), "/tree", "chunks are out of order");
}

/// Elements of /types/symbols are a length, the address of a global heap and
/// an object index.
#[test]
fn rejects_invalid_text_references() {
    let data = fixture("earliest.h5");
    let path = "/types/symbols";
    let start = 12_211;
    assert_eq!(decode(&data, path).unwrap().1.texts, ["O", "H", "", "水"]);
    assert_eq!(data[start..start + 4], 1u32.to_le_bytes());
    let index = start + 12;
    assert_eq!(data[index..index + 4], 9u32.to_le_bytes()[..]);
    for (at, bytes, why) in [
        (index, &65_545u32.to_le_bytes()[..], "object"),
        (index, &65_537u32.to_le_bytes(), "object"),
        (index, &0u32.to_le_bytes(), "object"),
        (start + 4, &[0; 8], "address"),
        (start + 4, &[0xff; 8], "address"),
    ] {
        let mut bad = data.clone();
        bad[at..at + bytes.len()].copy_from_slice(bytes);
        let why = format!("invalid global heap {why}");
        assert_error(decode(&bad, path), path, &why);
    }
    // Without a length there is no reference to follow.
    let mut empty = data.clone();
    empty[start..start + 4].fill(0);
    empty[start + 4..start + 12].fill(0xff);
    assert_eq!(decode(&empty, path).unwrap().1.texts[0], "");
}

/// The checksum inside the compressed data makes the chunk four bytes longer
/// than the limit of 8 MiB. The limits on Wasm are smaller.
#[test]
fn reads_a_dataset_at_the_limit() {
    let data = fixture("limit.h5");
    let node = &inspect(&data).unwrap()[1];
    assert_eq!(node.filters, ["fletcher32", "deflate"]);
    if cfg!(target_family = "wasm") {
        assert_error(decode(&data, "/x"), "/x", "element limit exceeded");
        return;
    }
    let values = decode(&data, "/x").unwrap().1.floats;
    assert_eq!(values.len(), 1 << 20);
    let mut all = values.iter().enumerate();
    assert!(all.all(|(i, &x)| x == (i % 16) as f64 / 4.0));
}

#[test]
fn compares_chunk_checksums() {
    let mut data = fixture("earliest.h5");
    // The first chunk of /run/frames/checked, then its checksum.
    data[11_800 + 23] ^= 1;
    let why = "chunk checksum mismatch at address 11800";
    assert_error(
        decode(&data, "/run/frames/checked"),
        "/run/frames/checked",
        why,
    );
}

#[test]
fn reads_exceptional_float16() {
    let old = fixture("earliest.h5");
    let from = [0x00, 0x38, 0x80, 0xc0, 0xd0, 0x63];
    let read = |to: [u16; 3]| {
        let to = to.map(u16::to_le_bytes).concat();
        decode(&patched(&old, &from, &to), "/types/float16")
            .unwrap()
            .1
            .floats
    };
    let tiny = 2f64.powi(-24);
    assert_eq!(
        read([0x0001, 0x83ff, 0x0400]),
        [tiny, -1023.0 * tiny, 1024.0 * tiny]
    );
    assert_eq!(
        read([0x7c00, 0xfc00, 0x7bff]),
        [f64::INFINITY, -f64::INFINITY, 65_504.0]
    );
    let rest = read([0x7e00, 0xfc01, 0x8000]);
    assert!(rest[0].is_nan() && rest[1].is_nan());
    assert_eq!(rest[2].to_bits(), (-0.0f64).to_bits());
}

/// `inspect` and `decode` agree on the deepest path.
#[test]
fn follows_paths_of_64_parts() {
    let path = |depth: usize| "/g".repeat(depth - 1) + "/x";
    let data = fixture("depth64.h5");
    assert_eq!(inspect(&data).unwrap().last().unwrap().path, path(64));
    assert_eq!(decode(&data, &path(64)).unwrap().1.ints, [64]);
    let data = fixture("depth65.h5");
    let why = "HDF5: groups are nested too deeply";
    assert_eq!(inspect(&data).unwrap_err(), why);
    assert_eq!(decode(&data, &path(65)).unwrap_err(), why);
}

/// HDF5 before 1.6.3 wrote layout versions 1 and 2, which h5py cannot. A 2 by
/// 2 contiguous dataset takes the same 24 bytes in either form.
#[test]
fn reads_the_first_layout_versions() {
    let old = fixture("earliest.h5");
    let start = [-1.5f64, f64::INFINITY].map(f64::to_le_bytes).concat();
    let at = old.windows(16).position(|w| w == start).unwrap() as u64;
    let at = at.to_le_bytes();
    let new = [&[3, 1][..], &at, &32u64.to_le_bytes(), &[0; 6]].concat();
    for version in [1, 2] {
        let dims = [2, 0, 0, 0, 2, 0, 0, 0];
        let layout = [&[version, 2, 1, 0, 0, 0, 0, 0][..], &at, &dims].concat();
        let (node, values) = decode(&patched(&old, &new, &layout), "/run/frames/energy").unwrap();
        assert_eq!(
            (node.layout.as_str(), values.floats[0]),
            ("contiguous", -1.5)
        );
        assert_eq!(
            (values.floats[1], values.floats[3]),
            (f64::INFINITY, 1e-300)
        );
    }
}

/// Damage at every position ends in values or a message, never in a panic,
/// and quickly. Files of the old format have no checksums to stop it.
#[test]
fn survives_damage() {
    for (file, step) in [
        ("earliest.h5", 13),
        ("latest.h5", 29),
        ("indexes.h5", 17),
        ("userblock.h5", 3),
    ] {
        let data = fixture(file);
        let paths: Vec<_> = inspect(&data)
            .unwrap()
            .into_iter()
            .filter(|n| n.kind == "dataset")
            .map(|n| n.path)
            .collect();
        for i in (0..data.len()).step_by(step) {
            for value in [0, 0xff, data[i] ^ 1, data[i].wrapping_add(8)] {
                let mut bad = data.clone();
                bad[i] = value;
                let _ = inspect(&bad);
                let _ = decode(&bad, &paths[i % paths.len()]);
            }
        }
        for n in (0..data.len()).step_by(97) {
            inspect(&data[..n]).unwrap_err();
        }
    }
}
