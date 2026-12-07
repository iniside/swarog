//! Shared fixtures, builders and asserting helpers for the admin tests.

use super::super::*;

pub(super) use std::net::SocketAddr;
pub(super) use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
pub(super) use std::sync::{Arc, Mutex};
pub(super) use std::time::Duration;

pub(super) use axum::body::Body;
pub(super) use axum::extract::ConnectInfo;
pub(super) use axum::http::Request;
pub(super) use lifecycle::Context;
pub(super) use tower::ServiceExt as _; // for `oneshot`

pub(super) use testdb::test_pool;

pub(super) use std::collections::BTreeMap;

pub(super) use controlplane::{
    ActionDecl, ActionPoint, Align, Cell, CellKind, ContributionDecl, DataTable, Emphasis, EntityKindDecl, EntityRef,
    InvokeCall, InvokeOutcome, KpiTile, Manifest, PageInfo, Palette, PanelBody, PanelQuery, Point, Primitive,
    Link, PropertyList, Role, Row, SearchDecl, SearchHit, SearchQuery, Source, Then,
};

pub(super) use crate::engine::columns::{self, ColumnOutcome};
pub(super) use crate::engine::labels;
pub(super) use crate::engine::manifests::{refresh_once, Snapshot};
pub(super) use crate::engine::panels::{self, PanelState};
pub(super) use crate::engine::roles::Operator;
pub(super) use crate::engine::Engine;
pub(super) use crate::golden_tests::table_grid;

mod builders;
mod engine;
mod fakes;
mod fixtures;
mod http;

pub(super) use self::builders::*;
pub(super) use self::engine::*;
pub(super) use self::fakes::*;
pub(super) use self::fixtures::*;
pub(super) use self::http::*;
