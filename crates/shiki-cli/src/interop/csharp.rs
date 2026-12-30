//! Generate matching C ABI entry points and .NET delegates from one checked
//! signature. All buffers have element counts, including UTF-8 byte strings.
use super::*;
mod types;
use types::{Codecs, composite, managed};

struct Binding {
    public: String,
    rust: &'static str,
    wire: &'static str,
    release: Option<&'static str>,
}

fn binding(f: &Export<'_>, ty: &Ty, result: bool) -> Fallible<Binding> {
    if composite(ty) {
        return Ok(Binding {
            public: managed(ty),
            rust: "u8",
            wire: "byte",
            release: Some("FreeBytes"),
        });
    }
    let (public, rust, wire, release) = match ty {
        Ty::Unit if result => ("void", "u8", "byte", None),
        Ty::Unit => ("Unit", "u8", "byte", None),
        Ty::Int => ("long", "i64", "long", None),
        Ty::F64 => ("double", "f64", "double", None),
        Ty::Narrow(Dtype::F32) => ("float", "f32", "float", None),
        Ty::Bool => ("bool", "u8", "byte", None),
        Ty::Char => ("Rune", "u32", "uint", None),
        Ty::String => ("string", "u8", "byte", Some("FreeBytes")),
        Ty::Array(t) if **t == Ty::Int => ("long[]", "i64", "long", Some("FreeI64")),
        Ty::Array(t) if **t == Ty::F64 => ("double[]", "f64", "double", Some("FreeF64")),
        Ty::Array(t) if **t == Ty::Narrow(Dtype::F32) => {
            ("float[]", "f32", "float", Some("FreeF32"))
        }
        _ => return Err(f.invalid(format!("unsupported C# boundary type {ty}"))),
    };
    Ok(Binding {
        public: public.into(),
        rust,
        wire,
        release,
    })
}

fn export(
    source: &mut String,
    module: &mut String,
    index: usize,
    f: &Export<'_>,
    codecs: &mut Codecs,
) -> Fallible<()> {
    let mut native = String::new();
    let mut delegate = String::new();
    let mut args = Vec::new();
    let mut invoke = String::new();
    let mut decode = String::new();
    let mut prepare = String::new();

    for (i, t) in f.params.iter().enumerate() {
        let Binding {
            public,
            rust,
            wire,
            release,
        } = binding(f, t, false)?;
        args.push(format!("{public} a{i}"));
        if release.is_some() {
            write!(native, "a{i}: *const {rust}, n{i}: usize, ").unwrap();
            write!(delegate, "[In] {wire}[] a{i}, nuint n{i}, ").unwrap();
            writeln!(decode, "let a{i} = copy_input(a{i}, n{i})?;").unwrap();
            if types::is_reference_type(t) {
                writeln!(prepare, "        ArgumentNullException.ThrowIfNull(a{i});").unwrap();
            }
            if composite(t) {
                let id = codecs.id(t);
                writeln!(prepare, "        byte[] b{i} = Encode(a{i}, Write{id});").unwrap();
                write!(invoke, "b{i}, (nuint)b{i}.Length, ").unwrap();
                writeln!(decode, "let a{i}: {} = wire_decode(&a{i})?;", rust_type(t)).unwrap();
            } else if *t == Ty::String {
                writeln!(prepare, "        byte[] b{i} = Utf8.GetBytes(a{i});").unwrap();
                write!(invoke, "b{i}, (nuint)b{i}.Length, ").unwrap();
                writeln!(
                    decode,
                    "let a{i} = String::from_utf8(a{i}).map_err(|_| \"invalid UTF-8\")?;"
                )
                .unwrap();
            } else {
                write!(invoke, "a{i}, (nuint)a{i}.Length, ").unwrap();
            }
        } else {
            write!(native, "a{i}: {rust}, ").unwrap();
            write!(delegate, "{wire} a{i}, ").unwrap();
            match t {
                Ty::Unit => {
                    codecs.require_prelude();
                    write!(invoke, "(byte)0, ").unwrap();
                    writeln!(decode, "let _ = a{i}; let a{i} = ();").unwrap();
                }
                Ty::Bool => {
                    write!(invoke, "a{i} ? (byte)1 : (byte)0, ").unwrap();
                    writeln!(decode, "let a{i} = match a{i} {{ 0 => false, 1 => true, _ => return Err(\"invalid Bool\".into()) }};").unwrap();
                }
                Ty::Char => {
                    write!(invoke, "(uint)a{i}.Value, ").unwrap();
                    writeln!(
                        decode,
                        "let a{i} = char::from_u32(a{i}).ok_or(\"invalid Unicode scalar\")?;"
                    )
                    .unwrap();
                }
                _ => write!(invoke, "a{i}, ").unwrap(),
            }
        }
    }

    let Binding {
        public,
        rust,
        wire,
        release,
    } = binding(f, f.result, true)?;
    let (out, managed_out, returned) = if let Some(free) = release {
        let take = format!("Take<{wire}>(result, Marshal.Copy, {free})");
        let value = if composite(f.result) {
            format!("Decode({take}, Read{})", codecs.id(f.result))
        } else if *f.result == Ty::String {
            format!("Utf8.GetString({take})")
        } else {
            take
        };
        (format!("OwnedBuffer<{rust}>"), "Buffer", value)
    } else {
        let value = match f.result {
            Ty::Unit => "",
            Ty::Char => "new Rune(result)",
            Ty::Bool => "result != 0",
            _ => "result",
        };
        (rust.into(), wire, value.into())
    };
    let encoded = match f.result {
        Ty::Unit => "0u8",
        Ty::Bool => "u8::from(result)",
        Ty::Char => "u32::from(result)",
        Ty::String => "crate::OwnedBuffer::new(result.into_bytes())",
        t if composite(t) => "wire_encode(&result)?",
        Ty::Array(_) => "crate::OwnedBuffer::new(result)",
        _ => "result",
    };
    let symbol = format!("shiki_cs_call_{index}");
    writeln!(
        source,
        r#"
#[unsafe(no_mangle)]
unsafe extern "C" fn {symbol}({native}out: *mut {out}) -> *mut c_char {{
    unsafe {{ foreign(out, || {{
        use api::*;
        {decode}
        let result: {} = {};
        Ok({encoded})
    }}) }}
}}"#,
        rust_type(f.result),
        f.call()
    )
    .unwrap();
    writeln!(
        module,
        r#"
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    private delegate nint Fn{index}({delegate}out {managed_out} result);
    private static readonly Fn{index} Call{index} = Bind<Fn{index}>("{symbol}");

    public static {public} @{}({})
    {{
{prepare}        Check(Call{index}({invoke}out var result));"#,
        f.name,
        args.join(", ")
    )
    .unwrap();
    if !returned.is_empty() {
        writeln!(module, "        return {returned};").unwrap();
    }
    module.push_str("    }\n");
    Ok(())
}

/// `Shiki` and the file stem in PascalCase. Other characters than ASCII
/// letters and digits only separate words, and a word keeps its own capitals:
/// `api_bind` is `ShikiApiBind`, and `HTTPApi-v2` is `ShikiHTTPApiV2`.
fn class_name(path: &Path) -> String {
    // The prefix also protects C# keywords and file names beginning with digits.
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("Api");
    let mut name = String::from("Shiki");
    let mut last = '_';
    for word in stem
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
    {
        // `v1_2` and `v12` are different names.
        if last.is_ascii_digit() && word.starts_with(|c: char| c.is_ascii_digit()) {
            name.push('_');
        }
        name.push(word.as_bytes()[0].to_ascii_uppercase().into());
        name.push_str(&word[1..]);
        last = word.chars().last().expect("a word");
    }
    if last == '_' {
        name.push_str("Api");
    }
    name
}

pub(super) fn build(checked: &Checked<'_>, api: &[Export<'_>], path: &Path) -> Fallible<Artifact> {
    let defs = adts(checked, api)?;
    let mut source = library(checked)?;
    source.push_str(include_str!("native.rs.in"));
    source.push_str(include_str!("foreign.rs.in"));
    source.push_str(include_str!("csharp.rs.in"));
    source.push_str(include_str!("wire.rs.in"));
    source.push_str("pub type HostHalf = f32;\n");
    tuples(&mut source, api, &defs, true);
    source.push_str("mod api {\n");
    native_types(&mut source, &defs, true);
    source.push_str("}\n");
    let mut codecs = Codecs::default();
    let mut module = String::from(include_str!("csharp.cs.in"));
    for (i, f) in api.iter().enumerate() {
        export(&mut source, &mut module, i, f, &mut codecs)?;
    }
    codecs.emit(&mut module, &defs, &class_name(path))?;
    module.push_str("}\n");
    let binary = direct::compile_library(api, &defs, true, &source)?;
    let name = binary_name(&binary, std::env::consts::DLL_EXTENSION);
    let module = module
        .replace("__LIBRARY__", &name)
        .replace("__HASH__", &format!("{:x}", Sha256::digest(&binary)))
        .replace("__CLASS__", &class_name(path));
    Ok((module.into_bytes(), Some((name, binary))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn class_names_are_pascal_case() {
        for (file, name) in [
            ("api_bind.cs", "ShikiApiBind"),
            ("api-bind.cs", "ShikiApiBind"),
            ("dir/Calibration.cs", "ShikiCalibration"),
            ("apiBind.v2.cs", "ShikiApiBindV2"),
            ("__api--_bind__.cs", "ShikiApiBind"),
            ("HTTP_api.cs", "ShikiHTTPApi"),
            ("2d_shapes.cs", "Shiki2dShapes"),
            ("v1_2.cs", "ShikiV1_2"),
            ("v12.cs", "ShikiV12"),
            ("class.cs", "ShikiClass"),
            ("測定_a.cs", "ShikiA"),
            ("測定.cs", "ShikiApi"),
            ("_.cs", "ShikiApi"),
        ] {
            assert_eq!(class_name(Path::new(file)), name, "{file}");
        }
    }
}
