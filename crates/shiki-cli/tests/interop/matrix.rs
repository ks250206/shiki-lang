use matrix::api::*;
fn main() {
    let lo = (
        i8::MIN,
        i16::MIN,
        i32::MIN,
        i64::MIN,
        i128::MIN,
        0,
        0,
        0,
        0,
        0,
    );
    let hi = (
        i8::MAX,
        i16::MAX,
        i32::MAX,
        i64::MAX,
        i128::MAX,
        u8::MAX,
        u16::MAX,
        u32::MAX,
        u64::MAX,
        u128::MAX,
    );
    for x in [lo, hi] {
        assert_eq!(widths(x).unwrap(), x);
    }
    assert_eq!(halves((1.00048828125, 1.00390625)).unwrap(), (1.0, 1.0));
    assert_eq!(
        halves((2f32.powi(-24), f32::from_bits(1 << 16))).unwrap(),
        (2f32.powi(-24), f32::from_bits(1 << 16))
    );
    let (a, b) = halves((-0.0, f32::NAN)).unwrap();
    assert!(a.is_sign_negative() && b.is_nan());
    let x = Ok(Some(Message::Data(Packet {
        samples: vec![(-1, (1.5, 2.0))],
        groups: vec![("g".into(), (vec![1, 2], u128::MAX))],
    })));
    assert_eq!(relay(x.clone()).unwrap(), x);
}
