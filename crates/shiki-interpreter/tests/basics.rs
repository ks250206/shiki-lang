use shiki_interpreter::check;
use shiki_syntax::{Fallible, parse};

fn program(src: &str) -> Fallible<String> {
    let module = parse(src)?;
    let mut out = vec![];
    check(&module)?.run(&mut out)?;
    Ok(String::from_utf8(out).unwrap())
}
fn run(body: &str) -> Fallible<String> {
    program(&format!("fn main() effects {{ Console }} {{\n{body}\n}}"))
}

#[test]
fn floating_rounding_nearest_ties_away_and_fallible_truncation() {
    run(r#"
      assert (-2.7).floor() == -3.0 && (-2.7).ceil() == -2.0
      assert (-2.7).trunc() == -2.0 && (-2.7).to_int() == Some(-2)
      assert 0.5.round() == 1.0 && (-0.5).round() == -1.0
      assert 2.5.round() == 3.0 && (-2.5).round() == -3.0
      assert 0.49999999999999994.round() == 0.0
      assert (-0.1).round().signum() == -1.0 && 0.0.signum() == 1.0
      assert Int.MIN.to_f64().to_int() == Some(Int.MIN)
      assert Int.MAX.to_f64().to_int() == None
      assert (-1.0e25).to_int() == None
      let nan=(-1.0).sqrt()
      let inf=1.0/0.0
      assert nan.to_int().is_none() && inf.to_int().is_none()
      assert nan.min(2.0)==2.0 && 0.0.max(nan)==0.0
      assert !nan.clamp(-1.0,1.0).is_finite()
      assert inf.clamp(0.0,1.0)==1.0
      assert !nan.signum().is_finite()
      assert (-0.0).max(0.0).signum()== -1.0
    "#)
    .unwrap();
}

#[test]
fn scalar_math_handles_boundaries_and_large_exponents() {
    run(r#"
      assert (-5).abs()==5 && Int.MIN.min(1)==Int.MIN && Int.MAX.max(-1)==Int.MAX
      assert (-2).pow(63)==Int.MIN && 0.pow(0)==1
      assert (-1).pow(Int.MAX)== -1 && 0.pow(Int.MAX)==0
      assert 2.0.powi(-3)==0.125 && (-1.0).powi(Int.MIN)==1.0
      assert (-1.0).powi(Int.MAX)== -1.0
      assert 9.0.pow(0.5)==3.0
      assert !(-1.0).pow(0.5).is_finite()
      assert 3.0.hypot(4.0)==5.0 && 1.0e300.hypot(1.0e300).is_finite()
      assert 1024.0.log2()==10.0 && 100.0.log10()==2.0
      assert (F64.E.ln()-1.0).abs()<1.0e-14
      assert (1.0.atan2(-1.0)-3.0*F64.PI/4.0).abs()<1.0e-14
      assert (1.0.atan().tan()-1.0).abs()<1.0e-14
      assert (0.5.asin()+0.5.acos()-F64.PI/2.0).abs()<1.0e-14
      assert (1.0.cosh()+1.0.sinh()-F64.E).abs()<1.0e-14
      assert !2.0.asin().is_finite()
      assert (1.0.grad(fn(x:F64){2.0.pow(x)}).unwrap()-2.0*2.0.ln()).abs()<1.0e-12
      assert (-1.0).grad(fn(x:F64){2.0.pow(x)*(x-1.0).pow(0.5)}).is_err()
    "#)
    .unwrap();
}

#[test]
fn string_indices_padding_and_replacements_count_unicode_scalars() {
    run(r#"
       let s="式🍎á"
       assert s.chars().collect()==['式','🍎','a','́']
       assert s.chars().skip(1).take(1).collect()==['🍎']
       assert s.substring(1,3)==Some("🍎a")
       assert s.substring(4,4)==Some("")
       assert s.substring(-1,1).is_none() && s.substring(2,1).is_none()
       assert s.substring(0,Int.MAX).is_none()
       assert s.find("á")==Some(2) && s.find("🍎")==Some(1) && s.find("x")==None
       assert "".find("")==Some(0) && "".substring(0,0)==Some("")
       assert "".chars().count()==0 && "".split_whitespace().len()==0
       assert "".replace("","!")== "!" && "a🍎".replace("","|")=="|a|🍎|"
       assert "aaa".replace("aa","$&")=="$&a"
       assert "Straße".to_upper()=="STRASSE" && "ÉCOLE".to_lower()=="école"
       assert "　a  b　式 ".split_whitespace()==["a","b","式"]
       assert "食".repeat(0)=="" && "🍎".repeat(2)=="🍎🍎"
       assert "🍎".pad_start(3,'式')=="式式🍎"
       assert "🍎".pad_end(4,"αβ")=="🍎αβα"
       assert "食".pad_end(4,"")=="食" && "食".pad_start(0,"a")=="食"
    "#)
    .unwrap();
}

#[test]
fn formatting_is_ties_to_even_and_console_handlers_intercept_stderr() {
    let output = run(r##"
       assert format("{{}}")=="{}"
       assert format("{{{} = {:8.2e}}}", "v", 0.0125)=="{v =  1.25e-2}"
       assert format("{:3}: {} {:5.2f} {}", "式", true, 3.125, '🍎')=="  式: true  3.12 🍎"
       assert (-0.0).format(".2e")==Some("-0.00e0")
       assert 9.99.format(".1E")==Some("1.0E1")
       assert 0.125.format(".2")==Some("0.12")
       assert 5.0e-324.format(".3e")==Some("4.941e-324")
       assert 1.0e300.format(".3e")==Some("1.000e300")
       assert 42.format("4")==Some("  42")
       assert 1.0.format(".19").is_none() && 1.0.format("-2").is_none()
       assert 1.0.format("1048577").is_none() && (1.0/0.0).format("8").is_none()
       assert format("[{:05}] [{:05}] [{:+}] [{:+}] [{:+.2}]", 42, -42, 3, -3, 1.5)=="[00042] [-0042] [+3] [-3] [+1.50]"
       assert format("{:x} {:X} {:#x} {:b} {:o} {:#010b} {:x}", 255, 255, 255, 5, 8, 5, -255)=="ff FF 0xff 101 10 0b00000101 -ff"
       assert format("{:x} {:#X} {:b}", 255u8, U128.MAX, I8.MIN)=="ff 0xFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF -10000000"
       assert format("[{:<5}] [{:>8}] [{:^7}] [{:*^6}] [{:式<3}]", "ab", "cd", "ef", 1, 'x')=="[ab   ] [      cd] [  ef   ] [**1***] [x式式]"
       assert format("{1} {0} {1} {}", "a", "b")=="b a b a"
       assert format("[{:>08.2f}] [{:<+9.1e}]", -3.14159, 1234.5)=="[-0003.14] [+1.2e3   ]"
       assert 255.format("#x")==Some("0xff") && 1.5.format("+08.3")==Some("+001.500")
       assert 1.5.format("x").is_none() && 1.format(".2").is_none()
       let (_, text)=Console.capture(fn() effects { Console } { print("a"); eprintln("b") })
       print(text)
    "##)
    .unwrap();
    assert_eq!(output, "ab\n");
    let source = r#"
        fn format(x:Int)->Int{x+1}
        fn eprintln(x:Int)->Int{x+1}
        fn main(){assert eprintln(format(1))==3}
    "#;
    program(source).unwrap();
}

#[test]
fn failures_have_checked_diagnostics() {
    for (expr, code) in [
        ("Int.MIN.abs()", "SHK-R001"),
        ("2.pow(63)", "SHK-R001"),
        ("Int.MIN.pow(2)", "SHK-R001"),
        ("2.pow(-1)", "SHK-R007"),
        ("0.0.clamp(2.0,1.0)", "SHK-R007"),
        ("0.0.clamp((-1.0).sqrt(),1.0)", "SHK-R007"),
        (r#""x".repeat(-1)"#, "SHK-R007"),
        (r#""x".repeat(Int.MAX)"#, "SHK-R007"),
        (r#""🍎".repeat(262145)"#, "SHK-R007"),
        (r#""".pad_end(1048577,"a")"#, "SHK-R007"),
        // A template that is not a literal is checked as it runs.
        (r#"{ let t="{"; format(t) }"#, "SHK-R007"),
        (r#"{ let t="{}"; format(t,1,2) }"#, "SHK-R007"),
        (r#"{ let t="{1}"; format(t,1) }"#, "SHK-R007"),
        (r#"{ let t="{:.1}"; format(t,true) }"#, "SHK-R007"),
        (r#"{ let t="{:x}"; format(t,1.5) }"#, "SHK-R007"),
        // A literal template is checked before the program runs.
        (r#"format("{")"#, "SHK-T001"),
        (r#"format("{} {}",1)"#, "SHK-T002"),
        (r#"format("{}",1,2)"#, "SHK-T002"),
        (r#"format("{1}",1,2)"#, "SHK-T002"),
        (r#"format("{:.1}",true)"#, "SHK-T001"),
        (r#"format("{:.2}",1)"#, "SHK-T001"),
        (r#"format("{:x}",1.5)"#, "SHK-T001"),
        (r##"format("{:#}",1)"##, "SHK-T001"),
        (r#"format("{:+}","a")"#, "SHK-T001"),
        (r#"format("{:05}",'a')"#, "SHK-T001"),
        (r#"format("{:.2x}",1)"#, "SHK-T001"),
        (r#"format("{:q}",1)"#, "SHK-T001"),
        // Every value formats with `{}` (ADR 0123); only number specs reject it.
        (r#"format("{:x}",[1])"#, "SHK-T001"),
        (r#"format("{:,}",[1])"#, "SHK-T001"),
        ("format()", "SHK-T002"),
        ("1.0.pow(2)", "SHK-T001"),
        (r#""a".pad_end(2,0)"#, "SHK-T001"),
        ("eprintln(1)", "SHK-E001"),
    ] {
        let src = format!("fn main() {{ let x={expr} }}");
        assert_eq!(program(&src).unwrap_err().code, code, "{expr}");
    }
}

#[test]
fn constants_leave_local_record_fields_accessible() {
    program(
        r#"
        struct Inputs { PI: Int, E: Int }
        fn main() {
          assert F64.PI > 3.0 && F64.E > 2.0
          let F64 = Inputs { PI: 1, E: 2 }
          assert F64.PI + F64.E == 3
        }
    "#,
    )
    .unwrap();
}

#[test]
fn char_classification_and_codepoints() {
    run(r#"
      assert 'a'.is_alphabetic() && 'é'.is_alphabetic() && '式'.is_alphabetic()
      assert !'7'.is_alphabetic() && '7'.is_alphanumeric() && '½'.is_numeric()
      assert '\u{3000}'.is_whitespace() && !'\u{3000}'.is_ascii_whitespace()
      assert !'\u{0B}'.is_ascii_whitespace() && '\u{0C}'.is_ascii_whitespace()
      assert 'Σ'.is_uppercase() && 'ß'.is_lowercase() && !'_'.is_lowercase()
      assert 'F'.is_ascii_hexdigit() && !'g'.is_ascii_hexdigit() && !'é'.is_ascii()
      assert 'z'.to_digit(36) == Some(35) && 'z'.to_digit(35) == None
      assert '٣'.to_digit(10) == None && '9'.is_digit(10) && !'9'.is_digit(8)
      assert 'ß'.to_upper() == "SS" && 'Σ'.to_lower() == "σ"
      assert '🍎'.to_int() == 127822 && Char.from_int(127822) == Some('🍎')
      assert Char.from_int(-1) == None && Char.from_int(55296) == None
      assert Char.from_int(57343) == None && Char.from_int(1114112) == None
      assert Char.from_int(4294967361) == None && Char.from_int(0) == Some('\u{0}')
    "#)
    .unwrap();
    for (expr, msg) in [
        ("'a'.to_digit(37)", "invalid radix"),
        ("'a'.is_digit(1)", "invalid radix"),
        ("\"a\".splitn(-1, \",\")", "invalid splitn count"),
        ("\"a\".replacen(\"a\", \"b\", -1)", "invalid replacen count"),
    ] {
        let err = run(&format!("println({expr})")).unwrap_err();
        assert_eq!(err.code, "SHK-R007", "{expr}");
        assert!(err.message.contains(msg), "{expr}: {}", err.message);
    }
}

#[test]
fn replacements_and_case_conversions_make_up_to_16_mib() {
    // `text` is exactly 16 MiB. Growing one operation's output to the limit
    // works; one byte more names the operation and both sizes (#691).
    let text = r#"
      let mb = "0123456789abcdef".repeat(65536)
      let mut text = ""
      for _ in 0..<16 { text = text + mb }
    "#;
    run(&format!(
        r#"{text}
      assert text.byte_len() == 16777216
      assert text.replace("0", "1").byte_len() == 16777216
      assert text.replace("01", "").byte_len() == 14680064
      assert text.replace("zz", "long").byte_len() == 16777216
      assert text.replacen("0", "00", 0) == text
      assert (text.to_upper().byte_len(), text.to_lower().byte_len()) == (16777216, 16777216)
      assert mb.replace("0", "00").byte_len() == 1114112
      assert "a".repeat(900000).replacen("", "b", 200000).byte_len() == 1100000
      assert "ß".repeat(500000).to_upper().byte_len() == 1000000
    "#
    ))
    .unwrap();
    for (expr, op, size) in [
        (r#"text.replace("0", "00")"#, "replace", 17825792),
        (r#"(text + "a").replace("0", "1")"#, "replace", 16777217),
        (r#"text.replacen("0", "00", 1)"#, "replacen", 16777217),
        (r#"text.replace("", "ab")"#, "replace", 50331650),
        // The size needs more than 32 bits.
        (r#"mb.replace("0", mb)"#, "replace", 68720459776u64),
        (r#"(text + "a").to_upper()"#, "to_upper", 16777217),
        (r#"(text + "é").to_lower()"#, "to_lower", 16777218),
    ] {
        let err = run(&format!("{text}\nprintln({expr}.len())")).unwrap_err();
        assert_eq!(err.code, "SHK-R007", "{expr}");
        assert_eq!(
            err.message.to_string(),
            format!(
                "String.{op} output is {size} bytes, over the limit of 16777216 bytes (16 MiB)"
            ),
            "{expr}"
        );
    }
    // These multiply a small input, and keep the smaller limit.
    for expr in [
        "\"ab\".repeat(600000)",
        "\"x\".pad_start(1100000, \"-\")",
        "\"x\".pad_end(1100000, \"-\")",
    ] {
        let err = run(&format!("println({expr})")).unwrap_err();
        assert_eq!(err.code, "SHK-R007", "{expr}");
        assert!(err.message.contains("exceeds 1 MiB"), "{}", err.message);
    }
}

#[test]
fn string_trimming_splitting_and_searching() {
    // Each assertion runs on a literal receiver and, through the variable
    // fast path, on a local String.
    run(r#"
      let s = " \t 式 a 🍎 \u{3000}"
      assert s.trim_start() == "式 a 🍎 \u{3000}" && s.trim_end() == " \t 式 a 🍎"
      assert "xx--yx--abc--xy".trim_matches("xy-") == "abc" && "abc".trim_matches("") == "abc"
      assert "🍎🍎a🍎".trim_matches("🍎") == "a"
      let t = "式🍎abc"
      assert t.strip_prefix("式🍎") == Some("abc") && t.strip_prefix("x") == None
      assert t.strip_suffix("bc") == Some("式🍎a") && "abc".strip_prefix("") == Some("abc")
      assert "k=v=w".split_once("=") == Some(("k", "v=w"))
      assert "k=v=w".rsplit_once("=") == Some(("k=v", "w"))
      assert "abc".split_once("") == Some(("", "abc")) && "abc".rsplit_once("") == Some(("abc", ""))
      assert "abc".split_once("x") == None
      assert "".split(",") == [""] && "".split(",").len() == 1 && "".split(",")[0].is_empty()
      assert "a,,b,".split(",") == ["a", "", "b", ""] && ",".split(",").len() == 2
      let u = "式🍎ab🍎c"
      assert u.find("🍎") == Some(1) && u.rfind("🍎") == Some(4) && u.rfind("") == Some(6)
      assert u.rfind("x") == None
      assert "a,b,c,d".splitn(2, ",") == ["a", "b,c,d"] && "a,b,c,d".splitn(0, ",") == []
      assert "a,b,c,d".splitn(Int.MAX, ",") == ["a", "b", "c", "d"]
      assert "式🍎c".splitn(3, "") == ["", "式", "🍎c"]
      assert "aaaa".replacen("a", "b", 2) == "bbaa" && "abc".replacen("b", "x", 0) == "abc"
      assert "式🍎".replacen("", "-", 2) == "-式-🍎"
      assert "aaaa".replacen("aa", "式", Int.MAX) == "式式"
      assert "式🍎c".reverse() == "c🍎式" && "".reverse() == ""
      assert "abc".is_ascii() && !"abç".is_ascii() && "".is_ascii()
      assert "Hello".eq_ignore_case("hELLO") && "K".eq_ignore_case("\u{212A}")
      assert !"ß".eq_ignore_case("SS")
      assert "a".repeat(1048575).replacen("a", "bb", 1).byte_len() == 1048576
      assert '\u{7F}'.is_ascii_control() && !' '.is_ascii_graphic() && '~'.is_ascii_graphic()
      assert '`'.is_ascii_punctuation() && !'a'.is_ascii_punctuation() && !'、'.is_ascii_punctuation()
    "#)
    .unwrap();
}
