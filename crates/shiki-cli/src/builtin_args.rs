//! ADR 0320. Adapt explicit builtin calls at the shared host package boundary.
//! Insert typed blocks around calls and their inputs. Arguments stay in
//! place, so nested calls, short circuiting and early returns keep their scope.
use crate::origin::{self, Origin};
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
        | ("Deque", "new" | "from")
        | ("Cell", "new")
        | ("EnumSet", "empty" | "all" | "single" | "from_array")
        | ("Array", "filled" | "from_fn")
        | ("Soa", "new" | "with_capacity" | "from_array" | "from_columns")
        | ("BinaryHeap", "new" | "min" | "max" | "min_by_key" | "max_by_key") => Constructor(1),
        _ => return None,
    })
}

// Stage 0 checks arguments before unifying the constructor's result.
// Return the type of the generic input (the second argument for Array).
fn constructor_input(owner: &str, member: &str, ty: &str, comma: Option<usize>) -> Option<String> {
    Some(match (owner, member) {
        ("Array", "filled") | ("Cell", "new") | ("EnumSet", "single") => ty.to_owned(),
        ("Array", "from_fn") => format!("fn(Int) -> {ty}"),
        ("Map" | "SortedMap", "from") => format!("Array[({ty})]"),
        ("Set" | "SortedSet", "from") | ("EnumSet" | "Soa", "from_array") => format!("Array[{ty}]"),
        ("EnumMap", _) => {
            // Split only at the top-level comma, even for nested types.
            let (key, value) = ty.split_at(comma?);
            let value = &value[1..];
            if member == "filled" {
                value.to_owned()
            } else {
                format!("fn({key}) -> {value}")
            }
        }
        // Soa.from_columns requires a literal and gets its row type from the
        // result annotation. Heap selectors need a parameter hint instead.
        _ => return None,
    })
}

pub fn translate(source: &mut String) -> Fallible<Origin> {
    if !source.contains('.') {
        return Ok(Origin::same(source));
    }
    let imported_soa = source.contains("Soa")
        && source.contains("import")
        && crate::imports::parse_imports(source).is_ok_and(|imports| {
            imports
                .iter()
                .any(|i| i.names.iter().any(|n| n.text == "Soa"))
        });
    if !imported_soa
        && !source.contains('[')
        && !source.contains("post")
        && !source.contains("Deque")
    {
        return Ok(Origin::same(source));
    }
    let Ok(tokens) = lex(source) else {
        return Ok(Origin::same(source));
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
                    return Ok(Origin::same(source));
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
    let list_end = |open: usize| {
        let close = end[open];
        close - usize::from(close > open + 1 && word(close - 1) == ",")
    };
    let list_len = |open: usize| {
        let close = end[open];
        separators[open].0 + usize::from(close > open + 1 && word(close - 1) != ",")
    };
    // Like the parser, collect declarations before resolving calls, including
    // calls that precede the declaration in this module.
    let declares_soa = tokens.windows(2).any(|pair| {
        matches!(pair[0].text(source), "struct" | "enum" | "type") && pair[1].text(source) == "Soa"
    });
    let declares_deque = source.contains("Deque")
        && (tokens.windows(2).any(|pair| {
            matches!(pair[0].text(source), "struct" | "enum" | "type" | "trait")
                && pair[1].text(source) == "Deque"
        }) || source.contains("import")
            && crate::imports::parse_imports(source).is_ok_and(|imports| {
                imports
                    .iter()
                    .any(|i| i.names.iter().any(|n| n.text == "Deque"))
            }));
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
        if owner == "Soa" && declares_soa {
            continue;
        }
        let member = word(dot + 1);
        // The frozen checker already knows the exact signature and effect
        // of Http.request. Expand the POST convenience call at its first comma.
        if owner == "Http"
            && member == "post"
            && !receiver
            && word(dot + 2) == "("
            && list_len(dot + 2) == 4
            && let Some(comma) = separators[dot + 2].1
            && !tokens.windows(2).any(|p| {
                matches!(p[0].text(source), "struct" | "enum" | "type")
                    && p[1].text(source) == "Http"
            })
        {
            let method = tokens[dot + 1].span;
            let pos = tokens[comma].span.end;
            edits.push((method.start, method.end, "request".to_owned()));
            edits.push((pos, pos, "\"POST\",".to_owned()));
            continue;
        }
        // Stage 0 has no Deque.from. `[].concat` accepts only an array and
        // infers its element type (ADR 0359).
        if owner == "Deque" && member == "from" && !receiver && word(dot + 2) == "(" {
            let args = dot + 2;
            if declares_deque {
                continue;
            }
            if list_len(args) != 1 {
                return Err(Diagnostic::new(
                    "SHK-T002",
                    t.span,
                    "Deque.from expects one array",
                ));
            }
            edits.push((
                t.span.start,
                tokens[args].span.end,
                "([].concat(".to_owned(),
            ));
            edits.push((
                tokens[list_end(args)].span.start,
                tokens[end[args]].span.end,
                ").iter().to_deque())".to_owned(),
            ));
            consumed = args + 1;
            continue;
        }
        let Some(kind) = annotation(owner, member) else {
            continue;
        };
        if owner == "Soa" && imported_soa {
            // The seed reserves Soa.new and its siblings. Parentheses
            // leave a method receiver for the linker to resolve against
            // the selected import.
            if !receiver && word(dot + 2) == "(" {
                edits.push((t.span.start, t.span.end, "(Soa)".to_owned()));
            }
            continue;
        }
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
        if let Some(token) = tokens[open + 1..close]
            .iter()
            .find(|token| token.text(source) == "_")
        {
            return Err(Diagnostic::new(
                "SHK-T002",
                token.span,
                format!(
                    "`_` cannot stand for a type argument of {owner}.{member}; write every type argument, or none to infer them all"
                ),
            ));
        }
        let arity = match kind {
            Annotation::Constructor(n) => n,
            _ => 1,
        };
        let count = list_len(open);
        if count != arity {
            return Err(Diagnostic::new(
                "SHK-T002",
                t.span,
                format!("expected {arity} type argument(s) for {owner}.{member}, found {count}"),
            ));
        }
        let ty = &source[tokens[open].span.end..tokens[list_end(open)].span.start];
        // A diagnostic of the type or of the call points at the written one.
        let markable = origin::markable(source);
        let mark = |range: std::ops::Range<usize>| {
            if markable {
                origin::copied(source, range)
            } else {
                source[range].to_owned()
            }
        };
        let written = mark(tokens[open].span.end..tokens[list_end(open)].span.start);
        let data = if owner == "Csv" {
            format!("Array[{written}]")
        } else {
            written.clone()
        };
        let call = format!("{owner}.{member}");
        // The binding is private to the block and not in scope in its initializer.
        let name = format!("__shiki_builtin_{}", t.span.start);
        let callee = if receiver {
            call.clone()
        } else {
            mark(t.span.start..tokens[dot + 1].span.end)
        };
        let (prefix, stop) = match kind {
            Annotation::Input => {
                let first = separators[args].1.unwrap_or(end[args]);
                if first == args + 1 {
                    continue;
                }
                (
                    format!("{callee}(({{ let {name}: {data} = "),
                    tokens[first].span.start,
                )
            }
            Annotation::Output => (
                format!("({{ let {name}: Result[{data}, String] = {callee}("),
                tokens[end[args]].span.end,
            ),
            // Stage 0 only exposes Deque.new and push_back. Bind the array
            // once before building the deque, preserving order and early exits.
            Annotation::Constructor(_) if call == "Deque.from" => {
                if list_len(args) != 1 {
                    return Err(Diagnostic::new(
                        "SHK-T002",
                        t.span,
                        "Deque.from expects one array",
                    ));
                }
                edits.push((
                    t.span.start,
                    tokens[args].span.end,
                    format!("({{ let {name}_items: Array[{written}] = "),
                ));
                edits.push((tokens[list_end(args)].span.start, tokens[end[args]].span.end,
                    format!("; let mut {name}: Deque[{ty}] = Deque.new(); for item in {name}_items {{ {name} = {name}.push_back(item) }}; {name} }})")));
                consumed = args + 1;
                continue;
            }
            Annotation::Constructor(_) => {
                let mut prefix = format!("({{ let {name}: {owner}[{written}] = {callee}(");
                // Keep the selector's key type inferred, including when
                // the closure is parenthesized.
                if owner == "BinaryHeap" && member.ends_with("_by_key") {
                    let mut selector = args + 1;
                    while word(selector) == "(" {
                        selector += 1;
                    }
                    if word(selector) == "fn"
                        && word(selector + 1) == "("
                        && tokens
                            .get(selector + 2)
                            .is_some_and(|p| p.kind == Kind::Ident)
                        && matches!(word(selector + 3), ")" | ",")
                    {
                        let pos = tokens[selector + 2].span.end;
                        edits.push((pos, pos, format!(": {ty}")));
                    }
                }
                let comma = separators[open]
                    .1
                    .map(|i| tokens[i].span.start - tokens[open].span.end);
                if let Some(input) = constructor_input(owner, member, ty, comma) {
                    // Annotate in place so Array's length is evaluated first.
                    let second = owner == "Array";
                    let start = if second {
                        separators[args].1.unwrap_or(end[args])
                    } else {
                        args
                    };
                    let finish = list_end(args);
                    if start + 1 < finish && list_len(args) == 1 + usize::from(second) {
                        let binding = format!("({{ let {name}_arg: {input} = ");
                        if start == args {
                            prefix.push_str(&binding);
                        } else {
                            let comma = tokens[start].span;
                            edits.push((comma.start, comma.end, format!(", {binding}")));
                        }
                        let pos = tokens[finish].span.start;
                        edits.push((pos, pos, format!("; {name}_arg }})")));
                    }
                }
                (prefix, tokens[end[args]].span.end)
            }
        };
        consumed = args + 1;
        edits.push((t.span.start, tokens[args].span.end, prefix));
        edits.push((stop, stop, format!("; {name} }})")));
    }
    if edits.is_empty() {
        return Ok(Origin::same(source));
    }
    // Equal offsets close the innermost expression first.
    edits.reverse();
    edits.sort_by_key(|edit| edit.0);
    let (out, origin) = origin::apply(source, &edits);
    *source = out;
    Ok(origin)
}
