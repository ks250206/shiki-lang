//! Emit typed C# records and a codec pair for each distinct nested type.
//! Numeric arrays at the top level retain the original direct ABI.
use super::*;

pub(super) fn composite(ty: &Ty) -> bool {
    match ty {
        Ty::Array(t) => !matches!(**t, Ty::Int | Ty::F64 | Ty::Narrow(Dtype::F32)),
        Ty::Fixed(_)
        | Ty::Narrow(Dtype::F16 | Dtype::BF16)
        | Ty::Map(..)
        | Ty::Set(_)
        | Ty::Named(..)
        | Ty::Option(_)
        | Ty::Result(..) => true,
        _ => false,
    }
}

// The wire ABI also uses byte buffers for value types such as ValueTuple.
pub(super) fn is_reference_type(ty: &Ty) -> bool {
    match ty {
        Ty::String | Ty::Array(_) | Ty::Map(..) | Ty::Set(_) | Ty::Option(_) | Ty::Result(..) => {
            true
        }
        Ty::Named(name, _) => name != TUPLE,
        _ => false,
    }
}

pub(super) fn managed(ty: &Ty) -> String {
    match ty {
        Ty::Unit => "Unit".into(),
        Ty::Int => "long".into(),
        Ty::F64 => "double".into(),
        Ty::Fixed(w) => match w {
            Width::I8 => "sbyte",
            Width::I16 => "short",
            Width::I32 => "int",
            Width::I128 => "global::System.Int128",
            Width::U8 => "byte",
            Width::U16 => "ushort",
            Width::U32 => "uint",
            Width::U64 => "ulong",
            Width::U128 => "global::System.UInt128",
        }
        .into(),
        Ty::Named(n, ts) if n == TUPLE => tuple(ts, managed),
        Ty::Map(k, v) => format!("({}, {})[]", managed(k), managed(v)),
        Ty::Narrow(_) => "float".into(),
        Ty::Bool => "bool".into(),
        Ty::Char => "Rune".into(),
        Ty::String => "string".into(),
        Ty::Named(name, _) => local(name),
        Ty::Set(t) | Ty::Array(t) => format!("{}[]", managed(t)),
        Ty::Option(t) => format!("Option<{}>", managed(t)),
        Ty::Result(ok, err) => format!("Result<{}, {}>", managed(ok), managed(err)),
        _ => unreachable!("validated composite"),
    }
}

fn declaration(module: &mut String, adt: &Adt, class: &str) -> Fallible<()> {
    let name = &adt.name;
    let invalid = |n: &str| unsupported(Span::default(), format!("reserved C# boundary name {n}"));
    if name == class
        || matches!(
            name.as_str(),
            "CallException"
                | "Buffer"
                | "CheckAbi"
                | "Release"
                | "ReleaseError"
                | "Utf8"
                | "Library"
                | "FreeBytes"
                | "FreeI64"
                | "FreeF32"
                | "FreeF64"
                | "FreeError"
                | "Load"
                | "Bind"
                | "Check"
                | "Take"
                | "ReadArray"
                | "Encode"
                | "Decode"
                | "Rune"
                | "BinaryReader"
                | "BinaryWriter"
                | "MemoryStream"
                | "Action"
                | "Func"
                | "Marshal"
                | "Delegate"
                | "Exception"
                | "UTF8Encoding"
                | "InvalidDataException"
                | "ArgumentNullException"
                | "ArgumentException"
                | "Path"
                | "File"
                | "AppContext"
                | "Convert"
                | "SHA256"
                | "StringComparison"
                | "BadImageFormatException"
                | "NativeLibrary"
                | "IntPtr"
                | "CallingConvention"
                | "LayoutKind"
                | "StructLayout"
                | "UnmanagedFunctionPointer"
                | "In"
        )
        || ["Fn", "Call", "Read", "Write"].iter().any(|prefix| {
            name.strip_prefix(prefix)
                .is_some_and(|s| s.parse::<usize>().is_ok())
        })
    {
        return Err(invalid(name));
    }
    match &adt.kind {
        AdtKind::Record(fields) => {
            let params = fields
                .iter()
                .map(|(k, t)| format!("{} @{k}", managed(t)))
                .collect::<Vec<_>>()
                .join(", ");
            writeln!(module, "    public sealed record {name}({params});").unwrap();
        }
        AdtKind::Enum(cases) => {
            writeln!(
                module,
                "    public abstract record {name}\n    {{\n        private {name}() {{ }}"
            )
            .unwrap();
            for (tag, fields) in cases {
                if tag == name
                    || matches!(
                        tag.as_str(),
                        "Equals"
                            | "GetHashCode"
                            | "PrintMembers"
                            | "ToString"
                            | "EqualityContract"
                            | "Clone"
                    )
                {
                    return Err(invalid(tag));
                }
                let params = fields
                    .iter()
                    .enumerate()
                    .map(|(i, t)| format!("{} Item{i}", managed(t)))
                    .collect::<Vec<_>>()
                    .join(", ");
                writeln!(
                    module,
                    "        public sealed record {tag}({params}) : {name};"
                )
                .unwrap();
            }
            module.push_str("    }\n");
        }
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Codecs {
    types: Vec<Ty>,
    prelude: bool,
}

impl Codecs {
    /// Emit `composite.cs.in` (which defines `public readonly record struct Unit;`)
    /// even when no composite wire codecs are needed (#428).
    pub(super) fn require_prelude(&mut self) {
        self.prelude = true;
    }

    pub(super) fn id(&mut self, ty: &Ty) -> usize {
        if let Some(i) = self.types.iter().position(|t| t == ty) {
            return i;
        }
        self.types.push(ty.clone());
        self.types.len() - 1
    }

    pub(super) fn emit(&mut self, module: &mut String, defs: &[Adt], class: &str) -> Fallible<()> {
        if self.types.is_empty() && !self.prelude {
            return Ok(());
        }
        module.push_str(include_str!("composite.cs.in"));
        for adt in defs {
            declaration(module, adt, class)?;
        }
        let mut i = 0;
        while i < self.types.len() {
            let ty = self.types[i].clone();
            let name = managed(&ty);
            let (write, read) = self.codec(&ty, defs);
            writeln!(
                module,
                "
    private static void Write{i}(BinaryWriter w, {name} v)
    {{
        {write}
    }}
    private static {name} Read{i}(BinaryReader r) => {read};"
            )
            .unwrap();
            i += 1;
        }
        Ok(())
    }

    fn codec(&mut self, ty: &Ty, defs: &[Adt]) -> (String, String) {
        let name = managed(ty);
        let check = "ArgumentNullException.ThrowIfNull(v);";
        let scalar = |method: &str| ("w.Write(v);".to_string(), format!("r.{method}()"));
        match ty {
            Ty::Int => scalar("ReadInt64"),
            Ty::F64 => scalar("ReadDouble"),
            Ty::Fixed(Width::I128 | Width::U128) => (
                "w.Write(unchecked((ulong)v)); w.Write(unchecked((ulong)(v >> 64)));".into(),
                format!("unchecked(({name})r.ReadUInt64() | (({name})r.ReadUInt64() << 64))"),
            ),
            Ty::Fixed(Width::I8) => scalar("ReadSByte"),
            Ty::Fixed(Width::U8) => scalar("ReadByte"),
            Ty::Fixed(w) => scalar(&format!(
                "Read{}Int{}",
                if w.suffix().starts_with('u') { "U" } else { "" },
                &w.suffix()[1..]
            )),
            Ty::Narrow(_) => scalar("ReadSingle"),
            Ty::Bool => scalar("ReadBoolean"),
            Ty::Char => (
                "w.Write((uint)v.Value);".into(),
                "new Rune(r.ReadUInt32())".into(),
            ),
            Ty::Unit => (String::new(), "default".into()),
            Ty::String => (
                format!("{check} var b = Utf8.GetBytes(v); w.Write((uint)b.Length); w.Write(b);"),
                "Utf8.GetString(r.ReadBytes(checked((int)r.ReadUInt32())))".into(),
            ),
            Ty::Named(n, ts) if n == TUPLE => {
                let mut write = String::new();
                let mut read = Vec::new();
                for (i, t) in ts.iter().enumerate() {
                    let id = self.id(t);
                    write!(write, "Write{id}(w, v.Item{}); ", i + 1).unwrap();
                    read.push(format!("Read{id}(r)"));
                }
                (write, format!("({})", read.join(", ")))
            }
            Ty::Map(k, v) => self.codec(
                &Ty::Array(Box::new(Ty::Named(
                    TUPLE.into(),
                    vec![*k.clone(), *v.clone()],
                ))),
                defs,
            ),
            Ty::Set(t) | Ty::Array(t) => {
                let id = self.id(t);
                (
                    format!(
                        "{check} w.Write((uint)v.Length); foreach (var x in v) Write{id}(w, x);"
                    ),
                    format!("ReadArray(r, Read{id})"),
                )
            }
            Ty::Named(..) => match &defs.iter().find(|d| d.name == name).unwrap().kind {
                AdtKind::Record(fields) => {
                    let mut write = check.to_owned();
                    let mut args = Vec::new();
                    for (field, ty) in fields {
                        let id = self.id(ty);
                        write!(write, "\n        Write{id}(w, v.@{field});").unwrap();
                        args.push(format!("Read{id}(r)"));
                    }
                    (write, format!("new {name}({})", args.join(", ")))
                }
                AdtKind::Enum(cases) => {
                    let cases = cases
                        .iter()
                        .map(|(tag, ts)| {
                            (
                                tag.as_str(),
                                ts.iter()
                                    .enumerate()
                                    .map(|(i, t)| (format!("Item{i}"), t))
                                    .collect(),
                            )
                        })
                        .collect();
                    self.variants(&name, cases)
                }
            },
            Ty::Option(t) => self.variants(
                &name,
                vec![("None", vec![]), ("Some", vec![("Value".into(), t)])],
            ),
            Ty::Result(t, e) => self.variants(
                &name,
                vec![
                    ("Ok", vec![("Value".into(), t)]),
                    ("Err", vec![("Error".into(), e)]),
                ],
            ),
            _ => unreachable!("validated C# boundary"),
        }
    }

    fn variants(&mut self, name: &str, cases: Vec<(&str, Vec<(String, &Ty)>)>) -> (String, String) {
        let mut write =
            String::from("ArgumentNullException.ThrowIfNull(v);\n        switch (v)\n        {\n");
        let mut read = String::from("r.ReadUInt32() switch\n    {\n");
        for (i, (tag, fields)) in cases.into_iter().enumerate() {
            write!(write, "            case {name}.{tag} x: w.Write({i}u);").unwrap();
            let mut args = Vec::new();
            for (field, t) in fields {
                let id = self.id(t);
                write!(write, " Write{id}(w, x.{field});").unwrap();
                args.push(format!("Read{id}(r)"));
            }
            write.push_str(" break;\n");
            writeln!(
                read,
                "        {i} => new {name}.{tag}({}),",
                args.join(", ")
            )
            .unwrap();
        }
        write.push_str(
            "            default: throw new ArgumentException(\"Invalid Shiki case\");\n        }",
        );
        read.push_str("        _ => throw new InvalidDataException(\"Invalid Shiki tag\")\n    }");
        (write, read)
    }
}
