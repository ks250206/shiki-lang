use shiki_interpreter::check;
use shiki_syntax::{Dtype, Fallible, parse};

fn run(body: &str) -> Fallible<String> {
    let src = format!("fn main() effects {{ Console }} {{\n{body}\n}}");
    let program = parse(&src)?;
    let mut out = vec![];
    check(&program)?.run(&mut out)?;
    Ok(String::from_utf8(out).unwrap())
}

#[test]
fn machine_integers_preserve_range_and_trap_at_the_declared_width() {
    for (suffix, low, high) in [
        ("i8", "-128", "127"),
        ("u8", "0", "255"),
        ("i16", "-32768", "32767"),
        ("u16", "0", "65535"),
        ("i32", "-2147483648", "2147483647"),
        ("u32", "0", "4294967295"),
        ("i64", "-9223372036854775808", "9223372036854775807"),
        ("u64", "0", "18446744073709551615"),
        (
            "i128",
            "-170141183460469231731687303715884105728",
            "170141183460469231731687303715884105727",
        ),
        ("u128", "0", "340282366920938463463374607431768211455"),
    ] {
        let ty = suffix.to_uppercase();
        let out = run(&format!(
            r#"
            let lo: {ty} = {low}{suffix}
            let hi: {ty} = {high}{suffix}
            assert lo == {ty}.MIN && hi == {ty}.MAX
            assert lo < hi && hi > 0{suffix}
            assert hi.checked_add(1{suffix}).is_none()
            assert hi.saturating_add(1{suffix}) == hi
            assert hi.wrapping_add(1{suffix}) == lo
            assert lo.checked_sub(1{suffix}).is_none()
            assert hi.checked_mul(2{suffix}).is_none()
            assert hi.checked_div(0{suffix}).is_none()
            assert hi.checked_rem(0{suffix}).is_none()
            assert (hi & 1{suffix}) == 1{suffix}
            assert [hi,lo].sorted() == [lo,hi]
            assert (1{suffix} << 2{suffix}) == 4{suffix}
            assert match lo {{ {low}{suffix} => true, _ => false }}
            println(hi)
        "#
        ))
        .unwrap();
        assert_eq!(out.trim(), high);
        for (rhs, code) in [
            ("+ 1", "SHK-R001"),
            ("* 2", "SHK-R001"),
            ("/ 0", "SHK-R002"),
            ("% 0", "SHK-R002"),
        ] {
            assert_eq!(
                run(&format!("let n = {ty}.MAX {rhs}{suffix}"))
                    .unwrap_err()
                    .code,
                code,
                "{suffix} {rhs}"
            );
        }
        if suffix.starts_with('i') {
            for op in ["/", "%"] {
                assert_eq!(
                    run(&format!("let n = {ty}.MIN {op} -1{suffix}"))
                        .unwrap_err()
                        .code,
                    "SHK-R001"
                );
            }
            assert_eq!(
                run(&format!("let n = -{ty}.MIN")).unwrap_err().code,
                "SHK-R001"
            );
        }
    }
}

#[test]
fn fallible_conversions_and_fixed_keys() {
    run(r#"
      assert "340282366920938463463374607431768211455".to_u128() == Some(U128.MAX)
      assert "340282366920938463463374607431768211456".to_u128().is_none()
      assert 255.to_u8() == Some(0xffu8)
      assert 256.to_u8().is_none()
      assert 256.to_i8().is_none()
      assert (-1).to_u32().is_none()
      assert U64.MAX.to_int().is_none()
      assert 0b10u32.to_int() == Some(2)
      assert 0o77i16.to_f64() == 63.0
      let m: Map[U128, String] = Map.new()
      assert m.insert(U128.MAX, "end").get(U128.MAX) == Some("end")
      let mut x = 1u16
      x += 2u16
      assert x == 3u16
    "#)
    .unwrap();
    for bad in [
        "128i8",
        "-129i8",
        "256u8",
        "-1u8",
        "0x1_00u8",
        "340282366920938463463374607431768211456u128",
        "1.0e6f16",
        "4.0e38bf16",
        "4.0e38f32",
    ] {
        assert_eq!(
            run(&format!("let x = {bad}")).unwrap_err().code,
            "SHK-L002",
            "{bad}"
        );
    }
    for bad in [
        "1u8 + Int.MAX",
        "1u8 + 1i8",
        "0i128 == 0i64",
        "1.0f32 + 1.0",
        "1.0f16 * 1.0bf16",
        "-(1u8)",
        "Tensor[F16,1]([1.0]) + Tensor[BF16,1]([1.0])",
    ] {
        assert!(
            run(&format!("let x = {bad}"))
                .unwrap_err()
                .code
                .starts_with("SHK-T"),
            "{bad}"
        );
    }
    assert_eq!(run("let x = 1u8 << 8u8").unwrap_err().code, "SHK-R001");
    assert_eq!(
        run("let x = 1u128 << U128.MAX").unwrap_err().code,
        "SHK-R001"
    );
}

#[test]
fn half_formats_round_directly_across_every_positive_finite_interval() {
    // Enumerate all representable nonnegative values via their signless
    // encoding, independently of the implementation's exponent calculation.
    for (dt, frac, bias, end) in [(Dtype::F16, 10, 15, 0x7c00), (Dtype::BF16, 7, 127, 0x7f80)] {
        let decode = |bits: i32| {
            let exponent = bits >> frac;
            let leading = if exponent > 0 { 1 << frac } else { 0 };
            let mantissa = leading + (bits & ((1 << frac) - 1));
            f64::from(mantissa) * 2f64.powi(exponent.max(1) - bias - frac)
        };
        for code in 0..end {
            let a = decode(code);
            let b = decode(code + 1);
            let mid = (a + b) / 2.;
            let upper = if code + 1 == end { f64::INFINITY } else { b };
            let even = if code % 2 == 0 { a } else { upper };
            assert_eq!(dt.round(a), a);
            assert_eq!(dt.round(mid.next_down()), a);
            assert_eq!(dt.round(mid.next_up()), upper);
            assert_eq!(dt.round(mid), even);
            assert_eq!(dt.round(-mid).to_bits(), (-even).to_bits());
        }
        assert!(dt.round(f64::NAN).is_nan());
        assert_eq!(dt.round(-0.).to_bits(), (-0f64).to_bits());
        assert_eq!(dt.round(f64::NEG_INFINITY), f64::NEG_INFINITY);
    }
}

#[test]
fn narrow_scalars_tensors_and_conversions_agree() {
    run(r#"
      let a: BF16 = 1.00390625bf16
      assert a == 1.0bf16 && a.to_f64() == 1.0
      assert (a + 0.00390625bf16) == a
      let b: F16 = 2049.0f16
      assert b == 2048.0f16 && b == 2049.0.to_f16()
      let c: F32 = 16777217.0f32
      assert c == 16777216.0.to_f32()
      assert !65520.0.to_f16().is_finite()
      assert !(65504.0f16 * 2.0f16).is_finite()
      let nan = 0.0bf16 / 0.0bf16
      assert nan != nan && !(nan < a)
      assert [b,-b].sorted() == [-b,b]
      assert Tensor[BF16,1,1].from_csv("4e38").is_err()
      assert Tensor[F16,1,1].from_csv("65520").is_err()
      let x = Tensor[BF16,1,2]([1.00390625, 1.01171875])
      assert x.data() == [1.0, 1.015625]
      assert x.matmul(x.transpose()).data() == [2.03125]
      assert (x * x).data() == [1.0, 1.03125]
      let p = Tensor[F16,1,1]([3.0])
      assert p.solve(p) == Ok(Tensor[F16,1,1]([1.0]))
      assert p.grad(fn(t: Tensor[F16,1,1]) { (t * t).sum() }) == Ok(Tensor[F16,1,1]([6.0]))
      assert 1.0.grad(fn(t: F64) { t.to_bf16().to_f64() }).is_err()
    "#)
    .unwrap();
}

#[test]
fn width_names_do_not_shadow_existing_user_declarations() {
    let program = parse(
        r#"
        struct F32 { n: Int }
        enum I8 { MAX }
        fn main() {
          let p: F32 = F32 { n: 3 }
          assert p.n == 3
          let v: I8 = I8.MAX
          assert v == MAX
        }
    "#,
    )
    .unwrap();
    check(&program).unwrap().run(&mut vec![]).unwrap();
}

#[test]
fn local_values_shadow_width_limits_only_in_their_scope() {
    let source = r#"
        struct Limits { MIN: Int, MAX: Int }
        fn upper(U128: Limits) -> Int { U128.MAX }
        fn main() effects { Console } {
            println(I8.MIN)
            {
                let I8 = Limits { MIN: 17, MAX: 23 }
                println(I8.MIN)
                println(upper(I8))
                let capture = fn() { I8.MAX }
                println(capture())
            }
            println(I8.MAX)
        }
    "#;
    let program = shiki_syntax::load(source, |_, _| unreachable!()).unwrap();
    let mut out = vec![];
    check(&program).unwrap().run(&mut out).unwrap();
    assert_eq!(out, b"-128\n17\n23\n23\n127\n");
    assert!(run("let U8 = 42; println(U8.MIN)").is_err());
}

#[test]
fn narrow_floats_display_the_shortest_decimal_of_their_width() {
    let out = run(r#"
        println(0.1f32)
        println(1.0f32 / 3.0f32)
        println((0.1f16, 1.0f16 / 3.0f16, 0.1bf16, 65504.0f16, 1.0e-7f32))
        println([Some(0.2f32)])
        println(Tensor[F16, 2]([0.1, 0.2]))
        println(format("{} {:.10}", 0.1f32, 0.1f32))
        println(0.3f32.to_string())
    "#)
    .unwrap();
    assert_eq!(
        out,
        "0.1\n0.33333334\n(0.1, 0.3333, 0.1, 65500, 0.0000001)\n[Some(0.2)]\n\
         Tensor[F16, 2] [0.1, 0.2]\n0.1 0.1000000015\n0.3\n"
    );
    // Every F16 value reads back from the digits it shows.
    for bits in (0u16..0x7c00).step_by(7) {
        let x = f64::from(f32::from_bits(u32::from(bits) << 13) * 2f32.powi(-112));
        let shown = Dtype::F16.shortest(x);
        assert_eq!(Dtype::F16.round(shown), x, "{bits:#x}");
    }
}

#[test]
fn total_cmp_orders_every_float_including_signed_zero_and_infinity() {
    let out = run(r#"
        println((-0.0).total_cmp(0.0))
        println(0.0.total_cmp(-0.0))
        println(2.5.total_cmp(2.5))
        println((-1.0 / 0.0).total_cmp(-1.0e308))
        println(1.0f32.total_cmp(0.5f32))
        println((-0.0f16).total_cmp(0.0f16))
        println([3.0, -0.0, 1.0 / 0.0, 0.0, -2.0].sort_by(fn(a: F64, b: F64) { a.total_cmp(b) }))
    "#)
    .unwrap();
    assert_eq!(out, "-1\n1\n0\n-1\n1\n-1\n[-2, -0, 0, 3, inf]\n");
}
