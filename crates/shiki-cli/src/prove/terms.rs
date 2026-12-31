//! Explicit linear refutations, entirely separate from solver-trusted replay.
//! Search is optional. A supplied proof is checked without running it again.
mod entail;
mod export;
mod lean;
mod linear;
mod mixed;
mod script;
mod search;
mod sexp;
mod smt;
mod tree;

use super::{selected, shown, vc};
use crate::ProofOptions;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use shiki_interpreter::Checked;
use shiki_syntax::{Function, Program};
use std::{fmt::Write, fs::File, io::Read};

type Result<T> = std::result::Result<T, &'static str>;
const MAX_CERTIFICATE_BYTES: usize = 16 * 1024 * 1024;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Certificate {
    schema_version: u32,
    compiler: String,
    profile: String,
    trust: String,
    sources: Vec<String>,
    queries: Vec<Proof>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Proof {
    name: String,
    file: usize,
    smtlib: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    ieee: Vec<String>,
    preconditions: Option<String>,
    witness: Option<Vec<i64>>,
    refutations: Vec<Vec<u64>>,
    // Schema 3 only (ADR 0095): the trust level of this query and its
    // evidence. Schema 2 certificates never carry these fields.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    trust: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    proof_tree: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lean: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    solvers: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    precondition_trust: Option<String>,
}

impl Proof {
    fn kernel_only(&self) -> bool {
        self.trust.as_deref().is_none_or(|t| t == "kernel")
            && self.proof_tree.is_none()
            && self.lean.is_none()
            && self.solvers.is_none()
            && self.precondition_trust.is_none()
    }
}

impl Certificate {
    fn read(&self, path: &str) -> Result<Vec<Proof>> {
        let mut bytes = vec![];
        File::open(path)
            .and_then(|f| {
                f.take(MAX_CERTIFICATE_BYTES as u64 + 1)
                    .read_to_end(&mut bytes)
            })
            .map_err(|_| "cannot read proof term certificate")?;
        if bytes.len() > MAX_CERTIFICATE_BYTES {
            return Err("proof term certificate too large");
        }
        let cert: Certificate =
            serde_json::from_slice(&bytes).map_err(|_| "malformed proof term certificate")?;
        if cert.schema_version != self.schema_version
            || cert.compiler != self.compiler
            || cert.trust != self.trust
            || cert.profile != self.profile
            || cert.sources != self.sources
        {
            return Err("proof term certificate header or source mismatch");
        }
        // Schema 2 is kernel-only; schema 3 names the trust of every query.
        if cert.queries.iter().any(|q| {
            if self.schema_version == 2 {
                q.trust.is_some() || !q.kernel_only()
            } else {
                q.trust.is_none()
            }
        }) {
            return Err("proof term certificate trust mismatch");
        }
        Ok(cert.queries)
    }
}

pub(super) fn check(
    f: &Function,
    vc: vc::Query,
    supplied: Option<Proof>,
    index: usize,
    lean: &mut Option<String>,
) -> Result<Proof> {
    // Only regenerated queries enter the parser. Even the admissibility query
    // (a distinct SAT claim in strict mode) must be accounted for.
    let q = smt::lower(&vc.smt)?;
    let pre = vc.admissible.as_deref().map(smt::lower).transpose()?;
    let proof = if let Some(p) = supplied {
        if !p.kernel_only() {
            return Err("proof term query mismatch");
        }
        if p.name != f.name.text
            || p.file != f.name.span.file
            || p.smtlib != vc.smt
            || p.ieee != vc.ground
            || p.preconditions != vc.admissible
        {
            return Err("proof term query mismatch");
        }
        p
    } else {
        Proof {
            name: f.name.text.clone(),
            file: f.name.span.file,
            smtlib: vc.smt,
            ieee: vc.ground.clone(),
            preconditions: vc.admissible,
            witness: pre
                .as_ref()
                .map(|q| search::witness(&q.branches, q.vars))
                .transpose()?,
            refutations: search::prove(&q.branches, q.vars)?,
            trust: None,
            proof_tree: None,
            lean: None,
            solvers: None,
            precondition_trust: None,
        }
    };
    match (&pre, proof.witness.as_deref()) {
        (None, None) => (),
        (Some(q), Some(point)) if q.vars == point.len() => {
            let mut legal = false;
            for branch in &q.branches {
                if linear::satisfies(branch, point)? {
                    legal = true;
                    break;
                }
            }
            if !legal {
                return Err("invalid precondition witness");
            }
        }
        _ => return Err("precondition witness mismatch"),
    }
    linear::refute(&q.branches, &proof.refutations)?;
    if let Some(out) = lean {
        writeln!(
            out,
            "\n-- Query {index} from file {}, SMT-LIB sha256:{:x}",
            f.name.span.file,
            Sha256::digest(proof.smtlib.as_bytes())
        )
        .unwrap();
        // Emit only regenerated claims, never supplied source text.
        if !vc.ground.is_empty() {
            if !out.contains("namespace Shiki.Binary64") {
                out.push_str(include_str!("terms/ieee.lean"));
            }
            for (i, claim) in vc.ground.iter().enumerate() {
                writeln!(out,"\nopen Shiki.Binary64 in\ntheorem ieee{index}_{i} : {claim} := by decide +kernel").unwrap();
            }
        }
        if let Some(pre) = pre {
            pre.goal.emit(out, index, proof.witness.as_deref());
        }
        lean::branches(out, index, &q.branches, &proof.refutations);
        q.goal.emit(out, index, None);
    }
    Ok(proof)
}

fn verify(
    p: &Program,
    checked: &Checked<'_>,
    options: &ProofOptions,
    sources: &[(String, String)],
) -> std::result::Result<(Certificate, Vec<Value>, Option<String>), String> {
    if checked.proofs.iter().any(|t| !t.assumptions.is_empty()) {
        return Err("proof terms do not permit axioms".into());
    }
    let mut cert = Certificate {
        schema_version: 2,
        compiler: env!("CARGO_PKG_VERSION").into(),
        profile: if options.strict { "strict" } else { "verified" }.into(),
        trust: "kernel".into(),
        sources: sources
            .iter()
            .map(|(_, s)| format!("sha256:{:x}", Sha256::digest(s.as_bytes())))
            .collect(),
        queries: vec![],
    };
    let mut supplied = options
        .replay
        .as_deref()
        .map(|path| cert.read(path).map(Vec::into_iter))
        .transpose()?;
    let mut lean = options.lean.then(|| {
        let mut text = lean::HEADER.to_owned();
        for (i, digest) in cert.sources.iter().enumerate() {
            writeln!(text, "-- Source {i} {digest}").unwrap();
        }
        text
    });
    let mut rows = vec![];
    for f in p
        .functions
        .iter()
        .filter(|f| !f.name.text.contains("@default$") && !crate::prove::implicit(f))
        .chain(
            p.impls
                .iter()
                .filter(|i| !i.derived)
                .flat_map(|i| &i.methods),
        )
    {
        if !selected(f, checked, options.strict) {
            rows.push(json!({"function":shown(&f.name.text),"status":"typed"}));
            continue;
        }
        let context = |reason: &str| format!("in {}: {reason}", shown(&f.name.text));
        let vc = vc::generate(f, p, checked, options.strict, true).map_err(|error| {
            let s = error.span;
            context(&format!(
                "{} at file {} bytes {}..{}",
                error.reason, s.file, s.start, s.end
            ))
        })?;
        let obligations = vc.obligations.len();
        let term = supplied
            .as_mut()
            .map(|iter| iter.next().ok_or("missing proof term"))
            .transpose()?;
        let proof = check(f, vc, term, cert.queries.len(), &mut lean).map_err(context)?;
        rows.push(json!({
            "function":shown(&f.name.text), "status":"kernel_checked",
            "obligations":obligations, "branches":proof.refutations.len()
        }));
        cert.queries.push(proof);
    }
    if cert.queries.is_empty() {
        return Err("no SMT obligations selected".into());
    }
    if supplied.is_some_and(|mut iter| iter.next().is_some()) {
        return Err("trailing proof terms".into());
    }
    Ok((cert, rows, lean))
}

pub fn run(
    p: &Program,
    checked: &Checked<'_>,
    json: bool,
    options: &ProofOptions,
    sources: &[(String, String)],
    ms: u32,
) -> bool {
    if options.trust != crate::Trust::Kernel {
        return mixed::run(p, checked, json, options, sources, ms);
    }
    let (cert, rows, lean) = match verify(p, checked, options, sources) {
        Ok(result) => result,
        Err(reason) => {
            if json && !options.emit && !options.lean {
                println!(
                    "{}",
                    json!({"schemaVersion":1,"status":"unverified","code":"SHK-K002","solver":null,"reason":reason})
                );
            } else {
                eprintln!("SHK-K002 {reason}");
            }
            return false;
        }
    };
    if let Some(source) = lean {
        print!("{source}");
    } else if options.emit {
        let encoded = serde_json::to_string(&cert).unwrap();
        if encoded.len() + 1 > MAX_CERTIFICATE_BYTES {
            eprintln!("SHK-K002 proof term certificate too large");
            return false;
        }
        println!("{encoded}");
    } else if json {
        println!(
            "{}",
            json!({"schemaVersion":1,"status":"kernel_checked","profile":cert.profile,
            "scope":if options.strict {"all loaded functions and logical declarations"} else {"logical declarations and annotated functions"},
            "trust":"kernel","proofSystem":"linear-integer","solver":null,
            "certificateReplayed":options.replay.is_some(),"functions":rows,
            "theorems":crate::logic::report(&checked.proofs)})
        );
    } else {
        for row in rows {
            println!(
                "{}: {}",
                row["function"].as_str().unwrap(),
                row["status"].as_str().unwrap()
            );
        }
        println!("kernel_checked ({} linear SMT queries)", cert.queries.len());
    }
    true
}
