//! ADR 0320. Adapt explicit builtin calls at the shared host package boundary.
//! Only replace the callee and insert a matching block end. Arguments stay in
//! place, so nested calls, short circuiting and early returns keep their scope.
use shiki_syntax::{Diagnostic, Fallible, Kind, Token, lex};

enum Annotation {
    Input,
    Output,
    Constructor(usize),
}

fn annotation(owner: &str, method: &str) -> Option<Annotation> {
    use Annotation::*;
    Some(match (owner, method) {
        ("Json" | "Toml" | "Yaml" | "Csv", "decode")
        | ("Json", "decode_lenient")
        | ("Csv", "decode_with") => Output,
        ("Json" | "Toml" | "Yaml" | "Csv", "encode")
        | ("Json", "encode_pretty" | "encode_declared")
        | ("Csv", "encode_with" | "encode_sorted") => Input,
        ("Map" | "SortedMap", "new" | "from") | ("EnumMap", "from_fn" | "filled") => Constructor(2),
        ("Set" | "SortedSet", "new" | "from")
        | ("Deque" | "Cell", "new")
        | ("EnumSet", "empty" | "all" | "single" | "from_array")
        | ("Array", "filled" | "from_fn")
        | ("Soa", "new" | "with_capacity" | "from_array" | "from_columns")
        | ("BinaryHeap", "new" | "min" | "max" | "min_by_key" | "max_by_key") => Constructor(1),
        _ => return None,
    })
}

pub fn translate(source: &mut String) -> Fallible<()> {
    if !source.contains('[') || !source.contains('.') {
        return Ok(());
    }
    let Ok(tokens) = lex(source) else {
        return Ok(());
    };
    let tokens: Vec<Token> = tokens
        .into_iter()
        .filter(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline))
        .collect();
    let word = |i: usize| tokens.get(i).map_or("", |t| t.text(source));
    // End of each delimited group, and its top-level separators.
    let mut end = vec![0; tokens.len()];
    let mut separators = vec![(0, None); tokens.len()];
    let mut stack = Vec::new();
    for i in 0..tokens.len() {
        match word(i) {
            "(" | "[" | "{" => stack.push(i),
            ")" | "]" | "}" => {
                let Some(open) = stack.pop() else {
                    return Ok(());
                };
                end[open] = i;
            }
            "," => {
                if let Some(&open) = stack.last() {
                    separators[open].0 += 1;
                    separators[open].1.get_or_insert(i);
                }
            }
            _ => (),
        }
    }
    let mut edits = Vec::new();
    let mut consumed = 0;
    for (i, t) in tokens.iter().enumerate() {
        if i < consumed || t.kind != Kind::Ident || i > 0 && word(i - 1) == "." {
            continue;
        }
        let receiver = word(i + 1) == "[";
        let dot = if receiver { end[i + 1] + 1 } else { i + 1 };
        if word(dot) != "." {
            continue;
        }
        let owner = word(i);
        let member = word(dot + 1);
        let Some(kind) = annotation(owner, member) else {
            continue;
        };
        if receiver && !matches!(kind, Annotation::Constructor(_)) {
            continue;
        }
        let open = if receiver { i + 1 } else { dot + 2 };
        if word(open) != "[" || end[open] == 0 {
            continue;
        }
        let close = end[open];
        let args = if receiver { dot + 2 } else { close + 1 };
        if receiver && word(args) == "[" {
            return Err(Diagnostic::new(
                "SHK-T002",
                t.span,
                "write type arguments only once",
            ));
        }
        if word(args) != "(" || end[args] == 0 {
            continue;
        }
        let arity = match kind {
            Annotation::Constructor(n) => n,
            _ => 1,
        };
        let count = separators[open].0 + usize::from(close > open + 1 && word(close - 1) != ",");
        if count != arity {
            return Err(Diagnostic::new(
                "SHK-T002",
                t.span,
                format!("expected {arity} type argument(s) for {owner}.{member}, found {count}"),
            ));
        }
        let type_end = if word(close - 1) == "," {
            close - 1
        } else {
            close
        };
        let ty = &source[tokens[open].span.end..tokens[type_end].span.start];
        let data = if owner == "Csv" {
            format!("Array[{ty}]")
        } else {
            ty.to_owned()
        };
        let call = format!("{owner}.{member}");
        // The binding is private to the block and not in scope in its initializer.
        let name = format!("__shiki_builtin_{}", t.span.start);
        let (prefix, stop) = match kind {
            Annotation::Input => {
                let first = separators[args].1.unwrap_or(end[args]);
                if first == args + 1 {
                    continue;
                }
                (
                    format!("{call}(({{ let {name}: {data} = "),
                    tokens[first].span.start,
                )
            }
            Annotation::Output => (
                format!("({{ let {name}: Result[{data}, String] = {call}("),
                tokens[end[args]].span.end,
            ),
            Annotation::Constructor(_) => (
                format!("({{ let {name}: {owner}[{ty}] = {call}("),
                tokens[end[args]].span.end,
            ),
        };
        consumed = args + 1;
        edits.push((t.span.start, tokens[args].span.end, prefix));
        edits.push((stop, stop, format!("; {name} }})")));
    }
    if edits.is_empty() {
        return Ok(());
    }
    // Equal offsets close the innermost expression first.
    edits.reverse();
    edits.sort_by_key(|edit| edit.0);
    let mut out = String::new();
    let mut last = 0;
    for (start, end, text) in edits {
        out.push_str(&source[last..start]);
        out.push_str(&text);
        last = end;
    }
    out.push_str(&source[last..]);
    *source = out;
    Ok(())
}
