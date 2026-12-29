use super::*;
use crate::ir::{FnId, lower_checked_to_core};

// The Rust test frontend doesn't lower the Stage 2 EnumSet prelude. Give
// ordinary checked functions its Core names and concrete signatures.
fn program(n: usize, source: &str) -> Program<core::Function> {
    let tags = (0..n)
        .map(|i| format!("V{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let src = format!(
        r#"
enum Key {{ {tags} }}
struct Bag[T] {{ items: Array[T] }}
fn node(x: Key, b: Bool, left: Array[Key], right: Array[Key]) -> Array[Key] {{
  let mut result = left.push(x)
  for y in right {{ result = result.push(y) }}
  result
}}
fn enumset_empty() -> Bag[Key] {{ Bag {{ items: [] }} }}
fn enumset_insert(s: Bag[Key], x: Key) -> Bag[Key] {{ Bag {{ items: s.items.push(x) }} }}
fn enumset_single(x: Key) -> Bag[Key] {{ enumset_insert(enumset_empty(), x) }}
fn enumset_from_array(xs: Array[Key]) -> Bag[Key] {{ Bag {{ items: xs }} }}
fn enumset_union(s: Bag[Key], t: Bag[Key]) -> Bag[Key] {{ if s.items.len() == 0 {{ t }} else {{ s }} }}
fn enumset_to_array(s: Bag[Key]) -> Array[Key] {{ s.items }}
fn consume(s: Bag[Key]) -> Int {{ s.items.len() }}
{source}
"#
    );
    let ast = shiki_syntax::parse(&src).unwrap();
    let checked = crate::check(&ast).unwrap();
    let mut p = lower_checked_to_core(&checked).unwrap();
    p.adts
        .iter_mut()
        .find(|a| a.item.name == "Bag")
        .unwrap()
        .item
        .name = "<prelude>::WgEnumSet".into();
    for f in &mut p.functions {
        let name = &mut f.signature.item.name;
        if name.starts_with("enumset_") || name == "node" {
            name.insert_str(0, "<prelude>::");
        }
    }
    verify(&p).unwrap();
    p
}

fn calls(p: &Program<core::Function>, name: &str) -> Vec<String> {
    let f = p
        .functions
        .iter()
        .find(|f| f.signature.item.name == name)
        .unwrap();
    f.blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .filter_map(|i| {
            let Op::Call {
                target: Callee::Direct(id),
                ..
            } = i.op
            else {
                return None;
            };
            Some(p.functions[id.0].signature.item.name.clone())
        })
        .collect()
}

#[test]
fn cold_consumers_share_a_materialization() {
    let mut p = program(
        8,
        r#"
fn build(n: Int, t: Bag[Key]) -> Bag[Key] effects { Console } {
  let mut s = enumset_empty()
  for i in 0..<n { s = enumset_insert(s, Key.V7) }
  println((s, s))
  println(enumset_to_array(s))
  println(consume(s))
  println(enumset_union(s, t))
  s
}
"#,
    );
    assert!(run(&mut p));
    verify(&p).unwrap();
    let calls = calls(&p, "build");
    assert!(calls[0].starts_with("$enumset_materialize_"), "{calls:?}");
    assert_eq!(
        &calls[1..],
        [
            "<prelude>::enumset_to_array",
            "consume",
            "<prelude>::enumset_union"
        ]
    );
}

#[test]
fn high_bit_and_conditional_escape_without_direct_insert() {
    let mut p = program(
        64,
        r#"
fn build(n: Int, t: Bag[Key]) -> Bag[Key] {
  let mut s = enumset_empty()
  for i in 0..<n {
    s = enumset_union(s, enumset_from_array([Key.V63, Key.V0]))
  }
  if n > 0 { s } else { t }
}
"#,
    );
    let count = p.functions.len();
    assert!(run(&mut p));
    verify(&p).unwrap();
    assert_eq!(p.functions.len(), count + 2);
    assert_eq!(
        calls(&p, "build"),
        [p.functions[count].signature.item.name.clone()]
    );
    let ops = || {
        p.functions[count + 1]
            .blocks
            .iter()
            .flat_map(|b| &b.instructions)
            .map(|i| &i.op)
    };
    assert!(ops().any(|op| matches!(op, Op::Intrinsic(IntWrappingSub, _))));
    assert_eq!(
        ops()
            .filter(|op| matches!(
                op,
                Op::Call {
                    target: Callee::Direct(FnId(_)),
                    ..
                }
            ))
            .count(),
        3
    );
}

#[test]
fn wide_sets_and_repeated_or_trivial_escapes_stay_boxed() {
    for (n, source) in [
        (
            65,
            "let mut s = enumset_empty(); for i in 0..<n { s = enumset_insert(s, Key.V64) }; s",
        ),
        (
            2,
            "let mut s = enumset_empty(); for i in 0..<n { s = enumset_insert(s, Key.V0); println(s) }; s",
        ),
        (1, "enumset_single(Key.V0)"),
        (2, "enumset_from_array([Key.V1, Key.V0])"),
    ] {
        let mut p = program(
            n,
            &format!("fn build(n: Int) -> Bag[Key] effects {{ Console }} {{ {source} }}"),
        );
        let before = calls(&p, "build");
        run(&mut p);
        verify(&p).unwrap();
        assert_eq!(calls(&p, "build"), before);
    }
}

#[test]
fn zero_sign_bit_and_full_word_in_declaration_order() {
    let keys = (0..64)
        .rev()
        .map(|i| format!("Key.V{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let mut p = program(
        64,
        &format!(
            r#"
fn collect(n: Int) -> Array[Key] {{
  let mut s = enumset_empty()
  for i in 0..<n {{
    s = enumset_insert(s, Key.V63)
    if i > 0 {{ s = enumset_union(s, enumset_from_array([{keys}])) }}
  }}
  enumset_to_array(s)
}}
"#
        ),
    );
    assert!(run(&mut p));
    let vm = crate::ir::compile(&verify(&p).unwrap()).unwrap();
    let show = |n| {
        vm.call_shown(vm.function("collect").unwrap(), &[Literal::Int(n)])
            .unwrap()
    };
    assert_eq!(show(0), "[]");
    assert_eq!(show(1), "[V63]");
    let expected = (0..64)
        .map(|i| format!("V{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    assert_eq!(show(2), format!("[{expected}]"));
}

#[test]
fn split_only_the_escaping_switch_edge_and_forward_its_payload() {
    use crate::ir::VariantId;
    let mut p = program(
        2,
        r#"
enum Choice { First(Int), Second(Int) }
fn build(n: Int, t: Bag[Key], choice: Choice) -> Bag[Key] {
  let mut s = enumset_empty()
  for i in 0..<n { s = enumset_insert(s, Key.V1) }
  s
}
"#,
    );
    let index = p
        .functions
        .iter()
        .position(|f| f.signature.item.name == "build")
        .unwrap();
    let f = &mut p.functions[index];
    let span = f.signature.item.span;
    let dest = f.block(
        span,
        [(span, IrTy::Int), (span, f.signature.result.clone())],
    );
    let source = f
        .blocks
        .iter()
        .position(|b| {
            matches!(
                b.terminator.as_ref().map(|t| &t.kind),
                Some(Exit::Return(_))
            )
        })
        .unwrap();
    let Exit::Return(s) = f.blocks[source].terminator.as_ref().unwrap().kind else {
        unreachable!()
    };
    let case = |i, v| SwitchCase {
        variant: VariantId(i),
        edge: Edge {
            target: dest,
            args: vec![v],
        },
    };
    f.blocks[source].terminator.as_mut().unwrap().kind = Exit::Switch {
        value: f.param(BlockId(0), 2),
        cases: vec![case(0, s), case(1, f.param(BlockId(0), 1))],
        default: None,
    };
    f.finish(dest, span, Exit::Return(f.param(dest, 1)));
    verify(&p).unwrap();
    assert!(run(&mut p));
    verify(&p).unwrap();
    let f = &p.functions[index];
    let Exit::Switch { cases, .. } = &f.blocks[source].terminator.as_ref().unwrap().kind else {
        unreachable!()
    };
    assert_eq!(cases[1].edge.target, dest);
    let split = &f.blocks[cases[0].edge.target.0];
    assert_eq!(split.params.len(), 1);
    assert_eq!(split.params[0].ty, IrTy::Int);
    assert!(matches!(
        split.instructions.as_slice(),
        [Instruction {
            op: Op::Call { .. },
            ..
        }]
    ));
}

#[test]
fn missing_tree_constructor_is_safe_only_for_zero_masks() {
    let source = r#"
fn enumset_remove(s: Bag[Key], x: Key) -> Bag[Key] { s }
fn build(n: Int) -> Bag[Key] {
  let mut s = enumset_empty()
  for i in 0..<n { s = enumset_remove(s, Key.V0) }
  s
}
"#;
    for nonempty in [false, true] {
        let mut p = program(
            1,
            &source.replace(
                "let mut s = enumset_empty()",
                if nonempty {
                    "let mut s = enumset_single(Key.V0)"
                } else {
                    "let mut s = enumset_empty()"
                },
            ),
        );
        // Simulate a prelude with no usable node specialization. Hide
        // unused constructors too, as they would be absent after pruning.
        for f in &mut p.functions {
            let name = &mut f.signature.item.name;
            if name.ends_with("::node")
                || name.ends_with("::enumset_insert")
                || name.ends_with("::enumset_from_array")
                || (!nonempty && name.ends_with("::enumset_single"))
            {
                name.insert_str(0, "private");
            }
        }
        let before = calls(&p, "build");
        run(&mut p);
        verify(&p).unwrap();
        if nonempty {
            assert_eq!(calls(&p, "build"), before);
        } else {
            assert_eq!(calls(&p, "build"), ["<prelude>::enumset_empty"]);
        }
    }
}

fn escaped(body: &str) -> Program<core::Function> {
    let mut p = program(
        8,
        &format!(
            r#"
fn build(n: Int, a: Bool, b: Bool) -> Int {{
  let mut s = enumset_empty()
  for i in 0..<n {{ s = enumset_insert(s, Key.V7) }}
  let mut count = 0
  {body}
  count
}}
"#
        ),
    );
    verify(&p).unwrap();
    assert!(run(&mut p));
    verify(&p).unwrap();
    p
}

fn conversions(p: &Program<core::Function>) -> usize {
    calls(p, "build")
        .iter()
        .filter(|name| name.starts_with("$enumset_materialize_"))
        .count()
}

#[test]
fn iteration_and_later_conditional_reuse_the_first_tree() {
    let p = escaped(
        r#"
  for x in enumset_to_array(s) { count += 1 }
  for y in enumset_to_array(s) { count += 1 }
  if a { count += enumset_to_array(s).len() }
"#,
    );
    assert_eq!(conversions(&p), 1);
    assert_eq!(
        calls(&p, "build")
            .iter()
            .filter(|n| n.ends_with("::enumset_to_array"))
            .count(),
        3
    );
}

#[test]
fn escaping_edits_share_one_persistent_tree() {
    let p = escaped(
        r#"
  let out = [enumset_insert(s, Key.V0), enumset_insert(s, Key.V1),
             enumset_insert(s, Key.V3), enumset_insert(s, Key.V4)]
  count = out.len()
"#,
    );
    assert_eq!(conversions(&p), 1);
    let f = p
        .functions
        .iter()
        .find(|f| f.signature.item.name == "build")
        .unwrap();
    let ops = || f.blocks.iter().flat_map(|b| &b.instructions);
    assert!(ops().any(|i| matches!(i.op, Op::Intrinsic(IntBitOr, _))));
    let direct = ops().filter_map(|i| {
        let Op::Call {
            target: Callee::Direct(id),
            args,
            ..
        } = &i.op
        else {
            return None;
        };
        Some((&p.functions[id.0].signature.item.name, i.result.id, args))
    });
    let mut inserts = vec![];
    let mut tree = None;
    for (name, result, args) in direct {
        if name.starts_with("$enumset_materialize_") {
            tree = Some(result);
        } else if name.ends_with("::enumset_insert") {
            inserts.push(args[0]);
        }
    }
    assert_eq!(inserts, [tree.unwrap(); 4]);
}

#[test]
fn sequential_conditions_share_but_exclusive_arms_remain_lazy() {
    for (body, expected) in [
        (
            "if a { count += consume(s) }; if b { count += consume(s) }",
            1,
        ),
        (
            "if a { count += consume(s) } else { count += enumset_to_array(s).len() }",
            2,
        ),
        ("if a { count += consume(s) }", 1),
    ] {
        let p = escaped(body);
        assert_eq!(conversions(&p), expected);
        let f = p
            .functions
            .iter()
            .find(|f| f.signature.item.name == "build")
            .unwrap();
        let conditional = f
            .blocks
            .iter()
            .find(|block| {
                matches!(
                    block.terminator.as_ref().unwrap().kind,
                    Exit::Branch { condition, .. } if condition == f.param(BlockId(0), 1)
                )
            })
            .unwrap();
        assert_eq!(
            conditional
                .instructions
                .iter()
                .any(|i| matches!(i.op, Op::Call { .. })),
            body.contains("if b")
        );
    }
}
