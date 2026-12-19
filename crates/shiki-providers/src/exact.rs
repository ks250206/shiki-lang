use super::abi::{Output, text};
use num_bigint::BigInt;
use num_rational::BigRational;
use num_traits::{Signed, Zero};
use std::cmp::Ordering;

fn parse(kind: &str, data: &[u8]) -> Option<BigRational> {
    let s = text(data)?;
    match kind {
        "bigint" => Some(BigRational::from_integer(s.parse().ok()?)),
        "rational" => s.parse().ok(),
        "decimal" => {
            let (whole, fraction) = s.split_once('.').unwrap_or((s, ""));
            if fraction.len() > 1024
                || !fraction.bytes().all(|b| b.is_ascii_digit())
                || whole.trim_start_matches(['+', '-']).is_empty()
            {
                return None;
            }
            let mantissa = format!("{whole}{fraction}").parse().ok()?;
            Some(BigRational::new(
                mantissa,
                BigInt::from(10).pow(fraction.len() as u32),
            ))
        }
        _ => None,
    }
}

// Exact division only. Stop at the scale limit even for recurring fractions.
fn decimal(value: BigRational) -> Option<String> {
    let mut scaled = value.abs();
    let mut digits = 0;
    while !scaled.is_integer() {
        if digits == 1024 {
            return None;
        }
        scaled *= BigInt::from(10);
        digits += 1;
    }
    let mut s = format!("{:0width$}", scaled.to_integer(), width = digits + 1);
    if digits != 0 {
        s.insert(s.len() - digits, '.')
    }
    if value.is_negative() {
        s.insert(0, '-')
    }
    Some(s)
}

pub(super) fn run(op: &str, args: &[&[u8]]) -> Output {
    let [kind, x, rest @ ..] = args else {
        return None;
    };
    let kind = text(kind)?;
    let x = parse(kind, x)?;
    let result = match (op, rest) {
        ("parse" | "format", []) => x,
        (_, [y]) => {
            let y = parse(kind, y)?;
            match op {
                "add" => x + y,
                "sub" => x - y,
                "mul" => x * y,
                "div" if !y.is_zero() && kind == "bigint" => {
                    BigRational::from_integer(x.to_integer() / y.to_integer())
                }
                "div" if !y.is_zero() => x / y,
                "compare" => {
                    return Some(match x.cmp(&y) {
                        Ordering::Less => b"-1".to_vec(),
                        Ordering::Equal => vec![b'0'],
                        Ordering::Greater => vec![b'1'],
                    });
                }
                _ => return None,
            }
        }
        _ => return None,
    };
    Some(
        if kind == "decimal" {
            decimal(result)?
        } else {
            result.to_string()
        }
        .into_bytes(),
    )
}
