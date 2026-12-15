//! Source-derived inventory of string-bearing RPC request fields.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context as _, Result};
use syn::{
    Attribute, Fields, GenericArgument, Item, ItemEnum, ItemStruct, ItemTrait, PathArguments, TraitItem,
    Type,
};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Exposure {
    External,
    Wire,
}

impl Exposure {
    pub fn label(self) -> &'static str {
        match self {
            Self::External => "external",
            Self::Wire => "wire",
        }
    }
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct InputKey {
    pub wire_method: String,
    pub wire_field_name: String,
    pub exposure: Exposure,
}

type StructFields = Vec<(String, Type)>;

/// What the traversal knows about a named type declared in the API crate under scan.
enum Shape {
    /// A struct with named fields — traversed field by field.
    Named(StructFields),
    /// A tuple or unit struct: no field names exist to build an [`InputKey`] from, so
    /// using one as a request argument is rejected rather than silently skipped.
    Unnamed,
    /// A `type X = ...;` alias, resolved to its target before any other decision.
    Alias(Box<Type>),
    /// An enum whose variants are all unit: on the wire one of its variant names, so a
    /// field of it is one key.
    UnitEnum,
    /// An enum with a data-carrying variant, rejected like [`Shape::Unnamed`].
    DataEnum,
    /// A struct whose `#[serde]` carries a key that changes or hides its wire field names
    /// (named here); rejected when a request reaches it, so an output type may keep one.
    UnfollowedSerde(String),
}

/// Field `#[serde]` keys that leave the field's wire name and the shape of its value as written,
/// beside `rename = "..."`, which the scan applies. Any other key (`alias`, `flatten`, `with`,
/// `deserialize_with`, `skip`, ...) fails closed.
const NEUTRAL_FIELD_SERDE_KEYS: &[&str] = &["default", "skip_serializing_if", "skip_serializing", "serialize_with"];

/// Container `#[serde]` keys that leave every field's wire name as written (`rename` names the
/// type only). Any other key (`rename_all`, `transparent`, `from`, ...) fails closed.
const NEUTRAL_CONTAINER_SERDE_KEYS: &[&str] = &["default", "deny_unknown_fields", "rename"];

type Types = BTreeMap<String, Shape>;

/// Rust primitives, which by construction carry no caller-supplied text. This is a
/// closed category, not a hand-maintained decision list.
const SCALAR_TYPES: &[&str] = &[
    "bool", "char", "f32", "f64", "i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32",
    "u64", "u128", "usize",
];

/// One NON-primitive request type the traversal deliberately stops at.
pub struct OpaqueType {
    /// The type path EXACTLY as a contract writes it. Matched against the written path,
    /// not the last segment, so a foreign `somecrate::Identity` is not allowlisted by
    /// sharing a name with the listed type.
    pub name: &'static str,
    /// Workspace-relative file declaring the type — the source of truth the list's
    /// self-check (`input_inventory_tests.rs`) parses, so an entry naming a renamed or
    /// deleted type fails instead of quietly allowlisting nothing.
    pub declared_in: &'static str,
    /// Why a request argument of this type carries no caller-supplied text.
    pub why: &'static str,
}

/// The NON-primitive request types the traversal stops at. Anything else is a hard
/// failure, so a new foreign type cannot enter a contract's request surface unexamined.
pub const OPAQUE_REQUEST_TYPES: &[OpaqueType] = &[OpaqueType {
    name: "Identity",
    declared_in: "core/opsapi/src/lib.rs",
    why: "opsapi::Identity is set at exactly two trusted seams — the gateway front handler \
          after bearer verification, and the generated edge-server adapter from the \
          mTLS-authenticated request envelope's identity field — and never parsed from a \
          caller-supplied request field. Its user_id IS written to storage by domain \
          modules, so the property that matters is the provenance, not the destination; \
          the wrapped string is unreachable as a request DTO field because the type has no \
          public field at all",
}];

/// A free-form JSON document is caller text with no declared field names: it is one input under its field name.
const JSON_VALUE_TYPE: &str = "serde_json::Value";

/// String-keyed map types: a caller-controlled bag of text with no declared field names,
/// so both legs are recorded under the reserved `<key>`/`<value>` suffixes.
const STRING_MAP_TYPES: &[&str] = &["BTreeMap", "HashMap"];

/// The string-bearing request fields of every SERVED domain's contracts.
///
/// "Served" is [`rpc_contract_model::served_domains`]: the input policy exists to classify
/// text a caller can actually send, so a domain whose contracts landed ahead of its
/// `modules/<name>` contributes no keys and needs no policy entries until the module's
/// commit. `served_domains` errors rather than returning an empty set, so this cannot go
/// vacuous. `core/controlplane` is served by core in every edge process, so its contract is
/// admitted whenever it exists.
pub fn discover(workspace_root: &Path) -> Result<BTreeSet<InputKey>> {
    let served = rpc_contract_model::served_domains(workspace_root)
        .with_context(|| format!("list served domains under {}/modules", workspace_root.display()))?;
    let api_root = &workspace_root.join("api");
    let mut src_dirs = Vec::new();
    for domain in sorted_dirs(api_root)? {
        let is_served = domain
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| served.contains(name));
        if is_served {
            src_dirs.push((domain.join("api/src"), ContractRoot::Domain));
        }
    }
    src_dirs.push((workspace_root.join("core/controlplane/src"), ContractRoot::ControlPlane));
    let mut out = BTreeSet::new();
    for (src, root) in src_dirs {
        if !src.is_dir() {
            continue;
        }
        let files = rpc_contract_model::contract_sources(&src)
            .with_context(|| format!("read contract sources {}", src.display()))?;
        let sources = files
            .iter()
            .map(|path| {
                std::fs::read_to_string(path)
                    .with_context(|| format!("read RPC contract {}", path.display()))
            })
            .collect::<Result<Vec<_>>>()?;
        let discovered = discover_sources(&sources, root)
            .with_context(|| format!("discover request fields under {}", src.display()))?;
        for key in discovered {
            if !out.insert(key.clone()) {
                bail!("duplicate discovered input key: {}", render_key(&key));
            }
        }
    }
    Ok(out)
}

/// Which contract crate a source set comes from. Only core/controlplane defines the
/// `variants!` macro the walker reads through; in a domain API crate the same name
/// could be any macro, so it is refused like every other item-position invocation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ContractRoot {
    Domain,
    ControlPlane,
}

fn discover_sources(sources: &[String], root: ContractRoot) -> Result<BTreeSet<InputKey>> {
    let syntax = sources
        .iter()
        .map(|source| syn::parse_file(source).context("parse API source"))
        .collect::<Result<Vec<_>>>()?;
    let mut types = Types::new();
    let mut traits = Vec::new();
    for file in &syntax {
        walk_items(&file.items, root, &mut types, &mut traits)?;
    }

    let mut out = BTreeSet::new();
    for item in traits {
        let Some(prefix) = rpc_contract_model::trait_prefix(item)? else {
            continue;
        };
        for trait_item in &item.items {
            if let TraitItem::Macro(mac) = trait_item {
                bail!(
                    "#[rpc] trait {:?} has a macro invocation {}! in its body, so its real \
                     method set is not visible to the input inventory. Write the methods out.",
                    item.ident.to_string(),
                    path_string(&mac.mac.path)
                );
            }
        }
        let mut item = item.clone();
        for method in rpc_contract_model::build_methods(&mut item)? {
            let wire_method = format!("{prefix}.{}", lower_camel(&method.method_ident.to_string()));
            let exposure = if method.http.is_some() {
                Exposure::External
            } else {
                Exposure::Wire
            };
            for arg in method.args {
                let arg_name = arg.ident.to_string();
                let wire_name = arg.rename.unwrap_or(arg_name);
                collect_type(
                    &arg.ty,
                    &wire_method,
                    &wire_name,
                    exposure,
                    &types,
                    &mut BTreeSet::new(),
                    &mut out,
                )?;
            }
        }
    }
    Ok(out)
}

/// Collects every declared request DTO and every trait, RECURSING into inline `mod`
/// blocks.
///
/// TOTAL BY CONSTRUCTION, like [`collect_type`]: an item either contributes, is
/// descended into, or is a shape that cannot declare a contract. A top-level-only walk
/// makes an `#[rpc]` trait or request DTO inside an inline `mod` invisible — no
/// key, no golden row, and every input gate green over an unexamined caller string.
fn walk_items<'a>(
    items: &'a [Item],
    root: ContractRoot,
    types: &mut Types,
    traits: &mut Vec<&'a ItemTrait>,
) -> Result<()> {
    for item in items {
        let (name, shape) = match item {
            Item::Struct(item) => (item.ident.to_string(), parse_struct(item)?),
            Item::Enum(item) => (item.ident.to_string(), parse_enum(item)),
            Item::Type(item) => (item.ident.to_string(), Shape::Alias(item.ty.clone())),
            Item::Trait(item) => {
                traits.push(item);
                continue;
            }
            Item::Mod(module) => {
                // `#[cfg(test)]` mirrors rpc_contract_model::contract_sources' exclusion of
                // tests.rs: a fixture contract inside a test module is not a real contract.
                if !is_cfg_test(&module.attrs) {
                    if let Some((_, inner)) = &module.content {
                        walk_items(inner, root, types, traits)?;
                    }
                }
                continue;
            }
            Item::Macro(mac)
                if root == ContractRoot::ControlPlane
                    && mac.ident.is_none()
                    && mac.mac.path.is_ident("variants") =>
            {
                let item = variants_enum(&mac.mac)?;
                (item.ident.to_string(), parse_enum(&item))
            }
            // An item-position macro INVOCATION can expand to a trait or a DTO the scan
            // would never see. A `macro_rules!` DEFINITION (ident set) declares nothing by
            // itself — every use of it is an invocation, caught here.
            Item::Macro(mac) if mac.ident.is_none() => bail!(
                "item-position macro invocation {}! in a contract source: it may expand to an \
                 #[rpc] trait or a request DTO the input inventory cannot see. Write the \
                 declaration out.",
                path_string(&mac.mac.path)
            ),
            _ => continue,
        };
        if types.insert(name.clone(), shape).is_some() {
            bail!("ambiguous request DTO {name:?}: declared more than once in one API crate");
        }
    }
    Ok(())
}

/// The one enum a controlplane `variants! { drawn|undrawn; <enum> }` invocation declares;
/// the macro re-emits it unchanged, so it is scanned as if written directly.
fn variants_enum(mac: &syn::Macro) -> Result<ItemEnum> {
    mac.parse_body_with(|input: syn::parse::ParseStream| {
        let form: syn::Ident = input.parse()?;
        if form != "drawn" && form != "undrawn" {
            return Err(syn::Error::new(form.span(), "expected `drawn` or `undrawn`"));
        }
        input.parse::<syn::Token![;]>()?;
        input.parse::<ItemEnum>()
    })
    .context("variants! must hold `drawn;` or `undrawn;` followed by exactly one enum")
}

fn is_cfg_test(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path().is_ident("cfg") && {
            let mut found = false;
            let _ = attr.parse_nested_meta(|meta| {
                found |= meta.path.is_ident("test");
                Ok(())
            });
            found
        }
    })
}

/// A path rendered the way it is WRITTEN (`opsapi::Identity`), generic arguments
/// dropped — the form [`OPAQUE_REQUEST_TYPES`] is matched against.
fn path_string(path: &syn::Path) -> String {
    let mut out = if path.leading_colon.is_some() {
        "::".to_owned()
    } else {
        String::new()
    };
    for (index, segment) in path.segments.iter().enumerate() {
        if index > 0 {
            out.push_str("::");
        }
        out.push_str(&segment.ident.to_string());
    }
    out
}

/// Walks one request argument (or nested field) and records every string it can carry.
///
/// TOTAL BY CONSTRUCTION: every arm either records a key, recurses, or `bail!`s. A type
/// the traversal cannot resolve is a hard failure, never a silent skip — a skipped type
/// means an unbounded caller string reaches storage with every conformance gate green.
fn collect_type(
    ty: &Type,
    method: &str,
    field: &str,
    exposure: Exposure,
    types: &Types,
    visiting: &mut BTreeSet<String>,
    out: &mut BTreeSet<InputKey>,
) -> Result<()> {
    if let Type::Reference(reference) = ty {
        return collect_type(&reference.elem, method, field, exposure, types, visiting, out);
    }
    if is_string(ty) {
        return record(method, field, exposure, out);
    }
    if let Some(inner) = container_inner(ty) {
        return collect_type(inner, method, field, exposure, types, visiting, out);
    }
    let Some(name) = type_name(ty) else {
        bail!(
            "{method} request field {field:?} has {}, which the input inventory cannot \
             traverse. Request arguments must be named types (see the accepted set in \
             tools/conformance/src/input_inventory.rs).",
            describe(ty)
        );
    };
    if let Some((key_ty, value_ty)) = string_map_args(ty) {
        collect_type(
            key_ty,
            method,
            &format!("{field}.<key>"),
            exposure,
            types,
            visiting,
            out,
        )?;
        return collect_type(
            value_ty,
            method,
            &format!("{field}.<value>"),
            exposure,
            types,
            visiting,
            out,
        );
    }
    if let Some(shape) = types.get(&name).filter(|_| is_local_path(ty)) {
        if !visiting.insert(name.clone()) {
            bail!("recursive request DTO {name:?} is unsupported");
        }
        match shape {
            Shape::Alias(target) => {
                collect_type(target, method, field, exposure, types, visiting, out)?;
            }
            Shape::Named(fields) => {
                for (child, child_ty) in fields {
                    collect_type(
                        child_ty,
                        method,
                        &format!("{field}.{child}"),
                        exposure,
                        types,
                        visiting,
                        out,
                    )?;
                }
            }
            Shape::Unnamed => bail!(
                "{method} request field {field:?} has type {name:?}, a tuple or unit struct: \
                 its members have no wire field names, so no input policy can be attached to \
                 them. Give it named fields."
            ),
            Shape::UnitEnum => record(method, field, exposure, out)?,
            Shape::DataEnum => bail!(
                "{method} request field {field:?} has type {name:?}, an enum with a \
                 data-carrying variant: its members have no wire field names, so no input \
                 policy can be attached to them. Use a struct with named fields."
            ),
            Shape::UnfollowedSerde(what) => bail!(
                "{method} request field {field:?} has type {name:?}, whose #[serde] {what} \
                 changes or hides wire field names the input inventory does not follow. Drop \
                 it, or teach tools/conformance/src/input_inventory.rs to read it."
            ),
        }
        visiting.remove(&name);
        return Ok(());
    }
    if SCALAR_TYPES.contains(&name.as_str()) {
        return Ok(());
    }
    let written = written_path(ty).unwrap_or_else(|| name.clone());
    if written == JSON_VALUE_TYPE {
        return record(method, field, exposure, out);
    }
    if OPAQUE_REQUEST_TYPES
        .iter()
        .any(|opaque| opaque.name == written)
    {
        return Ok(());
    }
    bail!(
        "{method} request field {field:?} has type {written:?}, which the input inventory \
         cannot traverse: it is not a String, a container or string map of one, a DTO, \
         alias or enum declared in this API crate, a primitive scalar, or a listed opaque type. \
         Either give it named String fields in its own api crate, or — if it genuinely \
         carries no caller-supplied text — add it to OPAQUE_REQUEST_TYPES in \
         tools/conformance/src/input_inventory.rs together with the reason."
    );
}

fn container_inner(ty: &Type) -> Option<&Type> {
    type_args(ty, &["Option", "Vec", "Box"])?.first().copied()
}

/// The `(K, V)` of a string-keyed map, for the map types the request surface may use.
fn string_map_args(ty: &Type) -> Option<(&Type, &Type)> {
    let args = type_args(ty, STRING_MAP_TYPES)?;
    match args[..] {
        [key, value] => Some((key, value)),
        _ => None,
    }
}

/// The angle-bracketed type arguments of `ty`, if its last path segment is one of `names`.
fn type_args<'a>(ty: &'a Type, names: &[&str]) -> Option<Vec<&'a Type>> {
    let Type::Path(path) = ty else { return None };
    let segment = path.path.segments.last()?;
    if !names.contains(&segment.ident.to_string().as_str()) {
        return None;
    }
    let PathArguments::AngleBracketed(args) = &segment.arguments else {
        return None;
    };
    Some(
        args.args
            .iter()
            .filter_map(|arg| match arg {
                GenericArgument::Type(ty) => Some(ty),
                _ => None,
            })
            .collect(),
    )
}

/// A human name for a type the traversal rejects, so the failure says WHAT it hit.
fn describe(ty: &Type) -> &'static str {
    match ty {
        Type::Array(_) => "an array type",
        Type::BareFn(_) => "a function-pointer type",
        Type::Group(_) | Type::Paren(_) => "a grouped type",
        Type::ImplTrait(_) => "an `impl Trait` type",
        Type::Infer(_) => "an inferred (`_`) type",
        Type::Macro(_) => "a macro-generated type",
        Type::Never(_) => "the never (`!`) type",
        Type::Ptr(_) => "a raw-pointer type",
        Type::Slice(_) => "a slice type",
        Type::TraitObject(_) => "a trait-object type",
        Type::Tuple(_) => "a tuple type",
        _ => "an unnamed type",
    }
}

fn is_string(ty: &Type) -> bool {
    matches!(type_name(ty).as_deref(), Some("String" | "str"))
}

fn type_name(ty: &Type) -> Option<String> {
    let Type::Path(path) = ty else { return None };
    Some(path.path.segments.last()?.ident.to_string())
}

/// Whether `ty` names a type of the crate under scan: one segment, or a `crate::`,
/// `self::` or `super::` path. The type index is keyed by the last segment, so a foreign
/// `other::Kind` must not resolve to a local `Kind`.
fn is_local_path(ty: &Type) -> bool {
    let Type::Path(path) = ty else { return false };
    let segments = &path.path.segments;
    let relative = |s: &syn::PathSegment| s.ident == "crate" || s.ident == "self" || s.ident == "super";
    path.qself.is_none()
        && path.path.leading_colon.is_none()
        && (segments.len() == 1 || segments.first().is_some_and(relative))
}

fn written_path(ty: &Type) -> Option<String> {
    let Type::Path(path) = ty else { return None };
    path.qself.is_none().then(|| path_string(&path.path))
}

fn record(method: &str, field: &str, exposure: Exposure, out: &mut BTreeSet<InputKey>) -> Result<()> {
    let key = InputKey {
        wire_method: method.to_owned(),
        wire_field_name: field.to_owned(),
        exposure,
    };
    if !out.insert(key.clone()) {
        bail!("duplicate discovered input key: {}", render_key(&key));
    }
    Ok(())
}

fn parse_enum(item: &ItemEnum) -> Shape {
    if item.variants.iter().all(|v| matches!(v.fields, Fields::Unit)) {
        Shape::UnitEnum
    } else {
        Shape::DataEnum
    }
}

fn parse_struct(item: &ItemStruct) -> Result<Shape> {
    if let Serde::Unfollowed(key) = serde_attrs(&item.attrs, NEUTRAL_CONTAINER_SERDE_KEYS)? {
        return Ok(Shape::UnfollowedSerde(format!("container key {key}")));
    }
    let Fields::Named(named) = &item.fields else {
        return Ok(Shape::Unnamed);
    };
    let mut fields = Vec::new();
    for field in &named.named {
        let Some(ident) = &field.ident else { continue };
        let rename = match serde_attrs(&field.attrs, NEUTRAL_FIELD_SERDE_KEYS)? {
            Serde::Rename(rename) => rename,
            Serde::Unfollowed(key) => return Ok(Shape::UnfollowedSerde(format!("key {key} on field {ident}"))),
        };
        fields.push((rename.unwrap_or_else(|| ident.to_string()), field.ty.clone()));
    }
    Ok(Shape::Named(fields))
}

/// What the `#[serde]` attributes of one field or container say about wire names.
enum Serde {
    /// Only keys of the neutral list, and `rename = "..."` if one was given.
    Rename(Option<String>),
    /// The first key outside the neutral list.
    Unfollowed(String),
}

fn serde_attrs(attrs: &[Attribute], neutral: &[&str]) -> Result<Serde> {
    let mut rename = None;
    let mut unfollowed = None;
    for attr in attrs.iter().filter(|attr| attr.path().is_ident("serde")) {
        let parsed = attr.parse_nested_meta(|meta| {
            let key = path_string(&meta.path);
            if key == "rename" && meta.input.peek(syn::Token![=]) {
                rename = Some(meta.value()?.parse::<syn::LitStr>()?.value());
            } else if neutral.contains(&key.as_str()) {
                if meta.input.peek(syn::Token![=]) {
                    // The value (`skip_serializing_if = "..."`) is read past, or the next key
                    // fails to parse.
                    meta.value()?.parse::<syn::Expr>()?;
                }
            } else {
                // Stops the parse; the key, not this error, is the answer.
                unfollowed = Some(key);
                return Err(meta.error("unfollowed serde key"));
            }
            Ok(())
        });
        if let Some(key) = unfollowed {
            return Ok(Serde::Unfollowed(key));
        }
        parsed?;
    }
    Ok(Serde::Rename(rename))
}

fn sorted_dirs(root: &Path) -> Result<Vec<PathBuf>> {
    let mut dirs = std::fs::read_dir(root)
        .with_context(|| format!("read API root {}", root.display()))?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect::<Vec<_>>();
    dirs.sort();
    Ok(dirs)
}

fn lower_camel(snake: &str) -> String {
    let mut parts = snake.split('_').filter(|part| !part.is_empty());
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            out.extend(first.to_uppercase());
            out.push_str(chars.as_str());
        }
    }
    out
}

pub fn render_key(key: &InputKey) -> String {
    format!(
        "{}\t{}\t{}",
        key.wire_method,
        key.wire_field_name,
        key.exposure.label()
    )
}

pub fn render_golden(keys: &BTreeSet<InputKey>) -> String {
    let mut out = String::from("wire_method\twire_field_name\texposure\n");
    for key in keys {
        out.push_str(&render_key(key));
        out.push('\n');
    }
    out
}

pub fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

pub fn golden_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("input-fields.golden.tsv")
}

pub fn golden_findings(actual: &str, committed: &str) -> Vec<String> {
    if actual == committed {
        Vec::new()
    } else {
        vec!["input inventory differs from tools/conformance/input-fields.golden.tsv — update tools/conformance/src/policy.rs, then regenerate the snapshot with `cargo run -p verifyctl -- --bless-input-golden` and commit it".to_owned()]
    }
}

pub fn policy_key_findings(discovered: &BTreeSet<InputKey>, policy: &[InputKey]) -> Vec<String> {
    let mut findings = Vec::new();
    let policy_set = policy.iter().cloned().collect::<BTreeSet<_>>();
    if policy_set.len() != policy.len() {
        let mut seen = BTreeSet::new();
        for key in policy {
            if !seen.insert(key) {
                findings.push(format!("duplicate input policy for {}", render_key(key)));
            }
        }
    }
    for key in discovered.difference(&policy_set) {
        findings.push(format!("missing input policy for {}", render_key(key)));
    }
    for key in policy_set.difference(discovered) {
        findings.push(format!("orphan input policy for {}", render_key(key)));
    }
    findings
}

#[cfg(test)]
#[path = "input_inventory_tests.rs"]
mod tests;
