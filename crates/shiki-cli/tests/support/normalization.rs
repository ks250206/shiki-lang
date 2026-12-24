//! The official rows of ADR 0385 as a Shiki program for each target.
const FIXTURE: &str =
    include_str!("../../../shiki-syntax/tests/fixtures/NormalizationTest.compact.txt");

/// Source, NFC, NFD, NFKC and NFKD, apart from the algorithmic Hangul rows,
/// which `shiki-syntax` tests in full.
pub fn rows() -> Vec<[String; 5]> {
    let text = |column: &str| -> String {
        column
            .split(' ')
            .map(|hex| char::from_u32(u32::from_str_radix(hex, 16).unwrap()).unwrap())
            .collect()
    };
    let mut rows = vec![];
    for line in FIXTURE.lines().filter(|l| !l.starts_with(['#', '@'])) {
        let mut row: Vec<String> = vec![];
        for column in line.split(';') {
            row.push(match column.strip_prefix('=') {
                Some(k) => row[k.parse::<usize>().unwrap() - 1].clone(),
                None => text(column),
            });
        }
        while row.len() < 5 {
            row.push(row[row.len() - 2].clone());
        }
        rows.push(row.try_into().unwrap());
    }
    assert!(rows.len() > 8000);
    rows
}

/// A program that prints how many conversions and checks are wrong.
pub fn program(rows: &[[String; 5]]) -> String {
    let mut source = String::from(CHECK);
    let mut calls = vec![];
    for (i, chunk) in rows.chunks(500).enumerate() {
        // No row contains a tab or a line feed.
        let escape = |s: &String| s.replace('\\', "\\\\").replace('"', "\\\"");
        let lines: Vec<_> = chunk
            .iter()
            .map(|row| row.each_ref().map(escape).join("\\t"))
            .collect();
        let data = lines.join("\\n");
        source.push_str(&format!("fn part{i}() -> String {{ \"{data}\" }}\n"));
        calls.push(format!("wrong(part{i}())"));
    }
    source.push_str(&format!(
        "fn main() effects {{ Console }} {{\n  println({})\n}}\n",
        calls.join(" + ")
    ));
    source
}

const CHECK: &str = r#"import std.text

fn bad(actual: Result[String, String], normal: Bool, source: String, expected: String) -> Int {
  let converted = if actual == Ok(expected) { 0 } else { 1 }
  let checked = if normal == (source == expected) { 0 } else { 1 }
  converted + checked
}

fn wrong(data: String) -> Int {
  let mut n = 0
  for line in data.split("\n") {
    let row = line.split("\t")
    for i in 0..<5 {
      let s = row[i]
      n += bad(text.nfc(s), text.is_nfc(s), s, if i < 3 { row[1] } else { row[3] })
      n += bad(text.nfd(s), text.is_nfd(s), s, if i < 3 { row[2] } else { row[4] })
      n += bad(text.nfkc(s), text.is_nfkc(s), s, row[3])
      n += bad(text.nfkd(s), text.is_nfkd(s), s, row[4])
    }
  }
  n
}

"#;
