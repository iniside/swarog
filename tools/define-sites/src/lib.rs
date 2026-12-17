//! The define-site scan: every `(topic, version)` pair a `bus::define` call declares in the
//! workspace's non-test source, the repository's one filesystem answer to "which event
//! topics exist". topiccheck's `defined_topics()` and audit's `DURABLE_TOPICS` plus
//! `NOT_LOGGED` are diffed against it, so an events crate nobody added to those lists
//! fails topiccheck's strict run and audit's test instead of being skipped by them.
//!
//! The files scanned are those of every workspace member `cargo metadata` reports. A
//! path ending in `define` that the resolver cannot prove is or is not `bus::define`
//! panics with its file and line, as does every way of reaching `bus::define` under
//! another path (a crate alias, a Cargo rename, a `pub` re-export).
//!
//! A crate of its own so syn's `visit` and proc-macro2's `span-locations` features
//! stay out of the `rpc-macro` proc-macro build.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use syn::Token;

/// One workspace member as `cargo metadata` reports it.
struct Member {
    name: String,
    /// The directory holding the member's `Cargo.toml`.
    dir: PathBuf,
}

/// The workspace root and members the scan walks.
struct Workspace {
    root: PathBuf,
    members: Vec<Member>,
}

/// The workspace of `workspace_root`, read with `cargo metadata --no-deps`.
fn load_workspace(workspace_root: &Path) -> Workspace {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
    let manifest = workspace_root.join("Cargo.toml");
    let out = Command::new(cargo)
        .args([
            "metadata",
            "--no-deps",
            "--offline",
            "--format-version",
            "1",
            "--manifest-path",
        ])
        .arg(&manifest)
        .output()
        .unwrap_or_else(|e| panic!("failed to run cargo metadata for {}: {e}", manifest.display()));
    assert!(
        out.status.success(),
        "cargo metadata failed for {}:\n{}",
        manifest.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    let meta: serde_json::Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("cargo metadata for {} is not JSON: {e}", manifest.display()));
    workspace_from_metadata(&meta)
}

/// The [`Workspace`] a `cargo metadata --no-deps` document describes, panicking on a
/// malformed document and on a member that renames the `bus` dependency: the renamed
/// name would reach `define` under a path the scan cannot tell from any other crate.
fn workspace_from_metadata(meta: &serde_json::Value) -> Workspace {
    let root = meta["workspace_root"]
        .as_str()
        .expect("cargo metadata has workspace_root");
    let packages = meta["packages"]
        .as_array()
        .expect("cargo metadata has a packages array");
    let mut members = Vec::new();
    for pkg in packages {
        let name = pkg["name"].as_str().expect("a package has a name");
        let manifest = pkg["manifest_path"].as_str().expect("a package has a manifest_path");
        let deps = pkg["dependencies"]
            .as_array()
            .expect("a package has a dependencies array");
        for dep in deps {
            if dep["name"] != "bus" {
                continue;
            }
            if let Some(rename) = dep["rename"].as_str().filter(|r| *r != "bus") {
                panic!(
                    "{manifest}: renames the `bus` dependency to `{rename}` -- depend on it as \
                     `bus` so the define-site scan can tell `bus::define` calls"
                );
            }
        }
        let dir = Path::new(manifest).parent().expect("a manifest has a directory");
        members.push(Member {
            name: name.to_string(),
            dir: dir.to_path_buf(),
        });
    }
    assert!(
        !members.is_empty(),
        "cargo metadata for {root} lists no workspace member"
    );
    Workspace {
        root: PathBuf::from(root),
        members,
    }
}

/// One call to `bus::define` in a source file: its 1-based line and its arguments.
struct DefineCall {
    line: usize,
    args: Vec<syn::Expr>,
}

fn is_cfg_test(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| match &attr.meta {
        syn::Meta::List(list) => list.path.is_ident("cfg") && list.tokens.to_string() == "test",
        _ => false,
    })
}

fn item_attrs(item: &syn::Item) -> &[syn::Attribute] {
    use syn::Item;
    match item {
        Item::Const(i) => &i.attrs,
        Item::Enum(i) => &i.attrs,
        Item::ExternCrate(i) => &i.attrs,
        Item::Fn(i) => &i.attrs,
        Item::ForeignMod(i) => &i.attrs,
        Item::Impl(i) => &i.attrs,
        Item::Macro(i) => &i.attrs,
        Item::Mod(i) => &i.attrs,
        Item::Static(i) => &i.attrs,
        Item::Struct(i) => &i.attrs,
        Item::Trait(i) => &i.attrs,
        Item::TraitAlias(i) => &i.attrs,
        Item::Type(i) => &i.attrs,
        Item::Union(i) => &i.attrs,
        Item::Use(i) => &i.attrs,
        _ => &[],
    }
}

/// `true` for a first path segment that names a module of this crate (`crate`, `super`,
/// `self`), whose `define` may be a private re-import of `bus::define`.
fn is_crate_relative(first: &str) -> bool {
    matches!(first, "crate" | "super" | "self")
}

/// What one file's `use` and `extern crate` items bind, collected from every non-test
/// item of the file before any call is matched (the bindings are file-wide, a superset of
/// any one scope's).
#[derive(Default)]
struct Bindings {
    /// The local names bound to `bus::define` (the plain name, an `as` alias, or
    /// `define` through a `bus::*` glob).
    bus_define: BTreeSet<String>,
    /// The local names an import binds to some other path ending in `define`.
    other_define: BTreeSet<String>,
    /// The line of a crate-relative or `bus::<module>::*` glob import, which may bring
    /// `bus::define` in under the bare name `define`.
    opaque_glob: Option<usize>,
}

/// Collects a file's [`Bindings`], panicking (with the file and line) on an import that
/// reaches `bus::define` under a path the scan cannot follow: a `pub` re-export of
/// `bus`, `bus::define` or `bus::*`, an alias of the `bus` crate, or a `define`
/// imported through `crate::`, `super::`, `self::` or a `bus` submodule.
struct Binder<'a> {
    file_label: &'a str,
    line: usize,
    public: bool,
    bindings: Bindings,
}

impl Binder<'_> {
    fn bind_use(&mut self, tree: &syn::UseTree, prefix: &mut Vec<String>) {
        let (full, local) = match tree {
            syn::UseTree::Path(p) => {
                prefix.push(p.ident.to_string());
                self.bind_use(&p.tree, prefix);
                prefix.pop();
                return;
            }
            syn::UseTree::Group(g) => {
                for tree in &g.items {
                    self.bind_use(tree, prefix);
                }
                return;
            }
            syn::UseTree::Glob(_) => {
                self.bind_glob(prefix);
                return;
            }
            syn::UseTree::Name(n) => (n.ident.to_string(), n.ident.to_string()),
            syn::UseTree::Rename(r) => (r.ident.to_string(), r.rename.to_string()),
        };
        let mut path = prefix.clone();
        if full != "self" {
            path.push(full);
        }
        let local = if local == "self" {
            path.last().cloned().unwrap_or_default()
        } else {
            local
        };
        self.bind_path(&path, local);
    }

    fn bind_glob(&mut self, prefix: &[String]) {
        let at = format!("{}:{}", self.file_label, self.line);
        match prefix.first().map(String::as_str) {
            Some("bus") if prefix.len() == 1 => {
                assert!(
                    !self.public,
                    "{at}: re-exports `bus::*` -- call `bus::define` directly so the \
                     define-site scan sees every call"
                );
                self.bindings.bus_define.insert("define".to_string());
            }
            Some("bus") => {
                self.bindings.opaque_glob.get_or_insert(self.line);
            }
            Some(first) if is_crate_relative(first) => {
                self.bindings.opaque_glob.get_or_insert(self.line);
            }
            _ => {}
        }
    }

    fn bind_path(&mut self, path: &[String], local: String) {
        let at = format!("{}:{}", self.file_label, self.line);
        let segs: Vec<&str> = path.iter().map(String::as_str).collect();
        match segs.as_slice() {
            ["bus"] => {
                assert!(
                    !self.public,
                    "{at}: re-exports the `bus` crate -- the define-site scan cannot see \
                     `define` calls through another crate's path"
                );
                assert!(
                    local == "bus",
                    "{at}: imports the `bus` crate as `{local}` -- call `bus::define` under \
                     its own name so the define-site scan sees every call"
                );
            }
            ["bus", "define"] => {
                assert!(
                    !self.public,
                    "{at}: re-exports `bus::define` -- call `bus::define` directly so the \
                     define-site scan sees every call"
                );
                self.bindings.bus_define.insert(local);
            }
            [first, .., "define"] if *first == "bus" || is_crate_relative(first) => {
                panic!(
                    "{at}: imports `{}`, which the define-site scan cannot prove is or is not \
                     `bus::define` -- import `bus::define` itself",
                    path.join("::")
                );
            }
            [.., "define"] => {
                self.bindings.other_define.insert(local);
            }
            _ => {}
        }
    }
}

impl<'ast> syn::visit::Visit<'ast> for Binder<'_> {
    fn visit_item(&mut self, item: &'ast syn::Item) {
        if !is_cfg_test(item_attrs(item)) {
            syn::visit::visit_item(self, item);
        }
    }

    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        if !is_cfg_test(&item.attrs) {
            syn::visit::visit_impl_item_fn(self, item);
        }
    }

    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        self.line = item.use_token.span.start().line;
        self.public = !matches!(item.vis, syn::Visibility::Inherited);
        self.bind_use(&item.tree, &mut Vec::new());
    }

    fn visit_item_extern_crate(&mut self, item: &'ast syn::ItemExternCrate) {
        if item.ident != "bus" {
            return;
        }
        let at = format!("{}:{}", self.file_label, item.extern_token.span.start().line);
        assert!(
            matches!(item.vis, syn::Visibility::Inherited),
            "{at}: re-exports the `bus` crate -- the define-site scan cannot see `define` \
             calls through another crate's path"
        );
        if let Some((_, rename)) = &item.rename {
            assert!(
                rename == "bus",
                "{at}: imports the `bus` crate as `{rename}` -- call `bus::define` under \
                 its own name so the define-site scan sees every call"
            );
        }
    }
}

/// How a path that may name `bus::define` resolves.
enum Resolution {
    /// It is `bus::define`.
    BusDefine,
    /// It is provably something else.
    Other,
    /// The scan cannot tell; the string says why.
    Unknown(&'static str),
}

/// Finds the `bus::define` calls of one parsed file, given its [`Bindings`]; items
/// under `#[cfg(test)]` are skipped. A path that the scan cannot resolve, or that names
/// `bus::define` outside call position, panics with the file and line.
struct CallFinder<'a> {
    file_label: &'a str,
    bindings: &'a Bindings,
    calls: Vec<DefineCall>,
}

impl CallFinder<'_> {
    /// How `path` resolves, or `None` when it cannot name `bus::define` at all (its
    /// last segment is not `define` and it is not a name bound to `bus::define`).
    fn resolve(&self, qself: bool, path: &syn::Path) -> Option<Resolution> {
        let segs: Vec<String> = path.segments.iter().map(|s| s.ident.to_string()).collect();
        let last = segs.last()?;
        if segs.len() == 1 && self.bindings.bus_define.contains(last) {
            return Some(Resolution::BusDefine);
        }
        if last != "define" {
            return None;
        }
        // `<T>::define` and `Self::define` are associated functions of a type.
        if qself || segs[0] == "Self" {
            return Some(Resolution::Other);
        }
        let segs: Vec<&str> = segs.iter().map(String::as_str).collect();
        Some(match segs.as_slice() {
            ["define"] if self.bindings.other_define.contains("define") => Resolution::Other,
            ["define"] if self.bindings.opaque_glob.is_some() => Resolution::Unknown(
                "a bare `define` with a crate-relative or `bus::<module>::*` glob import in \
                 the file",
            ),
            // A local item: `bus::define` reaches a bare name only through an import.
            ["define"] => Resolution::Other,
            ["bus", "define"] => Resolution::BusDefine,
            ["bus", ..] => Resolution::Unknown("a `define` under a `bus` submodule"),
            [first, ..] if is_crate_relative(first) => {
                Resolution::Unknown("a crate-relative path, which may re-import `bus::define`")
            }
            // Another crate or a local module: an alias of `bus`, a Cargo rename and a
            // `pub` re-export of `define` each panic where they are written.
            _ => Resolution::Other,
        })
    }

    fn line_of(path: &syn::Path) -> usize {
        path.segments[0].ident.span().start().line
    }

    fn unknown(&self, path: &syn::Path, why: &str) -> ! {
        let written: Vec<String> = path.segments.iter().map(|s| s.ident.to_string()).collect();
        panic!(
            "{}:{}: `{}` may be `bus::define` and the define-site scan cannot prove whether \
             it is ({why}) -- call `bus::define` or a name imported from it",
            self.file_label,
            Self::line_of(path),
            written.join("::")
        );
    }
}

impl<'ast> syn::visit::Visit<'ast> for CallFinder<'_> {
    fn visit_item(&mut self, item: &'ast syn::Item) {
        if !is_cfg_test(item_attrs(item)) {
            syn::visit::visit_item(self, item);
        }
    }

    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        if !is_cfg_test(&item.attrs) {
            syn::visit::visit_impl_item_fn(self, item);
        }
    }

    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        let syn::Expr::Path(func) = &*call.func else {
            syn::visit::visit_expr_call(self, call);
            return;
        };
        match self.resolve(func.qself.is_some(), &func.path) {
            Some(Resolution::BusDefine) => self.calls.push(DefineCall {
                line: Self::line_of(&func.path),
                args: call.args.iter().cloned().collect(),
            }),
            Some(Resolution::Unknown(why)) => self.unknown(&func.path, why),
            Some(Resolution::Other) | None => {}
        }
        for attr in &call.attrs {
            self.visit_attribute(attr);
        }
        for arg in &call.args {
            self.visit_expr(arg);
        }
    }

    /// A path outside call position: `bus::define` passed or stored as a value would
    /// declare its topic wherever it is finally called, out of the scan's sight.
    fn visit_expr_path(&mut self, expr: &'ast syn::ExprPath) {
        match self.resolve(expr.qself.is_some(), &expr.path) {
            Some(Resolution::BusDefine) => panic!(
                "{}:{}: `bus::define` is referenced as a value outside a call -- call it \
                 directly so the define-site scan sees the topic",
                self.file_label,
                Self::line_of(&expr.path)
            ),
            Some(Resolution::Unknown(why)) => self.unknown(&expr.path, why),
            Some(Resolution::Other) | None => {}
        }
    }

    /// A macro body is opaque to syn: one that mentions `define` or a name bound to
    /// `bus::define` is parsed as comma-separated expressions, and one that does not
    /// parse that way panics rather than hide a call.
    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        fn mentions(tokens: proc_macro2::TokenStream, names: &BTreeSet<String>) -> bool {
            tokens.into_iter().any(|tree| match tree {
                proc_macro2::TokenTree::Ident(i) => i == "define" || names.contains(&i.to_string()),
                proc_macro2::TokenTree::Group(g) => mentions(g.stream(), names),
                _ => false,
            })
        }
        if !mentions(mac.tokens.clone(), &self.bindings.bus_define) {
            return;
        }
        let parser = syn::punctuated::Punctuated::<syn::Expr, Token![,]>::parse_terminated;
        let exprs = mac.parse_body_with(parser).unwrap_or_else(|e| {
            panic!(
                "{}:{}: a macro body mentions `define` and is not a list of expressions -- \
                 the define-site scan cannot read it: {e}",
                self.file_label,
                mac.path.segments[0].ident.span().start().line
            )
        });
        for expr in &exprs {
            self.visit_expr(expr);
        }
    }
}

/// Every non-test `bus::define` call in one source file. Every non-test `use` item of the
/// file is bound before any call is matched, so an import below a call still counts.
fn define_calls(file_label: &str, text: &str) -> Vec<DefineCall> {
    let file = syn::parse_file(text).unwrap_or_else(|e| panic!("{file_label}: not parseable as Rust: {e}"));
    let mut binder = Binder {
        file_label,
        line: 0,
        public: false,
        bindings: Bindings::default(),
    };
    syn::visit::Visit::visit_file(&mut binder, &file);
    let mut finder = CallFinder {
        file_label,
        bindings: &binder.bindings,
        calls: Vec::new(),
    };
    syn::visit::Visit::visit_file(&mut finder, &file);
    finder.calls
}

/// Every `(topic, version)` pair the `bus::define` calls in one source file declare,
/// panicking (naming `file_label` and the line) on a pair defined twice or on a topic or
/// version that is not a literal. The file is parsed with syn, so a call in a comment or
/// a string is not a site, and the turbofish, `bus::define` and aliased forms are.
///
/// Keyed on `(topic, version)`, NOT topic alone: a legal ADDITIVE v2 `define(...)` site
/// living beside its v1 (CLAUDE.md hard constraint 6 -- evolve events additively, never
/// mutate a published shape) is two distinct, valid define-sites for the same topic
/// string. A topic-only key would treat the v2 site as a duplicate of v1 and panic on
/// every additive event evolution.
fn parse_define_sites(file_label: &str, text: &str) -> BTreeSet<(String, u32)> {
    let mut sites: BTreeSet<(String, u32)> = BTreeSet::new();
    for DefineCall { line, args } in define_calls(file_label, text) {
        let at = format!("{file_label}:{line}");
        let Some(syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(topic),
            ..
        })) = args.first()
        else {
            panic!("{at}: a `define` call's topic is not a string literal");
        };
        let topic = topic.value();
        let Some(syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Int(version),
            ..
        })) = args.get(1)
        else {
            panic!("{at}: `define(\"{topic}\", ...)` version argument is not an integer literal");
        };
        // syn reads `1_0` as 10 and `0x10` as 16; the gate takes the literal as written.
        let written = version.to_string();
        if !written.chars().all(|c| c.is_ascii_digit()) {
            panic!(
                "{at}: `define(\"{topic}\", ...)` version token {written:?} is not a plain \
                 decimal integer literal"
            );
        }
        let version: u32 = written
            .parse()
            .unwrap_or_else(|e| panic!("{at}: version literal {written:?} failed to parse as u32: {e}"));
        if !sites.insert((topic.clone(), version)) {
            panic!(
                "{at}: (topic, version) = ({topic:?}, {version}) is defined more than once -- \
                 the define-site scan assumes one define per (topic, version) pair"
            );
        }
    }
    sites
}

/// Union of define-sites across files, panicking on a `(topic, version)` pair defined in
/// two different files -- the cross-file half of the duplicate-define tripwire. Names BOTH
/// files.
fn union_define_sites<'a>(files: impl IntoIterator<Item = (&'a str, &'a str)>) -> BTreeSet<(String, u32)> {
    let mut origin: BTreeMap<(String, u32), String> = BTreeMap::new();
    for (label, text) in files {
        for site in parse_define_sites(label, text) {
            if let Some(first) = origin.get(&site) {
                panic!(
                    "(topic, version) = {site:?} is defined in both {first} and {label} \
                     (duplicate define-site across files) -- the define-site scan assumes one define \
                     per (topic, version) pair"
                );
            }
            origin.insert(site, label.to_string());
        }
    }
    origin.into_keys().collect()
}

/// `true` for a path (relative to the workspace root) under `api/<domain>/events/src/` or
/// `core/controlplane/src/`, the only places an event may be declared.
fn is_define_home(rel: &Path) -> bool {
    let parts: Vec<&str> = rel.iter().filter_map(|p| p.to_str()).collect();
    matches!(parts.as_slice(), ["api", _, "events", "src", ..])
        || matches!(parts.as_slice(), ["core", "controlplane", "src", ..])
}

/// `true` for a `.rs` file that is not a test module (`tests.rs`, `*_tests.rs`, the repo's
/// only sanctioned test-file shapes).
fn is_scan_source(path: &Path) -> bool {
    if path.extension().and_then(|ext| ext.to_str()) != Some("rs") {
        return false;
    }
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .is_some_and(|stem| stem != "tests" && !stem.ends_with("_tests"))
}

/// Every non-test `.rs` file under the directory of each member of `ws`, sorted, skipping
/// `target/`, `tests/`, dot directories and the `bus` crate (which defines `define`).
fn define_scan_files(ws: &Workspace) -> BTreeSet<PathBuf> {
    let bus_dirs: Vec<&Path> = ws
        .members
        .iter()
        .filter(|m| m.name == "bus")
        .map(|m| m.dir.as_path())
        .collect();
    let mut pending: Vec<PathBuf> = ws
        .members
        .iter()
        .filter(|m| m.name != "bus")
        .map(|m| m.dir.clone())
        .collect();
    let mut files = BTreeSet::new();
    while let Some(dir) = pending.pop() {
        let entries = std::fs::read_dir(&dir).unwrap_or_else(|e| panic!("failed to read {}: {e}", dir.display()));
        for entry in entries {
            let path = entry.expect("readable dir entry").path();
            if path.is_dir() {
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                let skip = name == "target" || name == "tests" || name.starts_with('.');
                if !skip && !bus_dirs.contains(&path.as_path()) {
                    pending.push(path);
                }
            } else if is_scan_source(&path) {
                files.insert(path);
            }
        }
    }
    files
}

/// The define sites of `ws`: see [`event_define_sites`].
fn workspace_define_sites(ws: &Workspace) -> BTreeSet<(String, u32)> {
    let mut homes: Vec<(String, String)> = Vec::new();
    let mut strays: Vec<String> = Vec::new();
    for path in define_scan_files(ws) {
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
        let rel = path
            .strip_prefix(&ws.root)
            .unwrap_or_else(|_| panic!("{} is outside the workspace root {}", path.display(), ws.root.display()));
        let label = rel.display().to_string();
        if is_define_home(rel) {
            homes.push((label, text));
        } else {
            for call in define_calls(&label, &text) {
                strays.push(format!("{label}:{}", call.line));
            }
        }
    }
    assert!(
        strays.is_empty(),
        "`bus::define` called outside api/<domain>/events/src and core/controlplane/src -- \
         declare the event in its domain's events crate: {}",
        strays.join(", ")
    );
    let sites = union_define_sites(homes.iter().map(|(l, t)| (l.as_str(), t.as_str())));
    assert!(
        !sites.is_empty(),
        "expected at least one event define site under {}",
        ws.root.display()
    );
    sites
}

/// Every `(topic, version)` pair a `bus::define` call declares in the workspace of
/// `workspace_root`.
///
/// Every non-test source file of every workspace member (`cargo metadata --no-deps`) is
/// parsed, skipping `target/`, `tests/`, dot directories, `tests.rs`, `*_tests.rs`,
/// `#[cfg(test)]` items and the `bus` crate. A `bus::define` call outside
/// `api/<domain>/events/src/` and `core/controlplane/src/` panics with its file and line,
/// so every topic comes from those two homes.
///
/// Panics, naming the path, on an unreadable directory or file, on a file syn cannot
/// parse, on finding no define site at all, on a path ending in `define` the scan cannot
/// resolve, on `bus::define` used as a value, on an alias, Cargo rename or `pub`
/// re-export of `bus` or `bus::define`, and on any site [`parse_define_sites`] or
/// [`union_define_sites`] rejects.
pub fn event_define_sites(workspace_root: &Path) -> BTreeSet<(String, u32)> {
    workspace_define_sites(&load_workspace(workspace_root))
}

#[cfg(test)]
mod tests;
