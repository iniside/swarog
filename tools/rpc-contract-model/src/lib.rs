//! Shared parser and syntax model for the repository's `#[rpc]` contracts.
//!
//! The proc macro owns code emission and external-client generators own their DTO
//! traversal and target-language models. This crate only gives those consumers one
//! interpretation of RPC prefixes, methods, identity, retry and HTTP argument mapping.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};

use syn::{
    parse::{Parse, ParseStream},
    spanned::Spanned,
    FnArg, GenericArgument, Ident, ItemTrait, LitInt, LitStr, Pat, PathArguments, ReturnType,
    Signature, Token, TraitItem, Type,
};

/// Every `.rs` file that carries a contract crate's declarations, recursively under
/// `src_dir` and sorted — the single answer the contract scanners share to "which
/// files make up `api/<domain>/<api|events>`". Scanning only `src/lib.rs` would make
/// a `mod topics;` split invisible to a scanner while the crate still compiles.
///
/// Test modules (`tests.rs`, `*_tests.rs` — the repo's only sanctioned test-file
/// shapes) are excluded: the consumers are text/`syn` scans that cannot tell a
/// fixture `#[rpc(` inside a test from a real declaration.
pub fn contract_sources(src_dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut pending = vec![src_dir.to_path_buf()];
    let mut files = Vec::new();
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir)? {
            let path = entry?.path();
            if path.is_dir() {
                pending.push(path);
            } else if is_contract_source(&path) {
                files.push(path);
            }
        }
    }
    files.sort();
    Ok(files)
}

fn is_contract_source(path: &Path) -> bool {
    if path.extension().and_then(|ext| ext.to_str()) != Some("rs") {
        return false;
    }
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .is_some_and(|stem| stem != "tests" && !stem.ends_with("_tests"))
}

/// Every domain that has a module implementation under `<workspace_root>/modules/` —
/// the single answer the repository's gates share to "does this domain SERVE ops in some
/// process?".
///
/// The two questions are deliberately different. A domain's *contract* exists the moment
/// `api/<domain>/` exists, so contract-surface gates (topiccheck, contract-golden,
/// public-api) keep keying on `api/<domain>`. A domain's *served surface* — a gateway
/// stub, an ops-catalog row, a generated client provider, an input-policy entry — only
/// exists once something can answer the call, i.e. once `modules/<domain>` exists. Keying
/// a served-surface gate on `api/<domain>` forces the module to land in the same commit as
/// its contracts.
///
/// A directory counts when it holds a `Cargo.toml` (the filesystem's own answer to "which
/// crates live under `modules/`", independent of workspace-member registration). `gateway`
/// is included and simply never intersects a domain list, since it has no `api/gateway`.
///
/// An EMPTY result is an error, never an empty set: every workspace has modules, so
/// "nothing is served" can only mean the scan ran against the wrong root — and a silent
/// empty set would make every caller's gate vacuous instead of loud.
pub fn served_domains(workspace_root: &Path) -> std::io::Result<BTreeSet<String>> {
    module_dirs(&workspace_root.join("modules"))
}

/// [`served_domains`] against an explicit `modules/` root, for the scanners that already
/// hold that path (and for fixtures). Same contract, including the empty-scan `Err`: this
/// is the ONE place the "which module directories exist" answer is computed, so no caller
/// can hold a second, silently-degrading copy of the directory test.
pub fn module_dirs(modules_root: &Path) -> std::io::Result<BTreeSet<String>> {
    let mut domains = BTreeSet::new();
    for entry in std::fs::read_dir(modules_root)? {
        let path = entry?.path();
        if !path.join("Cargo.toml").is_file() {
            continue;
        }
        if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
            domains.insert(name.to_owned());
        }
    }
    if domains.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!(
                "no module crate directory under {} — every gate keyed on this answer would \
                 be vacuous, so the empty scan is reported as a failure",
                modules_root.display()
            ),
        ));
    }
    Ok(domains)
}

/// The textual marker in a contract source that means "this domain exposes player-facing
/// HTTP ops" (an `#[http(…)]` attribute on an `#[rpc]` method). This is the ONLY
/// authoritative signal for HTTP surface: the generated `route_bindings()` exists even for
/// wire-only crates (e.g. `ratingrpc`), so the attribute — never the glue — is what the
/// served-surface gates key off. The domain name is the DIR name (`api/<name>`), not the
/// crate name: `modules/match`'s crate is `match_module` but its provider name is `match`.
pub const HTTP_OP_MARKER: &str = "#[http(";

/// The domains sanctioned to ship an `#[http(` contract surface WITHOUT `modules/<domain>`.
///
/// Every served-surface gate (archcheck rule 17, checkmodules' gateway-stub parity,
/// opscatalog-gen's hand-list, the C# provider list, the conformance input inventory) skips
/// a domain that is not in [`served_domains`]. That skip is a hole unless someone decided
/// it: a domain whose module lands under a DIVERGENT directory name (`api/social` served by
/// `modules/socialgraph`) would be skipped by all five and 404 through the gateway in the
/// split while working in the monolith. This list is that decision, written down;
/// [`contract_only_violations`] fails any un-listed skip AND any entry that has gone stale.
pub const CONTRACT_ONLY: &[&str] = &[];

/// Every `api/<domain>` whose contract sources declare at least one [`HTTP_OP_MARKER`] on a
/// NON-comment line, plus one error line per directory or file the scan could not read.
///
/// Scans EVERY source under `api/<domain>/api/src` via [`contract_sources`], not just
/// `lib.rs`: moving one `#[http(` method into `src/ops.rs` would otherwise make the
/// domain's HTTP surface invisible to every caller. An unreadable source is an ERROR line,
/// never a silently absent domain — a permission blip must not turn a caller vacuous.
pub fn http_op_domains(workspace_root: &Path) -> (BTreeSet<String>, Vec<String>) {
    let mut domains = BTreeSet::new();
    let mut errors = Vec::new();
    let api_root = workspace_root.join("api");
    let entries = match std::fs::read_dir(&api_root) {
        Ok(entries) => entries,
        Err(e) => {
            errors.push(format!(
                "cannot read {}: {e} — the `{HTTP_OP_MARKER}` domain scan cannot run",
                api_root.display()
            ));
            return (domains, errors);
        }
    };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    dirs.sort();
    for dir in dirs {
        let Some(domain) = dir.file_name().and_then(|name| name.to_str()).map(String::from) else {
            continue;
        };
        let src = dir.join("api").join("src");
        if !src.is_dir() {
            continue;
        }
        let sources = match contract_sources(&src) {
            Ok(sources) => sources,
            Err(e) => {
                errors.push(format!("cannot list contract sources under {}: {e}", src.display()));
                continue;
            }
        };
        let mut declares = false;
        for path in sources {
            let text = match std::fs::read_to_string(&path) {
                Ok(text) => text,
                Err(e) => {
                    errors.push(format!("cannot read contract source {}: {e}", path.display()));
                    continue;
                }
            };
            declares |= text.lines().any(|line| {
                let trimmed = line.trim_start();
                !trimmed.starts_with("//") && contains_boundary_checked(line, HTTP_OP_MARKER)
            });
        }
        if declares {
            domains.insert(domain);
        }
    }
    (domains, errors)
}

/// True if `text` contains `pat` at a position whose PRECEDING byte is not an identifier
/// character (`[A-Za-z0-9_]`) — i.e. `pat` starts a fresh token rather than continuing a
/// longer one. A match at byte offset 0 always counts.
fn contains_boundary_checked(text: &str, pat: &str) -> bool {
    let bytes = text.as_bytes();
    let mut from = 0;
    while let Some(offset) = text[from..].find(pat) {
        let i = from + offset;
        if i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_') {
            return true;
        }
        from = i + 1;
    }
    false
}

/// One violation per `api/<domain>` that exposes HTTP ops with no `modules/<domain>` and no
/// [`CONTRACT_ONLY`] entry, and one per CONTRACT_ONLY entry that has gone stale (its
/// module landed, or its `#[http(` contract is gone). Empty = OK.
///
/// This is the self-check that keeps the served-surface gates' exemption set reviewed
/// rather than implicit: without it, a divergently-named module (`api/social` ⇄
/// `modules/socialgraph`) silently drops out of all five gates, and an exemption granted
/// once is never taken back.
pub fn contract_only_violations(workspace_root: &Path) -> Vec<String> {
    let (http_domains, mut violations) = http_op_domains(workspace_root);
    let served = match served_domains(workspace_root) {
        Ok(served) => served,
        Err(e) => {
            violations.push(format!(
                "cannot list served domains under {}/modules: {e} — the contract-only \
                 allow-list check cannot run",
                workspace_root.display()
            ));
            return violations;
        }
    };
    let allowed: BTreeSet<&str> = CONTRACT_ONLY.iter().copied().collect();
    for domain in &http_domains {
        if served.contains(domain) || allowed.contains(domain.as_str()) {
            continue;
        }
        violations.push(format!(
            "domain `{domain}` exposes HTTP ops (`{HTTP_OP_MARKER}` under \
             api/{domain}/api/src) but there is no modules/{domain}/Cargo.toml — every \
             served-surface gate (gateway stub, ops catalog, C# providers, input policy) \
             SKIPS it, so it would 404 through the gateway in the split while working in \
             the monolith. Name the module directory `modules/{domain}` (the provider name \
             is the api/ dir name), or, if the contracts are deliberately ahead of the \
             module, add \"{domain}\" to rpc_contract_model::CONTRACT_ONLY"
        ));
    }
    for entry in CONTRACT_ONLY {
        if served.contains(*entry) {
            violations.push(format!(
                "stale rpc_contract_model::CONTRACT_ONLY entry \"{entry}\": modules/{entry} \
                 now exists, so the served-surface gates already cover it — remove the entry \
                 so the exemption cannot outlive its reason"
            ));
        } else if !http_domains.contains(*entry) {
            violations.push(format!(
                "stale rpc_contract_model::CONTRACT_ONLY entry \"{entry}\": no \
                 `{HTTP_OP_MARKER}` contract under api/{entry}/api/src — the exemption \
                 names a domain that does not exist (or no longer has HTTP ops); remove it"
            ));
        }
    }
    violations
}

/// The parsed arguments of `#[rpc(prefix = "...")]`.
pub struct RpcArgs {
    pub prefix: String,
}

impl Parse for RpcArgs {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let key: Ident = input.parse()?;
        if key != "prefix" {
            return Err(syn::Error::new(key.span(), "expected `prefix = \"...\"`"));
        }
        input.parse::<Token![=]>()?;
        let lit: LitStr = input.parse()?;
        Ok(Self {
            prefix: lit.value(),
        })
    }
}

/// One method's parsed `#[http(...)]` binding.
#[derive(Default)]
pub struct HttpBind {
    pub verb: String,
    pub path: String,
    /// `opsapi::AuthReq` variant name: `None` or `Player`.
    pub auth: String,
    pub success: u16,
    pub path_args: BTreeMap<String, String>,
    pub body_names: BTreeMap<String, String>,
}

/// One marshalled RPC argument. A leading `Identity` is represented separately on
/// [`MethodModel`] and therefore never appears here.
pub struct Arg {
    pub ident: Ident,
    pub ty: Type,
    pub wildcard: Option<String>,
    pub rename: Option<String>,
}

/// Parsed syntax shared by Rust expansion and source-based tooling.
pub struct MethodModel {
    /// The signature after macro-only `#[http]`/`#[retry_safe]` attributes are removed.
    pub sig: Signature,
    pub method_ident: Ident,
    pub has_identity: bool,
    pub id_ident: Option<Ident>,
    pub args: Vec<Arg>,
    /// `Some(T)` for `Result<T, _>` where `T` is not unit.
    pub value_ty: Option<Type>,
    pub http: Option<HttpBind>,
    pub retry_safe: bool,
}

/// Returns the prefix declared on an `ItemTrait`'s `#[rpc]` attribute.
pub fn trait_prefix(item: &ItemTrait) -> syn::Result<Option<String>> {
    for attr in &item.attrs {
        if !attr.path().is_ident("rpc") {
            continue;
        }
        let mut prefix = None;
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("prefix") {
                prefix = Some(meta.value()?.parse::<LitStr>()?.value());
                Ok(())
            } else {
                Err(meta.error("unknown #[rpc(...)] key"))
            }
        })?;
        return prefix
            .map(Some)
            .ok_or_else(|| syn::Error::new(attr.span(), "#[rpc(...)] requires prefix"));
    }
    Ok(None)
}

/// Parses every RPC method in a trait, stripping macro-only attributes from the
/// supplied trait exactly as the proc macro requires.
pub fn build_methods(item: &mut ItemTrait) -> syn::Result<Vec<MethodModel>> {
    let mut methods = Vec::new();
    for trait_item in &mut item.items {
        if let TraitItem::Fn(method) = trait_item {
            methods.push(build_method(method)?);
        }
    }
    Ok(methods)
}

/// Parses one RPC method and validates its HTTP argument mappings.
pub fn build_method(method: &mut syn::TraitItemFn) -> syn::Result<MethodModel> {
    let mut http = None;
    let mut retry_safe = false;
    let mut kept = Vec::new();
    for attr in method.attrs.drain(..) {
        if attr.path().is_ident("http") {
            http = Some(parse_http(&attr)?);
        } else if attr.path().is_ident("retry_safe") {
            if retry_safe {
                return Err(syn::Error::new(attr.span(), "duplicate #[retry_safe]"));
            }
            retry_safe = true;
        } else {
            kept.push(attr);
        }
    }
    method.attrs = kept;

    let sig = method.sig.clone();
    let method_ident = sig.ident.clone();
    let name = method_ident.to_string();
    let mut inputs = sig.inputs.iter();
    match inputs.next() {
        Some(FnArg::Receiver(_)) => {}
        _ => {
            return Err(syn::Error::new(
                sig.span(),
                "rpc method must take &self as its first parameter",
            ));
        }
    }

    let mut has_identity = false;
    let mut id_ident = None;
    let mut args = Vec::new();
    for (index, input) in inputs.enumerate() {
        let typed = match input {
            FnArg::Typed(typed) => typed,
            FnArg::Receiver(_) => {
                return Err(syn::Error::new(input.span(), "unexpected self parameter"));
            }
        };
        let ident = match &*typed.pat {
            Pat::Ident(pattern) => pattern.ident.clone(),
            _ => {
                return Err(syn::Error::new(
                    typed.pat.span(),
                    "rpc method parameters must be simple identifiers",
                ));
            }
        };
        if index == 0 && is_identity_type(&typed.ty) {
            has_identity = true;
            id_ident = Some(ident);
            continue;
        }
        let parameter = ident.to_string();
        args.push(Arg {
            ident,
            ty: (*typed.ty).clone(),
            wildcard: http
                .as_ref()
                .and_then(|binding| binding.path_args.get(&parameter).cloned()),
            rename: http
                .as_ref()
                .and_then(|binding| binding.body_names.get(&parameter).cloned()),
        });
    }

    if let Some(binding) = &http {
        validate_http_mappings(&sig, &name, &args, binding)?;
        match (binding.auth.as_str(), has_identity) {
            ("Player", false) => {
                return Err(syn::Error::new(
                    sig.span(),
                    "HTTP method with auth = \"player\" must take a leading Identity parameter",
                ));
            }
            ("None", true) => {
                return Err(syn::Error::new(
                    sig.span(),
                    "HTTP method with a leading Identity parameter must declare auth = \"player\"",
                ));
            }
            _ => {}
        }
    }

    Ok(MethodModel {
        sig: sig.clone(),
        method_ident,
        has_identity,
        id_ident,
        args,
        value_ty: result_ok_type(&sig.output)?,
        http,
        retry_safe,
    })
}

fn parse_http(attr: &syn::Attribute) -> syn::Result<HttpBind> {
    let mut binding = HttpBind::default();
    let mut seen_auth = false;
    attr.parse_nested_meta(|meta| {
        if meta.path.is_ident("verb") {
            binding.verb = meta.value()?.parse::<LitStr>()?.value();
        } else if meta.path.is_ident("path") {
            binding.path = meta.value()?.parse::<LitStr>()?.value();
        } else if meta.path.is_ident("success") {
            let literal = meta.value()?.parse::<LitInt>()?;
            let success = literal.base10_parse()?;
            if !(200..=299).contains(&success) {
                return Err(syn::Error::new(
                    literal.span(),
                    "#[http(...)] success must be between 200 and 299",
                ));
            }
            binding.success = success;
        } else if meta.path.is_ident("auth") {
            let value = meta.value()?.parse::<LitStr>()?.value();
            binding.auth = match value.as_str() {
                "none" => "None".to_owned(),
                "player" => "Player".to_owned(),
                other => {
                    return Err(meta.error(format!(
                        "auth must be \"none\" or \"player\", got {other:?}"
                    )));
                }
            };
            seen_auth = true;
        } else if meta.path.is_ident("path_args") {
            meta.parse_nested_meta(|inner| {
                let parameter = inner
                    .path
                    .get_ident()
                    .ok_or_else(|| inner.error("path_args key must be a bare param name"))?
                    .to_string();
                let wildcard = inner.value()?.parse::<LitStr>()?.value();
                binding.path_args.insert(parameter, wildcard);
                Ok(())
            })?;
        } else if meta.path.is_ident("body_names") {
            meta.parse_nested_meta(|inner| {
                let parameter = inner
                    .path
                    .get_ident()
                    .ok_or_else(|| inner.error("body_names key must be a bare param name"))?
                    .to_string();
                let wire_name = inner.value()?.parse::<LitStr>()?.value();
                binding.body_names.insert(parameter, wire_name);
                Ok(())
            })?;
        } else {
            return Err(meta.error("unknown #[http(...)] key"));
        }
        Ok(())
    })?;
    if binding.verb.is_empty() || binding.path.is_empty() || !seen_auth || binding.success == 0 {
        return Err(syn::Error::new(
            attr.span(),
            "#[http(...)] requires verb, path, auth and success",
        ));
    }
    Ok(binding)
}

fn validate_http_mappings(
    sig: &Signature,
    name: &str,
    args: &[Arg],
    binding: &HttpBind,
) -> syn::Result<()> {
    let parameter_names: HashSet<String> = args.iter().map(|arg| arg.ident.to_string()).collect();
    for key in binding.path_args.keys().chain(binding.body_names.keys()) {
        if !parameter_names.contains(key) {
            return Err(syn::Error::new(
                sig.span(),
                format!(
                    "#[http(...)] path_args/body_names entry {key:?} names no parameter of method `{name}`"
                ),
            ));
        }
    }
    let placeholders = parse_path_placeholders(&binding.path);
    let values: HashSet<&String> = binding.path_args.values().collect();
    for placeholder in &placeholders {
        if !values.contains(placeholder) {
            return Err(syn::Error::new(
                sig.span(),
                format!(
                    "#[http(...)] path template of `{name}` has placeholder {{{placeholder}}} with no matching path_args value"
                ),
            ));
        }
    }
    for value in binding.path_args.values() {
        if !placeholders.contains(value) {
            return Err(syn::Error::new(
                sig.span(),
                format!(
                    "#[http(...)] path_args value {value:?} of `{name}` does not appear as a {{...}} placeholder in path {:?}",
                    binding.path
                ),
            ));
        }
    }
    Ok(())
}

fn parse_path_placeholders(path: &str) -> Vec<String> {
    let mut placeholders = Vec::new();
    let mut current = None;
    for character in path.chars() {
        match character {
            '{' => current = Some(String::new()),
            '}' => {
                if let Some(name) = current.take() {
                    placeholders.push(name);
                }
            }
            _ => {
                if let Some(name) = current.as_mut() {
                    name.push(character);
                }
            }
        }
    }
    placeholders
}

fn is_identity_type(ty: &Type) -> bool {
    matches!(ty, Type::Path(path) if path.path.segments.last().is_some_and(|segment| segment.ident == "Identity"))
}

fn result_ok_type(output: &ReturnType) -> syn::Result<Option<Type>> {
    let ty = match output {
        ReturnType::Type(_, ty) => ty.as_ref(),
        ReturnType::Default => {
            return Err(syn::Error::new(
                output.span(),
                "rpc method must return Result<T, opsapi::Error>",
            ));
        }
    };
    let Type::Path(path) = ty else {
        return Err(syn::Error::new(
            ty.span(),
            "rpc method must return Result<..>",
        ));
    };
    let segment = path
        .path
        .segments
        .last()
        .ok_or_else(|| syn::Error::new(ty.span(), "rpc method must return Result<..>"))?;
    if segment.ident != "Result" {
        return Err(syn::Error::new(
            segment.ident.span(),
            "rpc method must return Result<T, opsapi::Error>",
        ));
    }
    let ok = match &segment.arguments {
        PathArguments::AngleBracketed(arguments) => arguments.args.first().and_then(|argument| {
            if let GenericArgument::Type(ty) = argument {
                Some(ty.clone())
            } else {
                None
            }
        }),
        _ => None,
    }
    .ok_or_else(|| syn::Error::new(segment.span(), "Result must have a type argument"))?;
    if matches!(&ok, Type::Tuple(tuple) if tuple.elems.is_empty()) {
        Ok(None)
    } else {
        Ok(Some(ok))
    }
}

// --- Event define-sites: the filesystem's answer to "which topics exist" -----------

/// The workspace directories [`event_define_sites`] walks for `bus::define` calls.
const DEFINE_SCAN_ROOTS: [&str; 7] = ["api", "core", "modules", "cmd", "demos", "tools", "weles"];

/// One call to `bus::define` in a source file: its 1-based line and its arguments.
struct DefineCall {
    line: usize,
    args: Vec<syn::Expr>,
}

/// Finds the `bus::define` calls of one parsed file. A call counts when its path is
/// `bus::define` or a single name the file's `use` items bind to `bus::define` (the plain
/// name, an `as` alias or a `bus::*` glob); a turbofish does not change the path.
/// Items under `#[cfg(test)]` are skipped.
struct DefineFinder<'a> {
    file_label: &'a str,
    names: BTreeSet<String>,
    calls: Vec<DefineCall>,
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

/// `true` when `path` (leading `::` dropped) names `bus::define`.
fn is_bus_define(path: &[String]) -> bool {
    path.len() == 2 && path[0] == "bus" && path[1] == "define"
}

impl DefineFinder<'_> {
    /// Binds the local names a `use` tree gives `bus::define`, panicking on a `pub`
    /// re-export: a second path to `bus::define` would hide its callers from this scan.
    fn bind_use(&mut self, tree: &syn::UseTree, prefix: &mut Vec<String>, public: bool) {
        let (full, local) = match tree {
            syn::UseTree::Path(p) => {
                prefix.push(p.ident.to_string());
                self.bind_use(&p.tree, prefix, public);
                prefix.pop();
                return;
            }
            syn::UseTree::Group(g) => {
                for tree in &g.items {
                    self.bind_use(tree, prefix, public);
                }
                return;
            }
            syn::UseTree::Name(n) => (n.ident.to_string(), n.ident.to_string()),
            syn::UseTree::Rename(r) => (r.ident.to_string(), r.rename.to_string()),
            syn::UseTree::Glob(_) => {
                if prefix.len() == 1 && prefix[0] == "bus" {
                    self.names.insert("define".to_string());
                }
                return;
            }
        };
        let mut path = prefix.clone();
        path.push(full);
        if is_bus_define(&path) {
            assert!(
                !public,
                "{}: re-exports `bus::define` -- call `bus::define` directly so the \
                 define-site scan sees every call",
                self.file_label
            );
            self.names.insert(local);
        }
    }

    /// Records the call when `func` is `bus::define`.
    fn record(&mut self, func: &syn::Expr, args: Vec<syn::Expr>) {
        let syn::Expr::Path(p) = func else { return };
        let path: Vec<String> = p.path.segments.iter().map(|s| s.ident.to_string()).collect();
        if is_bus_define(&path) || (path.len() == 1 && self.names.contains(&path[0])) {
            let line = p.path.segments[0].ident.span().start().line;
            self.calls.push(DefineCall { line, args });
        }
    }
}

impl<'ast> syn::visit::Visit<'ast> for DefineFinder<'_> {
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
        let public = !matches!(item.vis, syn::Visibility::Inherited);
        self.bind_use(&item.tree, &mut Vec::new(), public);
    }

    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        self.record(&call.func, call.args.iter().cloned().collect());
        syn::visit::visit_expr_call(self, call);
    }

    /// A macro body is opaque to syn: one that mentions a define name is parsed as
    /// comma-separated expressions, and one that does not parse that way panics rather
    /// than hide a call.
    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        fn mentions(tokens: proc_macro2::TokenStream, names: &BTreeSet<String>) -> bool {
            tokens.into_iter().any(|tree| match tree {
                proc_macro2::TokenTree::Ident(i) => i == "define" || names.contains(&i.to_string()),
                proc_macro2::TokenTree::Group(g) => mentions(g.stream(), names),
                _ => false,
            })
        }
        if !mentions(mac.tokens.clone(), &self.names) {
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
            syn::visit::Visit::visit_expr(self, expr);
        }
    }
}

/// Every non-test `bus::define` call in one source file. The file's top-level `use` items
/// are bound before any call is matched, so a `use` below its first call still counts.
fn define_calls(file_label: &str, text: &str) -> Vec<DefineCall> {
    let file = syn::parse_file(text)
        .unwrap_or_else(|e| panic!("{file_label}: not parseable as Rust: {e}"));
    let mut finder = DefineFinder { file_label, names: BTreeSet::new(), calls: Vec::new() };
    for item in &file.items {
        if let syn::Item::Use(u) = item {
            if !is_cfg_test(&u.attrs) {
                syn::visit::Visit::visit_item_use(&mut finder, u);
            }
        }
    }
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
pub fn parse_define_sites(file_label: &str, text: &str) -> BTreeSet<(String, u32)> {
    let mut sites: BTreeSet<(String, u32)> = BTreeSet::new();
    for DefineCall { line, args } in define_calls(file_label, text) {
        let at = format!("{file_label}:{line}");
        let Some(syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Str(topic), .. })) = args.first()
        else {
            panic!("{at}: a `define` call's topic is not a string literal");
        };
        let topic = topic.value();
        let Some(syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Int(version), .. })) = args.get(1)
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
        let version: u32 = written.parse().unwrap_or_else(|e| {
            panic!("{at}: version literal {written:?} failed to parse as u32: {e}")
        });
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
pub fn union_define_sites<'a>(
    files: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> BTreeSet<(String, u32)> {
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

/// Every non-test `.rs` file under the [`DEFINE_SCAN_ROOTS`] of `workspace_root`, sorted,
/// skipping `target/`, `tests/`, dot directories and `core/bus` (which defines `define`).
fn define_scan_files(workspace_root: &Path) -> Vec<PathBuf> {
    let mut pending: Vec<PathBuf> = DEFINE_SCAN_ROOTS
        .iter()
        .map(|root| workspace_root.join(root))
        .filter(|dir| dir.is_dir())
        .collect();
    let bus = workspace_root.join("core").join("bus");
    let mut files = Vec::new();
    while let Some(dir) = pending.pop() {
        let entries = std::fs::read_dir(&dir)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", dir.display()));
        for entry in entries {
            let path = entry.expect("readable dir entry").path();
            if path.is_dir() {
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                let skip = name == "target" || name == "tests" || name.starts_with('.');
                if !skip && path != bus {
                    pending.push(path);
                }
            } else if is_contract_source(&path) {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

/// Every `(topic, version)` pair a `bus::define` call declares -- the repository's one
/// filesystem answer to "which event topics exist". A gate that keeps its own topic list
/// (topiccheck's `defined_topics()`, audit's `DURABLE_TOPICS` plus `NOT_LOGGED`) diffs
/// that list against this set, so an events crate nobody added to the list fails the gate
/// instead of being skipped by it.
///
/// Every non-test source file of the workspace is parsed ([`define_scan_files`]), and a
/// `bus::define` call outside `api/<domain>/events/src/` and `core/controlplane/src/`
/// panics with its file and line, so every topic comes from those two homes.
///
/// Panics, naming the path, on an unreadable directory or file, on a file syn cannot
/// parse, on finding no define site at all, and on any site [`parse_define_sites`] or
/// [`union_define_sites`] rejects.
pub fn event_define_sites(workspace_root: &Path) -> BTreeSet<(String, u32)> {
    let mut homes: Vec<(String, String)> = Vec::new();
    let mut strays: Vec<String> = Vec::new();
    for path in define_scan_files(workspace_root) {
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
        let label = path.display().to_string();
        let rel = path.strip_prefix(workspace_root).expect("scanned file under the root");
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
        workspace_root.display()
    );
    sites
}

#[cfg(test)]
mod tests;
