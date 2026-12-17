//! Option-driven CSV codecs (ADR 0079). `std.csv.Options` is an ordinary
//! record of the standard module, so a program imports std.csv to name it.
use super::*;

/// The linked name of `std.csv.Options`.
pub(crate) const CSV_OPTIONS: &str = "std::csv::Options";

impl Checker<'_> {
    pub(super) fn csv_options(&mut self, name: &Name, args: &[Expr]) -> Fallible<Ty> {
        let options = Ty::Named(CSV_OPTIONS.into(), vec![]);
        let text = Ty::String;
        let cells = Ty::Array(Box::new(Ty::Option(Box::new(Ty::String))));
        let op = name.text.as_str();
        let data = self.inf.fresh();
        // The codec schema is always Array[Row]; a single record reuses it.
        let (params, schema, result, table) = match op {
            "Csv.decode_options" => (vec![text], data.clone(), data, true),
            "Csv.encode_options" => (vec![data.clone()], data, Ty::String, true),
            "Csv.decode_record" => (
                vec![Ty::Array(Box::new(Ty::String)), cells],
                Ty::Array(Box::new(data.clone())),
                data,
                true,
            ),
            // One record from a scalar position, and the position after it
            // (ADR 0241). The schema is unused, as for `Csv.records`.
            "Csv.record_at" => {
                let records = Ty::Array(Box::new(cells.clone()));
                let next = Ty::Named(TUPLE.into(), vec![cells, Ty::Int]);
                (
                    vec![text, Ty::Int],
                    records,
                    Ty::Option(Box::new(next)),
                    false,
                )
            }
            _ => {
                let records = Ty::Array(Box::new(cells));
                (vec![text], records.clone(), records, false)
            }
        };
        arity(name, params.len() + 1, args.len())?;
        for (arg, ty) in args.iter().zip(params.iter().chain([&options])) {
            if self.expect(arg, ty)? == Ty::Never {
                return Ok(Ty::Never);
            }
        }
        self.codecs.push((name.span, schema, table));
        if op == "Csv.encode_options" {
            self.encodes.insert(name.span);
        }
        Ok(Ty::Result(Box::new(result), Box::new(Ty::String)))
    }
}
