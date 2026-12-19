//! ADR 0327. Elaborate only parsed calls, never strings or comments. The
//! generic bodies are also the executable specification for serial targets.
use shiki_syntax::{ExprKind, Fallible};

const HELPERS: &str = r#"
fn __shiki_par_map[T, U](xs: Array[T], f: fn(T) -> U) -> Array[U] {
  let mut out: Array[U] = []
  for x in xs { out = out.push(f(x)) }
  out
}
fn __shiki_par_filter[T](xs: Array[T], f: fn(T) -> Bool) -> Array[T] {
  let mut out: Array[T] = []
  for x in xs { if f(x) { out = out.push(x) } }
  out
}
fn __shiki_par_reduce[T](xs: Array[T], init: T, f: fn(T, T) -> T) -> T {
  let mut level: Array[T] = []
  let mut i = 0
  while i < xs.len() {
    let end = if i + 256 < xs.len() { i + 256 } else { xs.len() }
    let mut acc = xs[i]
    i += 1
    while i < end {
      acc = f(acc, xs[i])
      i += 1
    }
    level = level.push(acc)
  }
  while level.len() > 1 {
    let mut next: Array[T] = []
    i = 0
    while i < level.len() {
      let left = level[i]
      next = next.push(if i + 1 < level.len() { f(left, level[i + 1]) } else { left })
      i += 2
    }
    level = next
  }
  if level.len() == 0 { init } else { f(init, level[0]) }
}
"#;

pub fn prepare_host(mut source: String) -> Fallible<String> {
    if !source.contains("par_") && !source.contains("Parallel") {
        return Ok(source);
    }
    let tree = shiki_syntax::parse_syntax(&source)?;
    let mut edits = Vec::new();
    let functions = tree
        .functions
        .iter()
        .chain(tree.impls.iter().flat_map(|item| &item.methods))
        .chain(tree.traits.iter().flat_map(|item| &item.defaults));
    for function in functions {
        if matches!(
            function.name.text.as_str(),
            "__shiki_par_map" | "__shiki_par_filter" | "__shiki_par_reduce"
        ) {
            return Err(shiki_syntax::Diagnostic::new(
                "SHK-T007",
                function.name.span,
                "reserved parallel array helper",
            ));
        }
        function.body.any(&mut |e| {
            if e.span.is_synthetic() {
                return false;
            }
            match &e.kind {
                ExprKind::Method(base, n, args)
                    if matches!(n.text.as_str(), "par_map" | "par_filter" | "par_reduce")
                        && !args.is_empty() =>
                {
                    edits.push((e.span.start, e.span.start, format!("__shiki_{}(", n.text)));
                    edits.push((base.span.end, args[0].span.start, ",".into()));
                }
                ExprKind::Method(base, n, _)
                    if matches!(&base.kind, ExprKind::Var(v) if v.text == "Parallel")
                        && matches!(n.text.as_str(), "map" | "filter" | "reduce") =>
                {
                    edits.push((
                        base.span.start,
                        n.span.end,
                        format!("__shiki_par_{}", n.text),
                    ));
                }
                ExprKind::Call(n, _)
                    if matches!(
                        n.text.as_str(),
                        "Parallel.map" | "Parallel.filter" | "Parallel.reduce"
                    ) =>
                {
                    edits.push((
                        n.span.start,
                        n.span.end,
                        format!("__shiki_par_{}", &n.text[9..]),
                    ));
                }
                _ => {}
            }
            false
        });
    }
    if !edits.is_empty() {
        edits.sort_by_key(|&(start, end, _)| (start, end));
        for (start, end, text) in edits.into_iter().rev() {
            if source.get(start..end).is_none() {
                return Err(shiki_syntax::Diagnostic::new(
                    "SHK-B001",
                    Default::default(),
                    "unsupported generated parallel array expression",
                ));
            }
            source.replace_range(start..end, &text);
        }
        source.push_str(HELPERS);
    }
    Ok(source)
}
