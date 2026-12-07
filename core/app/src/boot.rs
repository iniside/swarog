//! The four small startup helpers `run` consults before it owns a running process: the
//! push-sink decision, the module-set assertion, and the two internal-edge registrations
//! applied after Build.

use std::sync::Arc;

use lifecycle::{Context, Module};

/// Picks the one sink a process installs on its [`push::Push`] handle, or `None`.
///
/// Split out from `run` so the decision has a zero-I/O authority the tests execute
/// directly (same reason as [`crate::validate_pool_max`]): the two-sink arm is otherwise
/// reachable only by booting a real fleet. Zero is legal and common — most split
/// processes host neither the front door's local sink nor a backplane sender, and their
/// `send` answers `NoSink`. Two is a wiring bug with no right answer, so it fails
/// startup instead of silently picking one.
pub(crate) fn select_push_sink(
    sinks: Vec<Arc<dyn push::Sink>>,
) -> anyhow::Result<Option<Arc<dyn push::Sink>>> {
    if sinks.len() > 1 {
        anyhow::bail!(
            "{} push sinks contributed to push::SINK_SLOT; a process resolves a target one \
             way — host the front door's local sink or a backplane sender, never both",
            sinks.len()
        );
    }
    Ok(sinks.into_iter().next())
}

/// Asserts every module's declared [`Module::requires`] is satisfied by a provider
/// present in this process's module set — a real module OR a remote stub (both
/// report the dependency name from [`Module::name`]). A gap is a wiring bug in the
/// entrypoint's static list, better loud at startup than a `require` panic deep in
/// Build. Kept HERE, not in `lifecycle`, because "is the process's module set
/// complete?" is a topology concern the boot layer owns.
pub fn validate_requires(modules: &[Box<dyn Module>]) -> anyhow::Result<()> {
    let present: std::collections::HashSet<&str> = modules.iter().map(|m| m.name()).collect();
    for m in modules {
        for dep in m.requires() {
            if !present.contains(dep.as_str()) {
                anyhow::bail!(
                    "module {:?} requires {:?}, but no provider is present in this process",
                    m.name(),
                    dep,
                );
            }
        }
    }
    Ok(())
}

/// Applies every [`edge::EdgeReg`] contributed to [`edge::EDGE_SLOT`] onto `server`,
/// returning how many were applied. Called by [`crate::run`] after Build (so every module's
/// `init` has contributed) and before `listen` — and ONLY when this process actually
/// has an internal edge server; the monolith never calls it, so the contributions
/// are silently dropped there. Each registration is one-shot ([`edge::EdgeReg::apply`]
/// consumes the closure), so a re-drain cannot double-register.
pub(crate) fn apply_edge_registrations(ctx: &Context, server: &mut edge::Server) -> usize {
    let regs = ctx.contributions::<edge::EdgeReg>(edge::EDGE_SLOT);
    for reg in &regs {
        reg.apply(server);
    }
    regs.len()
}

/// Registers the ONE reserved [`opsapi::DESCRIBE_METHOD`] op on this process's internal
/// edge, serving the union of every module's [`opsapi::DESCRIBE_SLOT`] contribution
/// ([`opsapi::DescribeManifest::concat`]) — the SERVE side of routing-as-data (D1.5b),
/// so a managed gateway (D2) can fetch each peer's `#[http]` manifest at runtime instead
/// of importing its `<name>rpc` glue at compile time. Returns the concatenated manifest
/// it registered.
///
/// Called by [`crate::run`] ONLY when this process serves an internal edge (the same gate as
/// [`apply_edge_registrations`]), and EXACTLY ONCE per process — regardless of how many
/// `#[http]` modules co-host here. That is the whole point of aggregating DATA in a slot
/// and registering in `app` rather than letting each module call
/// [`edge::Server::register_describe`] itself: the reserved `__describe` is a single wire
/// name, and `register_describe` reuses [`edge::Server::handle`], which PANICS on a
/// duplicate — so a per-module registration would be a loud boot failure on any process
/// with ≥2 `#[http]` modules (today's monolith serves no edge, but a future multi-domain
/// edge process must not become a landmine). One registration per process is
/// collision-free by construction and still exposes the process's whole HTTP surface.
///
/// Registered UNCONDITIONALLY on an edge-serving process even when the manifest is empty
/// (a wire-only svc): every edge peer then answers `__describe` uniformly, so a managed
/// gateway can dial it on any peer and get an authoritative (possibly empty) route set
/// rather than an `UnknownMethod → NotFound` it must special-case.
pub(crate) fn register_process_describe(ctx: &Context, server: &mut edge::Server) -> opsapi::DescribeManifest {
    let manifest = opsapi::DescribeManifest::concat(
        ctx.contributions::<opsapi::DescribeManifest>(opsapi::DESCRIBE_SLOT),
    );
    server.register_describe(manifest.clone());
    manifest
}
