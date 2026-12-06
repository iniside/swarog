//! `controlplane` — the admin control-plane contract. A module implements [`Provider`]
//! and contributes it to [`PROVIDER_SLOT`]; [`ControlPlane`] is one process's face over
//! its providers. No HTML crosses this contract.

#[cfg(test)]
use std::collections::BTreeMap;
#[cfg(test)]
use std::sync::Arc;

use async_trait::async_trait;
use rpc_macro::rpc;

/// An enum's variant names, generated from the enum's own definition.
pub trait Variants {
    /// The enum's name.
    const NAME: &'static str;
    /// Every variant, in declaration order.
    const VARIANTS: &'static [&'static str];
    /// This value's variant.
    fn variant(&self) -> &'static str;
}

/// An enum declared through `variants!`: its name, its variants, and whether the portal draws it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeclaredEnum {
    pub name: &'static str,
    pub variants: &'static [&'static str],
    /// `true` for `variants! { drawn; .. }`, `false` for `variants! { undrawn; .. }`.
    pub drawn: bool,
}

#[linkme::distributed_slice]
static DECLARED_ENUMS: [DeclaredEnum];

/// Every enum declared through `variants!`, in no fixed order.
pub fn declared_enums() -> &'static [DeclaredEnum] {
    &DECLARED_ENUMS
}

/// Emits the enum as written plus its [`Variants`] impl, and registers it in
/// [`declared_enums`] as drawn or undrawn by the portal.
macro_rules! variants {
    (drawn; $($item:tt)*) => {
        variants!(@emit true; $($item)*);
    };
    (undrawn; $($item:tt)*) => {
        variants!(@emit false; $($item)*);
    };
    (
        @emit $drawn:literal;
        $(#[$meta:meta])*
        $vis:vis enum $name:ident {
            $(
                $(#[$vmeta:meta])*
                $variant:ident
                $( ( $($tuple:ty),* $(,)? ) )?
                $( { $( $(#[$fmeta:meta])* $field:ident : $fty:ty ),* $(,)? } )?
            ),* $(,)?
        }
    ) => {
        $(#[$meta])*
        $vis enum $name {
            $(
                $(#[$vmeta])*
                $variant
                $( ( $($tuple),* ) )?
                $( { $( $(#[$fmeta])* $field : $fty ),* } )?
            ),*
        }

        impl Variants for $name {
            const NAME: &'static str = stringify!($name);
            const VARIANTS: &'static [&'static str] = &[$(stringify!($variant)),*];

            fn variant(&self) -> &'static str {
                match self {
                    $(Self::$variant { .. } => stringify!($variant),)*
                }
            }
        }

        const _: () = {
            #[linkme::distributed_slice(DECLARED_ENUMS)]
            static ENTRY: DeclaredEnum = DeclaredEnum {
                name: <$name as Variants>::NAME,
                variants: <$name as Variants>::VARIANTS,
                drawn: $drawn,
            };
        };
    };
}

mod view;

pub use view::{
    ago, purge_backlog_body, Align, AttentionItem, Axis, Banner, Cell, CellKind, Column,
    ConfirmSpec, ConfirmTone, DataTable, Delta, EntityHeader, FilterDef, FilterKind, KpiTile, Link,
    Noun, PageInfo, Palette, PanelBody, Primitive, PropertyList, QueueItem, QueueState, Row,
    SecretReveal, Series, ServiceItem, ServiceState, ServiceStatus, Severity, SortDir, TimeRange,
    TimeSeriesChart, Timeline, TimelineEntry, Tone, WorkQueue,
};

mod manifest;

pub use manifest::{
    ActionDecl, ActionPoint, ContributionDecl, Emphasis, EntityKindDecl, Layout, Manifest,
    NavEntry, NavSection, PageDecl, Point, SearchDecl, Then, WriteRefusal,
};

mod form;

pub use form::{
    decode_field, decode_money, duration_secs, encode_field, form_mode_error, form_mode_errors,
    form_spec_errors, multi_decl_error, Field, FieldError, FieldKind, FieldValue, FormMode,
    FormSpec, MoneyShapeError, ReasonReq, MAX_ITEM_BYTES, MAX_PANEL_REFS, MAX_SELECTED,
};

mod contract;

pub use contract::{
    fake_hash, input_within_cap, merge_sections, EntityRef, InvokeCall, InvokeOutcome, LocalFace,
    LostSection, MergedSection, PanelQuery, PrepareCall, Provider, Role, SearchHit, SearchQuery,
    SectionMerge, Source, DEFAULT_PANEL_DEADLINE_MS, DEFAULT_SEARCH_DEADLINE_MS, EVENT_LOG_PAGE,
    EVENT_LOG_PAGE_MODULE, INVOKE_DEADLINE, MAX_INPUT_VALUE_BYTES, MAX_OPERATOR_BYTES,
    PAGE_PARAM_QUEUE_STATE, PAGE_PARAM_SEARCH, PROVIDER_SLOT, SECTIONS, SOURCE_SLOT,
};

use form::items_refusal;
#[cfg(test)]
use form::DURATION_UNITS;

pub mod events;
pub mod order;

/// One process's providers behind one face; implemented by core, never by a module.
#[rpc(prefix = "cp")]
#[async_trait]
pub trait ControlPlane: Send + Sync {
    #[retry_safe]
    async fn manifests(&self) -> Result<Vec<Manifest>, opsapi::Error>;
    #[retry_safe]
    async fn panel(&self, req: PanelQuery) -> Result<PanelBody, opsapi::Error>;
    #[retry_safe]
    async fn search(&self, req: SearchQuery) -> Result<Vec<SearchHit>, opsapi::Error>;
    async fn invoke(&self, req: InvokeCall) -> Result<InvokeOutcome, opsapi::Error>;
    #[retry_safe]
    async fn prepare(&self, req: PrepareCall) -> Result<Then, opsapi::Error>;
}

#[cfg(test)]
mod tests;
