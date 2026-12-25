//! Build one verified Core entry over the selected roots. All branches
//! return Unit. The normal native ABI and runtime need no test-only imports.
use super::{Case, Selection, TestPlan};
use crate::ir::{
    self, AdtId, BlockId, EffectOpId, FieldId, FnId, IrTy as Ty, Literal, Named, Program,
    Signature, ValueId, VariantId,
    core::{Callee, Edge, Exit, Function, Op, SwitchCase},
    intrinsic::Intrinsic,
};
use shiki_syntax::{CaseValue, Kind, Span, Token};

fn edge(target: BlockId) -> Edge {
    Edge {
        target,
        args: vec![],
    }
}

fn branch(
    f: &mut Function,
    at: BlockId,
    span: Span,
    condition: ValueId,
    yes: BlockId,
    no: BlockId,
) {
    f.finish(
        at,
        span,
        Exit::Branch {
            condition,
            then_: edge(yes),
            else_: edge(no),
        },
    );
}

fn op(p: &Program<Function>, name: &str) -> Result<EffectOpId, String> {
    p.operations
        .iter()
        .position(|o| o.item.name == name)
        .map(EffectOpId)
        .ok_or_else(|| format!("missing operation {name}"))
}

pub(crate) fn install(p: &mut Program<Function>, raw: &str) -> Result<(), String> {
    let Selection { plan, selected, .. } =
        serde_json::from_str(raw).map_err(|e| format!("invalid test selection: {e}"))?;
    let mut cases = plan
        .cases
        .iter()
        .filter(|c| selected.contains(&c.id))
        .peekable();
    let span = cases.peek().ok_or("missing test root")?.span;
    let read_line = op(p, "Cli.read_line")?;
    let print = op(p, "Console.print")?;
    let mut main = Function::new(Signature {
        item: Named {
            name: "main".into(),
            span,
        },
        module: ir::ModuleId(0),
        effects: ir::Effects {
            operations: [read_line, print].into(),
            tail: None,
        },
        params: vec![],
        result: Ty::Unit,
    });
    let start = main.block(span, []);
    // Consume the private ID line. Guest argv stays empty and further reads see EOF.
    let adt = |name| {
        p.adts
            .iter()
            .position(|a| a.item.name == name)
            .map(AdtId)
            .ok_or_else(|| format!("missing {name}"))
    };
    let option = Ty::Adt(adt("Option")?, vec![Ty::String]);
    let input = main.emit(
        start,
        span,
        Ty::Adt(adt("Result")?, vec![option.clone(), Ty::String]),
        Op::Perform(read_line, vec![]),
    );
    let invalid = main.block(span, []);
    main.finish(
        invalid,
        span,
        Exit::Trap {
            code: "SHK-R003".into(),
            message: "invalid test case ID".into(),
        },
    );
    let ok = main.block(span, [(span, option)]);
    let mut next = main.block(span, [(span, Ty::String)]);
    for (block, value, tag, target) in [(start, input, 0, ok), (ok, main.param(ok, 0), 1, next)] {
        main.finish(
            block,
            span,
            Exit::Switch {
                value,
                cases: vec![SwitchCase {
                    variant: VariantId(tag),
                    edge: edge(target),
                }],
                default: Some(edge(invalid)),
            },
        );
    }
    let id = main.param(next, 0);
    while let Some(case) = cases.next() {
        let expected = main.emit(next, case.span, Ty::String, Op::Text(case.id.to_string()));
        let matches = main.emit(
            next,
            case.span,
            Ty::Bool,
            Op::Intrinsic(Intrinsic::ValueEq, vec![id, expected]),
        );
        let body = main.block(case.span, []);
        let miss = if cases.peek().is_some() {
            main.block(span, [])
        } else {
            invalid
        };
        branch(&mut main, next, case.span, matches, body, miss);
        emit_case(p, &mut main, body, &plan, case, print)
            .map_err(|e| format!("test '{}': {e}", case.name))?;
        next = miss;
    }
    for f in &mut p.functions {
        if matches!(f.signature.item.name.as_str(), "main" | "@::main") {
            f.signature.item.name = "#original".into();
        }
    }
    p.functions.push(main);
    Ok(())
}

fn target(p: &Program<Function>, span: Span) -> Result<(FnId, &Signature), String> {
    p.functions
        .iter()
        .enumerate()
        .find(|(_, f)| f.signature.item.span == span && f.lifted.is_none())
        .map(|(i, f)| (FnId(i), &f.signature))
        .ok_or_else(|| format!("missing root at {}:{}", span.file, span.start))
}

fn call(
    f: &mut Function,
    b: BlockId,
    (id, s): (FnId, &Signature),
    args: Vec<ValueId>,
) -> Result<ValueId, String> {
    if args.len() != s.params.len() {
        return Err(format!("wrong argument count for {}", s.item.name));
    }
    f.signature.effects.operations.extend(&s.effects.operations);
    Ok(f.emit(
        b,
        s.item.span,
        s.result.clone(),
        Op::Call {
            target: Callee::Direct(id),
            args,
            effects: s.effects.clone(),
        },
    ))
}

fn emit_case(
    p: &Program<Function>,
    f: &mut Function,
    mut b: BlockId,
    plan: &TestPlan,
    case: &Case,
    print: EffectOpId,
) -> Result<(), String> {
    let span = case.span;
    let hooks = plan.hooks(case);
    let mut fixture: Option<(ValueId, &Ty)> = None;
    let mut cleanup = None;
    let mut after = vec![];
    // A fixture must dominate the protected block, including its unwind edge.
    for level in hooks.chunk_by(|a, b| a.scope == b.scope) {
        if level.iter().filter(|h| h.role == "before_each").count() > 1
            || level.iter().filter(|h| h.role == "after_each").count() > 1
        {
            return Err("duplicate test hook".into());
        }
        if let Some(h) = level.iter().find(|h| h.role == "before_each") {
            let hook = target(p, h.span)?;
            let value = call(f, b, hook, fixture.iter().map(|v| v.0).collect())?;
            if hook.1.result != Ty::Unit {
                fixture = Some((value, &hook.1.result));
            }
        }
        if let Some(h) = level.iter().find(|h| h.role == "after_each") {
            let hook = target(p, h.span)?;
            if hook.1.result != Ty::Unit {
                return Err("@after_each must return Unit".into());
            }
            let handler = f.block(span, []);
            f.set_unwind(handler, cleanup);
            let args: Vec<_> = fixture.iter().map(|v| v.0).collect();
            call(f, handler, hook, args.clone())?;
            f.finish(handler, span, Exit::Resume);
            after.push((hook, args, cleanup));
            cleanup = Some(handler);
            let body = f.block(span, []);
            f.set_unwind(body, cleanup);
            f.finish(b, span, Exit::Jump(edge(body)));
            b = body;
        }
    }
    let test = target(p, span)?;
    let mut args: Vec<_> = fixture.iter().map(|v| v.0).collect();
    let params = test
        .1
        .params
        .get(args.len()..)
        .ok_or("missing fixture parameter")?;
    if let Some(text) = &case.arguments {
        let values = match parse(text)? {
            CaseValue::Tuple(items) => items,
            v => vec![v],
        };
        if values.len() != params.len() {
            return Err("case does not match parameters".into());
        }
        for (value, param) in values.into_iter().zip(params) {
            args.push(literal(f, b, span, value, &param.ty)?);
        }
    }
    let value = call(f, b, test, args)?;
    for (hook, args, outer) in after.into_iter().rev() {
        let block = f.block(span, []);
        f.finish(b, span, Exit::Jump(edge(block)));
        f.set_unwind(block, outer);
        call(f, block, hook, args)?;
        b = block;
    }
    match &test.1.result {
        Ty::String if case.snapshot => {
            let size = f.emit(b, span, Ty::Int, Op::ByteLength(value));
            let marker = f.emit(b, span, Ty::String, Op::Text("\0".into()));
            let count = f.emit(
                b,
                span,
                Ty::String,
                Op::Intrinsic(Intrinsic::ValueText, vec![size]),
            );
            for v in [value, marker, count] {
                f.emit(b, span, Ty::Unit, Op::Perform(print, vec![v]));
            }
        }
        _ if case.snapshot => return Err("@test(snapshot) must return String".into()),
        Ty::Unit => (),
        Ty::Adt(id, types) if types.first() == Some(&Ty::Unit) => {
            let variant = match p.adts[id.0].item.name.as_str() {
                "Result" => 0,
                "Option" => 1,
                _ => return Err("invalid test result".into()),
            };
            let ok = f.emit(b, span, Ty::Bool, Op::IsVariant(value, VariantId(variant)));
            let pass = f.block(span, []);
            let fail = f.block(span, []);
            branch(f, b, span, ok, pass, fail);
            let prefix = f.emit(
                fail,
                span,
                Ty::String,
                Op::Text("SHK-R011 the test returned ".into()),
            );
            let rendered = f.emit(
                fail,
                span,
                Ty::String,
                Op::Intrinsic(Intrinsic::ValueText, vec![value]),
            );
            let message = f.emit(fail, span, Ty::String, Op::Concat(prefix, rendered));
            f.emit(
                fail,
                span,
                Ty::Unit,
                Op::Intrinsic(Intrinsic::TrapText, vec![message]),
            );
            f.finish(
                fail,
                span,
                Exit::Trap {
                    // The native backend requires this synthetic terminator
                    // after trap.text. The dynamic message carries SHK-R011.
                    code: "SHK-R012".into(),
                    message: "computed".into(),
                },
            );
            b = pass;
        }
        _ => return Err("invalid test result".into()),
    }
    let unit = f.emit(b, span, Ty::Unit, Op::Literal(Literal::Unit));
    f.finish(b, span, Exit::Return(unit));
    Ok(())
}

// Decode only the literal supplied by the plan, never the user's module.
fn parse(text: &str) -> Result<CaseValue, String> {
    let tokens = shiki_syntax::lex(text).map_err(|d| d.message)?;
    let tokens: Vec<_> = tokens
        .into_iter()
        .filter(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline | Kind::Eof))
        .collect();
    let mut rest = tokens.as_slice();
    let value = parse_value(text, &mut rest, 0)?;
    if !rest.is_empty() {
        return Err("expected one case literal".into());
    }
    Ok(value)
}

fn parse_value(text: &str, tokens: &mut &[Token], depth: usize) -> Result<CaseValue, String> {
    if depth > 64 {
        return Err("case literal nesting limit".into());
    }
    let first = tokens.split_off_first().ok_or("missing literal")?;
    let word = first.text(text);
    if matches!(word, "(" | "[") {
        let end = if word == "(" { ")" } else { "]" };
        let mut items = vec![];
        while tokens.first().is_some_and(|t| t.text(text) != end) {
            items.push(parse_value(text, tokens, depth + 1)?);
            if tokens.first().is_none_or(|t| t.text(text) != ",") {
                break;
            }
            tokens.split_off_first();
        }
        if tokens.split_off_first().is_none_or(|t| t.text(text) != end) {
            return Err("invalid case literal".into());
        }
        return Ok(if word == "(" {
            CaseValue::Tuple(items)
        } else {
            CaseValue::Array(items)
        });
    }
    if matches!(word, "true" | "false") {
        return Ok(CaseValue::Lit(shiki_syntax::Literal::Bool(word == "true")));
    }
    let negative = word == "-";
    let t = if negative {
        tokens.split_off_first().ok_or("missing number")?
    } else {
        first
    };
    if !matches!(t.kind, Kind::Int | Kind::Float | Kind::String | Kind::Char) {
        return Err("expected case literal".into());
    }
    shiki_syntax::decode_literal(*t, text, negative)
        .map(CaseValue::Lit)
        .map_err(|d| d.message)
}

fn literal(
    f: &mut Function,
    b: BlockId,
    span: Span,
    value: CaseValue,
    ty: &Ty,
) -> Result<ValueId, String> {
    use shiki_syntax::Literal as L;
    let op = match (value, ty) {
        (CaseValue::Lit(L::Int(n)), Ty::Int) => Op::Literal(Literal::Int(n)),
        (CaseValue::Lit(L::Bool(n)), Ty::Bool) => Op::Literal(Literal::Bool(n)),
        (CaseValue::Lit(L::Float(n)), Ty::F64) => Op::Literal(Literal::F64(n.to_bits())),
        (CaseValue::Lit(L::Char(n)), Ty::Char) => Op::Literal(Literal::Char(n)),
        (CaseValue::Lit(L::String(n)), Ty::String) => Op::Text(n.into()),
        (CaseValue::Array(items), Ty::Array(t)) => Op::Array(
            items
                .into_iter()
                .map(|item| literal(f, b, span, item, t))
                .collect::<Result<_, _>>()?,
        ),
        (CaseValue::Tuple(items), Ty::Adt(_, types)) if items.len() == types.len() => Op::Record(
            items
                .into_iter()
                .zip(types)
                .enumerate()
                .map(|(i, (item, t))| Ok((FieldId(i), literal(f, b, span, item, t)?)))
                .collect::<Result<_, String>>()?,
        ),
        _ => return Err("case literal does not match parameter type".into()),
    };
    Ok(f.emit(b, span, ty.clone(), op))
}
