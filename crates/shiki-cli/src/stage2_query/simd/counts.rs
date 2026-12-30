//! The value of a lane count that is a named constant, as in
//! `Simd[Int, LANES]` or `Simd[Int, sizes.LANES]`.
use super::{Source, tokens};
use crate::stage2_query::AnalysisModuleInput;
use shiki_syntax::{Constant, Import, Kind, Literal};
use std::{cell::OnceCell, collections::HashMap};

pub struct Constants<'a> {
    modules: &'a [AnalysisModuleInput],
    files: Vec<OnceCell<(Source<'a>, Vec<Import>)>>,
    /// `None` also marks a constant that is being read, so a cycle ends.
    values: HashMap<(usize, String), Option<i64>>,
}

impl<'a> Constants<'a> {
    pub fn new(modules: &'a [AnalysisModuleInput]) -> Self {
        Self {
            modules,
            files: modules.iter().map(|_| OnceCell::new()).collect(),
            values: HashMap::new(),
        }
    }

    /// The integer that `name` means in the module `file`. `None` if it is
    /// not a constant, or one that needs more than arithmetic.
    pub fn value(&mut self, file: usize, name: &str) -> Option<i64> {
        let key = (file, name.to_owned());
        if let Some(value) = self.values.get(&key) {
            return *value;
        }
        self.values.insert(key.clone(), None);
        let value = self.read(file, name);
        self.values.insert(key, value);
        value
    }

    fn read(&mut self, file: usize, name: &str) -> Option<i64> {
        let source = &self.modules[file].source;
        let (code, imports) = self.files[file].get_or_init(|| {
            let imports = crate::imports::parse_imports(source).unwrap_or_default();
            (tokens(source), imports)
        });
        let import = match name.rsplit_once('.') {
            Some((module, _)) => imports
                .iter()
                .find(|i| i.names.is_empty() && i.alias.text == module),
            None => {
                let declared = (0..code.tokens.len())
                    .find(|&i| code.top(i) && code.word(i) == "const" && code.word(i + 1) == name);
                if let Some(at) = declared {
                    let (ty, parts) = expression(code, at + 2)?;
                    let mut text = String::new();
                    for part in parts {
                        text += &match part {
                            Part::Text(t) => t,
                            Part::Name(n) => format!("({})", self.value(file, &n)?),
                        };
                        text.push(' ');
                    }
                    // The seed folds it, with its own rules for overflow.
                    let folded = format!("const VALUE: {ty} = {text}\nfn main() {{}}\n");
                    let program = shiki_syntax::parse_file(&folded, 0).ok()?;
                    return match program.consts.first()?.value {
                        Constant::Literal(Literal::Int(n)) => Some(n),
                        _ => None,
                    };
                }
                let named = |i: &&Import| i.names.iter().any(|n| n.text == name);
                imports.iter().find(named)
            }
        }?;
        let target = module(self.modules, file, &import.path)?;
        let name = name.rsplit('.').next()?;
        self.value(target, name)
    }
}

enum Part {
    Text(String),
    /// Another constant.
    Name(String),
}

/// The type and the arithmetic of a constant, from the token after its name.
fn expression(code: &Source<'_>, at: usize) -> Option<(String, Vec<Part>)> {
    let (ty, mut i) = match (code.word(at), code.word(at + 2)) {
        ("=", _) => ("Int", at + 1),
        (":", "=") => (code.word(at + 1), at + 3),
        _ => return None,
    };
    let mut parts = Vec::new();
    let (mut open, mut operand) = (0, true);
    loop {
        let word = code.word(i);
        let kind = code.tokens.get(i).map(|t| t.kind);
        match word {
            "-" if operand => {}
            "(" if operand => open += 1,
            ")" if !operand && open > 0 => open -= 1,
            _ if operand && kind == Some(Kind::Int) => operand = false,
            _ if operand && kind == Some(Kind::Ident) => {
                let mut name = word.to_owned();
                while code.word(i + 1) == "." {
                    name = format!("{name}.{}", code.word(i + 2));
                    i += 2;
                }
                parts.push(Part::Name(name));
                operand = false;
                i += 1;
                continue;
            }
            "+" | "-" | "*" | "/" | "%" | "<<" | ">>" | "&" | "|" | "^" if !operand => {
                operand = true;
            }
            // The next declaration. Anything else, such as a call, continues
            // the expression.
            _ => {
                let next = kind != Some(Kind::Symbol) || matches!(word, "@" | ";");
                return (next && !operand && open == 0 && word != "as")
                    .then(|| (ty.to_owned(), parts));
            }
        }
        parts.push(Part::Text(word.to_owned()));
        i += 1;
    }
}

/// The module that `import path` means in the module `from`: the rules of
/// `build_package_tables` and `resolve_target` in compiler/resolve.shiki.
fn module(modules: &[AnalysisModuleInput], from: usize, path: &str) -> Option<usize> {
    let key = |i: usize| modules[i].key.split('\0').next().unwrap_or("");
    let tags = |i: usize| modules[i].key.split('\0').skip(1);
    let own = |i: usize| {
        tags(i)
            .filter(|t| i > 0 && !t.starts_with("alias=") && !t.starts_with("name="))
            .find_map(|t| t.split_once('#'))
    };
    let at = |path: &str| (1..modules.len()).find(|&i| key(i) == path);
    if path.starts_with("std.") || path.starts_with("wit.") {
        return at(path);
    }
    let owner = own(from).map_or("", |(_, id)| id);
    let spelled = |local: &str, id: &str| {
        let alias = format!("alias={local}#{id}");
        (1..modules.len()).find(|&i| tags(i).any(|t| t == alias))
    };
    let mut edges = tags(0)
        .flat_map(|t| t.split(','))
        .filter_map(|e| e.split_once('='))
        .peekable();
    if edges.peek().is_none() {
        return spelled(path, owner).or_else(|| at(path));
    }
    let (first, rest) = path.split_once('.').unwrap_or((path, "lib"));
    let edge = format!("{owner}:{first}");
    let (id, local) = edges
        .find(|(from, _)| *from == edge)
        .map_or((owner, path), |(_, to)| (to, rest));
    (1..modules.len())
        .find(|&i| own(i).unwrap_or((key(i), "")) == (local, id))
        .or_else(|| spelled(local, id))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(modules: &[(&str, &str)], name: &str) -> Option<i64> {
        let modules: Vec<_> = modules
            .iter()
            .map(|(key, source)| AnalysisModuleInput {
                key: (*key).into(),
                path: "m.shiki".into(),
                source: (*source).into(),
            })
            .collect();
        Constants::new(&modules).value(0, name)
    }

    #[test]
    fn arithmetic_is_folded_and_the_rest_is_left_alone() {
        let source = "const A: Int = 1_0\nconst B = -(A + 0x02) * 2\nconst C: Int = D\nconst D: Int = C\n\
            const E: Int = f(2)\nconst F: String = \"3\"\nconst G: Int = A as Int\nconst H: Int = 9223372036854775807 + 1\n\
            fn g[const Z: Nat](x: Array[Int, Z]) -> Int { const Y: Int = 3\n 1 }\n";
        let value = |name| value(&[("@", source)], name);
        assert_eq!(value("A"), Some(10));
        assert_eq!(value("B"), Some(-24));
        for name in ["C", "D", "E", "F", "G", "H", "Y", "Z", "f", "m.A"] {
            assert_eq!(value(name), None, "{name}");
        }
    }

    #[test]
    fn imports_reach_the_modules_that_the_checker_reads() {
        let entry = "import dep\nimport dep.sizes\nimport own.{N}\nimport own as other\nconst ALL: Int = dep.N * 100 + sizes.N * 10 + N\n";
        let own = "pub const N: Int = 3\n";
        let lib = "pub import sizes.{N}\n";
        let sizes = "import base.{B}\npub const N: Int = B + 1\n";
        let base = "pub const B: Int = 1\n";
        // The keys of the commands, and those of the language server.
        let edges = [
            ("@\0:dep=1,1:base=2", entry),
            ("own", own),
            ("dep\0lib#1", lib),
            ("dep.sizes\0sizes#1", sizes),
            ("#2.lib\0lib#2", base),
        ];
        let tags = [
            ("@", entry),
            ("own", own),
            ("dep\0lib#1", lib),
            ("dep.sizes\0sizes#1\0alias=sizes#1", sizes),
            ("#2.lib\0lib#2\0name=base\0alias=base#1", base),
        ];
        for modules in [edges, tags] {
            assert_eq!(value(&modules, "ALL"), Some(223));
            assert_eq!(value(&modules, "other.N"), Some(3));
            assert_eq!(value(&modules, "own.N"), None);
        }
    }
}
