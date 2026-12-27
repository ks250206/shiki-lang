//! Join editor facts to the optional ADR 0421 projection by original spans.
//! The public lookup omits private implementations and generated methods
//! have no independent source location. Keep their application sites.
use super::{transport::Analysis, *};
use shiki_compiler::stage2_query::SourceLoc as Loc;

struct Implementation {
    site: Loc,
    interface: Option<Loc>,
    target: Option<Loc>,
    generated: bool,
}

impl Analysis {
    pub(super) fn lookup_name(&self, req: &lsp_server::Request) -> Option<&str> {
        if self.has_errors()
            || !matches!(
                req.method.as_str(),
                "textDocument/hover" | "textDocument/implementation"
            )
        {
            return None;
        }
        let decl = self.target(&req.params).map(|(_, decl)| decl).or_else(|| {
            let at = offset(&self.request.modules[0].source, &req.params["position"])?;
            self.derived_call(at).map(|(owner, _)| owner)
        })?;
        if !matches!(
            self.kind(decl),
            "trait" | "struct" | "enum" | "newtype" | "type" | "traitMethod"
        ) {
            return None;
        }
        if let Some(lookup) = &self.response.lookup
            && (self.kind(decl) != "type"
                || lookup.items.iter().any(|item| item.span == Some(decl)))
        {
            return None;
        }
        self.text(decl)
    }

    // A worker fact covers the full type expression. Select its nominal
    // head (including the qualifier), never a type argument or a namesake.
    fn head(&self, span: Loc) -> Option<Loc> {
        let head = self.text(span)?.split('[').next()?.trim_end();
        let end = span.start + head.len();
        let start = end - head.rsplit(['.', ':']).next()?.len();
        self.index.targets.get(&Loc { start, end, ..span }).copied()
    }

    fn impl_sites(&self) -> Vec<Implementation> {
        let mut sites = vec![];
        for fact in self.facts().iter().filter(|f| f.kind == "implements") {
            sites.push(Implementation {
                site: fact.span,
                interface: self.head(fact.span),
                target: self.head(fact.parent),
                generated: false,
            });
        }
        if self.has_errors() {
            return sites;
        }
        for s in &self.response.symbols {
            if !matches!(s.kind.as_str(), "struct" | "newtype" | "enum") {
                continue;
            }
            let header = Loc {
                end: s.selection_range.start,
                ..s.range
            };
            let Some(text) = self.text(header).filter(|t| t.contains("derive")) else {
                continue;
            };
            let tokens = structure::tokens(text);
            for (i, w) in tokens.windows(3).enumerate() {
                if w[0].text(text) != "@" || w[1].text(text) != "derive" || w[2].text(text) != "(" {
                    continue;
                }
                let args = &tokens[i + 3..];
                let end = args
                    .iter()
                    .position(|t| t.text(text) == ")")
                    .unwrap_or(args.len());
                for arg in args[..end].split(|t| t.text(text) == ",") {
                    let (Some(first), Some(last)) = (arg.first(), arg.last()) else {
                        break;
                    };
                    if first.kind != Kind::Ident {
                        break;
                    }
                    let site = Loc {
                        file: header.file,
                        start: header.start + first.span.start,
                        end: header.start + last.span.end,
                    };
                    sites.push(Implementation {
                        site,
                        interface: self.head(site),
                        target: Some(s.selection_range),
                        generated: true,
                    });
                }
            }
        }
        sites
    }

    // Expanded calls do not always get a definition in infer.defs. Match
    // the checked receiver type and a unique declared trait method, never
    // the method spelling alone.
    pub(super) fn derived_call(&self, at: usize) -> Option<(Loc, Loc)> {
        let text = &self.request.modules[0].source;
        let token = navigate::ident_at(text, at)?;
        let prefix = text[..token.span.start]
            .trim_end()
            .strip_suffix('.')?
            .trim_end();
        let ty = self
            .response
            .types
            .iter()
            .filter(|t| t.span.file == 0 && t.span.end == prefix.len())
            .min_by_key(|t| t.span.start)?
            .ty
            .split('[')
            .next()?;
        let (module, name) = ty
            .rsplit_once("::")
            .or_else(|| ty.rsplit_once('.'))
            .map_or((None, ty), |(m, n)| (Some(m), n));
        let mut candidates = self
            .impl_sites()
            .into_iter()
            .filter(|i| i.generated)
            .filter_map(|i| {
                let owner = i.target?;
                if self.text(owner) != Some(name)
                    || module.is_some_and(|m| {
                        self.request.modules[owner.file].key.split('\0').next() != Some(m)
                    })
                {
                    return None;
                }
                let interface = i.interface?;
                self.facts()
                    .iter()
                    .any(|f| {
                        f.kind == "traitMethod"
                            && f.parent == interface
                            && self.text(f.span) == Some(token.text(text))
                    })
                    .then_some((owner, i.site))
            });
        let first = candidates.next()?;
        candidates.next().is_none().then_some(first)
    }

    pub(super) fn implementation_info(&self, decl: Loc, only: Option<Loc>) -> Vec<String> {
        if !matches!(self.kind(decl), "trait" | "struct" | "enum" | "newtype") {
            return vec![];
        }
        self.impl_sites()
            .into_iter()
            .filter(|i| {
                only.is_none_or(|site| i.site == site)
                    && (i.target == Some(decl) || i.interface == Some(decl))
            })
            .filter_map(|i| {
                if let Some(imp) = self
                    .response
                    .lookup
                    .as_ref()
                    .and_then(|l| l.impls.iter().find(|imp| imp.span == i.site))
                {
                    return Some(format!("{} ({})", imp.signature, imp.origin));
                }
                if !i.generated {
                    return None;
                }
                let name = self.text(i.site)?;
                let origin = if attributes::builtin(name) {
                    "builtin-derive"
                } else {
                    "external-derive"
                };
                Some(format!(
                    "impl {name} for {} ({origin})",
                    self.text(i.target?)?
                ))
            })
            .collect()
    }

    pub(super) fn implementations(
        &self,
        p: &Value,
        roots: &BTreeMap<PathBuf, Box<Analysis>>,
    ) -> Option<Value> {
        let (_, decl) = self.target(p)?;
        let method = self
            .facts()
            .iter()
            .find(|f| f.kind == "traitMethod" && f.span == decl);
        let owner = method.map_or(decl, |m| m.parent);
        let url = &self.request.modules[owner.file].path;
        let mut locations = BTreeMap::new();
        for root in roots.values() {
            let Some(file) = root.request.modules.iter().position(|m| &m.path == url) else {
                continue;
            };
            let target = Loc { file, ..owner };
            let mut add = |site: Loc| {
                if let Some((uri, range)) = root.location(&site) {
                    locations.insert(
                        (uri.to_owned(), site.start, site.end),
                        json!({"uri":uri,"range":range}),
                    );
                }
            };
            for site in root.impl_sites() {
                if site.target != Some(target) && site.interface != Some(target) {
                    continue;
                }
                if method.is_some() && !site.generated {
                    let Some(imp) = root
                        .facts()
                        .iter()
                        .find(|f| f.kind == "implements" && f.span == site.site)
                    else {
                        continue;
                    };
                    for f in root.facts().iter().filter(|f| {
                        f.kind == "method"
                            && f.parent == imp.parent
                            && f.detail == imp.detail
                            && root.text(f.span) == self.text(decl)
                    }) {
                        add(f.span);
                    }
                } else {
                    add(site.site);
                }
            }
            // The lookup also knows the resolved target of a type alias.
            if method.is_none()
                && let Some(lookup) = &root.response.lookup
                && let Some(item) = lookup.items.iter().find(|i| i.span == Some(target))
            {
                let qualified = if item.module == "@" {
                    item.name.clone()
                } else {
                    format!("{}.{}", item.module, item.name)
                };
                let key = item.alias_target.as_ref().unwrap_or(&qualified);
                for imp in &lookup.impls {
                    if (if item.kind == "trait" {
                        &imp.interface
                    } else {
                        &imp.target
                    }) == key
                    {
                        add(imp.span);
                    }
                }
            }
        }
        Some(Value::Array(locations.into_values().collect()))
    }
}
