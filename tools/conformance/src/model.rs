//! Private policy and fixture model for `conformancecheck`.
//!
//! These types deliberately live in the tool: shipping modules expose only
//! factual probes and never depend on conformance policy types.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Convention {
    EnvValidation,
    InputByteCaps,
    InfraOutage503,
    ArgonParity,
}

impl Convention {
    pub const ALL: [Convention; 4] = [
        Convention::EnvValidation,
        Convention::InputByteCaps,
        Convention::InfraOutage503,
        Convention::ArgonParity,
    ];
}

#[derive(Clone)]
pub struct Entry {
    pub module: &'static str,
    pub stances: Vec<(Convention, Stance)>,
}

impl Entry {
    pub fn stance(&self, convention: Convention) -> Option<&Stance> {
        self.stances
            .iter()
            .find(|(candidate, _)| *candidate == convention)
            .map(|(_, stance)| stance)
    }
}

#[derive(Clone)]
pub enum Stance {
    Applies(Fixture),
    NotApplicable {
        why: &'static str,
    },
    #[allow(dead_code)]
    KnownGap {
        why: &'static str,
        remediation: &'static str,
    },
}

#[derive(Clone)]
pub enum Fixture {
    EnvValidation(Vec<EnvCase>),
    InputByteCaps(Vec<CapCase>),
    InfraOutage503(Vec<OutageCase>),
    ArgonParity(ArgonParams),
}

#[derive(Clone, Copy, Debug)]
pub struct EnvCase {
    pub var: &'static str,
    pub bad_value: &'static str,
    /// The substring the boot error must contain — name the rule, not just the
    /// variable, when another branch could also name the variable.
    pub expect: &'static str,
}

#[derive(Clone)]
pub struct CapCase {
    pub name: &'static str,
    pub cap: usize,
    pub probe: Arc<dyn Fn(usize) -> bool + Send + Sync>,
    /// The value has one admitted length, not a ceiling (a uuid): `cap - 2` and `cap - 1`
    /// bytes must be rejected too. Every case is also probed at `cap + 1` and `cap + 2`.
    pub exact: bool,
    /// The control-plane writer (its `Manifest.module`) whose `cp.invoke` input-value cap
    /// this case proves, or `None` for every other case. The writer check matches on this
    /// field alone, never on `name`.
    pub writer: Option<&'static str>,
    /// The per-provider credential cap this case proves, as `(InputKey::wire_method,
    /// provider name)` — the op whose `credential` field it drives and the registry
    /// provider whose own `max_credential_bytes` its `cap` states — or `None` for every
    /// other case. The credential check matches on this field alone, never on `name`.
    pub credential: Option<(&'static str, &'static str)>,
    /// The input-policy rows this case proves, as `(InputKey::wire_method,
    /// InputKey::wire_field_name)` pairs, or `&[]` for a case that proves none (an admin
    /// form, a writer's `cp.invoke` value, a per-provider credential). Each pair names
    /// exactly one row of `policy::input_policies()`, and the case's `cap` must equal that
    /// row's Validated cap. The input-policy case check matches on this field alone, never
    /// on `name`.
    pub proves: &'static [(&'static str, &'static str)],
}

#[derive(Clone, Debug)]
pub enum InputPolicy {
    Validated {
        cap: usize,
        basis: &'static str,
    },
    // The clean real policy has zero gaps, but research mode and regression fixtures
    // retain this state so a future discovered gap cannot be mislabeled as compliant.
    #[allow(dead_code)]
    KnownGap {
        planned_cap: usize,
        remediation: &'static str,
    },
    Opaque {
        rationale: &'static str,
    },
}

#[derive(Clone)]
pub struct OutageCase {
    pub name: &'static str,
    pub probe: Arc<dyn Fn() -> BoxFuture<OutageClass> + Send + Sync>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum OutageClass {
    Unavailable,
    Rejected,
    Other(String),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ArgonParams {
    pub m_cost: u32,
    pub t_cost: u32,
    pub p_cost: u32,
    pub output_len: usize,
}
