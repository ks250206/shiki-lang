use shiki_syntax::{parse, parse_syntax, parse_syntax_recovering};

#[test]
fn syntax_preserves_unevaluated_forms() {
    let source = "macro twice(x: Int) -> Int { x + x }\nconst N: Int = 1 / 0\nfn f(){ twice!(comptime { 1 / 0 }) }";
    let program = parse_syntax(source).unwrap();
    let syntax = program.syntax.unwrap();
    assert_eq!(syntax.macros[0].0.name.text, "twice");
    assert_eq!(syntax.initializers[0].0.text, "N");
    let block = syntax.comptime_blocks[0];
    assert_eq!(&source[block.start..block.end], "comptime { 1 / 0 }");
    let call = syntax.macro_calls[0];
    assert_eq!(&source[call.start..call.end], "twice!(comptime { 1 / 0 })");
    let (tree, errors) = parse_syntax_recovering(source, 5);
    assert_eq!(tree.text(source), source);
    assert!(errors.is_empty(), "{errors:?}");
    assert!(parse(source).is_err());
}
