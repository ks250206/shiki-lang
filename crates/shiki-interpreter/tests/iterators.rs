use shiki_interpreter::check;
use shiki_syntax::{Fallible, parse};

fn run(body: &str) -> Fallible<String> {
    let source = format!(
        "
        fn positive(x: Int) -> Bool {{ x > 0 }}
        fn add(x: Int, y: Int) -> Int {{ x + y }}
        fn reciprocal(x: Int) -> Int {{ 12 / x }}
        fn parse(s: String) -> Option[Int] {{ s.to_int() }}
        fn step(total: Int, x: Int) -> Result[Int, String] {{
            if x < 0 {{ Err(\"negative\") }} else {{ Ok(total + x) }}
        }}
        fn main() effects {{ Console }} {{ {body} }}
    "
    );
    let p = parse(&source)?;
    let mut output = vec![];
    check(&p)?.run(&mut output)?;
    Ok(String::from_utf8(output).unwrap())
}

#[test]
fn reusable_lazy_stages_keep_their_order() {
    let out = run(r#"
        let raw = ["0","-1","4","bad","-2","8"]
        let it = raw.iter().filter_map(parse).skip_while(fn(n: Int) { n <= 0 })
        println(it.collect())
        println(it.first())
        println(it.last())
        println(it.skip(1).count())
        println(it.take_while(positive).collect())
        println(it.enumerate().skip(1).first())
        println(it.skip(1).enumerate().first())
        println(it.position(fn(n: Int) { n < 0 }))
        println(it.find(fn(n: Int) { n < 0 }))
        println(it.reduce(fn(a: Int, b: Int) { a - b }))
        println(it.take(Int.MAX).skip(Int.MAX).first())
    "#)
    .unwrap();
    assert_eq!(
        out,
        "[4, -2, 8]\nSome(4)\nSome(8)\n2\n[4]\nSome((1, -2))\nSome((0, -2))\nSome(1)\nSome(-2)\nSome(-2)\nNone\n"
    );
}

#[test]
fn short_circuiting_skips_traps_in_later_elements() {
    let out = run(r#"
        let it = [2,-3,0].iter().map(reciprocal)
        println(it.first())
        println(it.any(positive))
        println(it.all(positive))
        println(it.find(positive))
        println(it.position(positive))
        println(it.find_map(fn(n: Int) { Some(n.to_string()) }))
        println(it.take_while(positive).collect())
        println(it.try_fold(0,step))
        println(it.take(1).filter(fn(n:Int) { false }).first())
        println((1..=Int.MAX).find(fn(n: Int) { n == 7 }))
        println([1,0].iter().skip_while(fn(n:Int) { reciprocal(n) < 0 }).count())
    "#)
    .unwrap();
    assert_eq!(
        out,
        "Some(6)\ntrue\nfalse\nSome(6)\nSome(0)\nSome(6)\n[6]\nErr(negative)\nNone\nSome(7)\n2\n"
    );
    assert_eq!(
        run("println([0].iter().map(reciprocal).skip(1).count())")
            .unwrap_err()
            .code,
        "SHK-R002"
    );
}

#[test]
fn empty_input_and_distinct_accumulator_and_error_types() {
    let out = run(r#"
        let it = (0..<0)
        println(it.any(positive))
        println(it.all(positive))
        println(it.find(positive))
        println(it.position(positive))
        println(it.first())
        println(it.last())
        println(it.reduce(add))
        println(it.try_fold(7,step))
        println(it.count())
        let r: Result[String, Int] = (1..=3).try_fold("",fn(s: String, n: Int) { Ok(s + n.to_string()) })
        println(r)
        println(["a","b"].iter().find_map(parse))
    "#).unwrap();
    assert_eq!(
        out,
        "false\ntrue\nNone\nNone\nNone\nNone\nNone\nOk(7)\n0\nOk(123)\nNone\n"
    );
}

#[test]
fn callback_shapes_and_counts_are_checked() {
    for expr in [
        "filter_map(positive)",
        "find_map(positive)",
        "take_while(reciprocal)",
        "skip_while(reciprocal)",
        "position(add)",
        "any(reciprocal)",
        "reduce(positive)",
        "try_fold(0,add)",
        "all(parse)",
        "find(parse)",
    ] {
        assert_eq!(
            run(&format!("let x = (1..=2).{expr}")).unwrap_err().code,
            "SHK-T001",
            "{expr}"
        );
    }
    for name in ["take", "skip"] {
        assert_eq!(
            run(&format!("let x = (1..=2).{name}(-1)"))
                .unwrap_err()
                .code,
            "SHK-R007"
        );
    }
}
