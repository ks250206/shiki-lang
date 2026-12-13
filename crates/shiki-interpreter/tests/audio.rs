//! std.audio (ADR 0075): the Audio buffer, WAV decoding and encoding, and the
//! connection to std.dsp and std.plot. WAV files are built here byte by byte
//! and expected samples are computed independently of the module.
use shiki_interpreter::check;
use shiki_syntax::load;
use std::io::ErrorKind;

fn run_src(src: &str) -> String {
    let program = load(src, |_, _| Err(ErrorKind::NotFound.into())).unwrap();
    let mut out = Vec::new();
    check(&program)
        .unwrap_or_else(|e| panic!("{e:?}"))
        .run(&mut out)
        .unwrap_or_else(|e| panic!("{e:?}"));
    String::from_utf8(out).unwrap()
}

fn run(body: &str) -> String {
    run_src(&format!(
        "import std.audio\nimport std.bytes\nimport std.dsp\nimport std.plot\n\nfn main() -> Result[Unit, String] effects {{ Console }} {{\n{body}\n  Ok(())\n}}\n"
    ))
}

fn array(bytes: &[u8]) -> String {
    let items: Vec<String> = bytes.iter().map(|b| b.to_string()).collect();
    format!("[{}]", items.join(", "))
}

fn numbers(out: &str) -> Vec<f64> {
    out.lines()
        .map(|l| {
            l.trim()
                .parse()
                .unwrap_or_else(|_| panic!("not a number: {l}"))
        })
        .collect()
}

fn chunk(id: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = id.to_vec();
    out.extend((body.len() as u32).to_le_bytes());
    out.extend(body);
    if body.len() % 2 == 1 {
        out.push(0);
    }
    out
}

fn fmt_body(tag: u16, channels: u16, rate: u32, bits: u16) -> Vec<u8> {
    let block = channels * (bits / 8);
    let mut b = vec![];
    b.extend(tag.to_le_bytes());
    b.extend(channels.to_le_bytes());
    b.extend(rate.to_le_bytes());
    b.extend((rate * u32::from(block)).to_le_bytes());
    b.extend(block.to_le_bytes());
    b.extend(bits.to_le_bytes());
    b
}

fn extensible_body(sub: u16, channels: u16, rate: u32, bits: u16, valid: u16) -> Vec<u8> {
    let mut b = fmt_body(0xFFFE, channels, rate, bits);
    b.extend(22u16.to_le_bytes());
    b.extend(valid.to_le_bytes());
    b.extend(0u32.to_le_bytes());
    b.extend(sub.to_le_bytes());
    b.extend([
        0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
    ]);
    b
}

fn riff(chunks: &[Vec<u8>]) -> Vec<u8> {
    let body: Vec<u8> = chunks.concat();
    let mut out = b"RIFF".to_vec();
    out.extend(((body.len() + 4) as u32).to_le_bytes());
    out.extend(b"WAVE");
    out.extend(body);
    out
}

/// Integer samples of each format stored little endian.
fn pcm_data(bits: u16, values: &[i64]) -> Vec<u8> {
    let mut out = vec![];
    for &v in values {
        match bits {
            8 => out.push((v + 128) as u8),
            16 => out.extend((v as i16).to_le_bytes()),
            24 => out.extend(&(v as i32).to_le_bytes()[..3]),
            32 => out.extend((v as i32).to_le_bytes()),
            _ => unreachable!(),
        }
    }
    out
}

fn decode_samples(file: &[u8]) -> Vec<f64> {
    numbers(&run(&format!(
        "  let a = audio.decode_wav({})?\n  for x in a.samples {{ println(x) }}",
        array(file)
    )))
}

fn decode_error(file: &[u8]) -> String {
    run(&format!(
        "  match audio.decode_wav({}) {{\n    Ok(a) => println(\"ok\"),\n    Err(e) => println(e),\n  }}",
        array(file)
    ))
    .trim()
    .to_string()
}

#[test]
fn decodes_every_pcm_depth_with_reference_scaling() {
    for (bits, values) in [
        (8u16, vec![-128i64, -64, -1, 0, 1, 64, 127, 5]),
        (16, vec![-32768, -16384, -1, 0, 1, 16384, 32767, 12345]),
        (
            24,
            vec![-8388608, -4194304, -1, 0, 1, 4194304, 8388607, 1234567],
        ),
        (
            32,
            vec![
                -2147483648,
                -1073741824,
                -1,
                0,
                1,
                1073741824,
                2147483647,
                123456789,
            ],
        ),
    ] {
        let file = riff(&[
            chunk(b"fmt ", &fmt_body(1, 2, 44100, bits)),
            chunk(b"data", &pcm_data(bits, &values)),
        ]);
        let scale = (1i64 << (bits - 1)) as f64;
        let expected: Vec<f64> = values.iter().map(|&v| v as f64 / scale).collect();
        assert_eq!(decode_samples(&file), expected, "{bits}-bit");
    }
}

#[test]
fn decodes_ieee_float_including_subnormals_and_reports_header() {
    let values: [f32; 6] = [0.0, -0.0, 0.5, -0.75, 1.0e-40, 1.25];
    let data: Vec<u8> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
    let file = riff(&[
        chunk(b"fmt ", &fmt_body(3, 1, 48000, 32)),
        chunk(b"fact", &6u32.to_le_bytes()),
        chunk(b"data", &data),
    ]);
    let expected: Vec<f64> = values.iter().map(|&v| f64::from(v)).collect();
    let got = decode_samples(&file);
    assert_eq!(got, expected);
    assert!(got[1].is_sign_negative());
    let info = run(&format!(
        "  let i = audio.inspect_wav({})?\n  println(audio.bits_per_sample(i.format))\n  println(i.rate)\n  println(i.channels)\n  println(i.frames)",
        array(&file)
    ));
    assert_eq!(info, "32\n48000\n1\n6\n");
}

#[test]
fn skips_unknown_chunks_including_odd_sized_ones() {
    let list = chunk(b"LIST", b"INFOISFT\x05\x00\x00\x00shiki\x00");
    let junk = chunk(b"JUNK", &[0xAB; 7]);
    let file = riff(&[
        junk.clone(),
        chunk(b"fmt ", &fmt_body(1, 1, 8000, 16)),
        list,
        junk,
        chunk(b"data", &pcm_data(16, &[16384, -16384, 0])),
        chunk(b"cue ", &[1, 2, 3, 4]),
    ]);
    assert_eq!(decode_samples(&file), vec![0.5, -0.5, 0.0]);
}

#[test]
fn decodes_wave_format_extensible_pcm_and_float() {
    let pcm = riff(&[
        chunk(b"fmt ", &extensible_body(1, 2, 96000, 24, 20)),
        chunk(b"data", &pcm_data(24, &[4194304, -8388608])),
    ]);
    assert_eq!(decode_samples(&pcm), vec![0.5, -1.0]);
    let data: Vec<u8> = [0.25f32, -0.125]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect();
    let float = riff(&[
        chunk(b"fmt ", &extensible_body(3, 1, 22050, 32, 32)),
        chunk(b"data", &data),
    ]);
    assert_eq!(decode_samples(&float), vec![0.25, -0.125]);
    let mut bad_guid = extensible_body(1, 1, 8000, 16, 16);
    let last = bad_guid.len() - 1;
    bad_guid[last] = 0;
    let bad = riff(&[
        chunk(b"fmt ", &bad_guid),
        chunk(b"data", &pcm_data(16, &[0])),
    ]);
    assert!(decode_error(&bad).contains("subformat"));
    // valid = 0 means the whole container is significant.
    let whole = riff(&[
        chunk(b"fmt ", &extensible_body(1, 1, 8000, 16, 0)),
        chunk(b"data", &pcm_data(16, &[16385, -1])),
    ]);
    assert_eq!(
        decode_samples(&whole),
        vec![16385.0 / 32768.0, -1.0 / 32768.0]
    );
    // 24 valid bits left-justified in a 32-bit container: the low padding
    // byte is cleared even when a writer leaves garbage in it.
    let padded = riff(&[
        chunk(b"fmt ", &extensible_body(1, 1, 48000, 32, 24)),
        chunk(
            b"data",
            &pcm_data(32, &[(4194304 << 8) | 0x7F, (-8388608 << 8) | 0xFF, 0xFF]),
        ),
    ]);
    assert_eq!(decode_samples(&padded), vec![0.5, -1.0, 0.0]);
    let narrow_float = riff(&[
        chunk(b"fmt ", &extensible_body(3, 1, 8000, 32, 24)),
        chunk(b"data", &[0, 0, 0, 0]),
    ]);
    assert!(decode_error(&narrow_float).contains("valid bit depth"));
}

#[test]
fn ignores_a_trailing_partial_frame_and_lenient_riff_sizes() {
    let mut data = pcm_data(16, &[16384, -16384, 8192]);
    data.push(0x7F);
    let mut file = riff(&[
        chunk(b"fmt ", &fmt_body(1, 2, 8000, 16)),
        chunk(b"data", &data),
    ]);
    // Stereo frames are 4 bytes: 7 data bytes hold one whole frame.
    assert_eq!(decode_samples(&file), vec![0.5, -0.5]);
    // A streaming writer's placeholder RIFF size is bounded by the file.
    file[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(decode_samples(&file), vec![0.5, -0.5]);
}

#[test]
fn rejects_malformed_truncated_and_oversized_files_without_trapping() {
    let good_fmt = chunk(b"fmt ", &fmt_body(1, 1, 8000, 16));
    let good_data = chunk(b"data", &pcm_data(16, &[1, 2, 3, 4]));
    let good = riff(&[good_fmt.clone(), good_data.clone()]);
    let mut huge_data = b"data".to_vec();
    huge_data.extend(0xFFFF_FFF0u32.to_le_bytes());
    huge_data.extend([0, 0]);
    let mut huge_junk = b"JUNK".to_vec();
    huge_junk.extend(0x7FFF_FFFFu32.to_le_bytes());
    let mut short_fmt = b"fmt ".to_vec();
    short_fmt.extend(12u32.to_le_bytes());
    short_fmt.extend(&fmt_body(1, 1, 8000, 16)[..12]);
    let mut bad_block = fmt_body(1, 2, 8000, 16);
    bad_block[12] = 2;
    let mut nan = riff(&[
        chunk(b"fmt ", &fmt_body(3, 1, 8000, 32)),
        chunk(b"data", &f32::NAN.to_le_bytes()),
    ]);
    let cases: Vec<(Vec<u8>, &str)> = vec![
        (vec![], "shorter than the RIFF header"),
        (b"RIFX\0\0\0\0WAVE".to_vec(), "missing RIFF signature"),
        (b"RIFF\x04\0\0\0AVI ".to_vec(), "missing WAVE form type"),
        (riff(&[]), "missing fmt chunk"),
        (riff(std::slice::from_ref(&good_fmt)), "missing data chunk"),
        (
            riff(&[good_data.clone(), good_fmt.clone()]),
            "data chunk before fmt",
        ),
        (
            riff(&[good_fmt.clone(), good_fmt.clone(), good_data.clone()]),
            "duplicate fmt",
        ),
        (good[..good.len() - 3].to_vec(), "data chunk is truncated"),
        (
            riff(&[good_fmt.clone(), huge_data]),
            "data chunk is truncated",
        ),
        (riff(&[huge_junk]), "past the end"),
        (riff(&[short_fmt, good_data.clone()]), "shorter than 16"),
        (
            riff(&[chunk(b"fmt ", &fmt_body(2, 1, 8000, 4)), good_data.clone()]),
            "unsupported format tag 2",
        ),
        (
            riff(&[chunk(b"fmt ", &fmt_body(1, 1, 8000, 12)), good_data.clone()]),
            "unsupported PCM bit depth 12",
        ),
        (
            riff(&[chunk(b"fmt ", &fmt_body(3, 1, 8000, 64)), good_data.clone()]),
            "unsupported float bit depth 64",
        ),
        (
            riff(&[chunk(b"fmt ", &fmt_body(1, 0, 8000, 16)), good_data.clone()]),
            "channel count",
        ),
        (
            riff(&[
                chunk(b"fmt ", &fmt_body(1, 17, 8000, 16)),
                good_data.clone(),
            ]),
            "channel count",
        ),
        (
            riff(&[chunk(b"fmt ", &fmt_body(1, 1, 0, 16)), good_data.clone()]),
            "sample rate",
        ),
        (
            riff(&[chunk(b"fmt ", &bad_block), good_data.clone()]),
            "block align",
        ),
        (std::mem::take(&mut nan), "non-finite float sample"),
    ];
    for (file, expected) in cases {
        let got = decode_error(&file);
        assert!(got.contains(expected), "expected {expected:?}, got {got:?}");
    }
    // Values outside 0..255 are not bytes.
    let mut src = array(&good[..good.len() - 1]);
    src.replace_range(src.len() - 1.., ", 256]");
    let got = run(&format!(
        "  match audio.decode_wav({src}) {{\n    Ok(a) => println(\"ok\"),\n    Err(e) => println(e),\n  }}"
    ));
    assert!(got.contains("byte outside 0..255"), "{got}");
    // An explicit sample budget is enforced from the header, before decoding.
    let got = run(&format!(
        "  println(audio.decode_wav_with_limit({}, 3).is_err())\n  println(audio.decode_wav_with_limit({}, 4)?.samples.len())\n  println(audio.decode_wav_with_limit([], 0).is_err())",
        array(&good),
        array(&good)
    ));
    assert_eq!(got, "true\n4\ntrue\n");
}

/// The exact bytes a canonical writer produces.
fn reference_wav(tag: u16, channels: u16, rate: u32, bits: u16, data: &[u8]) -> Vec<u8> {
    let mut fmt = fmt_body(tag, channels, rate, bits);
    let mut chunks = vec![];
    if tag == 3 {
        fmt.extend(0u16.to_le_bytes());
        chunks.push(chunk(b"fmt ", &fmt));
        let frames = data.len() as u32 / u32::from(channels * bits / 8);
        chunks.push(chunk(b"fact", &frames.to_le_bytes()));
    } else {
        chunks.push(chunk(b"fmt ", &fmt));
    }
    chunks.push(chunk(b"data", data));
    riff(&chunks)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn encodes_canonical_headers_with_rounding_and_clamping() {
    let samples = "[0.0, 0.5, -0.5, 1.0, -1.0, 1.5, -2.0, 0.00001]";
    let input: [f64; 8] = [0.0, 0.5, -0.5, 1.0, -1.0, 1.5, -2.0, 0.00001];
    for (format, tag, bits) in [
        ("Pcm8", 1u16, 8u16),
        ("Pcm16", 1, 16),
        ("Pcm24", 1, 24),
        ("Pcm32", 1, 32),
        ("Float32", 3, 32),
    ] {
        let mut data = vec![];
        for &x in &input {
            let c = x.clamp(-1.0, 1.0);
            if tag == 3 {
                data.extend((c as f32).to_le_bytes());
            } else {
                let half = 1i64 << (bits - 1);
                let q = ((c * half as f64).round() as i64).min(half - 1);
                data.extend(pcm_data(bits, &[q]));
            }
        }
        // Two channels at 11025 Hz; Pcm8 data has an even length here.
        let expected = reference_wav(tag, 2, 11025, bits, &data);
        let got = run(&format!(
            "  let a = audio.new(11025, 2, {samples})?\n  println(bytes.hex(audio.encode_wav(a, audio.{format})?)?)"
        ));
        assert_eq!(got.trim(), hex(&expected), "{format}");
    }
    let got = run(
        "  let a = audio.mono(8000, [0.5, -0.5, 0.25])?\n  println(bytes.hex(audio.encode_wav_pcm16(a)?)? == bytes.hex(a.to_wav(audio.Pcm16)?)?)\n  println(bytes.hex(audio.encode_wav_f32(a)?)? == bytes.hex(a.to_wav(audio.Float32)?)?)\n  let odd = audio.encode_wav(a, audio.Pcm8)?\n  println(odd.len())\n  println(odd[4])",
    );
    // 3 data bytes are padded to 4: 44 + 4 bytes in all, RIFF size 40.
    assert_eq!(got, "true\ntrue\n48\n40\n");
}

#[test]
fn round_trips_every_format_mono_and_multichannel() {
    // Multiples of 2^-7 are exact in every format (except +1.0, which clamps
    // to the largest positive step).
    let got = run(r#"
  let formats = [audio.Pcm8, audio.Pcm16, audio.Pcm24, audio.Pcm32, audio.Float32]
  let grid = [0.0, 0.5, -0.5, 0.0078125, -1.0, 0.9921875, -0.25, 0.75, 0.125]
  for channels in [1, 3] {
    let a = audio.new(44100, channels, grid)?
    for f in formats {
      let b = audio.decode_wav(a.to_wav(f)?)?
      println(b.rate == 44100 && b.channels == channels && b.samples == grid)
    }
  }
  let ch = audio.from_channels(16000, [[0.1, 0.2, 0.3], [-0.1, -0.2, -0.3]])?
  for f in formats {
    let b = audio.decode_wav(ch.to_wav(f)?)?
    let step = 1.0 / (1 << (audio.bits_per_sample(f) - 1)).to_f64()
    let tolerance = match f {
      audio.Float32 => 1.0e-7,
      _ => 0.5 * step + 1.0e-12,
    }
    let mut worst = 0.0
    for i in 0..<6 { worst = worst.max((b.samples[i] - ch.samples[i]).abs()) }
    println(worst <= tolerance)
  }
  let full = audio.mono(8000, [1.0, -1.0])?
  println(audio.decode_wav(full.to_wav(audio.Pcm16)?)?.samples)
  println(audio.decode_wav(full.to_wav(audio.Float32)?)?.samples)
  let empty = audio.mono(8000, [])?
  println(audio.decode_wav(empty.to_wav(audio.Pcm24)?)?.frame_count())
"#);
    let lines: Vec<&str> = got.lines().collect();
    assert_eq!(lines.len(), 18, "{got}");
    assert!(lines[..15].iter().all(|l| *l == "true"), "{got}");
    assert_eq!(lines[15], "[0.999969482421875, -1]");
    assert_eq!(lines[16], "[1, -1]");
    assert_eq!(lines[17], "0");
}

#[test]
fn audio_values_keep_their_invariant_and_helpers_work() {
    let got = run(r#"
  println(audio.new(0, 1, []).is_err())
  println(audio.new(8000, 0, []).is_err())
  println(audio.new(8000, 17, []).is_err())
  println(audio.new(8000, 2, [0.0, 1.0, 2.0]).is_err())
  println(audio.new(8000, 1, [0.0, 0.0 / 0.0]).is_err())
  println(audio.new(8000, 1, [1.0 / 0.0]).is_err())
  println(audio.from_channels(8000, [[1.0], [1.0, 2.0]]).is_err())
  println(audio.from_channels(8000, []).is_err())
  println(audio.silence(8000, 2, audio.max_samples()).is_err())
  println(audio.sine(8000, 440.0, 1.0e9, 1.0).is_err())
  let a = audio.from_channels(4, [[1.0, 0.5, 0.0, -0.5, -1.0, 0.25], [0.0, 0.5, 1.0, 0.5, 0.0, 0.75]])?
  println(a.samples)
  println(a.frame_count())
  println(a.duration_secs())
  println(a.channel(1)?)
  println(a.channel(2).is_err())
  println(a.to_channels())
  println(a.to_mono()?.samples)
  println(a.frames(1, 3)?.samples)
  println(a.frames(4, 7).is_err())
  println(a.gain(2.0)?.peak())
  println(a.gain(0.0 / 0.0).is_err())
  println(audio.mono(1, [3.0, -3.0])?.rms())
  println(audio.mono(1, [1.0e200, -1.0e200])?.rms() == 1.0e200)
  let tiny = audio.mono(1, [5.0e-324, 0.0])?.rms()
  println(tiny.is_finite() && tiny > 0.0)
  println(a.map_channels(fn(x: Array[F64]) { x.reverse() })?.channel(0)?)
  println(a.map_channels(fn(x: Array[F64]) { [0.0] }).is_err())
  println(a.try_map_channels(fn(x: Array[F64]) { dsp.moving_average(x, 7) }).is_err())
  let s = audio.sine(8, 1.0, 1.0, 2.0)?
  println(s.frame_count())
  println(s.samples[2])
  println(audio.silence(100, 3, 5)?.samples.len())
"#);
    let lines: Vec<&str> = got.lines().collect();
    assert!(lines[..10].iter().all(|l| *l == "true"), "{got}");
    assert_eq!(
        &lines[10..],
        &[
            "[1, 0, 0.5, 0.5, 0, 1, -0.5, 0.5, -1, 0, 0.25, 0.75]",
            "6",
            "1.5",
            "[0, 0.5, 1, 0.5, 0, 0.75]",
            "true",
            "[[1, 0.5, 0, -0.5, -1, 0.25], [0, 0.5, 1, 0.5, 0, 0.75]]",
            "[0.5, 0.5, 0.5, 0, -0.5, 0.5]",
            "[0.5, 0.5, 0, 1]",
            "true",
            "2",
            "true",
            "3",
            "true",
            "true",
            "[0.25, -1, -0.5, 0, 0.5, 1]",
            "true",
            "true",
            "8",
            "2",
            "15",
        ][..],
        "{got}"
    );
}

#[test]
fn connects_to_dsp_and_plot_through_a_wav_file() {
    // 440 Hz plus a quieter 3 kHz tone, stored as 16-bit PCM, read back,
    // low-pass filtered at 1 kHz, analysed with Welch's PSD and plotted.
    let got = run(r#"
  let rate = 16000
  let low = audio.sine(rate, 440.0, 0.25, 0.5)?
  let high = audio.sine(rate, 3000.0, 0.25, 0.25)?
  let mut mix: Array[F64] = []
  for i in 0..<low.frame_count() { mix = mix.push(low.samples[i] + high.samples[i]) }
  let file = audio.mono(rate, mix)?.to_wav(audio.Pcm16)?
  let a = audio.decode_wav(file)?
  let bq = dsp.butterworth_lowpass(1000.0, a.rate.to_f64())?
  let filtered = a.map_channels(fn(x: Array[F64]) { dsp.filtfilt(x, bq) })?
  let opts = dsp.default_welch_options(512)?
  let before = dsp.welch_psd(a.samples, a.rate.to_f64(), opts)?
  let after = dsp.welch_psd(filtered.samples, a.rate.to_f64(), opts)?
  let mut best = 0
  for k in 0..<after.power.len() { if after.power[k] > after.power[best] { best = k } }
  println(after.frequencies[best])
  let k3 = 96
  println(before.frequencies[k3])
  println(after.power[k3] / before.power[k3] < 0.001)
  println(filtered.rms() < a.rms())
  let frames = dsp.stft_magnitude(filtered.samples, 256, 128)?
  println(frames.len())
  let mut db: Array[F64] = []
  for p in after.power { db = db.push(10.0 * (p + 1.0e-20).log10()) }
  let fig = plot.show("PSD", [plot.auto_panel("Hz", "dB", [plot.line("filtered", ("Hz", after.frequencies), ("dB", db))], false, false)?])?
  println(fig.len() > 100)
"#);
    let lines: Vec<&str> = got.lines().collect();
    let peak: f64 = lines[0].parse().unwrap();
    assert!((peak - 437.5).abs() < 1e-9, "{got}");
    assert_eq!(lines[1], "3000");
    assert_eq!(&lines[2..], &["true", "true", "30", "true"], "{got}");
}
