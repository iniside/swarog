//! Cross-platform split-proof harness — replacement for the retired shell harnesses.
//!
//! The shell harnesses are structurally fragile on Windows (PowerShell native-arg
//! quote-stripping, MSYS `wait` hangs, winctrl exit-code false-throws). This harness
//! removes the shell entirely: the 15-service fleet is spawned via `processctl`
//! with a TYPED env map and a kill-on-drop guard, health-checked over `reqwest`,
//! DB-asserted via `sqlx`, and the client QUIC front driven through the `edge` crate as
//! a library. No `curl.exe`, no `psql.exe`, no `clientcli.exe`, no `winctrl`.
//!
//! The harness runs the full named split assertion set, then reboots the monolith for
//! parity and proves its native graceful shutdown. See
//! docs/plans/2026-07-11-1730-rust-splitproof-harness-plan.md.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use edge::{ClientPlaneClient, DevCA};
use processctl::{
    game_backend_fleet_with_environment, game_backend_monolith, rollout_lock_path, BorrowedLease, EnvironmentSnapshot,
    FleetFlavor, FleetInputs, FleetSpec, OutputDestination, OwnedChild, OwnedLease, PgSessionCapacity,
    ProcessGroupPolicy, ProofWebhooksTls, RolloutLock, ServiceSpec, ShutdownOutcome, ShutdownPolicy, SpawnSpec,
    WorkspaceLayout, HARNESS_RESERVE, SPLITPROOF_ASSERTION_POOL_MAX,
};
use splitproof::{fleet_liveness, Running};
use sqlx::postgres::PgPoolOptions;
use sqlx::{Connection as _, PgPool, Row};

use crate::idp::Idp;
use crate::pushws::{Frame, PushClient};

mod accounts_admin_checks;
mod accounts_browser_checks;
mod accounts_profile_checks;
mod accounts_token_checks;
mod agent_accounts_checks;
mod apikeys_admin_checks;
mod audit_admin_checks;
mod authz_admin_checks;
mod authz_checks;
mod characters_admin_checks;
mod client_credentials_checks;
mod expected_red;
mod fake_lore_diffs;
mod friends_admin_checks;
mod groups_admin_checks;
mod idp;
mod inventory_admin_checks;
mod lorehub_bridge_checks;
mod lorehub_checks;
mod lorehub_exchange_checks;
mod lorehub_http_checks;
mod lorehub_user_checks;
mod notifications_admin_checks;
mod oidc_code_checks;
mod oidc_device_checks;
mod oidc_discovery_checks;
mod party_checks;
mod pushws;
mod review_approvals_checks;
mod review_branch_checks;
mod review_checks;
mod review_drafts_checks;
mod review_merging_checks;
mod review_owners_checks;
mod review_schema_checks;
mod review_suggestion_checks;
mod review_watch_checks;
mod scheduler_admin_checks;
mod shop_account_checks;
mod shop_checks;
mod shop_order_checks;
mod shop_storefront_checks;
mod storage_admin_checks;
mod storage_checks;
mod tracker_admin_checks;
mod tracker_bridge_checks;
mod tracker_checks;
mod tracker_fixture;
mod tracker_milestone_checks;
mod tracker_view_checks;
mod wallet_ledger_checks;
mod webhooks_checks;
mod webhooks_tls;

#[cfg(test)]
mod tests;

/// The password of every account a check registers.
pub(crate) const USER_PASSWORD: &str = "Proof-passw0rd";

struct Ctx {
    layout: WorkspaceLayout,
    root: PathBuf,
    run_dir: PathBuf,
    ca_cert: PathBuf,
    ca_key: PathBuf,
    db_url: String,
    fleet: FleetSpec,
    http: reqwest::Client,
    /// A client that does NOT follow redirects, so a 303 (epic callback, admin login)
    /// is observable as a status + Location instead of being transparently chased.
    http_noredirect: reqwest::Client,
    environment: EnvironmentSnapshot,
}

impl Ctx {
    fn service(&self, name: &str) -> &ServiceSpec {
        self.fleet.service(name).expect("canonical service name")
    }

    fn http_port(&self, name: &str) -> u16 {
        self.service(name).http_port
    }

    fn client_port(&self) -> u16 {
        self.service("gateway-svc").client_port.expect("gateway has user port")
    }

    fn spawn(&self, svc: &ServiceSpec) -> Result<Running> {
        let bin = self.layout.binary("debug", svc.executable_package);
        if !bin.exists() {
            bail!("binary not found: {} (run `cargo build` first)", bin.display());
        }
        let child = OwnedChild::spawn(spawn_spec(
            svc.name,
            bin,
            Vec::new(),
            &svc.env,
            &self.root,
            &self.run_dir.join(format!("{}.out.log", svc.name)),
            &self.run_dir.join(format!("{}.err.log", svc.name)),
        ))
        .with_context(|| format!("spawn {}", svc.name))?;
        Ok(Running { name: svc.name, child })
    }

    /// Polls `/readyz` until success, but checks the just-spawned child's own liveness
    /// FIRST on every iteration (mirrors devctl's `wait_healthy` in
    /// tools/devctl/src/supervisor.rs). A stale listener left by a previous hung run
    /// can answer 200 on `svc.http_port` even though the NEW child already died on
    /// bind (EADDRINUSE) — checking `try_wait` before trusting the HTTP probe turns
    /// that into an immediate, loud failure instead of a proof running against old code.
    /// Liveness alone cannot prove the child OWNS the listener (a bind-failed child
    /// that hangs without exiting is invisible to `try_wait` while a stale listener
    /// answers 200) — `ensure_no_stale_listener`'s pre-spawn probe is the guard for
    /// that class.
    async fn wait_healthy(&self, svc: &ServiceSpec, child: &mut OwnedChild) -> Result<()> {
        let url = format!("http://127.0.0.1:{}/readyz", svc.http_port);
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(status) = child.try_wait()? {
                bail!(
                    "{} exited during startup with {status} (a stale listener may still answer on :{})",
                    svc.name,
                    svc.http_port
                );
            }
            if let Ok(resp) = self.http.get(&url).send().await {
                if resp.status().is_success() {
                    return Ok(());
                }
            }
            if Instant::now() >= deadline {
                bail!("{} did not become healthy on :{}", svc.name, svc.http_port);
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }
}

/// Pre-spawn stale-listener probe: before a service is spawned, its readyz port must
/// have NO listener — anything accepting a TCP connect there is a stale process from a
/// previous hung run (or an unrelated port conflict), and the health gate would then
/// probe the OLD listener while the NEW child dies or hangs on bind. Connection
/// refused is the good case. This closes the whole stale-listener class regardless of
/// what the new child later does (exit, hang, or anything in between).
fn ensure_no_stale_listener(svc_name: &str, port: u16) -> Result<()> {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    if std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(250)).is_ok() {
        bail!(
            "port :{port} already has a listener before spawn ({svc_name}) — stale \
             process from a previous run or port conflict; clean up and retry"
        );
    }
    Ok(())
}

/// Tiny assertion recorder: prints PASS/FAIL per check, records every check name under its id
/// and keeps each failure's name and detail; the process exits non-zero iff two different checks
/// share an id, a failed check is not listed in `expected-red.txt`, a listed one failed without
/// its whole signature in the detail, or a listed one passed (`expected_red::sort`).
#[derive(Default)]
struct Proof {
    pass: u32,
    names: expected_red::Names,
    fail: Vec<expected_red::Failure>,
}

impl Proof {
    fn check(&mut self, name: &str, ok: bool, detail: impl std::fmt::Display) {
        expected_red::record(&mut self.names, name);
        if ok {
            self.pass += 1;
            println!("  PASS  {name} — {detail}");
        } else {
            let detail = detail.to_string();
            println!("  FAIL  {name} — {detail}");
            self.fail.push((name.to_string(), detail));
        }
    }
}

fn spawn_spec(
    label: impl Into<String>,
    executable: PathBuf,
    args: Vec<OsString>,
    env: &BTreeMap<String, String>,
    cwd: &Path,
    stdout: &Path,
    stderr: &Path,
) -> SpawnSpec {
    SpawnSpec {
        label: label.into(),
        executable,
        args,
        env: env
            .iter()
            .map(|(key, value)| (OsString::from(key), OsString::from(value)))
            .collect(),
        cwd: cwd.to_path_buf(),
        stdout: OutputDestination::File(stdout.to_path_buf()),
        stderr: OutputDestination::File(stderr.to_path_buf()),
        process_group: ProcessGroupPolicy::Owned,
    }
}

fn wait_for_exit(child: &mut OwnedChild) -> Result<std::process::ExitStatus> {
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn executable_on_path(name: &str, env: &BTreeMap<String, String>) -> Result<PathBuf> {
    let path = env.get("PATH").context("PATH is absent from the build environment")?;
    let extensions: Vec<&str> = if cfg!(windows) {
        env.get("PATHEXT")
            .map(|value| value.split(';').collect())
            .unwrap_or_else(|| vec![".COM", ".EXE", ".BAT", ".CMD"])
    } else {
        vec![""]
    };
    for directory in std::env::split_paths(OsStr::new(path)) {
        for extension in &extensions {
            let candidate = directory.join(format!("{name}{extension}"));
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    bail!("{name} executable not found in the explicit build PATH")
}

/// Decodes the fixed HTML-escape set emitted by Minijinja. `&amp;` stays last so an
/// original literal entity such as `&quot;` round-trips instead of being decoded twice.
fn decode_html_attr(value: &str) -> String {
    value
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#x27;", "'")
        .replace("&#x2f;", "/")
        .replace("&amp;", "&")
}

/// Extract `<input name="X" value="Y">` pairs from an admin form page or modal (its `_csrf`
/// and `_form` — a tiny hand parser avoids a regex dep). Attribute values are
/// decoded as a browser would decode them before submitting the form.
fn extract_form_fields(html: &str) -> Vec<(String, String)> {
    let attr = |tag: &str, key: &str| -> Option<String> {
        let pat = format!("{key}=\"");
        let start = tag.find(&pat)? + pat.len();
        let end = tag[start..].find('"')? + start;
        Some(decode_html_attr(&tag[start..end]))
    };
    let mut out = Vec::new();
    for input in html.split("<input").skip(1) {
        let tag = &input[..input.find('>').unwrap_or(input.len())];
        if let Some(name) = attr(tag, "name") {
            out.push((name, attr(tag, "value").unwrap_or_default()));
        }
    }
    out
}

/// Monolith-parity phase: boot cmd/server (all modules Local) on the split's user
/// front and re-prove register/QUIC/auth/admin work identically (M0-M3).
async fn monolith_parity(
    ctx: &Ctx,
    pool: &PgPool,
    idp: &Idp,
    lore: &lorehub_bridge_checks::FakeLore,
    p: &mut Proof,
) -> Result<()> {
    println!("\n[splitproof] === MONOLITH PARITY (cmd/server, all Local) ===");
    sqlx::query("DELETE FROM admin.sessions").execute(pool).await.ok();
    sqlx::query("DELETE FROM admin.login_attempts").execute(pool).await.ok();
    // [LX1m]: the split's lorehub-svc wrote lorehub's resource-server row; only the monolith's lorehub may
    // write it back.
    lorehub_exchange_checks::forget_declaration(pool).await?;
    // [LB*m]: the split's seed holds; written again so the monolith's bridge never meets a
    // refused setup.
    lorehub_bridge_checks::seed_client(pool)
        .await
        .context("seed the lorehub bridge's client")?;
    let bin = ctx.layout.binary("debug", "server");
    if !bin.exists() {
        bail!("monolith binary not found: {}", bin.display());
    }
    let characters_port = ctx.http_port("characters-svc");
    let env = game_backend_monolith(
        &FleetInputs {
            database_url: ctx.db_url.clone(),
            edge_ca_cert: ctx.ca_cert.clone(),
            edge_ca_key: ctx.ca_key.clone(),
        },
        FleetFlavor::Proof,
        &ctx.environment,
    )
    .env;
    let child = OwnedChild::spawn(spawn_spec(
        "server",
        bin,
        Vec::new(),
        &env,
        &ctx.root,
        &ctx.run_dir.join("monolith.out.log"),
        &ctx.run_dir.join("monolith.err.log"),
    ))
    .context("spawn monolith")?;
    let mut mono = Running { name: "server", child };
    let m = format!("http://127.0.0.1:{characters_port}");
    // wait healthy
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Ok(r) = ctx.http.get(format!("{m}/readyz")).send().await {
            if r.status().is_success() {
                break;
            }
        }
        if Instant::now() >= deadline {
            bail!("monolith did not become healthy on :{characters_port}");
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    println!("[splitproof] monolith healthy on :{characters_port}");
    let suffix = std::process::id();

    // [M0] register a user on the monolith (accounts module local, real session).
    let mtoken = register_login(ctx, &m, &format!("mono-{suffix}@test.local")).await.ok();
    p.check("[M0] monolith register -> real bearer", mtoken.is_some(), "");
    if let Some(tok) = &mtoken {
        // [M1] QUIC characters.create 'solo' (all ops Local).
        let m1 = client_call(ctx, Some(tok), "characters.create", r#"{"name":"solo","class":""}"#).await;
        p.check("[M1] monolith QUIC create -> Ok", status_or_err(&m1, "Ok"), "");
        // [M2] a dev- token is rejected by the real local accounts verifier.
        let m2 = client_call(
            ctx,
            Some(&format!("dev-{suffix}")),
            "characters.create",
            r#"{"name":"x","class":""}"#,
        )
        .await;
        p.check(
            "[M2] monolith dev- token -> Unauthorized",
            status_or_err(&m2, "Unauthorized"),
            "",
        );
    }

    // [M3] admin portal parity: fresh jar logs in -> 303, LOCAL characters page shows 'solo'.
    let jar = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .cookie_store(true)
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let m3l = jar
        .post(format!("{m}/admin/login"))
        .form(&[("username", "proofadmin"), ("password", "proofpass")])
        .send()
        .await?;
    let m3 = jar.get(format!("{m}/admin/characters")).send().await?;
    let (m3c, m3b) = (m3.status().as_u16(), m3.text().await.unwrap_or_default());
    p.check(
        "[M3] monolith admin login + characters shows solo",
        m3l.status().as_u16() == 303 && m3c == 200 && m3b.contains("solo"),
        format!("login={} chars={m3c}", m3l.status().as_u16()),
    );

    // --- Wallet parity: the user reads and the durable starter grant, all Local. In the
    // monolith wallet's ops are dispatched in-process and the `user.registered` producer
    // and consumer share one process — the same code, the other topology.
    if let Some(tok) = &mtoken {
        let wl1 = ctx
            .http
            .get(format!("{m}/wallet/currencies"))
            .header("X-Api-Key", "dev-key-client")
            .header("Authorization", format!("Bearer {tok}"))
            .send()
            .await?;
        let (c, body) = (wl1.status().as_u16(), wl1.text().await.unwrap_or_default());
        p.check(
            "[WL1m] monolith GET /wallet/currencies -> 200 + gold/gems",
            c == 200 && body.contains("\"gold\"") && body.contains("\"gems\""),
            format!("code={c}"),
        );
        let wl2 = ctx
            .http
            .get(format!("{m}/wallet/me"))
            .header("X-Api-Key", "dev-key-client")
            .header("Authorization", format!("Bearer {tok}"))
            .send()
            .await?;
        let c = wl2.status().as_u16();
        let body: serde_json::Value = wl2.json().await.unwrap_or(serde_json::Value::Null);
        p.check(
            "[WL2m] monolith GET /wallet/me (Bearer) -> 200 + balance array",
            c == 200 && body.is_array(),
            format!("code={c}"),
        );
    }
    // [WL6m] the LOCAL half of [WL6]. The two topologies reach `render_error` by different
    // routes — LOCAL `Rejection::into_local` -> `SubmitError::Other(msg)`, REMOTE
    // `into_ops` -> `Error::invalid(msg)` whose `Display` is the bare message — so parity is
    // a property of two mappings, not of one. Same grant-then-over-revoke pair, same verdict
    // text, same unchanged balance, driven through the monolith's in-process submit closure.
    let wl6m_user = grant_target(ctx, &m).await?;
    let (csrf, idem_grant, _) = wallet_form(&jar, &m).await?;
    let wl6m_grant = jar
        .post(format!("{m}/admin/wallet"))
        .form(&[
            ("_csrf", csrf.as_str()),
            ("_idem_grant", idem_grant.as_str()),
            ("_action", "grant"),
            ("user_id", wl6m_user.as_str()),
            ("currency", "gold"),
            ("amount", "250"),
            ("reason", "splitproof monolith grant"),
        ])
        .send()
        .await?;
    let wl6m_grant_code = wl6m_grant.status().as_u16();
    let (csrf, _, idem_revoke) = wallet_form(&jar, &m).await?;
    let wl6m = jar
        .post(format!("{m}/admin/wallet"))
        .form(&[
            ("_csrf", csrf.as_str()),
            ("_idem_revoke", idem_revoke.as_str()),
            ("_action", "revoke"),
            ("user_id", wl6m_user.as_str()),
            ("currency", "gold"),
            ("amount", "999999"),
            ("reason", "splitproof monolith over-revoke"),
        ])
        .send()
        .await?;
    let wl6m_code = wl6m.status().as_u16();
    let wl6m_body = wl6m.text().await.unwrap_or_default();
    let wl6m_balance: Option<i64> =
        sqlx::query_scalar("SELECT amount FROM wallet.balances WHERE user_id::text=$1 AND currency='gold'")
            .bind(&wl6m_user)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
    p.check(
        "[WL6m] monolith over-revoke -> verdict card 'insufficient funds', balance unchanged at 250",
        wl6m_grant_code == 303
            && wl6m_code == 200
            && wl6m_body.contains("save failed: movement rejected: insufficient funds or balance ceiling exceeded")
            && wl6m_balance == Some(250),
        format!("grant={wl6m_grant_code} revoke={wl6m_code} balance={wl6m_balance:?}"),
    );

    match register_capture(ctx, &m, &format!("wallet-mono-{suffix}@test.local"), "W").await {
        Ok((pid, _)) => {
            let credited = poll_count(
                pool,
                "SELECT count(*) FROM wallet.balances \
                  WHERE user_id::text=$1 AND currency='gold' AND amount=100",
                &pid,
                1,
            )
            .await;
            p.check(
                "[WL7m] monolith registration receives the configured starter grant",
                credited,
                format!("pid={pid}"),
            );
        }
        Err(e) => p.check(
            "[WL7am] monolith register for the starter grant",
            false,
            format!("{e:#}"),
        ),
    }

    // --- Notifications parity: the user read and the wallet fan-in, all Local. The split
    // proves the seams ([NT1]-[NT6]); these two prove the SAME code answers identically when
    // the producer, the consumer and the front door share one process — the fan-in still
    // travels the durable log, it just never leaves the process.
    match create_guest(ctx, &m).await {
        Ok((code, guest)) => {
            let (list_code, items, cursor) = inbox_page(ctx, &m, &guest.token, "", 0).await?;
            p.check(
                "[NT1m] monolith POST /notifications/list (fresh guest) -> 200 + empty page",
                code == 201 && list_code == 200 && items.is_empty() && cursor.is_empty(),
                format!("guest={code} code={list_code} items={}", items.len()),
            );
        }
        Err(e) => p.check(
            "[NT1am] monolith create_guest for the inbox read",
            false,
            format!("{e:#}"),
        ),
    }

    let nt4m_user = grant_target(ctx, &m).await?;
    let (nt4m_csrf, nt4m_idem, _) = wallet_form(&jar, &m).await?;
    let nt4m = jar
        .post(format!("{m}/admin/wallet"))
        .form(&[
            ("_csrf", nt4m_csrf.as_str()),
            ("_idem_grant", nt4m_idem.as_str()),
            ("_action", "grant"),
            ("user_id", nt4m_user.as_str()),
            ("currency", "gold"),
            ("amount", "70"),
            ("reason", "splitproof monolith notification fan-in"),
        ])
        .send()
        .await?;
    let nt4m_code = nt4m.status().as_u16();
    let nt4m_row = poll_count(
        pool,
        "SELECT count(*) FROM notifications.messages \
          WHERE user_id::text = $1 AND kind = 'wallet.credit'",
        &nt4m_user,
        1,
    )
    .await;
    p.check(
        "[NT4m] monolith grant -> wallet.changed -> inbox row (same durable path, one process)",
        nt4m_code == 303 && nt4m_row,
        format!("grant={nt4m_code} inbox_row={nt4m_row} pid={nt4m_user}"),
    );

    // --- Mail parity: [ML1]-[ML4b] again with the producer, the consumer, the outbox and
    // the portal all in ONE process. The event still travels the durable log and the
    // operator faces still run the same `build_content`/`apply_submit`, in-process instead
    // of over the edge — the topology is the only difference.
    mail_assertions(ctx, pool, p, &m, &m, &jar, "m").await?;

    // --- Push parity: `[PH1m]`/`[PH3m]`. The monolith hosts no internal edge and needs
    // none — the producer and the sockets are the same process, so `ctx.push()` resolves
    // through `push_ws::LocalSink` and the backplane never runs. THAT is the point of the
    // pair and the limit of it: it proves the HUB (upgrade, handshake, ack, the nudge from
    // inside a durable delivery transaction, the addressed frame) behaves identically with
    // no transport in between. It proves NOTHING about fan-out; `[PH3]` above is the only
    // assertion that crosses a process, and no monolith run can substitute for it.
    push_assertions(ctx, pool, p, &m, &jar, None, "m").await?;

    federated_assertions(ctx, pool, &m, idp, p, "m").await?;

    // --- Friends parity: the same eight assertions with the ops, the directory, both durable
    // consumers and the portal in ONE process. It proves the request/accept/consent/paging
    // code answers identically with no transport in between, and NOTHING about the four seams
    // the split's `[FR1]`-`[FR8]` cross.
    friends_assertions(ctx, pool, p, &m, &jar, "m").await?;

    // --- Groups parity: the same six assertions with the ops, the directory, the durable
    // sweep and the portal in ONE process. `edge` is `None` because the monolith hosts no
    // internal edge — `[GR4]`'s front-door negative still runs here (it is a property of
    // the front's dispatch table, which the monolith serves too), while its edge-positive
    // half is split-only by construction.
    groups_assertions(ctx, pool, p, &m, &jar, None, "m").await?;

    // --- Party parity: the ops invoked Local over the monolith's `/push`, and the pushes
    // resolved through `LocalSink` with no backplane in between.
    party_assertions(ctx, pool, p, &m, &jar, "m").await?;

    // --- Account deletion parity: the same eleven assertions with accounts, all eleven
    // `user.deleted` consumers, the scheduler and the front door in ONE process. The event
    // still travels the durable log and each consumer still owns two checkpoints — the
    // topology is the only difference. `edge` is `None` because the monolith hosts no internal
    // edge, so the receipt-idempotency replay `[DL2e]` is split-only by construction.
    storage_checks::assertions(ctx, pool, p, &m, "m").await?;
    characters_admin_checks::assertions(ctx, pool, p, &m, &jar, "m").await?;
    inventory_admin_checks::assertions(ctx, pool, p, &m, &jar, "m").await?;
    friends_admin_checks::assertions(ctx, pool, p, &m, &jar, "m").await?;
    groups_admin_checks::assertions(ctx, pool, p, &m, &jar, "m").await?;
    // Boxed: keeps `run`'s future small.
    Box::pin(storage_admin_checks::assertions(ctx, pool, p, &m, &jar, "m")).await?;
    // Boxed inside `assertions`, out of line: see its doc.
    notifications_admin_checks::assertions(ctx, pool, p, &m, &jar, "m").await?;
    apikeys_admin_checks::assertions(ctx, pool, p, &m, &jar, "m").await?;
    Box::pin(tracker_admin_checks::assertions(ctx, pool, p, &m, &jar, "m")).await?;
    // [AZA1m]-[AZA8m] the authz admin page; the kind is declared by SQL (no internal edge here).
    Box::pin(authz_admin_checks::assertions(ctx, pool, p, &m, &jar, None, "m")).await?;
    // [LO1m] the lorehub kind declared in-process; [LO2e]/[LO3e] are split-only (no internal edge).
    lorehub_checks::assertions(ctx, pool, p, &m, &m, None, "m").await;
    // [LX1m]-[LX3m] the Lore token exchange on the monolith's own router; [LX4] is split-only.
    Box::pin(lorehub_exchange_checks::assertions(
        ctx,
        pool,
        p,
        &m,
        &jar,
        lorehub_exchange_checks::Topology::Monolith,
        "m",
    ))
    .await;
    // [LU1m]-[LU8m] Lore's user_url gRPC services over h2c on the monolith's own router.
    Box::pin(lorehub_user_checks::assertions(ctx, pool, p, &m, &jar, "m")).await;
    // [CC1m]-[CC4m] the client_credentials grant on the monolith's own router, every call in-process.
    Box::pin(client_credentials_checks::assertions(ctx, pool, p, &m, &jar, "m")).await;
    // [LB1m]-[LB3m] the lorehub bridge in-process: the token minted, the events emitted and audited.
    Box::pin(lorehub_bridge_checks::assertions(
        pool,
        p,
        lore,
        processctl::PROOF_ACCOUNTS_ISSUER_MONOLITH,
        "m",
    ))
    .await;
    // [RV1m]-[RV5m] review's merge requests and merged detection, every call in-process.
    Box::pin(review_checks::assertions(ctx, pool, p, lore, &m, "m")).await;
    // [WH1m]-[WH8m] webhooks: both sources' declarations, the user ops, fan-out and the worker in-process.
    Box::pin(webhooks_checks::assertions(ctx, pool, p, lore, &m, "m")).await;
    // [LP1m]-[LP12m] lorehub's user ops on the monolith's own router, every call in-process.
    Box::pin(lorehub_http_checks::assertions(ctx, pool, p, lore, &m, "m")).await;
    // [AP1m]-[AP3m] profile display settings, own-sessions, and PAT exchange/revocation.
    Box::pin(accounts_profile_checks::assertions(ctx, pool, p, &m, &jar, "m")).await;
    // [TR1m]-[TR12m] tracker user ops, public reads, documents, milestones, saved views, commit bridge & purge.
    Box::pin(tracker_checks::assertions(ctx, pool, p, lore, &m, "m")).await?;
    // Boxed: keeps `run`'s future small.
    Box::pin(scheduler_admin_checks::assertions(ctx, pool, p, &m, &jar, "m")).await?;
    Box::pin(audit_admin_checks::assertions(ctx, pool, p, &m, &jar, "m")).await?;
    wallet_ledger_checks::assertions(ctx, pool, p, &m, &jar, "m").await?;
    // Boxed: keeps `run`'s future small.
    Box::pin(accounts_admin_checks::assertions(ctx, pool, p, &m, &jar, "m")).await?;
    Box::pin(accounts_token_checks::assertions(ctx, pool, p, &m, &jar, "m")).await?;
    // [OC1m]-[OC11m] the OIDC authorization code flow on the monolith's own router.
    Box::pin(oidc_code_checks::assertions(ctx, pool, p, &m, &jar, "m")).await?;
    // [DG1m]-[DG8m] the OIDC device authorization grant on the monolith's own router.
    Box::pin(oidc_device_checks::assertions(
        ctx,
        pool,
        p,
        &m,
        &jar,
        processctl::PROOF_ACCOUNTS_ISSUER_MONOLITH,
        "m",
    ))
    .await?;
    // [SK1m]-[SK3m] the OIDC discovery document and JWKS on the monolith's own router.
    oidc_discovery_checks::monolith(ctx, pool, p, &m).await;
    deletion_assertions(ctx, pool, p, &m, None, "m").await?;
    party_checks::deletion_assertion(ctx, pool, p, &m, "m").await?;

    // [W2] graceful shutdown: a native Ctrl-Break (Windows) / SIGTERM (unix) must drain
    // in-flight work and exit 0 within the grace window — no force-kill. This is the
    // proof winctrl gave, now native (the app's shutdown_signal listens for ctrl_break).
    let shutdown = mono.child.shutdown(ShutdownPolicy {
        graceful_timeout: Duration::from_secs(15),
        force_timeout: Duration::from_secs(5),
    });
    let (sent, clean) = match shutdown {
        Ok(ShutdownOutcome::Graceful(status)) => (true, status.success()),
        Ok(ShutdownOutcome::AlreadyExited(status)) => (false, status.success()),
        Ok(ShutdownOutcome::Forced(_)) | Err(_) => (true, false),
    };
    p.check(
        "[W2] monolith graceful shutdown -> clean exit",
        sent && clean,
        format!("sent={sent} clean={clean}"),
    );
    // mono drops here: if it exited, kill() is a no-op; otherwise force-kill (cleanup).
    Ok(())
}

fn workspace_root() -> Result<PathBuf> {
    // Compile-time root derivation (same pattern as devctl's workspace_root):
    // splitproof lives at tools/splitproof, so the workspace root is two levels
    // above the crate's manifest dir. This never depends on where the built
    // binary sits, so an out-of-tree CARGO_TARGET_DIR cannot skew the root —
    // binary LOOKUP comes from WorkspaceLayout, never from exe position.
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .context("no workspace root two levels above tools/splitproof")?
        .to_path_buf();
    if !root.join("Cargo.toml").is_file() {
        bail!(
            "derived workspace root {} has no Cargo.toml — expected the GameBackend \
             workspace two levels above the splitproof crate (tools/splitproof); was \
             the repo moved or deleted after the binary was built?",
            root.display()
        );
    }
    Ok(root)
}

enum ActiveLease {
    Borrowed(BorrowedLease),
    Owned(OwnedLease),
}

impl ActiveLease {
    fn description(&self) -> (&'static str, &str) {
        match self {
            Self::Borrowed(lease) => ("borrowed", lease.run_id()),
            Self::Owned(lease) => ("owned", lease.run_id()),
        }
    }
}

fn main() -> std::process::ExitCode {
    if let Some(exit) = processctl::dispatch_guardian_from_current_exe() {
        return exit;
    }
    let root = match workspace_root() {
        Ok(root) => root,
        Err(error) => {
            eprintln!("splitproof: fatal: {error:#}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let run_dir = root.join("run");
    if let Err(error) = std::fs::create_dir_all(&run_dir) {
        eprintln!("splitproof: fatal: create {}: {error}", run_dir.display());
        return std::process::ExitCode::FAILURE;
    }
    let lease = match BorrowedLease::consume_inherited_if_present("splitproof") {
        Ok(Some(lease)) => ActiveLease::Borrowed(lease),
        Ok(None) => match RolloutLock::acquire(
            rollout_lock_path(&root),
            format!("splitproof-{}", std::process::id()),
            ["splitproof"],
        ) {
            Ok(lease) => ActiveLease::Owned(lease),
            Err(error) => {
                eprintln!("splitproof: fatal: acquire rollout lease: {error}");
                return std::process::ExitCode::FAILURE;
            }
        },
        Err(error) => {
            eprintln!("splitproof: fatal: consume inherited rollout lease: {error}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("splitproof: fatal: create Tokio runtime: {error}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let (lease_kind, run_id) = lease.description();
    println!("[splitproof] rollout lease: {lease_kind} ({run_id})");
    // `run`'s future, polled under `block_on`, outgrows the main thread's stack (1 MB on
    // Windows), so the proof runs on a thread with a stack sized for it.
    let result = std::thread::scope(|scope| {
        let proof = std::thread::Builder::new()
            .name("splitproof".into())
            .stack_size(PROOF_STACK_BYTES)
            .spawn_scoped(scope, || runtime.block_on(run(root, run_dir)))
            .context("spawn the proof thread")?;
        proof
            .join()
            .unwrap_or_else(|_| Err(anyhow::anyhow!("the proof thread panicked")))
    });
    drop(runtime);
    drop(lease);
    match result {
        Ok(0) => std::process::ExitCode::SUCCESS,
        Ok(n) => {
            eprintln!("splitproof: {n} changed, new or stale red check(s)");
            std::process::ExitCode::FAILURE
        }
        Err(e) => {
            eprintln!("splitproof: fatal: {e:#}");
            std::process::ExitCode::FAILURE
        }
    }
}

/// The proof thread's stack: `run`'s future and the poll frames of its check groups.
const PROOF_STACK_BYTES: usize = 64 * 1024 * 1024;

async fn run(root: PathBuf, run_dir: PathBuf) -> Result<u32> {
    let environment = EnvironmentSnapshot::capture();
    // Locate built binaries via the SAME frozen build env the fleet is built with
    // (honors CARGO_TARGET_DIR); cwd stays `root` so build and lookup agree.
    let layout = WorkspaceLayout::from_root(root.clone(), &environment.build_environment());
    let db_url = environment
        .value("DATABASE_URL")
        .map(str::to_owned)
        .unwrap_or_else(|| processctl::DEFAULT_DATABASE_URL.to_string());
    let fleet = game_backend_fleet_with_environment(
        &FleetInputs {
            database_url: db_url.clone(),
            edge_ca_cert: run_dir.join("edge-ca.crt"),
            edge_ca_key: run_dir.join("edge-ca.key"),
        },
        FleetFlavor::Proof,
        &environment,
    );
    let ctx = Ctx {
        ca_cert: run_dir.join("edge-ca.crt"),
        ca_key: run_dir.join("edge-ca.key"),
        http: reqwest::Client::builder().timeout(Duration::from_secs(5)).build()?,
        http_noredirect: reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .redirect(reqwest::redirect::Policy::none())
            .build()?,
        layout,
        root: root.clone(),
        run_dir,
        db_url,
        fleet,
        environment,
    };

    // The known-red list, read before anything boots so a malformed line fails in seconds.
    let expected_red = expected_red::load(&root)?;

    // Fleet-drift tripwire: the centralized processctl fleet must equal
    // cmd/*-svc on disk.
    preflight_fleet(&root, &ctx).await?;

    // Build the fleet (svcs + monolith + adminctl) so a bare `cargo run -p splitproof`
    // is self-contained — no dependency on a prior verify stage having built them.
    // Skippable for fast dev iteration (SPLITPROOF_SKIP_BUILD=1).
    if std::env::var("SPLITPROOF_SKIP_BUILD").is_err() {
        build_fleet(&ctx, &root)?;
    }

    println!("[splitproof] minting shared edge dev CA -> {}", ctx.ca_cert.display());
    let ca_cert_str = ctx.ca_cert.to_str().context("CA cert path not UTF-8")?;
    let ca_key_str = ctx.ca_key.to_str().context("CA key path not UTF-8")?;
    DevCA::generate()
        .context("generate CA")?
        .write_pem(ca_cert_str, ca_key_str)
        .context("write CA")?;
    // Before boot: both topologies' webhooks fail `init` on an unreadable extra-roots file.
    let webhooks_tls = ProofWebhooksTls::beside(&ctx.ca_cert);
    println!(
        "[splitproof] minting the webhook receivers' CA and leaf -> {}",
        webhooks_tls.ca_cert.display()
    );
    webhooks_tls::mint(&webhooks_tls).context("mint the webhook receivers' TLS files")?;

    // The fleet boots on an empty database: the rows the cargo tests leave in the shared
    // local Postgres (granted lore repositories the bridge would follow, say) never reach it.
    // Everything below seeds after this, and every svc creates its own schema at boot.
    let database = processctl::wipe_database(&ctx.db_url).await?;
    println!("[splitproof] wiped database {database}");

    // Seed the admin logins PRE-BOOT (session auth): adminctl ensures schema `admin`
    // itself and upserts the login (password over stdin, never argv).
    seed_admin(&ctx, "proofadmin", "proofpass")?;
    seed_admin(&ctx, "prooflock", "lockpass")?;

    // Capped, not sqlx's default 10: this pool is the itemized harness term in
    // `processctl`'s Postgres session budget, so the cap and the budget line are one const.
    let pool = PgPoolOptions::new()
        .max_connections(SPLITPROOF_ASSERTION_POOL_MAX)
        .connect(&ctx.db_url)
        .await
        .context("connect DB")?;
    // [WL7]'s starter-grant knobs, written BEFORE wallet-svc spawns: its `CachedConfig` is
    // boot-fill-or-fail-startup, so a post-boot write would race an invalidation refresh
    // against the registration under test. On a DB that has never booted the fleet the
    // `config` schema does not exist yet, so the write is retried once config-svc has
    // migrated it — still ahead of wallet-svc, which boots later in the canonical order.
    let mut wallet_knobs_seeded = seed_wallet_starter_config(&pool).await.is_ok();
    // [LB*]: the lorehub bridge's client and its global role on kind lorehub. The role row needs lorehub's
    // creator role, which lorehub's declaration writes, so on a DB that has never booted lorehub the
    // seed is retried once lorehub-svc is ready; the bridge meanwhile answers its refused setup.
    let mut lore_bridge_seeded = lorehub_bridge_checks::seed_client(&pool).await.is_ok();

    // The loopback identity provider, up BEFORE any accounts process: its JWKS url is
    // baked into the Proof fleet's `epic` configuration, and the first federated verify
    // fetches it. Dropped with `run`, so the split and the monolith share one key.
    let idp = Idp::start().await.context("start the loopback OIDC fixture")?;
    // The fake loreserver the Proof fleet's lorehub bridge dials, in both topologies ([LB*]).
    let lore = lorehub_bridge_checks::FakeLore::start()
        .await
        .context("start the fake loreserver")?;

    // Boot the fleet; each guard lives in `fleet` so a `?` below drops them all (kill).
    let mut fleet: Vec<Running> = Vec::new();
    for svc in ctx.fleet.services() {
        println!("[splitproof] starting {} on :{} ...", svc.name, svc.http_port);
        // config-svc boots on the wiped database, so its first snapshot is the default;
        // the centralized processctl fleet places it late.
        ensure_no_stale_listener(svc.name, svc.http_port)?;
        let mut running = ctx.spawn(svc)?;
        ctx.wait_healthy(svc, &mut running.child).await?;
        fleet.push(running);
        println!("[splitproof] {} healthy", svc.name);
        if !wallet_knobs_seeded && svc.name == "config-svc" {
            seed_wallet_starter_config(&pool)
                .await
                .context("seed the wallet starter-grant knobs")?;
            wallet_knobs_seeded = true;
        }
        if !lore_bridge_seeded && svc.name == "lorehub-svc" {
            lorehub_bridge_checks::seed_client(&pool)
                .await
                .context("seed the lorehub bridge's client")?;
            lore_bridge_seeded = true;
        }
    }
    println!(
        "[splitproof] fleet up: {}/{} processes healthy\n",
        fleet.len(),
        ctx.fleet.services().len()
    );

    let mut p = Proof::default();
    // The whole proof runs inside `proof_phase` so its result can be CAPTURED: the wallet
    // starter-grant knobs are a config write this harness made, and they must be undone on
    // the failure path too, or they stay in the shared database until the next fleet boot
    // wipes it. The lorehub bridge's client and its
    // global creator role on lorehub are removed the same way: a known secret left on the shared
    // database would hold creator on every Lore repository.
    let phase = proof_phase(&ctx, &pool, &idp, &lore.fake, fleet, &mut p).await;
    clear_wallet_starter_config(&pool).await;
    lorehub_bridge_checks::clear_client(&pool).await;

    let sorted = match expected_red::sort(&expected_red, &p.names, &p.fail) {
        Ok(sorted) => sorted,
        Err(e) => {
            println!(
                "\n[splitproof] {} passed, {} failed; cannot sort them: {e:#}",
                p.pass,
                p.fail.len()
            );
            phase?;
            return Err(e);
        }
    };
    println!(
        "\n[splitproof] {} passed, {} failed: {} expected, {} changed, {} new; {} stale",
        p.pass,
        p.fail.len(),
        sorted.expected.len(),
        sorted.changed.len(),
        sorted.new.len(),
        sorted.stale.len()
    );
    println!("  expected red ({}):", sorted.expected.len());
    for (name, reason) in &sorted.expected {
        println!("  - EXPECTED: {name} ({reason})");
    }
    println!(
        "  changed, listed but red without its signature ({}):",
        sorted.changed.len()
    );
    for c in &sorted.changed {
        println!(
            "  - CHANGED: {} — detail {:?} lacks {:?} (listed: {})",
            c.name, c.detail, c.missing, c.reason
        );
    }
    println!("  new red ({}):", sorted.new.len());
    for (name, detail) in &sorted.new {
        println!("  - NEW: {name} — {detail}");
    }
    println!(
        "  stale, listed in {} but not red ({}):",
        expected_red::EXPECTED_RED_PATH,
        sorted.stale.len()
    );
    for (id, reason) in &sorted.stale {
        println!("  - STALE: {id} | {reason}");
    }
    phase?;
    Ok(sorted.blocking() as u32)
}

/// Every assertion phase, split + monolith parity, with the fleet's ownership moved in so it
/// is killed (no orphans) whichever way this returns.
async fn proof_phase(
    ctx: &Ctx,
    pool: &PgPool,
    idp: &Idp,
    lore: &lorehub_bridge_checks::FakeLore,
    mut fleet: Vec<Running>,
    p: &mut Proof,
) -> Result<()> {
    // [LV1] every child that cleared its readyz gate is still alive right after boot —
    // catches a stale listener on a service's port answering for a child that already
    // died (e.g. bind conflict surfacing only after the first successful accept).
    let lv1_dead = fleet_liveness(&mut fleet);
    p.check(
        "[LV1] fleet liveness after boot",
        lv1_dead.is_empty(),
        if lv1_dead.is_empty() {
            "all processes alive".to_string()
        } else {
            lv1_dead.join("; ")
        },
    );
    assertions(ctx, pool, idp, lore, p).await?;

    // [I-GATE] live security proof: the harness boots the whole fleet with
    // INVENTORY_DEV_GRANT=1 (see the centralized Proof fleet above), so
    // `assertions` structurally cannot see the split bypass Step 1 closed. Restart
    // ONLY inventory-svc without the flag and prove a fully-authed grant call now
    // 404s through the front door.
    i_gate(ctx, &mut fleet, p).await?;

    // [RDY-BASE]/[RDY-ALIVE]/[RDY-DEAD]/[RDY-BACK] readiness-accuracy proof for the /readyz
    // amplification fix: gateway-svc holds a `remote::Stub` per fronted peer whose `/readyz`
    // check reads a CACHED verdict stamped by a BACKGROUND probe. Kill one peer
    // (characters-svc), assert gateway /readyz flips to 503 naming the dead stub from the
    // probe alone, then respawn and assert recovery — restoring the fleet before [LV2]/parity
    // run.
    rdy_dead(ctx, &mut fleet, p).await?;

    // [REPLICAS] durable-plane replica belt: boot a SECOND leaderboard-svc against the same
    // Postgres (both processes hold `leaderboard.match-finished.v1`), drive a batch of N
    // match.finished events and DB-assert exactly-once (wins == N, never 2N) across two REAL
    // processes; THEN kill instance #1 and drive M more, asserting #2 alone climbs wins to N+M
    // (a deterministic failover witness that #2 is a genuine delivering participant). The
    // deterministic lock/contention proof lives in worker_tests.rs:317; this is the e2e belt.
    // The second instance is scenario-local (never in the fleet); #1 is restored before [LV2].
    replicas_exactly_once(ctx, pool, &mut fleet, p).await?;

    // [SF1]-[SF8] the public catalogue with the storefront key and [SU1]-[SU4] a shop customer's
    // account, through gateway-svc. Before [SHOP*]: no process they meet was restarted by it.
    Box::pin(shop_storefront_checks::run(ctx, pool, p)).await;
    Box::pin(shop_account_checks::run(ctx, pool, p)).await;

    // [SHOP0]-[SHOP8], [SHOPA] the real-world shop loop through gateway-svc: store-svc seals
    // the fake webhook secret itself through its set-secret panel form, erp-svc stopped and respawned for the exactly-once ERP
    // sales order. Split only (the cross-process webhook passthrough and event delivery are the
    // risk); both services are back in the fleet before [SK*] and [LV2].
    Box::pin(shop_checks::run(ctx, pool, &mut fleet, p)).await;

    // [SK1]-[SK4] the OIDC discovery document and JWKS through gateway-svc, then accounts-svc
    // killed and respawned keeps its signing key. Last before [LV2], so no earlier check meets a
    // gateway connection to the killed accounts-svc and [LV2] sweeps the respawned one.
    oidc_discovery_checks::split(ctx, pool, &mut fleet, p).await;

    // [LV2] fleet-wide liveness sweep immediately before the split fleet is torn down —
    // a service that died AFTER [LV1]'s post-boot check (e.g. mid-assertions) must not
    // silently drop out of the assertions that ran against it.
    let lv2_dead = fleet_liveness(&mut fleet);
    p.check(
        "[LV2] fleet liveness before teardown",
        lv2_dead.is_empty(),
        if lv2_dead.is_empty() {
            "all processes alive".to_string()
        } else {
            lv2_dead.join("; ")
        },
    );

    // --- Monolith parity: tear the split down (frees :8080 + :9100), boot cmd/server on
    // the same user front, and re-prove a subset (never-monolith-only-features). ---
    drop(fleet);
    tokio::time::sleep(Duration::from_millis(800)).await;
    if let Err(e) = monolith_parity(ctx, pool, idp, lore, p).await {
        p.check("[M0-M3] monolith parity phase", false, format!("fatal: {e:#}"));
    }
    Ok(())
}

/// Build every fleet svc + the monolith + adminctl (cargo caches, so this is a fast
/// no-op after the first build).
fn build_fleet(ctx: &Ctx, root: &Path) -> Result<()> {
    println!("[splitproof] building fleet (cargo build) ...");
    let mut args = vec!["build".to_string()];
    for svc in ctx.fleet.services() {
        args.push("-p".into());
        args.push(svc.executable_package.into());
    }
    for extra in ["server", "adminctl"] {
        args.push("-p".into());
        args.push(extra.into());
    }
    let env = ctx.environment.build_environment();
    let cargo = executable_on_path("cargo", &env)?;
    let mut child = OwnedChild::spawn(SpawnSpec {
        label: "splitproof-cargo-build".into(),
        executable: cargo,
        args: args.into_iter().map(OsString::from).collect(),
        env: env
            .into_iter()
            .map(|(key, value)| (OsString::from(key), OsString::from(value)))
            .collect(),
        cwd: root.to_path_buf(),
        stdout: OutputDestination::Inherit,
        stderr: OutputDestination::Inherit,
        process_group: ProcessGroupPolicy::Owned,
    })
    .context("run cargo build")?;
    let status = wait_for_exit(&mut child)?;
    if !status.success() {
        bail!("cargo build of the fleet failed");
    }
    Ok(())
}

async fn preflight_fleet(root: &Path, ctx: &Ctx) -> Result<()> {
    ctx.fleet.validate_disk(&root.join("cmd"))?;
    println!(
        "[splitproof] fleet preflight OK: {} svcs == cmd/*-svc on disk",
        ctx.fleet.services().len()
    );
    // The session-budget half of the same preflight: the fleet's reservation is only
    // valid on a cluster that offers that many sessions, so ask before spawning. The
    // query is local (this harness is already async, so it never enters processctl's
    // blocking twin); the SQL, the verdict and its remedy come from processctl, the
    // budget's authority. HARNESS_RESERVE is charged because this harness IS the
    // tooling that reserve itemizes — its assertion pool and its `[REPLICAS]` second
    // leaderboard-svc run alongside the fleet.
    let mut connection = sqlx::PgConnection::connect(&ctx.db_url)
        .await
        .context("connect to DATABASE_URL for the session-capacity preflight")?;
    let (max_connections, superuser_reserved, reserved): (i32, i32, i32) =
        sqlx::query_as(processctl::PG_SESSION_CAPACITY_SQL)
            .fetch_one(&mut connection)
            .await
            .context("read the Postgres session settings")?;
    connection.close().await.ok();
    let capacity = PgSessionCapacity {
        max_connections: max_connections.max(0) as u32,
        reserved: (superuser_reserved.max(0) + reserved.max(0)) as u32,
    };
    let required = ctx.fleet.pg_session_reservation() + HARNESS_RESERVE;
    processctl::check_pg_session_floor(capacity, required)?;
    println!(
        "[splitproof] Postgres preflight OK: {} usable sessions >= {required} reserved",
        capacity.usable()
    );
    Ok(())
}

/// Seed an admin login via adminctl (password in its supported private environment
/// input, never argv). adminctl ensures its schema before admin-svc migrates.
fn seed_admin(ctx: &Ctx, user: &str, pass: &str) -> Result<()> {
    let bin = ctx.layout.binary("debug", "adminctl");
    let mut env = ctx.environment.runtime_environment();
    env.insert("DATABASE_URL".into(), ctx.db_url.clone());
    env.insert("ADMINCTL_PASSWORD".into(), pass.to_string());
    let mut child = OwnedChild::spawn(SpawnSpec {
        label: format!("adminctl-{user}"),
        executable: bin,
        args: ["create-user", user, "--role", "admin"]
            .into_iter()
            .map(OsString::from)
            .collect(),
        env: env
            .into_iter()
            .map(|(key, value)| (OsString::from(key), OsString::from(value)))
            .collect(),
        cwd: ctx.root.clone(),
        stdout: OutputDestination::Null,
        stderr: OutputDestination::Null,
        process_group: ProcessGroupPolicy::Owned,
    })
    .with_context(|| format!("spawn adminctl for {user}"))?;
    if !wait_for_exit(&mut child)?.success() {
        bail!("adminctl create-user {user} failed");
    }
    Ok(())
}

/// Every prefix this harness may name a `/match/report` contestant with; `harness_player`
/// refuses to mint a name outside it.
const HARNESS_PLAYER_PREFIXES: [&str; 6] = ["champ-", "chump-", "replicas-", "k3-", "k4-", "ad6-"];

/// A contestant name for a `/match/report`. Panics on a name outside
/// [`HARNESS_PLAYER_PREFIXES`].
#[track_caller]
fn harness_player(name: &str) -> String {
    assert_harness_player(name);
    name.to_string()
}

#[track_caller]
fn assert_harness_player(name: &str) {
    assert!(
        HARNESS_PLAYER_PREFIXES.iter().any(|prefix| name.starts_with(prefix)),
        "match-report contestant {name:?} is outside HARNESS_PLAYER_PREFIXES",
    );
}

/// The two `wallet` starter-grant knobs [WL7] depends on. Data, not env: the feature is
/// off by compiled default and enabling it is a config write.
async fn seed_wallet_starter_config(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO config.settings (namespace, key, value) VALUES \
             ('wallet','starter_currency','gold'), ('wallet','starter_amount','100') \
         ON CONFLICT (namespace, key) DO UPDATE SET value = EXCLUDED.value",
    )
    .execute(pool)
    .await
    .map(|_| ())
}

/// One render of the `/admin/wallet` form as `(csrf, idem_grant, idem_revoke)`.
/// `extract_form_fields` parses `<input>` only, so it round-trips the render-time
/// `_idem_grant`/`_idem_revoke` hidden keys and the session `_csrf` — but NOT the
/// `_action`/`currency` `<select>`s, which are supplied by hand at POST time. Shared by the split's [WL3]-[WL6] (a REMOTE form fetched over the edge) and
/// the monolith's [WL6m] (the in-process render), which is what makes them the same proof of
/// two different submit paths.
async fn wallet_form(client: &reqwest::Client, base: &str) -> Result<(String, String, String)> {
    let page = client
        .get(format!("{base}/admin/wallet"))
        .send()
        .await?
        .text()
        .await
        .unwrap_or_default();
    let fields = extract_form_fields(&page);
    let pick = |name: &str| {
        fields
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    };
    Ok((pick("_csrf"), pick("_idem_grant"), pick("_idem_revoke")))
}

/// One render of the `/admin/inbox` operator-mail form as `(csrf, idem_send)`. The
/// `_idem_send` key is minted per RENDER (`admin::mint_idempotency_key`), so a second
/// message needs a SECOND render — replaying one key is the dedup arm, not a delivery.
/// The URL carries the page's slug, not its item id; see [NT2] for why that is a proof
/// obligation rather than a spelling detail.
async fn inbox_form(client: &reqwest::Client, base: &str) -> Result<(String, String)> {
    let page = client
        .get(format!("{base}/admin/inbox"))
        .send()
        .await?
        .text()
        .await
        .unwrap_or_default();
    let fields = extract_form_fields(&page);
    let pick = |name: &str| {
        fields
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    };
    Ok((pick("_csrf"), pick("_idem_send")))
}

/// `POST /notifications/list` as one user through a front door, answering
/// `(status, items, next_cursor)`. A non-200 yields an empty page so a caller asserts the
/// status instead of unwrapping. Retries past the gateway's always-on 429 exactly as
/// `register_capture` does.
async fn inbox_page(
    ctx: &Ctx,
    base: &str,
    token: &str,
    cursor: &str,
    limit: i64,
) -> Result<(u16, Vec<serde_json::Value>, String)> {
    for _ in 0..15 {
        let r = ctx
            .http
            .post(format!("{base}/notifications/list"))
            .header("X-Api-Key", "dev-key-client")
            .header("Authorization", format!("Bearer {token}"))
            .json(&serde_json::json!({"cursor": cursor, "limit": limit}))
            .send()
            .await?;
        let code = r.status().as_u16();
        if code == 429 {
            tokio::time::sleep(Duration::from_millis(300)).await;
            continue;
        }
        let body: serde_json::Value = r.json().await.unwrap_or(serde_json::Value::Null);
        let items = body
            .get("items")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let next = body
            .get("next_cursor")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        return Ok((code, items, next));
    }
    bail!("notifications.list rate-limited out")
}

/// The status of one bodiless, user-authenticated inbox call (`mark_read`, `delete`).
/// Both ops answer 204 and carry no body, so the code IS the contract — including the
/// second `delete`'s 404.
async fn inbox_status(ctx: &Ctx, base: &str, token: &str, method: reqwest::Method, path: &str) -> Result<u16> {
    for _ in 0..15 {
        let r = ctx
            .http
            .request(method.clone(), format!("{base}{path}"))
            .header("X-Api-Key", "dev-key-client")
            .header("Authorization", format!("Bearer {token}"))
            .send()
            .await?;
        let code = r.status().as_u16();
        if code == 429 {
            tokio::time::sleep(Duration::from_millis(300)).await;
            continue;
        }
        return Ok(code);
    }
    bail!("{path} rate-limited out")
}

/// Seeds `n` inbox rows for one user straight into `notifications.messages` and answers
/// their ids, newest first — the order [`inbox_page`] must reproduce. Every third row
/// shares its `created_at` with the two before it, so the walk that reads them back is
/// forced through the keyset's `id DESC` tie-break rather than a `created_at`-only compare.
/// The seed is a FIXTURE for the paging read path; the write paths are proven by [NT2] and
/// [NT4]/[NT6].
async fn seed_inbox_rows(pool: &PgPool, user_id: &str, n: i64) -> Result<Vec<String>> {
    sqlx::query(
        "INSERT INTO notifications.messages (id, user_id, kind, title, body, created_at) \
         SELECT gen_random_uuid(), $1::uuid, 'splitproof.page', 'Page row ' || i, 'seeded', \
                now() - (((i / 3)::int) || ' seconds')::interval \
           FROM generate_series(1, $2::int) AS i",
    )
    .bind(user_id)
    .bind(n)
    .execute(pool)
    .await?;
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT id::text FROM notifications.messages WHERE user_id = $1::uuid \
          ORDER BY created_at DESC, id DESC",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await?;
    Ok(ids)
}

/// Appends one `mail.send_requested` straight onto the durable plane through
/// `asyncevents.append_event` — the plane's single writer, the same SQL entry point
/// `config`'s row trigger uses. That makes the harness a REAL producer: no `mail` code runs
/// in this process, and in the split the consumer is a different OS process, so nothing
/// here can pass by sharing an address space with the module under test. The topic and
/// version are literals for the same reason every other topic in this file is (the harness
/// imports no `api/` crate); a contract-version bump therefore surfaces as [ML1] never
/// seeing a row, not as a silently skipped assertion.
async fn append_send_requested(pool: &PgPool, key: &str, to: &str, subject: &str, kind: &str) -> Result<String> {
    let payload = serde_json::json!({
        "idempotency_key": key,
        "to": to,
        "subject": subject,
        "body": "queued by splitproof",
        "kind": kind,
    });
    let (event_id,): (String,) = sqlx::query_as("SELECT asyncevents.append_event($1, $2, $3::jsonb)")
        .bind("mail.send_requested")
        .bind(1i32)
        .bind(payload.to_string())
        .fetch_one(pool)
        .await?;
    Ok(event_id)
}

/// One unlabelled prometheus counter as scraped from the process that OWNS it. `None` means
/// the scrape itself failed; `Some(0.0)` means the counter is absent, which is the honest
/// zero for `mail`'s conflict counter — it is registered on FIRST use, so before the first
/// conflict it exists nowhere.
async fn counter_value(ctx: &Ctx, base: &str, name: &str) -> Option<f64> {
    let body = ctx
        .http
        .get(format!("{base}/metrics"))
        .send()
        .await
        .ok()?
        .text()
        .await
        .ok()?;
    for line in body.lines() {
        if let Some(rest) = line.strip_prefix(name) {
            if let Some(value) = rest.strip_prefix(' ') {
                return value.trim().parse().ok();
            }
        }
    }
    Some(0.0)
}

/// A per-pass random nonce, NOT the pid: pids recycle, and a row left behind by an aborted
/// run under a recycled pid could otherwise satisfy an assertion with no work done at all —
/// [ML1]'s outbox row with no event consumed, [FR1]'s user already holding a friendship.
fn pass_nonce(tag: &str) -> String {
    use rand::RngCore;
    let mut bytes = [0u8; 8];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    let mut hex = String::with_capacity(16);
    for b in bytes {
        hex.push_str(&format!("{b:02x}"));
    }
    format!("{hex}{tag}")
}

/// The `_csrf` + render-minted `_idem_test` pair from one render of the Mail page. The test
/// key is minted PER RENDER (`admin::mint_test_key`), so a second test send needs a second
/// render — replaying one key is the dedup arm, not a delivery.
async fn mail_form(client: &reqwest::Client, base: &str) -> Result<(String, String)> {
    let page = client
        .get(format!("{base}/admin/mail"))
        .send()
        .await?
        .text()
        .await
        .unwrap_or_default();
    let fields = extract_form_fields(&page);
    let pick = |name: &str| {
        fields
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    };
    Ok((pick("_csrf"), pick("_idem_test")))
}

/// `[ML1]`-`[ML4b]`, run once per topology.
///
/// `front` is the process serving `/admin` (gateway-svc's passthrough in the split, the
/// monolith itself in parity), `metrics` is the process that OWNS the outbox counters
/// (mail-svc / the monolith), `jar` is an already-authenticated operator session, and `tag`
/// suffixes every name and every idempotency key so the two topologies neither collide in
/// the outbox nor report indistinguishable verdicts.
async fn mail_assertions(
    ctx: &Ctx,
    pool: &PgPool,
    p: &mut Proof,
    front: &str,
    metrics: &str,
    jar: &reqwest::Client,
    tag: &str,
) -> Result<()> {
    let nonce = pass_nonce(tag);
    // Every `splitproof-` key and every `admin-send-test-` key is this harness's by
    // construction, so clearing ALL of them — not just this pass's — is what makes the
    // outbox's own state a fixture rather than an input: [ML4b]'s whole-table bulk verb
    // cannot inherit a parked row from a run that failed before requeuing it, and the
    // operator test sends do not accumulate across runs. The error PROPAGATES: a swallowed
    // clear is the one way a stale row could be mistaken for this pass's proof.
    sqlx::query(
        "DELETE FROM mail.outbox \
          WHERE idempotency_key LIKE 'splitproof-%' \
             OR idempotency_key LIKE 'admin-send-test-%'",
    )
    .execute(pool)
    .await
    .context("clear the harness-owned mail.outbox rows")?;

    // [ML1] THE cross-process proof of the durable ingress. The event is appended by THIS
    // process through the plane's own writer; mail-svc — which the harness never calls —
    // pulls it on its own subscription cursor, enqueues the outbox row in the delivery
    // transaction, and its drain sends it. Both halves are asserted separately so an
    // ingress failure and a drain failure are distinguishable, and the stored recipient /
    // subject / kind are compared against what was APPENDED so the row cannot be some
    // other message. `body` is deliberately not compared: a delivered row's body is
    // blanked by design.
    let ml1_key = format!("splitproof-ml1-{nonce}");
    let ml1_to = format!("ml1-{nonce}@example.com");
    let ml1_subject = format!("Split-proof durable ingress {nonce}");
    let ml1_kind = "splitproof.delivery";
    let ml1_event = append_send_requested(pool, &ml1_key, &ml1_to, &ml1_subject, ml1_kind).await?;
    let ml1_enqueued = poll_count(
        pool,
        "SELECT count(*) FROM mail.outbox WHERE idempotency_key = $1",
        &ml1_key,
        1,
    )
    .await;
    let ml1_sent = ml1_enqueued
        && poll_count(
            pool,
            sqlx::AssertSqlSafe(format!(
                "SELECT count(*) FROM mail.outbox WHERE idempotency_key = $1 \
                   AND state = 'sent' AND provider = '{}' AND sent_at IS NOT NULL",
                processctl::PROOF_MAIL_PROVIDER
            )),
            &ml1_key,
            1,
        )
        .await;
    let ml1_row: Option<(String, String, String)> =
        sqlx::query_as("SELECT recipient, subject, kind FROM mail.outbox WHERE idempotency_key = $1")
            .bind(&ml1_key)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
    let ml1_payload = ml1_row
        .as_ref()
        .is_some_and(|(to, subject, kind)| to == &ml1_to && subject == &ml1_subject && kind.as_str() == ml1_kind);
    p.check(
        &format!(
            "[ML1{tag}] harness-appended mail.send_requested -> outbox row -> state=sent, \
             provider={}",
            processctl::PROOF_MAIL_PROVIDER
        ),
        ml1_enqueued && ml1_sent && ml1_payload,
        format!(
            "event={ml1_event} enqueued={ml1_enqueued} sent={ml1_sent} payload={ml1_payload} \
             row={ml1_row:?}"
        ),
    );

    // [ML2] the enqueue authority's idempotency, driven from the durable side. Three events
    // under ONE key: two identical, then one with a different subject. The third is a
    // producer bug the module must refuse WITHOUT dropping the stored message, and its
    // counter is also the happens-after signal for the first two — delivery is ordered per
    // subscription, so a conflict counted means both earlier events were already applied.
    // Without that ordering this assertion would need a sleep and would pass on an
    // enqueue that lands late.
    let ml2_key = format!("splitproof-ml2-{nonce}");
    let ml2_to = format!("ml2-{nonce}@example.com");
    let ml2_subject = format!("Split-proof idempotent {nonce}");
    let ml2_before = counter_value(ctx, metrics, "mail_enqueue_conflicts_total").await;
    for _ in 0..2 {
        append_send_requested(pool, &ml2_key, &ml2_to, &ml2_subject, "splitproof.dedup").await?;
    }
    append_send_requested(
        pool,
        &ml2_key,
        &ml2_to,
        &format!("{ml2_subject} EDITED"),
        "splitproof.dedup",
    )
    .await?;
    // A FOURTH event under a fresh key fences the three above: delivery is ordered per
    // subscription, so its outbox row existing means all three were already applied and the
    // conflict counter is FINAL. That is what licenses the exact `floor + 1` — and the
    // exact count is the assertion, because the realistic dedup regression is the inverse
    // of a silent insert: an identical replay misclassified as a `Conflict` drops the
    // message while blaming the producer, and it leaves `rows`, the kept subject and a
    // merely-`moved` counter all looking correct.
    let ml2_fence_key = format!("splitproof-ml2fence-{nonce}");
    append_send_requested(
        pool,
        &ml2_fence_key,
        &format!("ml2fence-{nonce}@example.com"),
        &format!("Split-proof dedup fence {nonce}"),
        "splitproof.dedup",
    )
    .await?;
    let ml2_fenced = poll_count(
        pool,
        "SELECT count(*) FROM mail.outbox WHERE idempotency_key = $1",
        &ml2_fence_key,
        1,
    )
    .await;
    let ml2_after = if ml2_fenced {
        counter_value(ctx, metrics, "mail_enqueue_conflicts_total").await
    } else {
        None
    };
    let ml2_moved = matches!((ml2_before, ml2_after), (Some(b), Some(a)) if (a - b - 1.0).abs() < 0.5);
    let ml2_rows: i64 = sqlx::query_scalar("SELECT count(*) FROM mail.outbox WHERE idempotency_key = $1")
        .bind(&ml2_key)
        .fetch_one(pool)
        .await
        .unwrap_or(-1);
    let ml2_subject_kept: Option<String> =
        sqlx::query_scalar("SELECT subject FROM mail.outbox WHERE idempotency_key = $1")
            .bind(&ml2_key)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
    p.check(
        &format!(
            "[ML2{tag}] one key, three events -> exactly one outbox row; the edited replay \
             is counted exactly once, the identical ones not at all"
        ),
        ml2_rows == 1 && ml2_subject_kept.as_deref() == Some(ml2_subject.as_str()) && ml2_moved,
        format!(
            "rows={ml2_rows} subject_kept={} fenced={ml2_fenced} \
             conflicts={ml2_before:?}->{ml2_after:?}",
            ml2_subject_kept.as_deref() == Some(ml2_subject.as_str())
        ),
    );

    // [ML3] the operator READ face. In the split this render is `admin.adminData` over the
    // mTLS edge: the portal in admin-svc holds no outbox and no mail code, so every value
    // on the page crossed the wire from mail-svc. The URL is `/admin/mail` — the portal
    // routes on `adminapi::slug(ADMIN_LABEL)`, so a drifted label 404s here and nothing
    // else in the tree would say so — and [ML1]'s recipient is the payload assertion: a
    // page that rendered but showed nothing from the outbox would otherwise pass.
    let ml3 = jar.get(format!("{front}/admin/mail")).send().await?;
    let (ml3_code, ml3_body) = (ml3.status().as_u16(), ml3.text().await.unwrap_or_default());
    let ml3_shows_row = ml3_body.contains(&ml1_to);
    let ml3_is_outbox = ml3_body.contains("Outbox") && ml3_body.contains("PENDING");
    p.check(
        &format!("[ML3{tag}] GET /admin/mail -> 200 outbox page carrying [ML1{tag}]'s row"),
        ml3_code == 200 && ml3_shows_row && ml3_is_outbox,
        format!("code={ml3_code} shows_row={ml3_shows_row} outbox_page={ml3_is_outbox}"),
    );

    // [ML4] the operator WRITE face — in the split, `admin.adminSubmit` over the edge into
    // mail-svc, which owns the only insert. The submit is synchronous behind its 303, so
    // the row is a DIRECT read: polling here would let a write that lands late still pass.
    let ml4_to = format!("ml4-{nonce}@example.com");
    let (ml4_csrf, ml4_idem) = mail_form(jar, front).await?;
    let ml4 = jar
        .post(format!("{front}/admin/mail"))
        .form(&[
            ("_csrf", ml4_csrf.as_str()),
            ("_idem_test", ml4_idem.as_str()),
            ("_action", "send-test"),
            ("test_to", ml4_to.as_str()),
        ])
        .send()
        .await?;
    let ml4_code = ml4.status().as_u16();
    let ml4_rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM mail.outbox WHERE recipient = $1 AND kind = 'admin.test'")
            .bind(&ml4_to)
            .fetch_one(pool)
            .await
            .unwrap_or(-1);
    p.check(
        &format!("[ML4{tag}] remote send-test submit -> 303 + mail.outbox row (kind=admin.test)"),
        ml4_code == 303 && ml4_rows == 1,
        format!("submit={ml4_code} rows={ml4_rows} to={ml4_to}"),
    );

    // [ML4b] the same remote write driving `requeue-all-parked`, the ONE verb whose result
    // is a `SubmitOutcome::notice` — a channel that exists nowhere else and whose whole
    // path is at risk in the split: the count is computed in mail-svc, crosses the edge in
    // the submit response, is stashed one-shot by admin-svc and is rendered by the
    // FOLLOW-UP GET of the post-redirect-get. The parked row is SEEDED, and that is a
    // stated limit: the drain's whole failure half — backoff, `attempts` growth, the
    // generation CAS, `max_attempts` -> parked, `last_error` truncation — is unproven
    // pending the module's unit tests, which can drive a failing `Sender`. What IS proven
    // here is the operator's recovery verb: the row's own state shows the requeue re-entered
    // delivery instead of only reporting that it had.
    let ml4b_key = format!("splitproof-ml4park-{nonce}");
    sqlx::query(
        "INSERT INTO mail.outbox (idempotency_key, recipient, subject, body, kind, state, \
                                  attempts, last_error) \
         VALUES ($1, $2, $3, 'parked by splitproof', 'splitproof.parked', 'parked', 5, \
                 'seeded parked by splitproof')",
    )
    .bind(&ml4b_key)
    .bind(format!("ml4b-{nonce}@example.com"))
    .bind(format!("Split-proof parked {nonce}"))
    .execute(pool)
    .await?;
    // The bulk verb is whole-table, so the count it must report is READ, never assumed:
    // asserting a literal would make this assertion a hostage to anything else that parked
    // a row. The seed above is what keeps it above zero.
    let ml4b_parked: i64 = sqlx::query_scalar("SELECT count(*) FROM mail.outbox WHERE state = 'parked'")
        .fetch_one(pool)
        .await
        .unwrap_or(-1);
    let (ml4b_csrf, _) = mail_form(jar, front).await?;
    let ml4b = jar
        .post(format!("{front}/admin/mail"))
        .form(&[("_csrf", ml4b_csrf.as_str()), ("_action", "requeue-all-parked")])
        .send()
        .await?;
    let ml4b_code = ml4b.status().as_u16();
    let ml4b_location = ml4b
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let ml4b_flash = ml4b_location.contains("/admin/mail?reveal=");
    let ml4b_notice = if ml4b_flash {
        jar.get(format!("{front}{ml4b_location}"))
            .send()
            .await?
            .text()
            .await
            .unwrap_or_default()
    } else {
        String::new()
    };
    // The remaining-count clause is asserted, not just the moved count: it is the half that
    // tells an operator to submit again after `SKIP LOCKED` left rows behind, and a
    // `contains` of the moved count alone is satisfied by either branch of `bulk_report`.
    let ml4b_expected = format!("Requeued {ml4b_parked} parked message(s); none left parked.");
    let ml4b_reported = ml4b_parked >= 1 && ml4b_notice.contains(&ml4b_expected);
    let ml4b_state: Option<String> = sqlx::query_scalar("SELECT state FROM mail.outbox WHERE idempotency_key = $1")
        .bind(&ml4b_key)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();
    let ml4b_unparked = ml4b_state.as_deref().is_some_and(|s| s != "parked");
    p.check(
        &format!(
            "[ML4b{tag}] remote requeue-all-parked -> 303 ?reveal -> notice survives the \
             edge hop and the PRG; the seeded row leaves 'parked'"
        ),
        ml4b_code == 303 && ml4b_flash && ml4b_reported && ml4b_unparked,
        format!(
            "submit={ml4b_code} flash={ml4b_flash} parked_before={ml4b_parked} \
             reported={ml4b_reported} state={ml4b_state:?}"
        ),
    );

    Ok(())
}

/// `[ML6]` — the retention sweep across processes: scheduler-svc appends
/// `scheduler.fired{mail-prune}`, mail-svc pulls it on its OWN subscription and deletes
/// inside the delivery transaction. Same shape as [SP2]'s session prune, driven with the
/// machinery already here (force `last_fired` to the epoch, poll the row out) — no new
/// fixture.
///
/// Split-only. NOT because of `SCHEDULER_ENABLED`: `modules/scheduler/src/lib.rs`
/// defaults it to `true` and the monolith run does not set the env var, so the
/// monolith's scheduler does tick — `deletion_assertions`'s monolith pass
/// (`[DL4m]`-`[DL9m]`) proves it, since those also need a fire to pass. The real
/// reason this assertion has no `"m"`-tagged monolith twin is open.
///
/// BOTH halves are asserted. A fresh `sent` row seeded in the same statement must SURVIVE:
/// a sweep with an inverted date predicate, or one that ignored the fired name and ran on
/// every schedule, deletes the stale row exactly as a working one does and would pass on
/// the first half alone.
async fn mail_prune_assertion(pool: &PgPool, p: &mut Proof) -> Result<()> {
    let nonce = pass_nonce("prune");
    let stale_key = format!("splitproof-ml6stale-{nonce}");
    let fresh_key = format!("splitproof-ml6fresh-{nonce}");
    sqlx::query(
        "INSERT INTO mail.outbox (idempotency_key, recipient, subject, body, kind, state, \
                                  provider, sent_at, created_at) \
         VALUES ($1, 'ml6@example.com', 'Split-proof stale', '', 'splitproof.retention', \
                 'sent', 'log', now() - interval '400 days', now() - interval '400 days'), \
                ($2, 'ml6@example.com', 'Split-proof fresh', '', 'splitproof.retention', \
                 'sent', 'log', now(), now())",
    )
    .bind(&stale_key)
    .bind(&fresh_key)
    .execute(pool)
    .await
    .context("seed the mail retention fixtures")?;
    sqlx::query("UPDATE scheduler.schedules SET last_fired = to_timestamp(0) WHERE name = 'mail-prune'")
        .execute(pool)
        .await
        .context("force the mail-prune schedule due")?;
    let swept = poll_count(
        pool,
        "SELECT count(*) FROM mail.outbox WHERE idempotency_key = $1",
        &stale_key,
        0,
    )
    .await;
    let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM mail.outbox WHERE idempotency_key = $1")
        .bind(&fresh_key)
        .fetch_one(pool)
        .await
        .unwrap_or(-1);
    p.check(
        "[ML6] scheduler-svc mail-prune -> mail-svc sweeps the stale sent row, keeps the fresh one",
        swept && kept == 1,
        format!("swept={swept} kept={kept}"),
    );
    Ok(())
}

struct FriendUser {
    user_id: String,
    token: String,
    handle: String,
}

/// Registers, logs in, and reads the handle back off `GET /accounts/me`. The handle is never
/// composed here: its four-digit discriminator is minted by `accounts` and the friends and
/// groups ops address a target by exactly the string `accounts` returned.
async fn friends_user(ctx: &Ctx, base: &str, email: &str, display_name: &str) -> Result<FriendUser> {
    let (user_id, token) = register_capture(ctx, base, email, display_name).await?;
    let (code, body) = accounts_me(ctx, base, &token).await?;
    if code != 200 {
        bail!("accounts/me for {email} answered {code}");
    }
    let handle = body
        .get("handle")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .filter(|h| handle_shape_ok(h) && h.starts_with(&format!("{display_name}#")))
        .with_context(|| {
            format!(
                "accounts/me for {email} returned no {display_name}#<4 digits> handle: {:?}",
                body.get("handle")
            )
        })?;
    Ok(FriendUser { user_id, token, handle })
}

/// `GET /accounts/me` with a bearer, answering `(status, body)`. Retries past the gateway's
/// always-on 429 exactly as `inbox_page` does.
async fn accounts_me(ctx: &Ctx, base: &str, token: &str) -> Result<(u16, serde_json::Value)> {
    for _ in 0..15 {
        let r = ctx
            .http
            .get(format!("{base}/accounts/me"))
            .header("X-Api-Key", "dev-key-client")
            .header("Authorization", format!("Bearer {token}"))
            .send()
            .await?;
        let code = r.status().as_u16();
        if code == 429 {
            tokio::time::sleep(Duration::from_millis(300)).await;
            continue;
        }
        return Ok((code, r.json().await.unwrap_or(serde_json::Value::Null)));
    }
    bail!("accounts.me rate-limited out")
}

/// True for the `<display_name>#<4 digits>` shape `accounts` mints. The LAST `'#'` divides,
/// because a display name may itself contain one.
fn handle_shape_ok(handle: &str) -> bool {
    match handle.rsplit_once('#') {
        Some((name, disc)) => !name.is_empty() && disc.len() == 4 && disc.bytes().all(|b| b.is_ascii_digit()),
        None => false,
    }
}

/// One user op through a front door as one user, answering `(status, body)` — shared by
/// the friends and groups passes. A 204
/// carries no body and lands as `Value::Null`, so its caller asserts the code. Retries past
/// the gateway's always-on 429 exactly as `inbox_page` does.
async fn friends_call(
    ctx: &Ctx,
    base: &str,
    token: &str,
    method: reqwest::Method,
    path: &str,
    body: Option<serde_json::Value>,
) -> Result<(u16, serde_json::Value)> {
    for _ in 0..15 {
        let mut req = ctx
            .http
            .request(method.clone(), format!("{base}{path}"))
            .header("X-Api-Key", "dev-key-client")
            .header("Authorization", format!("Bearer {token}"));
        if let Some(body) = &body {
            req = req.json(body);
        }
        let r = req.send().await?;
        let code = r.status().as_u16();
        if code == 429 {
            tokio::time::sleep(Duration::from_millis(300)).await;
            continue;
        }
        return Ok((code, r.json().await.unwrap_or(serde_json::Value::Null)));
    }
    bail!("{path} rate-limited out")
}

/// The `state` of one `friends.edges` row, `None` when the row is gone. `id::text = $1`
/// rather than a uuid bind: the harness holds the id as the string the wire returned.
async fn edge_state(pool: &PgPool, edge_id: &str) -> Option<String> {
    sqlx::query_scalar("SELECT state FROM friends.edges WHERE id::text = $1")
        .bind(edge_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
}

/// `[FR1]`-`[FR9]`, run once per topology.
///
/// `front` serves both the user ops and `/admin` — gateway-svc in the split, where every
/// friends op is a Remote dispatch over the mTLS edge, the names on a friend list come from
/// an `accountsapi::Directory` stub that is a second edge hop, and the admin page is fetched
/// from friends-svc by admin-svc; the monolith itself in parity, where all three are
/// in-process calls. `jar` is an already-authenticated operator session and `tag` suffixes
/// every name and every email so the two passes neither collide nor report
/// indistinguishable verdicts.
///
/// No baseline reset: every predicate below is keyed by
/// an `edge_id` or by a user minted from this pass's random nonce, so none of them reads
/// an absolute `friends.edges` count the way `[MT5]`/`[REPLICAS-3]` read `leaderboard.scores`
/// — and `friends.edges` carries no harness-ownership marker to scope a sweep by, only
/// user uuids, with no FK to `accounts` by design.
/// [`friends_checks`] with its transport errors converted into ONE named failing check. The
/// parity pass runs BEFORE `[W2]`, and an `Err` out of `monolith_parity` collapses into a
/// single `[M0-M3]` failure — so a friends 429 or a dropped connection would delete the
/// graceful-shutdown proof from the run and point the diagnosis at the wrong assertion.
async fn friends_assertions(
    ctx: &Ctx,
    pool: &PgPool,
    p: &mut Proof,
    front: &str,
    jar: &reqwest::Client,
    tag: &str,
) -> Result<()> {
    if let Err(e) = friends_checks(ctx, pool, p, front, jar, tag).await {
        p.check(
            &format!("[FR0{tag}] the friends pass ran to completion"),
            false,
            format!("{e:#}"),
        );
    }
    Ok(())
}

async fn friends_checks(
    ctx: &Ctx,
    pool: &PgPool,
    p: &mut Proof,
    front: &str,
    jar: &reqwest::Client,
    tag: &str,
) -> Result<()> {
    let nonce = pass_nonce(tag);
    let a = friends_user(ctx, front, &format!("fr-a-{nonce}@test.local"), &format!("FrA{nonce}")).await?;
    let b = friends_user(ctx, front, &format!("fr-b-{nonce}@test.local"), &format!("FrB{nonce}")).await?;
    let c = friends_user(ctx, front, &format!("fr-c-{nonce}@test.local"), &format!("FrC{nonce}")).await?;
    let d = friends_user(ctx, front, &format!("fr-d-{nonce}@test.local"), &format!("FrD{nonce}")).await?;

    // [FR1] the request is addressed by HANDLE, so it only resolves if the directory answered
    // — in the split, from accounts-svc over the edge. The row, not the 201, is the assertion:
    // its state and its author are what every later branch is decided on.
    let (fr1_code, fr1_body) = friends_call(
        ctx,
        front,
        &a.token,
        reqwest::Method::POST,
        "/friends/requests",
        Some(serde_json::json!({ "target_handle": b.handle })),
    )
    .await?;
    let ab_edge = fr1_body
        .get("edge_id")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let fr1_state = fr1_body.get("state").and_then(|v| v.as_str()).unwrap_or_default();
    let fr1_row: Option<(String, String)> =
        sqlx::query_as("SELECT state, requester_id::text FROM friends.edges WHERE id::text = $1")
            .bind(&ab_edge)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
    p.check(
        &format!("[FR1{tag}] request by handle -> 201 + a pending friends.edges row authored by the caller"),
        fr1_code == 201
            && fr1_state == "pending"
            && fr1_row
                .as_ref()
                .is_some_and(|(state, requester)| state == "pending" && requester == &a.user_id),
        format!(
            "code={fr1_code} state={fr1_state} target={} edge={ab_edge} row={fr1_row:?} requester={}",
            b.handle, a.user_id
        ),
    );

    // [FR2] only the addressee can accept.
    let (fr2_code, _) = friends_call(
        ctx,
        front,
        &b.token,
        reqwest::Method::POST,
        &format!("/friends/requests/{ab_edge}/accept"),
        None,
    )
    .await?;
    let fr2_row: Option<(String, bool)> =
        sqlx::query_as("SELECT state, accepted_at IS NOT NULL FROM friends.edges WHERE id::text = $1")
            .bind(&ab_edge)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
    p.check(
        &format!("[FR2{tag}] accept by the ADDRESSEE -> 204 + state=accepted"),
        fr2_code == 204
            && fr2_row
                .as_ref()
                .is_some_and(|(state, accepted_at)| state == "accepted" && *accepted_at),
        format!("code={fr2_code} row={fr2_row:?} edge={ab_edge}"),
    );

    // [FR3] the consent bypass the whole design guards, proven over the wire on a SECOND
    // still-pending edge (the one [FR2] accepted answers 404 to everyone). The author of a
    // request must not be able to answer it, and the edge must be untouched afterwards — a
    // 404 with the row flipped would be the bypass wearing the right status code.
    let (fr3_req_code, fr3_req_body) = friends_call(
        ctx,
        front,
        &a.token,
        reqwest::Method::POST,
        "/friends/requests",
        Some(serde_json::json!({ "target_handle": c.handle })),
    )
    .await?;
    let ac_edge = fr3_req_body
        .get("edge_id")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let (fr3_code, _) = friends_call(
        ctx,
        front,
        &a.token,
        reqwest::Method::POST,
        &format!("/friends/requests/{ac_edge}/accept"),
        None,
    )
    .await?;
    let fr3_state = edge_state(pool, &ac_edge).await;
    p.check(
        &format!("[FR3{tag}] accept by the REQUESTER -> 404, edge still pending"),
        fr3_req_code == 201 && fr3_code == 404 && fr3_state.as_deref() == Some("pending"),
        format!("request={fr3_req_code} accept={fr3_code} edge={ac_edge} state={fr3_state:?}"),
    );

    // [FR4] the durable chain, which no monolith run substitutes for: friends-svc emitted
    // `friend.accepted` inside the accept transaction, audit-svc and notifications-svc pulled
    // it on their own subscriptions in two other processes. The inbox body is checked for the
    // HANDLE and against the uuid — the payload denormalization exists precisely because
    // notifications-svc holds no accounts stub and could not resolve an id if it wanted to.
    let fr4_audit = poll_count(
        pool,
        "SELECT count(*) FROM audit.log WHERE topic='friend.accepted' AND payload->>'edge_id'=$1",
        &ab_edge,
        1,
    )
    .await;
    let fr4_inbox = poll_count(
        pool,
        "SELECT count(*) FROM notifications.messages \
          WHERE user_id::text = $1 AND kind = 'friend.accepted'",
        &a.user_id,
        1,
    )
    .await;
    let fr4_body: Option<String> = sqlx::query_scalar(
        "SELECT body FROM notifications.messages \
          WHERE user_id::text = $1 AND kind = 'friend.accepted'",
    )
    .bind(&a.user_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    let fr4_handle = fr4_body
        .as_deref()
        .is_some_and(|body| body.contains(&b.handle) && !body.contains(&b.user_id));
    p.check(
        &format!("[FR4{tag}] friend.accepted -> audit.log row + inbox row carrying the handle, not a uuid"),
        fr4_audit && fr4_inbox && fr4_handle,
        format!(
            "audit={fr4_audit} inbox={fr4_inbox} handle_in_body={fr4_handle} \
             expect_handle={} uuid={} body={fr4_body:?}",
            b.handle, b.user_id
        ),
    );

    // [FR5] a blank handle here is the silent failure mode: the row exists, the page is 200,
    // and every name is empty because the `accountsapi::Directory` stub never resolved over
    // the edge. `online_until` is the session-derived presence field, non-empty because this
    // pass logged the friend in.
    let (fr5_code, fr5_body) = friends_call(
        ctx,
        front,
        &a.token,
        reqwest::Method::POST,
        "/friends/list",
        Some(serde_json::json!({ "cursor": "", "limit": 0 })),
    )
    .await?;
    let fr5_item = fr5_body
        .get("items")
        .and_then(|v| v.as_array())
        .and_then(|items| {
            items
                .iter()
                .find(|i| i.get("user_id").and_then(|v| v.as_str()) == Some(b.user_id.as_str()))
        })
        .cloned();
    let fr5_field = |key: &str| {
        fr5_item
            .as_ref()
            .and_then(|i| i.get(key))
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string()
    };
    let (fr5_handle, fr5_online, fr5_state) = (fr5_field("handle"), fr5_field("online_until"), fr5_field("state"));
    p.check(
        &format!("[FR5{tag}] list -> the friend with a directory-resolved handle and a non-empty online_until"),
        fr5_code == 200 && fr5_handle == b.handle && !fr5_online.is_empty() && fr5_state == "accepted",
        format!(
            "code={fr5_code} handle={fr5_handle:?} expect={:?} online_until={fr5_online:?} \
             state={fr5_state:?}",
            b.handle
        ),
    );

    // [FR6] a 403 would confirm the edge is real and someone else's — an enumeration oracle.
    // The stranger is a user party to NO edge with either side, so the only thing that can
    // answer is the "not yours" branch, and the edge must survive the attempt.
    let (fr6_code, _) = friends_call(
        ctx,
        front,
        &d.token,
        reqwest::Method::DELETE,
        &format!("/friends/{ab_edge}"),
        None,
    )
    .await?;
    let fr6_state = edge_state(pool, &ab_edge).await;
    p.check(
        &format!("[FR6{tag}] a stranger's DELETE of someone else's edge -> 404 (never 403), edge intact"),
        fr6_code == 404 && fr6_state.as_deref() == Some("accepted"),
        format!("code={fr6_code} edge={ab_edge} state={fr6_state:?}"),
    );

    // [FR7] the crossing-requests branch: the second request answers 201 with the SAME edge
    // already accepted, and emits exactly ONE `friend.accepted`. The exact count is the
    // assertion — a branch that emitted twice would leave both consumers correct-looking while
    // double-counting, and one that emitted none would leave the relation silently unannounced.
    let (fr7_first_code, fr7_first) = friends_call(
        ctx,
        front,
        &c.token,
        reqwest::Method::POST,
        "/friends/requests",
        Some(serde_json::json!({ "target_handle": d.handle })),
    )
    .await?;
    let cd_edge = fr7_first
        .get("edge_id")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let (fr7_second_code, fr7_second) = friends_call(
        ctx,
        front,
        &d.token,
        reqwest::Method::POST,
        "/friends/requests",
        Some(serde_json::json!({ "target_handle": c.handle })),
    )
    .await?;
    let fr7_state = fr7_second.get("state").and_then(|v| v.as_str()).unwrap_or_default();
    let fr7_same_edge = fr7_second.get("edge_id").and_then(|v| v.as_str()) == Some(cd_edge.as_str());
    let fr7_row_state = edge_state(pool, &cd_edge).await;
    let fr7_events: Option<i64> = sqlx::query_scalar(
        "SELECT count(*) FROM asyncevents.events \
          WHERE topic='friend.accepted' AND payload->>'edge_id' = $1",
    )
    .bind(&cd_edge)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    p.check(
        &format!("[FR7{tag}] both sides request -> auto-accept on the same edge, exactly one friend.accepted event"),
        fr7_first_code == 201
            && fr7_second_code == 201
            && fr7_state == "accepted"
            && fr7_same_edge
            && fr7_row_state.as_deref() == Some("accepted")
            && fr7_events == Some(1),
        format!(
            "first={fr7_first_code} second={fr7_second_code} state={fr7_state} \
             same_edge={fr7_same_edge} edge={cd_edge} row_state={fr7_row_state:?} \
             accepted_events={fr7_events:?}"
        ),
    );

    // [FR8] the operator page, with a param belonging to ANOTHER page attached: the portal
    // forwards every page's params to every resolved provider, so tolerating a foreign one is
    // a cross-process obligation, not a unit-test detail. In the split the KPI labels and the
    // table header below were built in friends-svc and crossed the edge as `admin.adminData` —
    // a missing `register_admin` face or a wrong :9014 peer renders the error card instead,
    // with the item's section and label collapsed to its id.
    let fr8 = jar
        .get(format!("{front}/admin/friends?owner=character:123"))
        .send()
        .await?;
    let (fr8_code, fr8_page) = (fr8.status().as_u16(), fr8.text().await.unwrap_or_default());
    let fr8_error_card = fr8_page.contains("<div class=\"kpi-label\">Error</div>");
    let fr8_kpis = fr8_page.contains("Relations");
    let fr8_table = fr8_page.contains("REQUESTER") && fr8_page.contains("ADDRESSEE");
    p.check(
        &format!("[FR8{tag}] GET /admin/friends?owner=character:123 -> 200 rendered page, no error card"),
        fr8_code == 200 && fr8_kpis && fr8_table && !fr8_error_card,
        format!("code={fr8_code} kpis={fr8_kpis} table={fr8_table} error_card={fr8_error_card}"),
    );

    // [FR9] the pending page — the ONLY op that puts `Friend::direction` on the wire, and the
    // field that makes the page actionable, since only an INCOMING request can be accepted.
    // Read as `c`, the addressee of the edge [FR3] deliberately left pending.
    let (fr9_code, fr9_body) = friends_call(
        ctx,
        front,
        &c.token,
        reqwest::Method::POST,
        "/friends/requests/list",
        Some(serde_json::json!({ "cursor": "", "limit": 0 })),
    )
    .await?;
    let fr9_item = fr9_body
        .get("items")
        .and_then(|v| v.as_array())
        .and_then(|items| {
            items
                .iter()
                .find(|i| i.get("edge_id").and_then(|v| v.as_str()) == Some(ac_edge.as_str()))
        })
        .cloned();
    let fr9_field = |key: &str| {
        fr9_item
            .as_ref()
            .and_then(|i| i.get(key))
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string()
    };
    let (fr9_direction, fr9_state, fr9_handle) = (fr9_field("direction"), fr9_field("state"), fr9_field("handle"));
    p.check(
        &format!("[FR9{tag}] pending -> the unanswered edge as direction=incoming, with the requester's handle"),
        fr9_code == 200 && fr9_direction == "incoming" && fr9_state == "pending" && fr9_handle == a.handle,
        format!(
            "code={fr9_code} edge={ac_edge} direction={fr9_direction:?} state={fr9_state:?} \
             handle={fr9_handle:?} expect={:?}",
            a.handle
        ),
    );

    Ok(())
}

/// The `(state, role)` of one `groups.memberships` row, `None` when the row is gone.
/// `::text = $n` rather than uuid binds: the harness holds both ids as the strings the
/// wire returned, and `groups` deliberately stores plain uuid columns with no FK.
async fn membership_row(pool: &PgPool, group_id: &str, user_id: &str) -> Option<(String, String)> {
    sqlx::query_as(
        "SELECT state, role FROM groups.memberships \
          WHERE group_id::text = $1 AND user_id::text = $2",
    )
    .bind(group_id)
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
}

/// `POST /groups` as `token`, answering `(status, id)`. The id is empty when the create
/// failed, so every downstream check reports its own verdict instead of unwrapping.
async fn create_group(ctx: &Ctx, front: &str, token: &str, name: &str, join_policy: &str) -> Result<(u16, String)> {
    let (code, body) = friends_call(
        ctx,
        front,
        token,
        reqwest::Method::POST,
        "/groups",
        Some(serde_json::json!({ "name": name, "join_policy": join_policy })),
    )
    .await?;
    let id = body.get("id").and_then(|v| v.as_str()).unwrap_or_default().to_string();
    Ok((code, id))
}

/// `[GR1]`-`[GR6]`, run once per topology.
///
/// `front` serves both the user ops and `/admin` — gateway-svc in the split, where every
/// groups op is a Remote dispatch to groups-svc over the mTLS edge, its
/// `accountsapi::Directory` handle resolution is a second edge hop into accounts-svc, and
/// the admin page is fetched from groups-svc by admin-svc over `admin.adminData`; the
/// monolith itself in parity, where all three are in-process calls. `edge` is groups-svc's
/// INTERNAL mTLS address, `Some` in the split and `None` in the monolith, which hosts no
/// internal edge at all — so `[GR4]`'s positive half exists only in the split while its
/// front-door negative runs in both.
///
/// `jar` is an already-authenticated operator session and `tag` suffixes every name and
/// every email so the two passes neither collide nor report indistinguishable verdicts.
/// No baseline reset, for `friends_assertions`' reason: every predicate below is keyed by
/// a group id or by a user minted from this pass's random nonce, never by an absolute
/// row count.
///
/// Transport errors collapse into ONE named failing check rather than an `Err`: the parity
/// pass runs BEFORE `[W2]`, and an `Err` out of `monolith_parity` would delete the
/// graceful-shutdown proof from the run and point the diagnosis at the wrong assertion.
async fn groups_assertions(
    ctx: &Ctx,
    pool: &PgPool,
    p: &mut Proof,
    front: &str,
    jar: &reqwest::Client,
    edge: Option<std::net::SocketAddr>,
    tag: &str,
) -> Result<()> {
    if let Err(e) = groups_checks(ctx, pool, p, front, jar, edge, tag).await {
        p.check(
            &format!("[GR0{tag}] the groups pass ran to completion"),
            false,
            format!("{e:#}"),
        );
    }
    Ok(())
}

/// `[PY1]`-`[PY7]` (`party_checks::checks`) with transport errors collapsed into ONE named
/// failing check, for `groups_assertions`' reason.
async fn party_assertions(
    ctx: &Ctx,
    pool: &PgPool,
    p: &mut Proof,
    front: &str,
    admin: &reqwest::Client,
    tag: &str,
) -> Result<()> {
    if let Err(e) = party_checks::checks(ctx, pool, p, front, admin, tag).await {
        p.check(
            &format!("[PY0{tag}] the party pass ran to completion"),
            false,
            format!("{e:#}"),
        );
    }
    Ok(())
}

async fn groups_checks(
    ctx: &Ctx,
    pool: &PgPool,
    p: &mut Proof,
    front: &str,
    jar: &reqwest::Client,
    edge: Option<std::net::SocketAddr>,
    tag: &str,
) -> Result<()> {
    let nonce = pass_nonce(tag);
    // `friends_user` is the shared front-door registration helper: register, log in, and
    // read the `accounts`-minted handle back off `GET /accounts/me`. `groups` addresses an
    // invite target by exactly that handle, so it is never composed here either.
    let a = friends_user(ctx, front, &format!("gr-a-{nonce}@test.local"), &format!("GrA{nonce}")).await?;
    let b = friends_user(ctx, front, &format!("gr-b-{nonce}@test.local"), &format!("GrB{nonce}")).await?;
    let c = friends_user(ctx, front, &format!("gr-c-{nonce}@test.local"), &format!("GrC{nonce}")).await?;
    let d = friends_user(ctx, front, &format!("gr-d-{nonce}@test.local"), &format!("GrD{nonce}")).await?;

    // [GR1] create -> join -> members, all three Remote in the split. The ROWS are the
    // assertion, not the statuses: `create` must admit its caller as the group's admin in
    // the same transaction (a group whose creator is a plain member can never be
    // administered), and `join` under `open` must land a `member`/`member` row rather than
    // the `requested` row the other policy produces. The list is read as `b`, the plain
    // member, because ANY member may read it.
    let open_name = format!("GrOpen{nonce}");
    let (gr1_create, open_id) = create_group(ctx, front, &a.token, &open_name, "open").await?;
    let (gr1_join, gr1_join_body) = friends_call(
        ctx,
        front,
        &b.token,
        reqwest::Method::POST,
        &format!("/groups/{open_id}/join"),
        Some(serde_json::json!({})),
    )
    .await?;
    let (gr1_list, gr1_list_body) = friends_call(
        ctx,
        front,
        &b.token,
        reqwest::Method::POST,
        &format!("/groups/{open_id}/members/list"),
        Some(serde_json::json!({ "cursor": "", "limit": 0 })),
    )
    .await?;
    let gr1_listed: Vec<String> = gr1_list_body
        .get("items")
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|i| i.get("user_id").and_then(|v| v.as_str()))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let gr1_admin = membership_row(pool, &open_id, &a.user_id).await;
    let gr1_member = membership_row(pool, &open_id, &b.user_id).await;
    p.check(
        &format!("[GR1{tag}] create -> join -> members: creator is admin, joiner is member, both listed"),
        gr1_create == 201
            && !open_id.is_empty()
            && gr1_join == 200
            && gr1_join_body.get("state").and_then(|v| v.as_str()) == Some("member")
            && gr1_list == 200
            && gr1_listed.contains(&a.user_id)
            && gr1_listed.contains(&b.user_id)
            && gr1_admin == Some(("member".into(), "admin".into()))
            && gr1_member == Some(("member".into(), "member".into())),
        format!(
            "create={gr1_create} group={open_id} join={gr1_join} list={gr1_list} \
             listed={gr1_listed:?} creator_row={gr1_admin:?} joiner_row={gr1_member:?}"
        ),
    );

    // [GR2] the three join policies, which is the ONE decision `join` makes and the only
    // place `decide`'s accept arm is reachable from. `request` is proven in two steps
    // because the row is what distinguishes it from `open`: the same 200 answer carries
    // `requested`/no role, and only an admin's `decide` promotes it. `invite` is proven by
    // the ABSENCE of a row — a 409 with a row written would be the policy leaking a
    // membership the group never consented to.
    let req_name = format!("GrReq{nonce}");
    let (gr2_create, req_id) = create_group(ctx, front, &a.token, &req_name, "request").await?;
    let (gr2_join, gr2_join_body) = friends_call(
        ctx,
        front,
        &c.token,
        reqwest::Method::POST,
        &format!("/groups/{req_id}/join"),
        Some(serde_json::json!({})),
    )
    .await?;
    let gr2_requested = membership_row(pool, &req_id, &c.user_id).await;
    let (gr2_decide, _) = friends_call(
        ctx,
        front,
        &a.token,
        reqwest::Method::POST,
        &format!("/groups/{req_id}/decide"),
        Some(serde_json::json!({ "subject_id": c.user_id, "decision": "accept" })),
    )
    .await?;
    let gr2_accepted = membership_row(pool, &req_id, &c.user_id).await;

    let inv_name = format!("GrInv{nonce}");
    let (gr2_inv_create, inv_id) = create_group(ctx, front, &a.token, &inv_name, "invite").await?;
    let (gr2_inv_join, _) = friends_call(
        ctx,
        front,
        &d.token,
        reqwest::Method::POST,
        &format!("/groups/{inv_id}/join"),
        Some(serde_json::json!({})),
    )
    .await?;
    let gr2_inv_row = membership_row(pool, &inv_id, &d.user_id).await;
    p.check(
        &format!(
            "[GR2{tag}] open admits; request records a requested row that decide promotes; invite refuses a bare join"
        ),
        gr2_create == 201
            && gr2_join == 200
            && gr2_join_body.get("state").and_then(|v| v.as_str()) == Some("requested")
            && gr2_requested == Some(("requested".into(), String::new()))
            && gr2_decide == 204
            && gr2_accepted == Some(("member".into(), "member".into()))
            && gr2_inv_create == 201
            && gr2_inv_join == 409
            && gr2_inv_row.is_none(),
        format!(
            "request_create={gr2_create} join={gr2_join} requested_row={gr2_requested:?} \
             decide={gr2_decide} promoted_row={gr2_accepted:?} invite_create={gr2_inv_create} \
             invite_join={gr2_inv_join} invite_row={gr2_inv_row:?} req_group={req_id} \
             inv_group={inv_id}"
        ),
    );

    // [GR3] the enumeration oracle this module answers `NotFound` to everywhere. A 403 on
    // either call would confirm the id names a real group the caller may not see, so the
    // status IS the assertion — and the row is checked alongside it, because a 404 with the
    // write applied would be the bypass wearing the right status code. `b` joins the
    // `request` group to become the subject: `c` is a real MEMBER of that group and still
    // not its admin, which is the branch a member-vs-stranger check would miss.
    let (gr3_read, _) = friends_call(
        ctx,
        front,
        &d.token,
        reqwest::Method::POST,
        &format!("/groups/{open_id}/members/list"),
        Some(serde_json::json!({ "cursor": "", "limit": 0 })),
    )
    .await?;
    let (gr3_subject_join, _) = friends_call(
        ctx,
        front,
        &b.token,
        reqwest::Method::POST,
        &format!("/groups/{req_id}/join"),
        Some(serde_json::json!({})),
    )
    .await?;
    let (gr3_decide, _) = friends_call(
        ctx,
        front,
        &c.token,
        reqwest::Method::POST,
        &format!("/groups/{req_id}/decide"),
        Some(serde_json::json!({ "subject_id": b.user_id, "decision": "accept" })),
    )
    .await?;
    let gr3_subject_row = membership_row(pool, &req_id, &b.user_id).await;
    p.check(
        &format!("[GR3{tag}] a non-member's members read and a non-admin member's decide -> 404 (never 403), subject row untouched"),
        gr3_read == 404
            && gr3_decide == 404
            && gr3_subject_join == 200
            && gr3_subject_row == Some(("requested".into(), String::new())),
        format!(
            "stranger_read={gr3_read} subject_join={gr3_subject_join} nonadmin_decide={gr3_decide} \
             subject_row={gr3_subject_row:?} group={req_id}"
        ),
    );

    // [GR4] the wire-only roster predicate. Its two halves are one property: `role_of`
    // carries no `Identity` and no `#[http]`, so its authorization IS the internal mTLS
    // edge it is registered on — reachable there, absent from the front door's dispatch
    // table.
    //
    // The negative is driven over the CLIENT-QUIC plane, which dispatches by the same wire
    // method name the internal edge does, and it carries its own positive control in the
    // same connection: `groups.join` (a real `#[http]` op) reaches the auth stage and
    // answers `Unauthorized` for the absent bearer, while `groups.roleOf` answers
    // `NotFound` on the table miss BEFORE auth. Without that pair a green `NotFound` would
    // be indistinguishable from a plane that routes no groups method at all. The HTTP probe
    // is the same claim on the other front-door protocol: the path a `#[http] role_of`
    // would have occupied is not routed.
    //
    // The SPLIT run is the one that binds: giving `role_of` an `#[http]` attribute was
    // observed to flip this check there (`Forbidden`/403) while `[GR4m]` stayed green,
    // because gateway-svc learns its routes from the peer's `describe()` manifest — which
    // concatenates BOTH contracts — whereas the module's `init` contributes only
    // `user_rpc::operations` to the local table. The monolith answer is a weaker
    // property, kept for parity, not as a substitute.
    let gr4_probe = format!(r#"{{"group_id":"{open_id}","user_id":"{}"}}"#, a.user_id);
    let gr4_plane = client_session(
        ctx,
        &[
            ("groups.roleOf", gr4_probe.clone()),
            ("groups.join", format!(r#"{{"group_id":"{open_id}"}}"#)),
        ],
    )
    .await?;
    let gr4_wire_only = gr4_plane.first().and_then(envelope_status).unwrap_or("");
    let gr4_control = gr4_plane.get(1).and_then(envelope_status).unwrap_or("");
    let (gr4_http, _) = friends_call(
        ctx,
        front,
        &a.token,
        reqwest::Method::POST,
        &format!("/groups/{open_id}/roleOf"),
        Some(serde_json::json!({ "user_id": a.user_id })),
    )
    .await?;
    p.check(
        &format!("[GR4{tag}] groups.roleOf is NOT routed by the front door: QUIC NotFound beside a routed op's Unauthorized, HTTP 404"),
        gr4_wire_only == "NotFound"
            && gr4_control == "Unauthorized"
            && matches!(gr4_http, 404 | 405),
        format!(
            "quic_roleOf={gr4_wire_only} quic_join_control={gr4_control} http_roleOf={gr4_http}"
        ),
    );

    // The positive half, split-only: the SAME method name and payload the front door just
    // refused, answered over groups-svc's internal mTLS edge. The monolith hosts no
    // internal edge, so there is nothing to dial — recorded as a known gap of the parity
    // pass rather than faked with an in-process call the harness cannot make.
    if let Some(addr) = edge {
        let ca = DevCA::load(
            ctx.ca_cert.to_str().context("CA cert path not UTF-8")?,
            ctx.ca_key.to_str().context("CA key path not UTF-8")?,
        )
        .map_err(|e| anyhow::anyhow!("load dev CA: {e}"))?;
        let client = edge::Client::dial(addr, &ca)
            .await
            .map_err(|e| anyhow::anyhow!("dial groups-svc edge: {e}"))?;
        let raw = client
            .call_raw("groups.roleOf", gr4_probe.as_bytes())
            .await
            .map_err(|e| anyhow::anyhow!("groups.roleOf over the edge: {e}"));
        let answer: Option<serde_json::Value> = raw.as_ref().ok().and_then(|bytes| serde_json::from_slice(bytes).ok());
        let gr4e_status = answer.as_ref().and_then(envelope_status).unwrap_or("").to_string();
        let gr4e_role = answer
            .as_ref()
            .and_then(|v| v.get("value"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        client.close();
        p.check(
            &format!("[GR4e{tag}] the same groups.roleOf call over groups-svc's internal edge -> Ok + the caller's real role"),
            gr4e_status == "Ok" && gr4e_role == "admin",
            format!(
                "status={gr4e_status} role={gr4e_role} err={:?} group={open_id} user={}",
                raw.as_ref().err().map(|e| e.to_string()),
                a.user_id
            ),
        );
    }

    // [GR5] the operator page, drilled into ONE group so the assertion is the group this
    // pass created and not "something rendered". In the split the header, the KPIs and the
    // roster table were all built inside groups-svc and crossed the edge as
    // `admin.adminData` — a missing `register_admin` face or a wrong :9015 peer renders the
    // error card instead, with the item's section and label collapsed to its id. The
    // foreign `owner=` param belongs to another page and is attached deliberately: the
    // portal forwards every page's params to every resolved provider, so tolerating one is
    // a cross-process obligation.
    let gr5 = jar
        .get(format!("{front}/admin/groups?group={open_id}&owner=character:123"))
        .send()
        .await?;
    let (gr5_code, gr5_page) = (gr5.status().as_u16(), gr5.text().await.unwrap_or_default());
    let gr5_error_card = gr5_page.contains("<div class=\"kpi-label\">Error</div>");
    let gr5_named = gr5_page.contains(&open_name);
    let gr5_kpis = gr5_page.contains("Join policy") && gr5_page.contains("Members");
    let gr5_table = gr5_page.contains("STATE") && gr5_page.contains("ROLE");
    p.check(
        &format!("[GR5{tag}] GET /admin/groups?group=<id>&owner=character:123 -> the group's own page, no error card"),
        gr5_code == 200 && gr5_named && gr5_kpis && gr5_table && !gr5_error_card,
        format!(
            "code={gr5_code} named={gr5_named} kpis={gr5_kpis} table={gr5_table} \
             error_card={gr5_error_card} group={open_id}"
        ),
    );

    // [GR6] the retention sweep, driven the way `[SP2]`/`[ML6]` drive theirs: force the
    // seeded schedule due and poll the row out. Both fixture rows are aged identically and
    // differ ONLY in state, so the surviving `member` row is what proves the sweep's
    // predicate rather than a sweep that simply ran. In the split this crosses three
    // processes — scheduler-svc fires, the durable log carries it, groups-svc deletes.
    let gr6_group: String = sqlx::query_scalar("SELECT gen_random_uuid()::text")
        .fetch_one(pool)
        .await?;
    let gr6_stale: String = sqlx::query_scalar("SELECT gen_random_uuid()::text")
        .fetch_one(pool)
        .await?;
    let gr6_kept: String = sqlx::query_scalar("SELECT gen_random_uuid()::text")
        .fetch_one(pool)
        .await?;
    sqlx::query(
        "INSERT INTO groups.memberships (group_id, user_id, state, role, created_at) \
         VALUES ($1::uuid, $2::uuid, 'requested', '', now() - interval '400 days'), \
                ($1::uuid, $3::uuid, 'member', 'member', now() - interval '400 days')",
    )
    .bind(&gr6_group)
    .bind(&gr6_stale)
    .bind(&gr6_kept)
    .execute(pool)
    .await
    .context("seed the groups retention fixtures")?;
    sqlx::query("UPDATE scheduler.schedules SET last_fired = to_timestamp(0) WHERE name = 'groups-prune'")
        .execute(pool)
        .await
        .context("force the groups-prune schedule due")?;
    let gr6_swept = poll_count(
        pool,
        "SELECT count(*) FROM groups.memberships WHERE user_id::text = $1",
        &gr6_stale,
        0,
    )
    .await;
    let gr6_survived: i64 = sqlx::query_scalar("SELECT count(*) FROM groups.memberships WHERE user_id::text = $1")
        .bind(&gr6_kept)
        .fetch_one(pool)
        .await
        .unwrap_or(-1);
    sqlx::query("DELETE FROM groups.memberships WHERE group_id::text = $1")
        .bind(&gr6_group)
        .execute(pool)
        .await
        .ok();
    p.check(
        &format!("[GR6{tag}] groups-prune sweeps the stale requested row and leaves the equally old member row"),
        gr6_swept && gr6_survived == 1,
        format!("swept={gr6_swept} survived={gr6_survived} group={gr6_group}"),
    );

    Ok(())
}

/// One scalar count bound to one text parameter, `-1` when the query itself failed — so a
/// broken predicate reports a verdict instead of aborting the pass.
async fn count_of(pool: &PgPool, sql: impl sqlx::SqlSafeStr, a: &str) -> i64 {
    sqlx::query_scalar(sql).bind(a).fetch_one(pool).await.unwrap_or(-1)
}

/// `1` iff `subscription_id` exists, is ACTIVE, and its cursor is AT OR PAST the position of
/// `event_id`. Stated positively on purpose: this is the only instrument in the tree that can
/// see a MISSING `user.deleted` consumer (`topiccheck`'s unsubscribed check is keyed on
/// `(topic, version)`, contract-golden carries definition lines only), and written as
/// "no subscription is behind the event" a deleted consumer would pass vacuously — 0 rows
/// behind, green. Written this way a deleted consumer is 0 rows found, FAIL.
///
/// The cursor is the composite triple `(cursor_generation, cursor_xid, cursor_tie)` the
/// worker sets TO the delivered position (`core/asyncevents/src/worker.rs`), so the
/// comparison is `>=`: `>` would be flaky for every event that happens to be last on its
/// topic.
async fn cursor_at_or_past(pool: &PgPool, subscription_id: &str, event_id: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM asyncevents.subscriptions s, asyncevents.events e \
          WHERE s.subscription_id = $1 \
            AND e.event_id = $2 \
            AND s.state = 'active' \
            AND (s.cursor_generation, s.cursor_xid, s.cursor_tie) \
                >= (e.generation, e.producer_xid, e.tie_breaker)",
    )
    .bind(subscription_id)
    .bind(event_id)
    .fetch_one(pool)
    .await
    .unwrap_or(-1)
}

/// The EARLIEST `scheduler.fired{user-purge}` appended after `event_id` — the anchor the
/// nine sweep cursors are measured against, since a sweep subscription rides
/// `scheduler.fired`, not `user.deleted`. Any fire that could have done this pass's work
/// was appended after the tombstone committed, hence after `user.deleted`; the cursor is
/// monotone and equals the delivered position, so `>=` this earliest one is exactly the
/// claim "the sweep consumed a fire that could see this user".
async fn first_purge_fire_after(pool: &PgPool, event_id: &str) -> Option<String> {
    sqlx::query_scalar(
        "SELECT f.event_id FROM asyncevents.events f, asyncevents.events d \
          WHERE d.event_id = $1 \
            AND f.topic = 'scheduler.fired' \
            AND f.payload->>'name' = 'user-purge' \
            AND (f.generation, f.producer_xid, f.tie_breaker) \
                > (d.generation, d.producer_xid, d.tie_breaker) \
          ORDER BY f.generation, f.producer_xid, f.tie_breaker \
          LIMIT 1",
    )
    .bind(event_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
}

/// Polls a POSITIVE count predicate while re-forcing the shared `user-purge` schedule due
/// on every attempt. One fire sweeps a bounded slice — `groups` caps at 64 groups per fire
/// and all nine sweeps carry a 5s budget — so a backlog left by an earlier run would defer
/// this pass's user to the next scheduled fire, beyond what the poll waits. The UPDATE is the
/// `[GR6]`/`[SP2]` force, idempotent, and an extra fire is a committed no-op for every
/// module with nothing left to sweep.
async fn poll_swept(pool: &PgPool, sql: impl sqlx::SqlSafeStr, id: &str, want: i64) -> bool {
    let sql = sql.into_sql_str();
    for _ in 0..30 {
        sqlx::query("UPDATE scheduler.schedules SET last_fired = to_timestamp(0) WHERE name = 'user-purge'")
            .execute(pool)
            .await
            .ok();
        let n: Option<i64> = sqlx::query_scalar(sql.clone())
            .bind(id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
        if n == Some(want) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    false
}

/// `[DL1]`-`[DL11]`, run once per topology.
///
/// F5 of the deletion plan is why every per-module check below joins THREE predicates rather
/// than one: `topiccheck`'s unsubscribed check is keyed on `(topic, version)` — existence,
/// not consumer — so any one `user.deleted` consumer can be deleted with both
/// deployment profiles green, and contract-golden carries definition lines only. This pass is
/// the only instrument that names a consumer. The three are: the subject's rows gone from an
/// EXACT asserted pre-count (a `= 0` alone passes when the fixture never seeded), a survivor
/// seeded identically and untouched, and BOTH of that module's cursors at or past the event
/// that drove them — the tombstone subscription (`<module>.user-deleted.v1`) and the
/// SEPARATE sweep subscription (`<module>.purge-on-scheduler.v1`), which is the cursor F2
/// (a paused consumer behind a green `/readyz`) is actually about.
///
/// `edge` is accounts-svc's INTERNAL mTLS address, `Some` in the split and `None` in the
/// monolith, which hosts no internal edge at all — so `[DL2e]` exists only in the split,
/// recorded as a known gap of the parity pass rather than faked with an in-process call
/// (the `[GR4e]` convention).
///
/// Transport errors collapse into ONE named failing check rather than an `Err`: the parity
/// pass runs BEFORE `[W2]`, and an `Err` out of `monolith_parity` would delete the
/// graceful-shutdown proof from the run.
async fn deletion_assertions(
    ctx: &Ctx,
    pool: &PgPool,
    p: &mut Proof,
    front: &str,
    edge: Option<std::net::SocketAddr>,
    tag: &str,
) -> Result<()> {
    if let Err(e) = deletion_checks(ctx, pool, p, front, edge, tag).await {
        p.check(
            &format!("[DL0{tag}] the account-deletion pass ran to completion"),
            false,
            format!("{e:#}"),
        );
    }
    Ok(())
}

async fn deletion_checks(
    ctx: &Ctx,
    pool: &PgPool,
    p: &mut Proof,
    front: &str,
    edge: Option<std::net::SocketAddr>,
    tag: &str,
) -> Result<()> {
    let nonce = pass_nonce(tag);
    let sentinel = "00000000-0000-0000-0000-000000000000";

    // `s` is deleted, `t` is the survivor: same registration helper, same seeding calls, same
    // counts. `f` is the friend both befriend and `m` the member that joins both groups, so
    // the survivor's rows are reachable from the SAME peers the subject's were — a sweep that
    // deleted by peer rather than by subject fails on `t`, not on `s`.
    let s = friends_user(ctx, front, &format!("dl-s-{nonce}@test.local"), &format!("DlS{nonce}")).await?;
    let t = friends_user(ctx, front, &format!("dl-t-{nonce}@test.local"), &format!("DlT{nonce}")).await?;
    let f = friends_user(ctx, front, &format!("dl-f-{nonce}@test.local"), &format!("DlF{nonce}")).await?;
    let m = friends_user(ctx, front, &format!("dl-m-{nonce}@test.local"), &format!("DlM{nonce}")).await?;

    // ---- seed both users identically -------------------------------------------------
    let mut chars: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for (who, user) in [("s", &s), ("t", &t)] {
        let mut ids = Vec::new();
        for n in 0..2 {
            if let Some(id) = create_character(ctx, front, &user.token, &format!("dl{who}{n}{nonce}")).await {
                ids.push(id);
            }
        }
        chars.insert(who, ids);
        for item in ["coin", "health_potion"] {
            friends_call(
                ctx,
                front,
                &user.token,
                reqwest::Method::POST,
                "/inventory/me/grant",
                Some(serde_json::json!({ "item_id": item, "qty": 3 })),
            )
            .await?;
        }
    }
    // ONE statement for both inboxes, so an asymmetry cannot come from the seeding. The kind
    // carries the pass nonce: the pre-count is then exactly this pass's rows, while the
    // post-count is every row the user owns (the wallet starter grant leaves one too), so
    // the sweep is asserted to take MORE than the fixture, never less.
    let inbox_kind = format!("splitproof.deletion.{nonce}");
    sqlx::query(
        "INSERT INTO notifications.messages (id, user_id, kind, title, body) \
         SELECT gen_random_uuid(), who::uuid, $3, 'Deletion fixture ' || i, 'seeded' \
           FROM unnest(ARRAY[$1::text, $2::text]) AS who, generate_series(1, 3) AS i",
    )
    .bind(&s.user_id)
    .bind(&t.user_id)
    .bind(&inbox_kind)
    .execute(pool)
    .await
    .context("seed the deletion inbox fixtures")?;

    let mut edges: BTreeMap<&str, String> = BTreeMap::new();
    let mut groups: BTreeMap<&str, String> = BTreeMap::new();
    for (who, user) in [("s", &s), ("t", &t)] {
        let (_, body) = friends_call(
            ctx,
            front,
            &user.token,
            reqwest::Method::POST,
            "/friends/requests",
            Some(serde_json::json!({ "target_handle": f.handle })),
        )
        .await?;
        let edge_id = body
            .get("edge_id")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        friends_call(
            ctx,
            front,
            &f.token,
            reqwest::Method::POST,
            &format!("/friends/requests/{edge_id}/accept"),
            None,
        )
        .await?;
        edges.insert(who, edge_id);
        let (_, group_id) = create_group(ctx, front, &user.token, &format!("DlG{who}{nonce}"), "open").await?;
        friends_call(
            ctx,
            front,
            &m.token,
            reqwest::Method::POST,
            &format!("/groups/{group_id}/join"),
            Some(serde_json::json!({})),
        )
        .await?;
        groups.insert(who, group_id);
    }

    // The wallet fixture is the configured starter grant, which is durable: poll it to
    // EXACTLY one ledger row rather than reading a count that has not landed yet.
    let wallet_seeded = poll_count(
        pool,
        "SELECT count(*) FROM wallet.ledger WHERE user_id::text = $1",
        &s.user_id,
        1,
    )
    .await
        && poll_count(
            pool,
            "SELECT count(*) FROM wallet.ledger WHERE user_id::text = $1",
            &t.user_id,
            1,
        )
        .await;

    let storage_before = storage_checks::seed_purge(ctx, pool, front, &s, &t).await?;
    let authz_kind = authz_checks::seed_purge(pool, &s, &t, tag).await?;
    let review_repository = review_checks::seed_purge(pool, &s, &t, tag).await?;

    // ---- the exact pre-counts, captured BEFORE the delete ------------------------------
    let before_chars = count_of(
        pool,
        "SELECT count(*) FROM characters.characters WHERE user_id::text = $1",
        &s.user_id,
    )
    .await;
    let before_holdings = count_of(
        pool,
        "SELECT count(*) FROM inventory.holdings WHERE owner_type = 'user' AND owner_id::text = $1",
        &s.user_id,
    )
    .await;
    let before_balances = count_of(
        pool,
        "SELECT count(*) FROM wallet.balances WHERE user_id::text = $1",
        &s.user_id,
    )
    .await;
    let before_ledger_keys: Vec<String> = sqlx::query_scalar(
        "SELECT idempotency_key FROM wallet.ledger WHERE user_id::text = $1 ORDER BY idempotency_key",
    )
    .bind(&s.user_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    let before_inbox = count_of(
        pool,
        sqlx::AssertSqlSafe(format!(
            "SELECT count(*) FROM notifications.messages WHERE user_id::text = $1 AND kind = '{inbox_kind}'"
        )),
        &s.user_id,
    )
    .await;
    let before_edges = count_of(
        pool,
        "SELECT count(*) FROM friends.edges WHERE $1::uuid IN (low_id, high_id)",
        &s.user_id,
    )
    .await;
    let before_memberships = count_of(
        pool,
        "SELECT count(*) FROM groups.memberships WHERE group_id::text = $1",
        groups.get("s").map(String::as_str).unwrap_or_default(),
    )
    .await;

    // ---- [DL1] the op itself -----------------------------------------------------------
    // `begin_delete` UPSERTS one live ticket per user, so the second call must answer the
    // SAME ticket: a client that re-confirms can never invalidate the confirmation its user
    // is looking at. Then the delete, whose receipt names the handle and whose ONE
    // `user.deleted` carries that same handle (D5) — nothing else in the tree executes D5,
    // whose whole justification is a readable ledger after the user row is gone.
    let (begin1_code, begin1) = friends_call(
        ctx,
        front,
        &s.token,
        reqwest::Method::POST,
        "/accounts/delete/begin",
        None,
    )
    .await?;
    let (_, begin2) = friends_call(
        ctx,
        front,
        &s.token,
        reqwest::Method::POST,
        "/accounts/delete/begin",
        None,
    )
    .await?;
    let ticket = begin1
        .get("ticket")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let ticket2 = begin2
        .get("ticket")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let (del_code, del_body) = friends_call(
        ctx,
        front,
        &s.token,
        reqwest::Method::POST,
        "/accounts/delete",
        Some(serde_json::json!({ "ticket": &ticket })),
    )
    .await?;
    // The delete's commit happened before its answer: [DL2] times the refusal from here.
    let deleted_since = Instant::now();
    let receipt_handle = del_body
        .get("handle")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let receipt_deleted_at = del_body
        .get("deleted_at")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let deleted_events: Vec<(String, String)> = sqlx::query_as(
        "SELECT event_id, payload->>'handle' FROM asyncevents.events \
          WHERE topic = 'user.deleted' AND payload->>'user_id' = $1",
    )
    .bind(&s.user_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    let deleted_event_id = deleted_events.first().map(|(id, _)| id.clone()).unwrap_or_default();
    let user_rows = count_of(
        pool,
        "SELECT count(*) FROM accounts.users WHERE id::text = $1",
        &s.user_id,
    )
    .await;
    let family_rows = count_of(
        pool,
        "SELECT count(*) FROM accounts.token_families WHERE user_id::text = $1",
        &s.user_id,
    )
    .await;
    let user_revocations = count_of(
        pool,
        "SELECT count(*) FROM accounts.token_revocations WHERE user_id::text = $1",
        &s.user_id,
    )
    .await;
    p.check(
        &format!(
            "[DL1{tag}] begin twice -> one ticket; delete -> 200 receipt, user + token families gone, a user \
             revocation written, ONE user.deleted carrying the handle"
        ),
        begin1_code == 200
            && !ticket.is_empty()
            && ticket2 == ticket
            && del_code == 200
            && receipt_handle == s.handle
            && user_rows == 0
            && family_rows == 0
            && user_revocations >= 1
            && deleted_events.len() == 1
            && deleted_events.first().map(|(_, h)| h.as_str()) == Some(s.handle.as_str()),
        format!(
            "begin={begin1_code} same_ticket={} delete={del_code} receipt_handle={receipt_handle} \
             handle={} users={user_rows} families={family_rows} user_revocations={user_revocations} \
             events={:?}",
            ticket2 == ticket,
            s.handle,
            deleted_events
        ),
    );

    // ---- [DL2] the client leg ----------------------------------------------------------
    // EXACTLY 401, never `!= 200`: the same verifier answers 503 when its token-state snapshot
    // is stale, and a loose assertion would wave through "accounts-svc fell over" as a proof
    // that the token died with the user. The delete's user revocation reaches the gateway
    // with its next `token_state` pull, so the re-POST is retried until the gateway refuses it
    // before accounts is dispatched, within `REFUSAL_BOUND` of the delete; until then accounts
    // answers it from the receipt (`delete_account` is `#[retry_safe]`), appending nothing.
    let replay = accounts_token_checks::until_refused(deleted_since, || async {
        let (code, _) = friends_call(
            ctx,
            front,
            &s.token,
            reqwest::Method::POST,
            "/accounts/delete",
            Some(serde_json::json!({ "ticket": &ticket })),
        )
        .await?;
        Ok(code)
    })
    .await?;
    p.check(
        &format!(
            "[DL2{tag}] a client re-POST of /accounts/delete with the dead bearer -> exactly 401 within the pull bound"
        ),
        replay.refused,
        format!("{replay} (503 would mean the gateway's token state is stale, not that the token died)"),
    );

    // ---- [DL2e] the internal-edge leg, split-only --------------------------------------
    // RECEIPT IDEMPOTENCY on the internal-edge path, which is NOT the
    // `RetryMode::OnceAfterReconnect` replay: that one lives inside `remote::Stub` and fires
    // on reconnect, and contract-golden already pins the mode. What this proves is the half
    // the receipt table exists for — the same method, identity and ticket arriving a second
    // time at accounts-svc answer the ORIGINAL receipt, byte for byte, and append no second
    // `user.deleted`. The monolith hosts no internal edge, so there is nothing to dial.
    if let Some(addr) = edge {
        let ca = DevCA::load(
            ctx.ca_cert.to_str().context("CA cert path not UTF-8")?,
            ctx.ca_key.to_str().context("CA key path not UTF-8")?,
        )
        .map_err(|e| anyhow::anyhow!("load dev CA: {e}"))?;
        let client = edge::Client::dial(addr, &ca)
            .await
            .map_err(|e| anyhow::anyhow!("dial accounts-svc edge: {e}"))?;
        let body = serde_json::json!({ "ticket": &ticket }).to_string();
        let raw = client
            .call_raw_id("accounts.deleteAccount", Some(&s.user_id), body.as_bytes())
            .await
            .map_err(|e| anyhow::anyhow!("accounts.deleteAccount over the edge: {e}"));
        let answer: Option<serde_json::Value> = raw.as_ref().ok().and_then(|b| serde_json::from_slice(b).ok());
        client.close();
        let status = answer.as_ref().and_then(envelope_status).unwrap_or("").to_string();
        let value = answer
            .as_ref()
            .and_then(|v| v.get("value"))
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        let replay_handle = value
            .get("handle")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let replay_at = value
            .get("deleted_at")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let replay_pid = value
            .get("user_id")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let still_one = count_of(
            pool,
            "SELECT count(*) FROM asyncevents.events WHERE topic = 'user.deleted' AND payload->>'user_id' = $1",
            &s.user_id,
        )
        .await;
        p.check(
            &format!("[DL2e{tag}] the same accounts.deleteAccount over accounts-svc's internal edge -> the ORIGINAL receipt, no second user.deleted"),
            status == "Ok"
                && replay_pid == s.user_id
                && replay_handle == receipt_handle
                && replay_at == receipt_deleted_at
                && still_one == 1,
            format!(
                "status={status} pid={replay_pid} handle={replay_handle} deleted_at={replay_at} \
                 first_deleted_at={receipt_deleted_at} events={still_one} err={:?}",
                raw.as_ref().err().map(|e| e.to_string())
            ),
        );
    }

    // ---- [DL3] the handle reservation (D4) ---------------------------------------------
    // Asserted at the DB, not through a re-registration: minting RETRIES what the unique key
    // rejects (`modules/accounts/src/lib.rs`), so "register with the freed name and observe a
    // different discriminator" passes identically whether or not `accounts.handles` holds
    // anything. Only the direct INSERT executes the branch that used to be wrong, and its
    // SQLSTATE is read off the error rather than "it errored".
    let (name_part, disc_part) = s.handle.rsplit_once('#').unwrap_or((s.handle.as_str(), ""));
    let lower = name_part.to_lowercase();
    let reserved: Option<(bool,)> = sqlx::query_as(
        "SELECT user_id IS NULL FROM accounts.handles \
          WHERE display_name_lower = $1 AND discriminator = $2",
    )
    .bind(&lower)
    .bind(disc_part)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    let remint =
        sqlx::query("INSERT INTO accounts.handles (display_name_lower, discriminator, user_id) VALUES ($1, $2, NULL)")
            .bind(&lower)
            .bind(disc_part)
            .execute(pool)
            .await;
    let sqlstate = remint
        .as_ref()
        .err()
        .and_then(|e| e.as_database_error())
        .and_then(|e| e.code())
        .map(|c| c.to_string())
        .unwrap_or_default();
    let still_held: i64 =
        sqlx::query_scalar("SELECT count(*) FROM accounts.users WHERE lower(display_name) = $1 AND discriminator = $2")
            .bind(&lower)
            .bind(disc_part)
            .fetch_one(pool)
            .await
            .unwrap_or(-1);
    p.check(
        &format!("[DL3{tag}] the deleted handle stays claimed: reservation row with a NULL user, a re-claim raises 23505, no user holds the pair"),
        reserved == Some((true,)) && sqlstate == "23505" && still_held == 0,
        format!("handle={} reserved={reserved:?} sqlstate={sqlstate:?} users_holding={still_held}", s.handle),
    );

    // ---- the nine tombstones, then the sweeps -----------------------------------------
    // The tombstone plants are polled FIRST, before any fire is forced: the sweep reads
    // `purged_users`, so a fire that arrives before the plant does nothing and the next
    // one is a full cadence (300s) away.
    let mut planted: BTreeMap<&str, bool> = BTreeMap::new();
    for schema in [
        "characters",
        "inventory",
        "wallet",
        "notifications",
        "friends",
        "groups",
        "storage",
        "authz",
        "review",
    ] {
        planted.insert(
            schema,
            poll_count(
                pool,
                sqlx::AssertSqlSafe(format!(
                    "SELECT count(*) FROM {schema}.purged_users WHERE user_id::text = $1"
                )),
                &s.user_id,
                1,
            )
            .await,
        );
    }
    // Each sweep gets its OWN poll, and therefore its own full budget: nine sweeps each
    // holding a 5s budget can serialize behind one fire, and a single shared poll would go
    // red on timing rather than on correctness.
    let mut swept: BTreeMap<&str, bool> = BTreeMap::new();
    for schema in [
        "characters",
        "inventory",
        "wallet",
        "notifications",
        "friends",
        "groups",
        "storage",
        "authz",
        "review",
    ] {
        swept.insert(
            schema,
            poll_swept(
                pool,
                sqlx::AssertSqlSafe(format!(
                    "SELECT count(*) FROM {schema}.purged_users \
                      WHERE user_id::text = $1 AND swept_at IS NOT NULL"
                )),
                &s.user_id,
                1,
            )
            .await,
        );
    }
    let fire = first_purge_fire_after(pool, &deleted_event_id)
        .await
        .unwrap_or_default();

    // ---- [DL4] characters ---------------------------------------------------------------
    let after_chars = count_of(
        pool,
        "SELECT count(*) FROM characters.characters WHERE user_id::text = $1",
        &s.user_id,
    )
    .await;
    let survivor_chars = count_of(
        pool,
        "SELECT count(*) FROM characters.characters WHERE user_id::text = $1",
        &t.user_id,
    )
    .await;
    let chars_tomb = cursor_at_or_past(pool, "characters.user-deleted.v1", &deleted_event_id).await;
    let chars_sweep = cursor_at_or_past(pool, "characters.purge-on-scheduler.v1", &fire).await;
    p.check(
        &format!("[DL4{tag}] characters: the subject's 2 characters gone, the survivor's 2 untouched, tombstone + sweep cursors advanced"),
        before_chars == 2
            && planted["characters"]
            && swept["characters"]
            && after_chars == 0
            && survivor_chars == 2
            && chars_tomb == 1
            && chars_sweep == 1,
        format!(
            "before={before_chars} after={after_chars} survivor={survivor_chars} \
             planted={} swept={} tombstone_cursor={chars_tomb} sweep_cursor={chars_sweep}",
            planted["characters"], swept["characters"]
        ),
    );

    // [DL4c] the cascade the sweep's emit exists for: one `character.deleted` per swept row,
    // consumed CROSS-PROCESS by inventory, which writes the tombstone that stops a late
    // `character.created` from resurrecting the holdings.
    let subject_chars = chars.get("s").cloned().unwrap_or_default();
    let mut wiped = 0i64;
    for cid in &subject_chars {
        wiped += if poll_count(
            pool,
            "SELECT count(*) FROM inventory.wiped_characters WHERE character_id::text = $1",
            cid,
            1,
        )
        .await
        {
            1
        } else {
            0
        };
    }
    p.check(
        &format!(
            "[DL4c{tag}] the purge's character.deleted reaches inventory: a wiped_characters row per swept character"
        ),
        subject_chars.len() == 2 && wiped == 2,
        format!("characters={subject_chars:?} wiped={wiped}"),
    );

    // ---- [DL5] inventory -----------------------------------------------------------------
    let after_holdings = count_of(
        pool,
        "SELECT count(*) FROM inventory.holdings WHERE owner_type = 'user' AND owner_id::text = $1",
        &s.user_id,
    )
    .await;
    let survivor_holdings = count_of(
        pool,
        "SELECT count(*) FROM inventory.holdings WHERE owner_type = 'user' AND owner_id::text = $1",
        &t.user_id,
    )
    .await;
    let inv_tomb = cursor_at_or_past(pool, "inventory.user-deleted.v1", &deleted_event_id).await;
    let inv_sweep = cursor_at_or_past(pool, "inventory.purge-on-scheduler.v1", &fire).await;
    p.check(
        &format!("[DL5{tag}] inventory: the subject's 2 user-owned holdings gone, the survivor's 2 untouched, tombstone + sweep cursors advanced"),
        before_holdings == 2
            && planted["inventory"]
            && swept["inventory"]
            && after_holdings == 0
            && survivor_holdings == 2
            && inv_tomb == 1
            && inv_sweep == 1,
        format!(
            "before={before_holdings} after={after_holdings} survivor={survivor_holdings} \
             planted={} swept={} tombstone_cursor={inv_tomb} sweep_cursor={inv_sweep}",
            planted["inventory"], swept["inventory"]
        ),
    );

    // ---- [DL6] wallet (D6) ---------------------------------------------------------------
    // The ledger is the dedup registry and the starter key is `starter:{user_id}`, so the
    // row must SURVIVE with its key claimed, re-owned to the nil sentinel. A bare
    // "count where user_id = subject is 0" would pass if the sweep DELETED the ledger —
    // D6's forbidden outcome — so the assertion is the same key, still exactly one row,
    // under the sentinel.
    let ledger_key = before_ledger_keys.first().cloned().unwrap_or_default();
    let after_balances = count_of(
        pool,
        "SELECT count(*) FROM wallet.balances WHERE user_id::text = $1",
        &s.user_id,
    )
    .await;
    let after_ledger = count_of(
        pool,
        "SELECT count(*) FROM wallet.ledger WHERE user_id::text = $1",
        &s.user_id,
    )
    .await;
    let key_rows: i64 = sqlx::query_scalar("SELECT count(*) FROM wallet.ledger WHERE idempotency_key = $1")
        .bind(&ledger_key)
        .fetch_one(pool)
        .await
        .unwrap_or(-1);
    let key_owner: Option<String> =
        sqlx::query_scalar("SELECT user_id::text FROM wallet.ledger WHERE idempotency_key = $1")
            .bind(&ledger_key)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
    let survivor_balances = count_of(
        pool,
        "SELECT count(*) FROM wallet.balances WHERE user_id::text = $1",
        &t.user_id,
    )
    .await;
    let survivor_ledger = count_of(
        pool,
        "SELECT count(*) FROM wallet.ledger WHERE user_id::text = $1",
        &t.user_id,
    )
    .await;
    let wallet_tomb = cursor_at_or_past(pool, "wallet.user-deleted.v1", &deleted_event_id).await;
    let wallet_sweep = cursor_at_or_past(pool, "wallet.purge-on-scheduler.v1", &fire).await;
    p.check(
        &format!("[DL6{tag}] wallet: balances gone, the ledger row KEPT under the nil sentinel with its idempotency_key intact, the survivor's money untouched, both cursors advanced"),
        wallet_seeded
            && before_balances == 1
            && before_ledger_keys.len() == 1
            && ledger_key.starts_with("starter:")
            && planted["wallet"]
            && swept["wallet"]
            && after_balances == 0
            && after_ledger == 0
            && key_rows == 1
            && key_owner.as_deref() == Some(sentinel)
            && survivor_balances == 1
            && survivor_ledger == 1
            && wallet_tomb == 1
            && wallet_sweep == 1,
        format!(
            "seeded={wallet_seeded} before_balances={before_balances} before_keys={before_ledger_keys:?} \
             after_balances={after_balances} after_ledger={after_ledger} key_rows={key_rows} \
             key_owner={key_owner:?} survivor=({survivor_balances},{survivor_ledger}) \
             tombstone_cursor={wallet_tomb} sweep_cursor={wallet_sweep}"
        ),
    );

    // ---- [DL7] notifications ---------------------------------------------------------------
    let after_inbox = count_of(
        pool,
        "SELECT count(*) FROM notifications.messages WHERE user_id::text = $1",
        &s.user_id,
    )
    .await;
    let survivor_inbox = count_of(
        pool,
        sqlx::AssertSqlSafe(format!(
            "SELECT count(*) FROM notifications.messages WHERE user_id::text = $1 AND kind = '{inbox_kind}'"
        )),
        &t.user_id,
    )
    .await;
    let notif_tomb = cursor_at_or_past(pool, "notifications.user-deleted.v1", &deleted_event_id).await;
    let notif_sweep = cursor_at_or_past(pool, "notifications.purge-on-scheduler.v1", &fire).await;
    p.check(
        &format!("[DL7{tag}] notifications: the subject's whole inbox gone (3 seeded), the survivor's 3 untouched, tombstone + sweep cursors advanced"),
        before_inbox == 3
            && planted["notifications"]
            && swept["notifications"]
            && after_inbox == 0
            && survivor_inbox == 3
            && notif_tomb == 1
            && notif_sweep == 1,
        format!(
            "before={before_inbox} after={after_inbox} survivor={survivor_inbox} \
             planted={} swept={} tombstone_cursor={notif_tomb} sweep_cursor={notif_sweep}",
            planted["notifications"], swept["notifications"]
        ),
    );

    // ---- [DL8] friends ---------------------------------------------------------------------
    let after_edges = count_of(
        pool,
        "SELECT count(*) FROM friends.edges WHERE $1::uuid IN (low_id, high_id)",
        &s.user_id,
    )
    .await;
    let survivor_edge = edges.get("t").map(String::as_str).unwrap_or_default();
    let survivor_edge_state = edge_state(pool, survivor_edge).await;
    // The terminal event is the sweep's contract with the rest of the log, and its
    // `actor_handle` is the handle carried on `user.deleted` (D5) — the only path by which
    // a purge-emitted event can still name the user whose row is gone.
    let removed: Option<(String, String)> = sqlx::query_as(
        "SELECT payload->>'reason', payload->>'actor_handle' FROM asyncevents.events \
          WHERE topic = 'friend.removed' AND payload->>'edge_id' = $1",
    )
    .bind(edges.get("s").map(String::as_str).unwrap_or_default())
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    let friends_tomb = cursor_at_or_past(pool, "friends.user-deleted.v1", &deleted_event_id).await;
    let friends_sweep = cursor_at_or_past(pool, "friends.purge-on-scheduler.v1", &fire).await;
    p.check(
        &format!("[DL8{tag}] friends: the subject's edge gone with a friend.removed{{account-deleted}} naming its handle, the survivor's edge still accepted, both cursors advanced"),
        before_edges == 1
            && planted["friends"]
            && swept["friends"]
            && after_edges == 0
            && survivor_edge_state.as_deref() == Some("accepted")
            && removed.as_ref().map(|(r, _)| r.as_str()) == Some("account-deleted")
            && removed.as_ref().map(|(_, h)| h.as_str()) == Some(s.handle.as_str())
            && friends_tomb == 1
            && friends_sweep == 1,
        format!(
            "before={before_edges} after={after_edges} survivor_edge={survivor_edge_state:?} \
             removed={removed:?} handle={} planted={} swept={} tombstone_cursor={friends_tomb} sweep_cursor={friends_sweep}",
            s.handle, planted["friends"], swept["friends"]
        ),
    );

    // ---- [DL9] groups (D7) ------------------------------------------------------------------
    // The sole admin's deletion DISSOLVES the group: the group row and every remaining
    // membership go, the subject's own row ends with `account-deleted` authored by itself and
    // every collateral row with `group-dissolved` authored by NOBODY — the empty `actor_id`
    // is the vocabulary difference D7 costs the audit ledger, so it is asserted, not implied.
    let subject_group = groups.get("s").map(String::as_str).unwrap_or_default();
    let survivor_group = groups.get("t").map(String::as_str).unwrap_or_default();
    let after_group_rows = count_of(
        pool,
        "SELECT count(*) FROM groups.groups WHERE id::text = $1",
        subject_group,
    )
    .await;
    let after_memberships = count_of(
        pool,
        "SELECT count(*) FROM groups.memberships WHERE group_id::text = $1",
        subject_group,
    )
    .await;
    let survivor_group_rows = count_of(
        pool,
        "SELECT count(*) FROM groups.groups WHERE id::text = $1",
        survivor_group,
    )
    .await;
    let survivor_memberships = count_of(
        pool,
        "SELECT count(*) FROM groups.memberships WHERE group_id::text = $1",
        survivor_group,
    )
    .await;
    let left_subject: Option<(String, String)> = sqlx::query_as(
        "SELECT payload->>'reason', payload->>'actor_id' FROM asyncevents.events \
          WHERE topic = 'group.member_left' AND payload->>'group_id' = $1 AND payload->>'user_id' = $2",
    )
    .bind(subject_group)
    .bind(&s.user_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    let left_collateral: Option<(String, String)> = sqlx::query_as(
        "SELECT payload->>'reason', payload->>'actor_id' FROM asyncevents.events \
          WHERE topic = 'group.member_left' AND payload->>'group_id' = $1 AND payload->>'user_id' = $2",
    )
    .bind(subject_group)
    .bind(&m.user_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    let groups_tomb = cursor_at_or_past(pool, "groups.user-deleted.v1", &deleted_event_id).await;
    let groups_sweep = cursor_at_or_past(pool, "groups.purge-on-scheduler.v1", &fire).await;
    p.check(
        &format!("[DL9{tag}] groups: the sole admin's group dissolved with every membership, account-deleted for the subject and group-dissolved/no-actor for the collateral member, the survivor's group intact, both cursors advanced"),
        before_memberships == 2
            && planted["groups"]
            && swept["groups"]
            && after_group_rows == 0
            && after_memberships == 0
            && survivor_group_rows == 1
            && survivor_memberships == 2
            && left_subject == Some(("account-deleted".to_string(), s.user_id.clone()))
            && left_collateral == Some(("group-dissolved".to_string(), String::new()))
            && groups_tomb == 1
            && groups_sweep == 1,
        format!(
            "before_memberships={before_memberships} group_rows={after_group_rows} \
             memberships={after_memberships} survivor=({survivor_group_rows},{survivor_memberships}) \
             subject_left={left_subject:?} collateral_left={left_collateral:?} \
             planted={} swept={} tombstone_cursor={groups_tomb} sweep_cursor={groups_sweep}",
            planted["groups"], swept["groups"]
        ),
    );

    storage_checks::check_purge(
        pool,
        p,
        (&s, &t),
        storage_before,
        (planted["storage"], swept["storage"]),
        (&deleted_event_id, &fire),
        tag,
    )
    .await?;

    // ---- [DL15] authz: SQL-seeded, so the same in both topologies ----------------------------
    authz_checks::check_purge(
        pool,
        p,
        (&s, &t),
        &authz_kind,
        (planted["authz"], swept["authz"]),
        (&deleted_event_id, &fire),
        tag,
    )
    .await?;

    // ---- [DL16] review: SQL-seeded, so the same in both topologies ---------------------------
    review_checks::check_purge(
        pool,
        p,
        (&s, &t),
        &review_repository,
        (planted["review"], swept["review"]),
        (&deleted_event_id, &fire),
        tag,
    )
    .await?;

    // ---- [DL10] audit, the ledger consumer ---------------------------------------------------
    let audit_row = poll_count(
        pool,
        "SELECT count(*) FROM audit.log WHERE topic = 'user.deleted' AND payload->>'user_id' = $1",
        &s.user_id,
        1,
    )
    .await;
    let audit_cursor = cursor_at_or_past(pool, "audit.user-deleted.v1", &deleted_event_id).await;
    p.check(
        &format!("[DL10{tag}] audit: one user.deleted row in the ledger and its own cursor advanced"),
        audit_row && audit_cursor == 1,
        format!("row={audit_row} cursor={audit_cursor} user={}", s.user_id),
    );

    // ---- [DL11] the tombstone write guard -----------------------------------------------------
    // A really-deleted user is 401 at the gateway and never reaches the guard (F4 writes a
    // user revocation in the producing transaction, refused from the gateway's next pull; [DL2]
    // waits for it), so the guard is reached the only way it can
    // be: a `user.deleted` appended straight onto the plane through `asyncevents.append_event`
    // for a user still LIVE in accounts (the `[ML1]` producer shape). That synthetic event
    // fires all nine sweeps against a live user, so `w` is dedicated, consumed once, and never
    // used again. The assertion is that NOTHING was written — a guard that answers 409 after
    // inserting is exactly the failure this check exists for.
    let w = friends_user(ctx, front, &format!("dl-w-{nonce}@test.local"), &format!("DlW{nonce}")).await?;
    sqlx::query("SELECT asyncevents.append_event($1, $2, $3::jsonb)")
        .bind("user.deleted")
        .bind(1i32)
        .bind(serde_json::json!({ "user_id": w.user_id, "handle": w.handle }).to_string())
        .execute(pool)
        .await
        .context("append the synthetic user.deleted")?;
    storage_checks::check_guard(ctx, pool, p, front, &w, tag).await?;
    let guard_planted = poll_count(
        pool,
        "SELECT count(*) FROM characters.purged_users WHERE user_id::text = $1",
        &w.user_id,
        1,
    )
    .await;
    let guard_code = create_character_status(ctx, front, &w.token, &format!("dlguard{nonce}")).await;
    let guard_rows = count_of(
        pool,
        "SELECT count(*) FROM characters.characters WHERE user_id::text = $1",
        &w.user_id,
    )
    .await;
    p.check(
        &format!("[DL11{tag}] a tombstoned but still-authenticated user's characters.create -> 409 AND no row written"),
        guard_planted && guard_code == 409 && guard_rows == 0,
        format!(
            "planted={guard_planted} code={guard_code} rows={guard_rows} user={}",
            w.user_id
        ),
    );

    Ok(())
}

/// Undoes [`seed_wallet_starter_config`], restoring wallet's COMPILED default (the grant is
/// off unless configured), so the knobs do not stay in the shared local Postgres until the next
/// fleet boot wipes it (`processctl::wipe_database`).
/// Best-effort and never fatal: this runs on the failure path too, where a missing `config`
/// schema is a possible reason the run failed in the first place.
async fn clear_wallet_starter_config(pool: &PgPool) {
    if let Err(e) = sqlx::query(
        "DELETE FROM config.settings WHERE namespace='wallet' \
           AND key IN ('starter_currency','starter_amount')",
    )
    .execute(pool)
    .await
    {
        println!("[splitproof] WARN: could not clear the wallet starter knobs: {e}");
    }
}

/// The `[PH*]` push-hub proof — the one part of this feature that crosses a process
/// boundary, and therefore the only place its wiring is executed at all.
///
/// Everything else about the hub is pinned by unit tests inside one process: the model
/// and the codec (`core/push`), the backplane queue and its fan-out (`core/remote`), the
/// handshake, the caps, the groups and the teardown (`modules/gateway`). What NO unit
/// test can reach is the composition: `notifications-svc` holding a `remote::PushSender`
/// aimed at `GATEWAY_EDGE_ADDR`, `gateway-svc` serving an internal edge at all, and the
/// batch encoded in one process being decoded in another. `[PH3]` is that proof; a
/// mistake in any one of those three is invisible everywhere else and shows up here as a
/// frame that never arrives.
///
/// `edge` is the front's internal-edge address when there IS one (the split). On the
/// monolith it is `None`: the producer and the sockets share a process, `LocalSink`
/// answers directly, and no backplane exists to prove. The parity pair therefore proves
/// the HUB is topology-independent, NOT that the fan-out works — which is why it is a
/// pair and not a re-run of the whole set.
async fn push_assertions(
    ctx: &Ctx,
    pool: &PgPool,
    p: &mut Proof,
    base: &str,
    admin: &reqwest::Client,
    edge: Option<std::net::SocketAddr>,
    tag: &str,
) -> Result<()> {
    let split = edge.is_some();
    // The upgrade is a plain-HTTP request on the same port; only the scheme differs.
    let ws = format!("ws://{}", base.trim_start_matches("http://"));
    let suffix = format!("{}{tag}", std::process::id());
    let ca_cert = ctx.ca_cert.to_str().context("CA cert path not UTF-8")?.to_string();
    let ca_key = ctx.ca_key.to_str().context("CA key path not UTF-8")?.to_string();
    let deliver = |producer: u64, seq: u64, batch: Vec<push::Envelope>| {
        let (cert, key) = (ca_cert.clone(), ca_key.clone());
        async move {
            let addr = edge.context("the backplane injector needs an internal edge")?;
            // A stuck front handler (e.g. its per-producer gate) must fail the proof, not hang it.
            tokio::time::timeout(
                Duration::from_secs(10),
                pushws::deliver_batch(addr, &cert, &key, producer, seq, &batch),
            )
            .await
            .map_err(|_| anyhow::anyhow!("push.deliver seq {seq}: no reply within 10s"))?
        }
    };

    // Every nudge assertion is driven by a GUEST, for the reason `[NT1]` gives: a guest
    // receives no starter grant, so its inbox is empty BY CONSTRUCTION and the only
    // `notifications.new` frame it can ever see is the one this proof causes. A
    // registered user would be racing its own starter-grant nudge, and `[PH3]` would
    // pass for the wrong reason.
    let (ph1_code, ph1_guest) = create_guest(ctx, base).await?;
    let mut ph1 = PushClient::connect(&ws, &ph1_guest.token, "dev-key-client").await;
    let ph1_ack = match ph1.as_mut() {
        Ok(client) => client.next_frame(Duration::from_secs(10)).await.ok().flatten(),
        Err(_) => None,
    };
    p.check(
        &format!("[PH1{tag}] GET /push with bearer + api key -> upgrade + ack carrying a connection id"),
        ph1_code == 201 && matches!(&ph1_ack, Some(Frame::Ack { connection_id }) if *connection_id > 0),
        format!(
            "guest={ph1_code} upgrade={} first_frame={ph1_ack:?}",
            ph1.as_ref().map(|_| "ok").unwrap_or("failed")
        ),
    );

    if split {
        // [PH2] the credential refusal, which is NOT an HTTP status: a browser never sees
        // one on a WebSocket dial, so the front upgrades first and then closes with a
        // typed frame. The ack is the ONLY evidence a connection was registered, so a
        // close arriving as the FIRST frame is what "nothing registered" looks like from
        // the outside; `retryable: false` is the half a client acts on — a bad token that
        // reported itself retryable would make every rejected client reconnect forever.
        let mut ph2 = PushClient::connect(&ws, &format!("bogus-{suffix}"), "dev-key-client").await;
        let ph2_first = match ph2.as_mut() {
            Ok(client) => client.next_frame(Duration::from_secs(10)).await.ok().flatten(),
            Err(_) => None,
        };
        let ph2_ended = match ph2.as_mut() {
            Ok(client) => matches!(client.next_frame(Duration::from_secs(10)).await, Ok(None)),
            Err(_) => false,
        };
        p.check(
            &format!("[PH2{tag}] a bad bearer -> typed close (unauthorized, not retryable), no ack"),
            matches!(
                &ph2_first,
                Some(Frame::Close { code, retryable }) if code == "unauthorized" && !*retryable
            ) && ph2_ended,
            format!("first_frame={ph2_first:?} socket_ended={ph2_ended}"),
        );
    }

    // [PH3] THE cross-process proof. An operator grant is applied by wallet-svc, which
    // appends `wallet.changed` to the shared log in its own transaction; notifications-svc
    // — a third process — pulls it, writes the inbox row in the delivery transaction and
    // nudges `ctx.push()`, which in this process is the BACKPLANE sender; the batch
    // crosses the internal edge to gateway-svc, which owns the socket. Nothing here is
    // reachable from a unit test: a wrong `GATEWAY_EDGE_ADDR`, a front that serves no
    // inbound edge, or a batch codec that disagrees across the wire all look identical
    // from inside one process and all fail this assertion.
    //
    // The client connects BEFORE the grant on purpose: push is best-effort with no
    // redelivery, so a frame produced while nobody is listening is gone.
    let (ph3_code, ph3_guest) = create_guest(ctx, base).await?;
    let mut ph3 = PushClient::connect(&ws, &ph3_guest.token, "dev-key-client").await;
    let ph3_ack = match ph3.as_mut() {
        Ok(client) => matches!(
            client.next_frame(Duration::from_secs(10)).await,
            Ok(Some(Frame::Ack { .. }))
        ),
        Err(_) => false,
    };
    let (ph3_csrf, ph3_idem, _) = wallet_form(admin, base).await?;
    let ph3_grant = admin
        .post(format!("{base}/admin/wallet"))
        .form(&[
            ("_csrf", ph3_csrf.as_str()),
            ("_idem_grant", ph3_idem.as_str()),
            ("_action", "grant"),
            ("user_id", ph3_guest.user_id.as_str()),
            ("currency", "gold"),
            ("amount", "55"),
            ("reason", "splitproof push nudge"),
        ])
        .send()
        .await?;
    let ph3_grant_code = ph3_grant.status().as_u16();
    let ph3_frame = match ph3.as_mut() {
        Ok(client) => {
            client
                .await_topic(notificationsapi::PUSH_NEW_TOPIC, Duration::from_secs(30))
                .await
        }
        Err(_) => None,
    };
    // The nudge carries NO row id (constraint 8: it is sent inside the delivery
    // transaction, so an id would name a row a rollback plus redelivery never commits).
    // Asserting the absence here is what keeps a future "helpful" id from being added
    // without the post-commit hook that would make it true.
    let ph3_id_free = match &ph3_frame {
        Some(Frame::Message { payload, .. }) => serde_json::from_slice::<serde_json::Value>(payload)
            .map(|v| v.is_object() && v.get("id").is_none())
            .unwrap_or(false),
        _ => false,
    };
    let ph3_row = poll_count(
        pool,
        "SELECT count(*) FROM notifications.messages \
          WHERE user_id::text = $1 AND kind = 'wallet.credit'",
        &ph3_guest.user_id,
        1,
    )
    .await;
    let ph3_hub = match &ph3_frame {
        Some(Frame::Message { hub, .. }) => Some(hub.clone()),
        _ => None,
    };
    p.check(
        &format!(
            "[PH3{tag}] durable wallet.changed -> notifications-svc inbox row -> id-free \
             `{}` frame labelled hub `notifications` at a client on the front",
            notificationsapi::PUSH_NEW_TOPIC
        ),
        ph3_code == 201
            && ph3_ack
            && ph3_grant_code == 303
            && ph3_frame.is_some()
            && ph3_hub.as_deref() == Some("notifications")
            && ph3_id_free
            && ph3_row,
        format!(
            "guest={ph3_code} ack={ph3_ack} grant={ph3_grant_code} frame={} hub={ph3_hub:?} \
             id_free={ph3_id_free} inbox_row={ph3_row} pid={}",
            ph3_frame.is_some(),
            ph3_guest.user_id
        ),
    );

    push_invoke_assertions(ctx, pool, p, base, admin, &ws, &suffix, tag).await?;

    let mut ph5_watcher: Option<PushClient> = None;
    if split {
        // [PH4] groups. NOTHING in the fleet produces a group-addressed message — a group
        // is a client-built audience, so the resolution path would ship with nothing
        // executing it — and the batch is therefore injected straight into the front's
        // inbound `push.deliver` face over the internal mTLS edge, which is exactly what
        // `core/remote`'s sender does. Only the producer is the harness; the codec, the
        // wire method and the handler are production.
        //
        // The non-member's negative is proven BY CONSTRUCTION, not by absence: after it
        // fails to see the group message, the SAME socket is addressed with `Target::All`
        // and must receive that one. A dead or unread socket would fail the second half,
        // so silence on the first half can only mean it was not addressed.
        let group = format!("splitproof-{suffix}");
        let group_topic = format!("splitproof.group.{suffix}");
        let all_topic = format!("splitproof.all.{suffix}");
        let (_, ga) = create_guest(ctx, base).await?;
        let (_, gb) = create_guest(ctx, base).await?;
        let (_, gc) = create_guest(ctx, base).await?;
        let mut a = PushClient::connect(&ws, &ga.token, "dev-key-client").await?;
        let mut b = PushClient::connect(&ws, &gb.token, "dev-key-client").await?;
        let mut c = PushClient::connect(&ws, &gc.token, "dev-key-client").await?;
        let acks = matches!(a.next_frame(Duration::from_secs(10)).await, Ok(Some(Frame::Ack { .. })))
            && matches!(b.next_frame(Duration::from_secs(10)).await, Ok(Some(Frame::Ack { .. })))
            && matches!(c.next_frame(Duration::from_secs(10)).await, Ok(Some(Frame::Ack { .. })));
        a.join(&group).await?;
        b.join(&group).await?;
        // A join is silent by design (there is no join ack), so the batch is RE-SENT until
        // both members have seen one rather than slept-then-checked: nothing orders the
        // verb against a delivery that started in another process.
        // The front drops a batch whose seq is not above its producer's last one, so
        // every injection takes the next seq.
        let ph4_producer: u64 = rand::random();
        let mut ph4_seq = 0u64;
        let mut got_a = false;
        let mut got_b = false;
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline && !(got_a && got_b) {
            ph4_seq += 1;
            deliver(
                ph4_producer,
                ph4_seq,
                vec![push::Envelope::new(
                    push::Target::Group(group.clone()),
                    push::Message::new(group_topic.clone(), b"grouped".to_vec()),
                )],
            )
            .await?;
            if !got_a {
                got_a = a.await_topic(&group_topic, Duration::from_millis(750)).await.is_some();
            }
            if !got_b {
                got_b = b.await_topic(&group_topic, Duration::from_millis(750)).await.is_some();
            }
        }
        let c_group = c.await_topic(&group_topic, Duration::from_secs(3)).await;
        ph4_seq += 1;
        deliver(
            ph4_producer,
            ph4_seq,
            vec![push::Envelope::new(
                push::Target::All,
                push::Message::new(all_topic.clone(), b"broadcast".to_vec()),
            )],
        )
        .await?;
        let c_all = c.await_topic(&all_topic, Duration::from_secs(15)).await;
        p.check(
            &format!(
                "[PH4{tag}] two joiners receive a Target::Group batch; a non-member does not, \
                 yet takes the next Target::All on the same socket"
            ),
            acks && got_a && got_b && c_group.is_none() && c_all.is_some(),
            format!(
                "acks={acks} member_a={got_a} member_b={got_b} nonmember_group={} \
                 nonmember_all={}",
                c_group.is_some(),
                c_all.is_some()
            ),
        );
        a.disconnect().await;
        b.disconnect().await;
        c.disconnect().await;

        // [PH15] gateway-svc drops a backplane batch whose seq is not above its producer's
        // high-water mark. Each injection returns only after the front's handler ran, and
        // all three share the one `ordertest` lane, so had seq 3 been enqueued it would
        // precede the sentinel: the first of the two seen settles it with no timer.
        let (ph15_code, ph15_guest) = create_guest(ctx, base).await?;
        let mut ph15 = PushClient::connect(&ws, &ph15_guest.token, "dev-key-client").await?;
        let ph15_ack = matches!(
            ph15.next_frame(Duration::from_secs(10)).await,
            Ok(Some(Frame::Ack { .. }))
        );
        let ph15_producer: u64 = rand::random();
        let ph15_to = |topic: &str| {
            vec![push::Envelope::new(
                push::Target::User(ph15_guest.user_id.clone()),
                push::Message::new(topic, b"{}".to_vec()),
            )]
        };
        let ph15_new = deliver(ph15_producer, 5, ph15_to("ordertest.new")).await;
        let ph15_old = deliver(ph15_producer, 3, ph15_to("ordertest.old")).await;
        let ph15_sentinel = deliver(ph15_producer, 6, ph15_to("ordertest.sentinel")).await;
        let ph15_first_new = ph15.await_topic("ordertest.new", Duration::from_secs(10)).await;
        let ph15_next = ph15
            .await_frame(Duration::from_secs(10), |f| {
                matches!(f.topic(), Some("ordertest.old" | "ordertest.sentinel"))
            })
            .await;
        p.check(
            &format!(
                "[PH15{tag}] backplane batches seq 5, 3, 6 from one producer -> gateway-svc \
                 delivers 5, drops the late 3, delivers 6"
            ),
            ph15_code == 201
                && ph15_ack
                && ph15_new.is_ok()
                && ph15_old.is_ok()
                && ph15_sentinel.is_ok()
                && matches!(&ph15_first_new, Some(Frame::Message { hub, .. }) if hub == "ordertest")
                && ph15_next.as_ref().and_then(Frame::topic) == Some("ordertest.sentinel"),
            format!(
                "guest={ph15_code} ack={ph15_ack} deliver_new={ph15_new:?} \
                 deliver_old={ph15_old:?} deliver_sentinel={ph15_sentinel:?} \
                 new={ph15_first_new:?} next={ph15_next:?}"
            ),
        );
        ph15.disconnect().await;

        // [PH5] presence, which the Proof fleet turns on with `PUSH_PRESENCE=1`
        // (default-off in `gateway::PushLimits` and left off for the Development fleet —
        // see tools/processctl/src/fleet.rs). The watcher must observe BOTH edges: an
        // arrival it did not cause, and the departure of that same connection. A proof of
        // only the first half would pass while `Slot::drop`'s announcement — the one that
        // runs on an aborted or panicked task — never fired at all.
        let (_, gw) = create_guest(ctx, base).await?;
        let (_, gv) = create_guest(ctx, base).await?;
        let mut watcher = PushClient::connect(&ws, &gw.token, "dev-key-client").await?;
        let watcher_ack = matches!(
            watcher.next_frame(Duration::from_secs(10)).await,
            Ok(Some(Frame::Ack { .. }))
        );
        let mut visitor = PushClient::connect(&ws, &gv.token, "dev-key-client").await?;
        let visitor_ack = matches!(
            visitor.next_frame(Duration::from_secs(10)).await,
            Ok(Some(Frame::Ack { .. }))
        );
        let online = watcher.await_presence(&gv.user_id, true, Duration::from_secs(15)).await;
        visitor.disconnect().await;
        let offline = watcher
            .await_presence(&gv.user_id, false, Duration::from_secs(15))
            .await;
        p.check(
            &format!("[PH5{tag}] PUSH_PRESENCE=1: a second client's arrival AND its departure reach the first"),
            watcher_ack && visitor_ack && online && offline,
            format!(
                "watcher_ack={watcher_ack} visitor_ack={visitor_ack} online={online} \
                 offline={offline} visitor={}",
                gv.user_id
            ),
        );
        ph5_watcher = Some(watcher);
    }

    if split {
        // [PH6] best-effort, proven with NOTHING connected: every socket this proof opened
        // is closed first and the grant names a user nobody ever authenticated as, so
        // the nudge reaches zero connections on the only front there is.
        //
        // The domain outcome must be untouched — and the subscription must still be
        // `active` with no consecutive failures, which is the half that matters: the nudge
        // runs INSIDE the durable delivery transaction, and a handler that returned `Err`
        // over a best-effort concern would back off and pause the subscription for EVERY
        // user until an operator ran `eventctl` (constraint 12).
        if let Ok(client) = ph1 {
            client.disconnect().await;
        }
        if let Ok(client) = ph3 {
            client.disconnect().await;
        }
        if let Some(client) = ph5_watcher {
            client.disconnect().await;
        }
        let ph6_user = grant_target(ctx, base).await?;
        let (ph6_csrf, ph6_idem, _) = wallet_form(admin, base).await?;
        let ph6_grant = admin
            .post(format!("{base}/admin/wallet"))
            .form(&[
                ("_csrf", ph6_csrf.as_str()),
                ("_idem_grant", ph6_idem.as_str()),
                ("_action", "grant"),
                ("user_id", ph6_user.as_str()),
                ("currency", "gold"),
                ("amount", "13"),
                ("reason", "splitproof push best-effort"),
            ])
            .send()
            .await?;
        let ph6_grant_code = ph6_grant.status().as_u16();
        let ph6_row = poll_count(
            pool,
            "SELECT count(*) FROM notifications.messages \
              WHERE user_id::text = $1 AND kind = 'wallet.credit'",
            &ph6_user,
            1,
        )
        .await;
        let ph6_sub: Option<(String, i32)> = sqlx::query_as(
            "SELECT state, consecutive_failures FROM asyncevents.subscriptions \
              WHERE subscription_id = 'notifications.wallet-changed.v1'",
        )
        .fetch_optional(pool)
        .await
        .unwrap_or(None);
        let ph6_healthy = matches!(&ph6_sub, Some((state, failures)) if state == "active" && *failures == 0);
        p.check(
            &format!(
                "[PH6{tag}] with nobody connected the grant still commits, the inbox row lands \
                 and the subscription stays active"
            ),
            ph6_grant_code == 303 && ph6_row && ph6_healthy,
            format!("grant={ph6_grant_code} inbox_row={ph6_row} subscription={ph6_sub:?} pid={ph6_user}"),
        );
    } else {
        if let Ok(client) = ph1 {
            client.disconnect().await;
        }
        if let Ok(client) = ph3 {
            client.disconnect().await;
        }
    }

    Ok(())
}

/// `[PH7]`-`[PH13]`: user ops invoked over `/push`. The invoke runs `handle_user`, so in
/// the split every op below is dispatched Remote from gateway-svc to its owning svc over
/// the internal edge, and in the monolith Local — the same frames either way.
///
/// At most five frames per socket stay inside the per-connection inbound bucket (burst 20);
/// a frame over it is dropped silently and would read as a missing result, not a denial.
#[allow(clippy::too_many_arguments)]
async fn push_invoke_assertions(
    ctx: &Ctx,
    pool: &PgPool,
    p: &mut Proof,
    base: &str,
    admin: &reqwest::Client,
    ws: &str,
    suffix: &str,
    tag: &str,
) -> Result<()> {
    let budget = Duration::from_secs(15);
    let status = |r: &Result<serde_json::Value>| -> Option<String> {
        r.as_ref()
            .ok()
            .and_then(|v| v.get("status").and_then(|s| s.as_str()).map(str::to_string))
    };
    let err = |r: &Result<serde_json::Value>| -> Option<String> {
        r.as_ref()
            .ok()
            .and_then(|v| v.get("err").and_then(|s| s.as_str()).map(str::to_string))
    };

    // [PH7] a REGISTERED user writes then reads back its own object. The read's
    // `owner_id` and the `storage.objects` row are both checked against the id `register`
    // returned, so the invoke ran as the session's user, not as some other identity.
    let (ph7_user, ph7_token) =
        register_capture(ctx, base, &format!("push-invoke-{suffix}@test.local"), "PushInvoke").await?;
    let mut ph7 = PushClient::connect(ws, &ph7_token, "dev-key-client").await?;
    let ph7_ack = matches!(
        ph7.next_frame(Duration::from_secs(10)).await,
        Ok(Some(Frame::Ack { .. }))
    );
    let ph7_key = format!("push-{suffix}");
    let ph7_doc = serde_json::json!({ "proof": suffix, "n": 7 });
    let ph7_put = ph7
        .invoke(
            1,
            "storage.put",
            serde_json::json!({
                "collection": "splitproof",
                "key": ph7_key,
                "value": ph7_doc.to_string(),
                "expected_version": 0,
                "acl": "",
            }),
            budget,
        )
        .await;
    let ph7_get = ph7
        .invoke(
            2,
            "storage.get",
            serde_json::json!({ "collection": "splitproof", "key": ph7_key, "owner_id": "" }),
            budget,
        )
        .await;
    let ph7_version = ph7_put
        .as_ref()
        .ok()
        .and_then(|v| v.pointer("/value/version").and_then(|n| n.as_i64()));
    let ph7_read = ph7_get
        .as_ref()
        .ok()
        .and_then(|v| v.pointer("/value/value").and_then(|t| t.as_str()))
        .and_then(|t| serde_json::from_str::<serde_json::Value>(t).ok());
    let ph7_owner = ph7_get.as_ref().ok().and_then(|v| {
        v.pointer("/value/owner_id")
            .and_then(|o| o.as_str())
            .map(str::to_string)
    });
    let ph7_rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM storage.objects \
          WHERE owner_id::text = $1 AND collection = 'splitproof' AND key = $2",
    )
    .bind(&ph7_user)
    .bind(&ph7_key)
    .fetch_one(pool)
    .await
    .unwrap_or(-1);
    p.check(
        &format!(
            "[PH7{tag}] registered user invokes storage.put then storage.get over /push -> \
             value read back, owned by the registered user id"
        ),
        ph7_ack
            && status(&ph7_put).as_deref() == Some("Ok")
            && ph7_version == Some(1)
            && status(&ph7_get).as_deref() == Some("Ok")
            && ph7_read.as_ref() == Some(&ph7_doc)
            && ph7_owner.as_deref() == Some(ph7_user.as_str())
            && ph7_rows == 1,
        format!(
            "ack={ph7_ack} user={ph7_user} owner={ph7_owner:?} rows={ph7_rows} \
             put={ph7_put:?} get={ph7_get:?}"
        ),
    );

    // [PH8] the api-key POLICY is applied per invoke: `match.report` is a real op the
    // front routes, absent from `dev-client`'s policy — the key denial's Forbidden, not
    // NotFound and not a domain Forbidden.
    let ph8 = ph7
        .invoke(
            3,
            "match.report",
            serde_json::json!({ "report_id": format!("push-{suffix}"), "winner": "a", "loser": "b" }),
            budget,
        )
        .await;
    p.check(
        &format!("[PH8{tag}] dev-key-client invokes match.report over /push -> Forbidden (key policy)"),
        status(&ph8).as_deref() == Some("Forbidden")
            && err(&ph8).as_deref() == Some("api key policy forbids this operation"),
        format!("response={ph8:?}"),
    );

    // [PH9] the allow-list is the user plane's: a wire-only method is the front's own
    // `unknown operation` NotFound even though the owning svc's internal edge serves it —
    // the message tells it apart from a misrouted edge UnknownMethod, also NotFound.
    let ph9 = ph7
        .invoke(
            4,
            "characters.ownerOf",
            serde_json::json!({ "character_id": "00000000-0000-0000-0000-000000000000" }),
            budget,
        )
        .await;
    p.check(
        &format!("[PH9{tag}] wire-only characters.ownerOf over /push -> NotFound (unknown operation)"),
        status(&ph9).as_deref() == Some("NotFound") && err(&ph9).as_deref() == Some("unknown operation"),
        format!("response={ph9:?}"),
    );
    ph7.disconnect().await;

    // [PH11] one socket carries a hub-labelled nudge AND an invoke result. A guest again
    // ([PH3]'s reason: its inbox is empty, so the only `notifications.new` it can see is the
    // one caused here). The invoke is sent once the inbox row is committed; whichever of
    // nudge and result arrives first, each must still be found by its own id/topic. That
    // `invoke` buffers an earlier frame is proven deterministically in `pushws_tests.rs`.
    let (ph11_code, ph11_guest) = create_guest(ctx, base).await?;
    let mut ph11 = PushClient::connect(ws, &ph11_guest.token, "dev-key-client").await?;
    let ph11_ack = matches!(
        ph11.next_frame(Duration::from_secs(10)).await,
        Ok(Some(Frame::Ack { .. }))
    );
    let (csrf, idem, _) = wallet_form(admin, base).await?;
    let ph11_grant = admin
        .post(format!("{base}/admin/wallet"))
        .form(&[
            ("_csrf", csrf.as_str()),
            ("_idem_grant", idem.as_str()),
            ("_action", "grant"),
            ("user_id", ph11_guest.user_id.as_str()),
            ("currency", "gold"),
            ("amount", "11"),
            ("reason", "splitproof push interleave"),
        ])
        .send()
        .await?
        .status()
        .as_u16();
    let ph11_row = poll_count(
        pool,
        "SELECT count(*) FROM notifications.messages \
          WHERE user_id::text = $1 AND kind = 'wallet.credit'",
        &ph11_guest.user_id,
        1,
    )
    .await;
    let ph11_result = ph11
        .invoke(
            11,
            "storage.get",
            serde_json::json!({ "collection": "splitproof", "key": format!("absent-{suffix}"), "owner_id": "" }),
            budget,
        )
        .await;
    let ph11_nudge = ph11
        .await_topic(notificationsapi::PUSH_NEW_TOPIC, Duration::from_secs(30))
        .await;
    let ph11_hub = match &ph11_nudge {
        Some(Frame::Message { hub, .. }) => Some(hub.clone()),
        _ => None,
    };
    p.check(
        &format!(
            "[PH11{tag}] a `notifications` nudge and the result of invoke 11 share one socket, \
             each with its own hub/id"
        ),
        ph11_code == 201
            && ph11_ack
            && ph11_grant == 303
            && ph11_row
            && status(&ph11_result).as_deref() == Some("NotFound")
            && err(&ph11_result).as_deref() == Some("no such object")
            && ph11_hub.as_deref() == Some("notifications"),
        format!(
            "guest={ph11_code} ack={ph11_ack} grant={ph11_grant} inbox_row={ph11_row} \
             result={ph11_result:?} nudge_hub={ph11_hub:?}"
        ),
    );

    ph11.disconnect().await;

    // [PH10] an invoke with no `id` cannot be answered, so it ends the connection with the
    // typed, non-retryable `bad_frame` close rather than being ignored. A fresh socket whose
    // only inbound frame is that invoke, so no earlier frame can supply the close.
    let mut ph10 = PushClient::connect(ws, &ph7_token, "dev-key-client").await?;
    let ph10_ack = matches!(
        ph10.next_frame(Duration::from_secs(10)).await,
        Ok(Some(Frame::Ack { .. }))
    );
    ph10.send(serde_json::json!({ "type": "invoke", "method": "storage.get", "payload": {} }))
        .await?;
    let ph10_close = ph10
        .await_frame(Duration::from_secs(10), |f| matches!(f, Frame::Close { .. }))
        .await;
    let ph10_ended = matches!(ph10.next_frame(Duration::from_secs(10)).await, Ok(None));
    p.check(
        &format!("[PH10{tag}] invoke without an id -> typed close bad_frame (not retryable)"),
        ph10_ack
            && matches!(
                &ph10_close,
                Some(Frame::Close { code, retryable }) if code == "bad_frame" && !*retryable
            )
            && ph10_ended,
        format!("ack={ph10_ack} close={ph10_close:?} socket_ended={ph10_ended}"),
    );

    // [PH12] five invokes owned by five different modules are written on one socket before
    // any result is read, then awaited newest-first. Each answer must be its own op's,
    // DB-verified as the session's user. In the split each is dispatched Remote to a
    // different svc. The claim is pipelined and correlated, not concurrently in flight.
    let (ph12_user, ph12_token) =
        register_capture(ctx, base, &format!("push-pipe-{suffix}@test.local"), "PushPipe").await?;
    let mut ph12 = PushClient::connect(ws, &ph12_token, "dev-key-client").await?;
    let ph12_ack = matches!(
        ph12.next_frame(Duration::from_secs(10)).await,
        Ok(Some(Frame::Ack { .. }))
    );
    let ph12_name = format!("ph12-{suffix}");
    let ph12_sends = [
        (1, "accounts.me", serde_json::json!({})),
        (
            2,
            "storage.put",
            serde_json::json!({
                "collection": "splitproof",
                "key": ph12_name,
                "value": "{\"n\":12}",
                "expected_version": 0,
                "acl": "",
            }),
        ),
        (3, "party.create", serde_json::json!({})),
        (
            4,
            "characters.create",
            serde_json::json!({ "name": ph12_name, "class": "" }),
        ),
        (
            5,
            "groups.create",
            serde_json::json!({ "name": ph12_name, "join_policy": "open" }),
        ),
    ];
    let mut ph12_sent = true;
    for (id, method, payload) in ph12_sends {
        ph12_sent &= ph12.send_invoke(id, method, payload).await.is_ok();
    }
    let ph12_groups = ph12.await_result(5, budget).await;
    let ph12_chars = ph12.await_result(4, budget).await;
    let ph12_party = ph12.await_result(3, budget).await;
    let ph12_storage = ph12.await_result(2, budget).await;
    let ph12_me = ph12.await_result(1, budget).await;
    let field = |r: &Result<serde_json::Value>, ptr: &str| -> String {
        r.as_ref()
            .ok()
            .and_then(|v| v.pointer(ptr).and_then(|s| s.as_str()).map(str::to_string))
            .unwrap_or_default()
    };
    let ph12_me_id = field(&ph12_me, "/value/user_id");
    let ph12_storage_rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM storage.objects \
          WHERE owner_id::text = $1 AND collection = 'splitproof' AND key = $2",
    )
    .bind(&ph12_user)
    .bind(&ph12_name)
    .fetch_one(pool)
    .await
    .unwrap_or(-1);
    let ph12_leader: Option<String> =
        sqlx::query_scalar("SELECT leader_id::text FROM party.parties WHERE id::text = $1")
            .bind(field(&ph12_party, "/value/party_id"))
            .fetch_optional(pool)
            .await
            .unwrap_or(None);
    let ph12_char_owner: Option<String> =
        sqlx::query_scalar("SELECT user_id::text FROM characters.characters WHERE id::text = $1")
            .bind(field(&ph12_chars, "/value/id"))
            .fetch_optional(pool)
            .await
            .unwrap_or(None);
    let ph12_role: Option<String> = sqlx::query_scalar(
        "SELECT role FROM groups.memberships \
          WHERE group_id::text = $1 AND user_id::text = $2 AND state = 'member'",
    )
    .bind(field(&ph12_groups, "/value/id"))
    .bind(&ph12_user)
    .fetch_optional(pool)
    .await
    .unwrap_or(None);
    p.check(
        &format!(
            "[PH12{tag}] accounts/storage/party/characters/groups invokes pipelined on one /push \
             socket, awaited 5->1 -> each its own op's answer, DB-owned by the session's user"
        ),
        ph12_ack
            && ph12_sent
            && [&ph12_me, &ph12_storage, &ph12_party, &ph12_chars, &ph12_groups]
                .iter()
                .all(|r| status(r).as_deref() == Some("Ok"))
            && ph12_me_id == ph12_user
            && ph12_storage
                .as_ref()
                .ok()
                .and_then(|v| v.pointer("/value/version").and_then(|n| n.as_i64()))
                == Some(1)
            && ph12_storage_rows == 1
            && ph12_leader.as_deref() == Some(ph12_user.as_str())
            && ph12_char_owner.as_deref() == Some(ph12_user.as_str())
            && ph12_role.as_deref() == Some("admin"),
        format!(
            "ack={ph12_ack} sent={ph12_sent} user={ph12_user} me={ph12_me:?} \
             storage={ph12_storage:?} storage_rows={ph12_storage_rows} party={ph12_party:?} \
             leader={ph12_leader:?} character={ph12_chars:?} char_owner={ph12_char_owner:?} \
             group={ph12_groups:?} role={ph12_role:?}"
        ),
    );
    ph12.disconnect().await;

    // [PH13] a token revoked under a live socket: the invoke path checks the bearer per invoke
    // against the gateway's token-state snapshot, so once the self-delete's user revocation
    // arrives with the next `token_state` pull, within `REFUSAL_BOUND` of the delete, an invoke
    // answers Unauthorized as a result, without waiting for the socket's re-verify tick. Until
    // then accounts answers `accounts.me` NotFound (the user row is gone), never Unauthorized.
    let (ph13_code, ph13_guest) = create_guest(ctx, base).await?;
    let mut ph13 = PushClient::connect(ws, &ph13_guest.token, "dev-key-client").await?;
    let ph13_ack = matches!(
        ph13.next_frame(Duration::from_secs(10)).await,
        Ok(Some(Frame::Ack { .. }))
    );
    let ph13_before = ph13.invoke(1, "accounts.me", serde_json::json!({}), budget).await;
    let ph13_before_id = field(&ph13_before, "/value/user_id");
    let (ph13_begin_code, ph13_begin) = friends_call(
        ctx,
        base,
        &ph13_guest.token,
        reqwest::Method::POST,
        "/accounts/delete/begin",
        None,
    )
    .await?;
    let ph13_ticket = ph13_begin
        .get("ticket")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let (ph13_delete_code, _) = friends_call(
        ctx,
        base,
        &ph13_guest.token,
        reqwest::Method::POST,
        "/accounts/delete",
        Some(serde_json::json!({ "ticket": &ph13_ticket })),
    )
    .await?;
    let ph13_since = Instant::now();
    let ph13_families = count_of(
        pool,
        "SELECT count(*) FROM accounts.token_families WHERE user_id::text = $1",
        &ph13_guest.user_id,
    )
    .await;
    let ph13_revocations = count_of(
        pool,
        "SELECT count(*) FROM accounts.token_revocations WHERE user_id::text = $1",
        &ph13_guest.user_id,
    )
    .await;
    // Invokes start only inside the bound; the last one's answer is the verdict.
    let mut ph13_invokes = 0i64;
    let mut ph13_after = Err(anyhow::anyhow!("no accounts.me invoke started inside the pull bound"));
    let mut ph13_waited = Duration::ZERO;
    while ph13_since.elapsed() <= accounts_token_checks::REFUSAL_BOUND {
        ph13_waited = ph13_since.elapsed();
        ph13_invokes += 1;
        ph13_after = ph13
            .invoke(1 + ph13_invokes, "accounts.me", serde_json::json!({}), budget)
            .await;
        if status(&ph13_after).as_deref() == Some("Unauthorized") || ph13_after.is_err() {
            break;
        }
        tokio::time::sleep(accounts_token_checks::PROBE_GAP).await;
    }
    p.check(
        &format!(
            "[PH13{tag}] self-delete revokes the token under a live /push socket -> within the pull \
             bound an accounts.me invoke answers an Unauthorized result, not a close"
        ),
        ph13_code == 201
            && ph13_ack
            && status(&ph13_before).as_deref() == Some("Ok")
            && ph13_before_id == ph13_guest.user_id
            && ph13_begin_code == 200
            && !ph13_ticket.is_empty()
            && ph13_delete_code == 200
            && ph13_families == 0
            && ph13_revocations >= 1
            && status(&ph13_after).as_deref() == Some("Unauthorized")
            && err(&ph13_after).as_deref() == Some("unauthorized"),
        format!(
            "guest={ph13_code} ack={ph13_ack} before={ph13_before:?} begin={ph13_begin_code} \
             delete={ph13_delete_code} families={ph13_families} user_revocations={ph13_revocations} \
             invokes={ph13_invokes} waited_ms={} after={ph13_after:?} pid={}",
            ph13_waited.as_millis(),
            ph13_guest.user_id
        ),
    );
    ph13.disconnect().await;

    Ok(())
}

async fn assertions(
    ctx: &Ctx,
    pool: &PgPool,
    idp: &Idp,
    lore: &lorehub_bridge_checks::FakeLore,
    p: &mut Proof,
) -> Result<()> {
    let g = format!("http://127.0.0.1:{}", ctx.http_port("gateway-svc"));
    let suffix = std::process::id();

    // [RDY] gateway readyz with the full fleet up.
    let rdy = ctx.http.get(format!("{g}/readyz")).send().await?;
    p.check("[RDY] gateway /readyz", rdy.status().is_success(), rdy.status());

    // [A1] register through the front door (G -> D over the mTLS edge).
    let email = format!("proof-{suffix}@test.local");
    let reg = ctx
        .http
        .post(format!("{g}/accounts/register"))
        .header("X-Api-Key", "dev-key-client")
        .json(&serde_json::json!({"email": email, "password": USER_PASSWORD, "displayName": "Proof", "clientId": accountsapi::DEV_GAME_CLIENT_ID}))
        .send()
        .await?;
    let reg_code = reg.status();
    let reg_body: serde_json::Value = reg.json().await.unwrap_or(serde_json::Value::Null);
    let user_id = reg_body.get("user_id").and_then(|v| v.as_str()).map(str::to_string);
    p.check(
        "[A1] register -> 201 + user_id",
        reg_code.as_u16() == 201 && user_id.is_some(),
        format!("code={reg_code} user_id={user_id:?}"),
    );

    // [A2] login -> 200 + bearer.
    let login = ctx
        .http
        .post(format!("{g}/accounts/login"))
        .header("X-Api-Key", "dev-key-client")
        .json(&serde_json::json!({"email": email, "password": USER_PASSWORD, "clientId": accountsapi::DEV_GAME_CLIENT_ID}))
        .send()
        .await?;
    let login_code = login.status();
    let login_body: serde_json::Value = login.json().await.unwrap_or(serde_json::Value::Null);
    let token = login_body.get("token").and_then(|v| v.as_str()).map(str::to_string);
    p.check(
        "[A2] login -> 200 + token",
        login_code.as_u16() == 200 && token.is_some(),
        format!("code={login_code} token={}", token.is_some()),
    );

    // [A3] me with the real bearer -> 200 (auth-once verified over the edge), carrying the
    // user AND the minted handle. `MeView.handle` exists solely to be readable through the
    // front door, so this is the only place its wire shape is observed.
    if let Some(tok) = &token {
        let (me_code, me_body) = accounts_me(ctx, &g, tok).await?;
        let me_user = me_body.get("user_id").and_then(|v| v.as_str()).unwrap_or_default();
        let me_handle = me_body.get("handle").and_then(|v| v.as_str()).unwrap_or_default();
        let me_display = me_body.get("display_name").and_then(|v| v.as_str()).unwrap_or_default();
        // The NAME half is compared against the registered display name: a handle of the right
        // shape read off the wrong column, off the email, or off another user's summary
        // satisfies `handle_shape_ok` on its own.
        let ok = me_code == 200
            && user_id.as_deref() == Some(me_user)
            && handle_shape_ok(me_handle)
            && !me_display.is_empty()
            && me_handle.starts_with(&format!("{me_display}#"));
        p.check(
            "[A3] me (Bearer) -> 200 with user + <display_name>#<4 digits> handle",
            ok,
            format!("code={me_code} user_id={me_user} display_name={me_display} handle={me_handle}"),
        );
    }

    // [K5] key-verifier under distinct-key spam: every response 401/403/429, never a
    // 5xx crash (the guaranteed observable of the 503-shed fix; the 503 path itself is
    // unit-tested). Fired concurrently through tokio — the flow that hung the bash
    // harness's `wait`.
    let mut handles = Vec::new();
    for i in 0..16 {
        let http = ctx.http.clone();
        let g = g.clone();
        handles.push(tokio::spawn(async move {
            http.get(format!("{g}/leaderboard"))
                .header("X-Api-Key", format!("bogus-{i}-{}", std::process::id()))
                .send()
                .await
                .map(|r| r.status().as_u16())
        }));
    }
    let mut codes = Vec::new();
    for h in handles {
        if let Ok(Ok(code)) = h.await {
            codes.push(code);
        }
    }
    let clean = !codes.is_empty() && codes.iter().all(|&c| matches!(c, 401 | 403 | 429)) && codes.contains(&401);
    p.check(
        "[K5] distinct bogus keys -> 401/403/429, no 5xx",
        clean,
        format!("{} responses: {:?}", codes.len(), codes),
    );

    // [C4] config large-value: a >8 KB value must NOT abort the write (the pg_notify
    // payload is value-less now) and the revision must advance.
    let rev0 = current_revision(pool).await.unwrap_or(0);
    let big = "x".repeat(9000);
    let wrote = sqlx::query(
        "INSERT INTO config.settings (namespace, key, value) VALUES ('proof','big',$1) \
         ON CONFLICT (namespace, key) DO UPDATE SET value = EXCLUDED.value",
    )
    .bind(&big)
    .execute(pool)
    .await;
    let readback: Option<i64> =
        sqlx::query_scalar("SELECT length(value)::bigint FROM config.settings WHERE namespace='proof' AND key='big'")
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
    let rev1 = current_revision(pool).await.unwrap_or(rev0);
    p.check(
        "[C4] >8KB config write commits + bumps revision",
        wrote.is_ok() && readback == Some(9000) && rev1 > rev0,
        format!("wrote_ok={} len={:?} rev {rev0}->{rev1}", wrote.is_ok(), readback),
    );

    // [L1] leaderboard with a VALID key -> 200 (positive control for K5's negatives).
    let lb = ctx
        .http
        .get(format!("{g}/leaderboard"))
        .header("X-Api-Key", "dev-key-client")
        .send()
        .await?;
    p.check(
        "[L1] leaderboard (valid key) -> 200",
        lb.status().as_u16() == 200,
        lb.status(),
    );

    // --- Auth negatives: a bearer the real verifier rejects is 401 on every plane. ---
    // [A4] garbage bearer -> 401.
    let a4 = ctx
        .http
        .get(format!("{g}/characters"))
        .header("X-Api-Key", "dev-key-client")
        .header("Authorization", "Bearer totally-bogus-token")
        .send()
        .await?;
    p.check("[A4] garbage token -> 401", a4.status().as_u16() == 401, a4.status());

    // [A5] a dev-<uuid> token -> 401 (gateway-svc never sets GATEWAY_DEV_VERIFIER, so the
    // real accounts verifier rejects it — dev auth is not a bearer bypass at the front).
    let a5 = ctx
        .http
        .get(format!("{g}/characters"))
        .header("X-Api-Key", "dev-key-client")
        .header("Authorization", format!("Bearer dev-{suffix}"))
        .send()
        .await?;
    p.check("[A5] dev-<uuid> token -> 401", a5.status().as_u16() == 401, a5.status());

    // --- Epic OAuth passthrough (keyless; gateway proxies /accounts/epic/* to D). ---
    // One browser-like client carries the host-only binding cookie across both
    // requests while leaving the callback's relayed 303 observable.
    let epic_http = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .redirect(reqwest::redirect::Policy::none())
        .cookie_store(true)
        .build()?;
    // [EP1] start -> authorize_url carrying a state param.
    let ep1 = epic_http
        .post(format!(
            "{g}/accounts/epic/start?client_id={}",
            accountsapi::DEV_GAME_CLIENT_ID
        ))
        .send()
        .await?;
    let ep1_body = ep1.text().await.unwrap_or_default();
    let state = ep1_body
        .split("state=")
        .nth(1)
        .map(|s| s.split(['&', '"']).next().unwrap_or("").to_string());
    p.check(
        "[EP1] epic start -> authorize_url with state",
        state.as_deref().map(|s| !s.is_empty()).unwrap_or(false),
        format!("state={:?}", state.as_deref().map(|s| &s[..s.len().min(8)])),
    );
    // [EP2] callback with a bad code -> 303 relayed verbatim to /?epic=error (no follow).
    if let Some(st) = &state {
        let ep2 = epic_http
            .get(format!("{g}/accounts/epic/callback?code=x&state={st}"))
            .send()
            .await?;
        let loc = ep2
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        p.check(
            "[EP2] epic callback -> 303 /?epic=error",
            ep2.status().as_u16() == 303 && loc == "/?epic=error",
            format!("code={} loc={loc}", ep2.status().as_u16()),
        );
    }

    // --- API-key policy (gateway enforces X-Api-Key + per-key method allow-list). ---
    // [K1] no key -> 401.
    let k1 = ctx.http.get(format!("{g}/leaderboard")).send().await?;
    p.check("[K1] no api key -> 401", k1.status().as_u16() == 401, k1.status());
    // [K2] bogus key -> 401.
    let k2 = ctx
        .http
        .get(format!("{g}/leaderboard"))
        .header("X-Api-Key", "totally-bogus-key")
        .send()
        .await?;
    p.check("[K2] bogus api key -> 401", k2.status().as_u16() == 401, k2.status());
    // [K3] dev-key-client on match.report -> 403 (user policy omits match.report).
    let k3 = ctx
        .http
        .post(format!("{g}/match/report"))
        .header("X-Api-Key", "dev-key-client")
        .json(&serde_json::json!({"ReportId": format!("k3-{suffix}"), "Winner": harness_player("k3-w"), "Loser": harness_player("k3-l")}))
        .send()
        .await?;
    p.check(
        "[K3] client key on match.report -> 403",
        k3.status().as_u16() == 403,
        k3.status(),
    );
    // [K4] dev-key-server on match.report -> 202 (full policy).
    let k4 = ctx
        .http
        .post(format!("{g}/match/report"))
        .header("X-Api-Key", "dev-key-server")
        .json(&serde_json::json!({"ReportId": format!("k4-{suffix}"), "Winner": harness_player("k4-w"), "Loser": harness_player("k4-l")}))
        .send()
        .await?;
    p.check(
        "[K4] server key on match.report -> 202",
        k4.status().as_u16() == 202,
        k4.status(),
    );
    // [K5b] a fresh distinct key AFTER the K5 burst -> 401 (permits/flights released,
    // shed is transient not sticky).
    let k5b = ctx
        .http
        .get(format!("{g}/leaderboard"))
        .header("X-Api-Key", format!("k5b-{suffix}"))
        .send()
        .await?;
    p.check(
        "[K5b] post-burst fresh key -> 401",
        k5b.status().as_u16() == 401,
        k5b.status(),
    );

    // --- Characters/inventory: plain-id relations + durable character.created/deleted. ---
    let mut created_cid: Option<String> = None;
    if let Some(tok) = token.clone() {
        let other = register_login(ctx, &g, &format!("other-{suffix}@test.local"))
            .await
            .ok();
        // [1] create through G -> A.
        let cid = create_character(ctx, &g, &tok, "Aria").await;
        p.check(
            "[1] create character -> 201 + id",
            cid.is_some(),
            format!("cid={cid:?}"),
        );
        if let Some(cid) = cid {
            created_cid = Some(cid.clone());
            // [1b] list through G -> A and prove the newly-created row crossed the
            // characters.list remote binding, not merely that some JSON returned.
            let list = ctx
                .http
                .get(format!("{g}/characters"))
                .header("X-Api-Key", "dev-key-client")
                .header("Authorization", format!("Bearer {tok}"))
                .send()
                .await?;
            let list_status = list.status();
            let list_body: serde_json::Value = list.json().await.unwrap_or(serde_json::Value::Null);
            let contains_created = list_body.as_array().is_some_and(|characters| {
                characters
                    .iter()
                    .any(|character| character.get("id").and_then(serde_json::Value::as_str) == Some(cid.as_str()))
            });
            p.check(
                "[1b] list characters -> 200 + created id",
                list_status.as_u16() == 200 && contains_created,
                format!("code={list_status} cid={cid}"),
            );
            // [2] starter grant appears (character.created -> inventory, durable).
            let starter = poll_inventory_has(ctx, &g, &tok, &cid, "starter_sword").await;
            p.check("[2] starter_sword granted via event", starter, format!("cid={cid}"));
            // [3] a DIFFERENT user is denied (owner_of over QUIC gates).
            if let Some(other) = &other {
                let (nc, _) = inventory_of(ctx, &g, other, &cid).await;
                p.check(
                    "[3] other user -> 403/404",
                    nc == 403 || nc == 404,
                    format!("code={nc}"),
                );
            }
            // [4] delete.
            let del = ctx
                .http
                .delete(format!("{g}/characters/{cid}"))
                .header("X-Api-Key", "dev-key-client")
                .header("Authorization", format!("Bearer {tok}"))
                .send()
                .await?;
            p.check(
                "[4] delete character -> 204",
                del.status().as_u16() == 204,
                del.status(),
            );
            // [5] holdings wiped in B (integrity via character.deleted, not FK cascade).
            let wiped = poll_count(
                pool,
                "SELECT count(*) FROM inventory.holdings WHERE owner_type='character' AND owner_id::text=$1",
                &cid,
                0,
            )
            .await;
            p.check("[5] holdings wiped via character.deleted", wiped, format!("cid={cid}"));
            // [5t] wipe planted the tombstone in the same delivery tx.
            let tomb: Option<i64> =
                sqlx::query_scalar("SELECT count(*) FROM inventory.wiped_characters WHERE character_id::text=$1")
                    .bind(&cid)
                    .fetch_optional(pool)
                    .await
                    .ok()
                    .flatten();
            p.check("[5t] wipe tombstone planted", tomb == Some(1), format!("rows={tomb:?}"));
            // [5b] gone via owner_of over QUIC too.
            let (w2, _) = inventory_of(ctx, &g, &tok, &cid).await;
            p.check("[5b] post-delete inventory -> 404", w2 == 404, format!("code={w2}"));
        }

        // [4ca]-[4cc] and [4c]: delete via a NON-canonical (uppercased) id spelling and prove the durable
        // character.deleted event carries the DB-CANONICAL id — the split path (G -> A ->
        // emit) canonicalizes regardless of how the client spelled the URL id.
        let canon_cid = create_character(ctx, &g, &tok, "Canon").await;
        p.check(
            "[4ca] Canon character created",
            canon_cid.is_some(),
            format!("cid={canon_cid:?}"),
        );
        if let Some(cidc) = canon_cid {
            let upper = cidc.to_uppercase();
            let delc = ctx
                .http
                .delete(format!("{g}/characters/{upper}"))
                .header("X-Api-Key", "dev-key-client")
                .header("Authorization", format!("Bearer {tok}"))
                .send()
                .await?;
            p.check(
                "[4cb] delete via uppercased id -> 204",
                delc.status().as_u16() == 204,
                delc.status(),
            );
            // canonical (lowercase) event present ...
            let canon_present = poll_count(
                pool,
                "SELECT count(*) FROM asyncevents.events WHERE topic='character.deleted' AND payload->>'character_id'=$1",
                &cidc, 1,
            ).await;
            p.check(
                "[4c] character.deleted carries canonical id",
                canon_present,
                format!("cid={cidc}"),
            );
            // ... and the uppercase spelling was NOT emitted (one-shot after canonical confirmed).
            // Guarded: uppercase is a no-op for an all-digit uuid, so only assert this when the
            // spelling actually differs (else it degenerates into re-checking the canonical id).
            if upper != cidc {
                let upper_count: Option<i64> = sqlx::query_scalar(
                    "SELECT count(*) FROM asyncevents.events WHERE topic='character.deleted' AND payload->>'character_id'=$1",
                ).bind(&upper).fetch_optional(pool).await.ok().flatten();
                p.check(
                    "[4cc] no non-canonical id emitted",
                    upper_count == Some(0),
                    format!("rows={upper_count:?}"),
                );
            }
        }

        // --- Config live-reload (C1-C3, C4b): revision + NOTIFY + durable config.changed. ---
        // [C1] baseline: B booted with no config row -> default starter_sword.
        if let Some(bcid) = create_character(ctx, &g, &tok, "Baseline").await {
            let base = poll_inventory_has(ctx, &g, &tok, &bcid, "starter_sword").await;
            p.check("[C1] baseline starter is starter_sword", base, format!("cid={bcid}"));
        }
        // [C2] runtime change on the shared config DB.
        let c2 = sqlx::query(
            "INSERT INTO config.settings (namespace,key,value) VALUES ('inventory','starter_item','health_potion') \
             ON CONFLICT (namespace,key) DO UPDATE SET value=excluded.value",
        )
        .execute(pool)
        .await;
        p.check("[C2] set inventory/starter_item=health_potion", c2.is_ok(), "");
        // [C3] live reload: a fresh character is eventually granted health_potion.
        p.check(
            "[C3] live config reload -> health_potion",
            poll_fresh_grant(ctx, &g, &tok, "Reloaded", "health_potion").await,
            "",
        );
        // [C4b] reset -> fresh characters revert to starter_sword (reload still works).
        sqlx::query("DELETE FROM config.settings WHERE namespace='inventory' AND key='starter_item'")
            .execute(pool)
            .await
            .ok();
        p.check(
            "[C4b] config reset -> revert to starter_sword",
            poll_fresh_grant(ctx, &g, &tok, "Reverted", "starter_sword").await,
            "",
        );

        // [6a]/[6b] configurable per-user cap enforced through G -> A, cap value resolved via the
        // split's REMOTE CachedConfig (the at-risk path the unit tests can't cover).
        let c6 = sqlx::query(
            "INSERT INTO config.settings (namespace,key,value) VALUES ('characters','max_per_user','2') \
             ON CONFLICT (namespace,key) DO UPDATE SET value=excluded.value",
        )
        .execute(pool)
        .await;
        p.check("[6a] set characters/max_per_user=2", c6.is_ok(), "");
        // The cap propagates to A via CachedConfig invalidation (revision-gated, eventually
        // consistent). Each attempt uses a fresh user (0 chars) and creates 2 (allowed) then
        // probes a 3rd: a 409 can occur ONLY once the cap propagated to <= 2, so a 409 within
        // the bound proves remote-config enforcement.
        let cap_enforced = {
            let mut ok = false;
            for i in 0..30 {
                if let Ok(ptok) = register_login(ctx, &g, &format!("cap-{suffix}-{i}@test.local")).await {
                    let _ = create_character(ctx, &g, &ptok, "Cap1").await;
                    let _ = create_character(ctx, &g, &ptok, "Cap2").await;
                    if create_character_status(ctx, &g, &ptok, "Cap3").await == 409 {
                        ok = true;
                        break;
                    }
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            ok
        };
        p.check("[6b] create past remote-resolved cap -> 409", cap_enforced, "");
        // NOTE: the shared `poll_fresh_grant` helper creates one live character per iteration
        // on the passed user, so against the DEFAULT cap (10) a very slow grant propagation
        // could accumulate chars toward the cap — flagged as a known consideration for the live
        // run, not rewritten here (touching the working config-reload helper risks more than it
        // fixes).
        // RESET so cap=2 cannot leak into later split assertions or the fresh monolith re-run.
        sqlx::query("DELETE FROM config.settings WHERE namespace='characters' AND key='max_per_user'")
            .execute(pool)
            .await
            .ok();
        // Barrier: confirm the cap reverted on characters-svc (remote CachedConfig is eventually
        // consistent) BEFORE any later main-user create ([AD0]) — else a stale cap=2 false-fails it.
        let reverted = {
            let mut ok = false;
            for i in 0..30 {
                if let Ok(rtok) = register_login(ctx, &g, &format!("capreset-{suffix}-{i}@test.local")).await {
                    let _ = create_character(ctx, &g, &rtok, "R1").await;
                    let _ = create_character(ctx, &g, &rtok, "R2").await;
                    if create_character_status(ctx, &g, &rtok, "R3").await == 201 {
                        ok = true;
                        break;
                    }
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            ok
        };
        p.check("[6r] cap reverted to default on characters-svc", reverted, "");
    }

    // --- Match / rating / leaderboard: durable match.finished projection + idempotency. ---
    let winner = harness_player(&format!("champ-{suffix}"));
    let loser = harness_player(&format!("chump-{suffix}"));
    let mt1_rid = format!("mt1-{suffix}");
    let mt4_rid = format!("mt4-{suffix}");
    // [MT1] report -> 202 (AuthNone, capitalized body keys; emits durable match.finished).
    let mt1 = report(ctx, &g, &mt1_rid, &winner, &loser).await;
    p.check("[MT1] match.report -> 202", mt1 == 202, format!("code={mt1}"));
    // [MT2] the durable projection landed: winner's `leaderboard.scores` row is wins=1
    // (I->K durable + upsert), asserted on the row itself so the truncated top-100 page can
    // never mask it. The Remote-routing half is [MT2-ROUTE].
    p.check(
        "[MT2] leaderboard winner wins=1",
        poll_leaderboard_wins(pool, &winner, 1).await,
        "",
    );
    // [MT2-ROUTE] G routes the public read Remote to leaderboard-svc: `GET /leaderboard`
    // answers 200 through the front door with a well-formed, non-empty `[{player,wins}]` list
    // ([MT2] just proved at least one row exists, so an empty list is a routing/projection
    // failure, not a vacuous pass).
    let (lb_code, lb_body) = leaderboard_top(ctx, &g).await;
    let lb_wellformed = serde_json::from_str::<Vec<serde_json::Value>>(&lb_body)
        .map(|rows| {
            !rows.is_empty()
                && rows.iter().all(|r| {
                    r.get("player").and_then(|v| v.as_str()).is_some()
                        && r.get("wins").and_then(|v| v.as_i64()).is_some()
                })
        })
        .unwrap_or(false);
    p.check(
        "[MT2-ROUTE] GET /leaderboard -> 200 well-formed list through G (Remote to K)",
        lb_code == 200 && lb_wellformed,
        format!("code={lb_code} body={}", lb_body.chars().take(160).collect::<String>()),
    );
    // [MT3] audit recorded match.finished (I->F durable, exactly-once).
    let mt3 = poll_count(
        pool,
        "SELECT count(*) FROM audit.log WHERE topic='match.finished' AND payload->>'winner'=$1",
        &winner,
        1,
    )
    .await;
    p.check("[MT3] audit match.finished recorded", mt3, "");
    // [MT4] a second report -> leaderboard wins=2 (accumulating upsert).
    let mt4 = report(ctx, &g, &mt4_rid, &winner, &loser).await;
    p.check(
        "[MT4] second report -> wins=2",
        mt4 == 202 && poll_leaderboard_wins(pool, &winner, 2).await,
        format!("code={mt4}"),
    );
    // [MT5] rating projection persisted (winner +15+15=1030, loser -15-15=970).
    let mt5 = {
        let mut ok = false;
        for _ in 0..30 {
            let w: Option<i64> = sqlx::query_scalar("SELECT mmr::bigint FROM rating.ratings WHERE player=$1")
                .bind(&winner)
                .fetch_optional(pool)
                .await
                .ok()
                .flatten();
            let l: Option<i64> = sqlx::query_scalar("SELECT mmr::bigint FROM rating.ratings WHERE player=$1")
                .bind(&loser)
                .fetch_optional(pool)
                .await
                .ok()
                .flatten();
            if w == Some(1030) && l == Some(970) {
                ok = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        ok
    };
    p.check("[MT5] rating projection 1030/970", mt5, "");
    // [MT6] re-POST MT1's ReportId -> 202 no-op: exactly one match row (the strong dedup
    // proof — a caller replay after an ambiguous result must not double-commit).
    let mt6 = report(ctx, &g, &mt1_rid, &winner, &loser).await;
    let rows: Option<i64> = sqlx::query_scalar("SELECT count(*) FROM match.matches WHERE report_id=$1")
        .bind(&mt1_rid)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();
    p.check(
        "[MT6] duplicate report -> 202, one match row",
        mt6 == 202 && rows == Some(1),
        format!("code={mt6} rows={rows:?}"),
    );

    // --- [D4] Routing-as-data live proof (Phase D payoff) --------------------------------
    // gateway-svc boots in DESCRIBE-ROUTING mode: `cmd/gateway-svc` calls
    // `Gateway::new().with_describe_routing()` and the compile-time `<name>rpc` route imports
    // are REMOVED (the pure-HTTP providers are `Stub::describe_peer`, contributing ONLY their
    // PEER_SLOT address set — zero route factories). So the ONLY source of an op route in this
    // process is each peer's runtime `__describe` manifest, fetched over the mTLS edge in
    // `Stub::start` and rebuilt on a 5s loop. Every HTTP-through-gateway assertion above (K1-K5,
    // MT1-MT6, the leaderboard/characters/inventory/accounts reads) therefore ALREADY routes
    // PURELY via describe by construction; these three name it explicitly and pin the two
    // recorded contract properties.

    // [D4-ROUTE] routing-as-data: an HTTP op reaches the RIGHT svc THROUGH gateway-svc under
    // describe-routing. `POST /match/report` -> match-svc, whose durable side effect is a
    // `match.matches` DB row written by the process that actually handled the request. The route
    // (POST /match/report, 202, AuthNone, the `Winner`/`Loser`/`ReportId` body-name renames) was
    // reconstructed from match-svc's `__describe` manifest — NO compile-time `matchrpc` route
    // import exists in gateway-svc — so this row landing IS the describe-driven route reaching
    // the right peer, not a hand-wired import.
    let d4_rid = format!("d4-route-{suffix}");
    let d4_code = report(ctx, &g, &d4_rid, &winner, &loser).await;
    let d4_row: Option<i64> = sqlx::query_scalar("SELECT count(*) FROM match.matches WHERE report_id=$1")
        .bind(&d4_rid)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();
    p.check(
        "[D4-ROUTE] describe-routed match.report reaches match-svc (DB row)",
        d4_code == 202 && d4_row == Some(1),
        format!("code={d4_code} rows={d4_row:?}"),
    );

    // [D4-DESCRIBE-404] purely-from-describe (no forward-everything fallback): a well-formed HTTP
    // request to an op path present in NO peer's `__describe` must 404 at the front door — the
    // gateway serves ONLY described routes, it is a describe-driven ROUTER, not a reverse proxy
    // that blindly forwards. This is the LIVE complement to the unit-level fail-closed branch
    // (`modules/gateway/src/tests.rs::peer_down_at_boot_is_routed_after_a_refetch`: a manifest
    // OMITTING an op contributes NO route) and the collision-bail. The stronger decoy form (a
    // REACHABLE peer serving a PARTIAL `__describe`) is DEFERRED: neither live harness makes it
    // cheap — `weles-managed-gateway`'s fake peer is a bare UDP datagram sink (no real edge
    // server, so it cannot answer a hand-crafted `__describe`), and a splitproof decoy would need
    // a net-new mTLS edge-server binary serving a partial DescribeManifest. The
    // omitted-op->not-routed branch is thus pinned by construction (imports removed) + that unit
    // test + this live no-fallback 404.
    let d4_404 = send_status_retrying_429(
        ctx.http
            .post(format!("{g}/match/undescribed-op-{suffix}"))
            .header("X-Api-Key", "dev-key-server")
            .json(&serde_json::json!({ "x": 1 })),
    )
    .await;
    p.check(
        "[D4-DESCRIBE-404] undescribed op path -> 404 (describe router, no proxy fallback)",
        d4_404 == 404,
        format!("code={d4_404}"),
    );

    // [D4-ILLTYPED] caveat (iv) pinned live (core/opsapi/src/databind.rs): a
    // well-formed-but-ILL-TYPED body (`Winner` a JSON number where a String is expected) routes
    // through the describe gateway, which holds NO field types (the `__describe` manifest carries
    // each arg's SOURCE + wire key, never its Rust type), so it can only check the body is a JSON
    // object. The type mismatch is therefore caught SVC-SIDE, at match-svc's generated adapter
    // `from_slice::<ReportRequest>` — but the CALLER-visible answer is now the SAME as the
    // monolith's: that decode site wraps its failure in `edge::InvalidRequestBody`, match-svc's
    // dispatch stamps `ResponseCode::InvalidRequest`, gateway-svc's edge client types it
    // `edge::Error::InvalidRequest` and `From<edge::Error> for opsapi::Error` maps it to
    // `Status::Invalid` => 400 (`Status::http()`). Only WHERE the body is caught is
    // topology-dependent; WHAT the caller sees is not.
    //
    // This assertion was `>= 500 && != 400` — the pre-fix contract, where the ill-typed body
    // came back to the front as `Unavailable`/503 while the monolith answered 400 for the same
    // bytes. It is now the parity assertion: the ONE previously-wrong branch on the real
    // gateway-svc -> match-svc split, which no monolith unit test can reach (the monolith never
    // crosses the edge for this call).
    let d4_ill = send_status_retrying_429(
        ctx.http
            .post(format!("{g}/match/report"))
            .header("X-Api-Key", "dev-key-server")
            .json(&serde_json::json!({
                "ReportId": format!("d4-ill-{suffix}"),
                "Winner": 123,
                "Loser": "bob"
            })),
    )
    .await;
    p.check(
        "[D4-ILLTYPED] ill-typed body -> 400 across the split (monolith parity, caveat iv)",
        d4_ill == 400,
        format!("code={d4_ill} (want 400 = Status::Invalid.http(); pre-fix this was 503)"),
    );

    // --- Client QUIC front (P1-P6) over the edge lib (no clientcli subprocess). ---
    if let Some(tok) = token.clone() {
        // [P1] create over QUIC -> Ok; capture the fresh character id for P2/P3.
        let p1 = client_call(ctx, Some(&tok), "characters.create", r#"{"name":"hero","class":""}"#).await;
        let pcid = p1.as_ref().ok().and_then(find_id).unwrap_or_default();
        p.check(
            "[P1] QUIC characters.create -> Ok",
            status_or_err(&p1, "Ok"),
            format!("pcid={pcid}"),
        );
        // [P2] inventory.listCharacter over QUIC (G -> Remote B -> owner_of QUIC -> A) -> Ok.
        let p2 = client_call(
            ctx,
            Some(&tok),
            "inventory.listCharacter",
            &format!("{{\"character_id\":\"{pcid}\"}}"),
        )
        .await;
        p.check("[P2] QUIC inventory.listCharacter -> Ok", status_or_err(&p2, "Ok"), "");
        // [P3] the HTTP front routes inventory.* Remote to B -> 200.
        let (p3, _) = inventory_of(ctx, &g, &tok, &pcid).await;
        p.check("[P3] HTTP front inventory -> 200", p3 == 200, format!("code={p3}"));
        // [P4] no token -> Unauthorized (bearer required at the front).
        let p4 = client_call(ctx, None, "characters.create", r#"{"name":"x","class":""}"#).await;
        p.check(
            "[P4] no-token op -> Unauthorized",
            status_or_err(&p4, "Unauthorized"),
            "",
        );
        // [P4b] bad token -> Unauthorized (token verified, not just present).
        let p4b = client_call(ctx, Some("nope-x"), "characters.create", r#"{"name":"x","class":""}"#).await;
        p.check(
            "[P4b] bad-token op -> Unauthorized",
            status_or_err(&p4b, "Unauthorized"),
            "",
        );
        // [P5] a wire-only method absent from the user allow-list -> NotFound.
        let p5 = client_call(
            ctx,
            Some(&tok),
            "characters.ownerOf",
            &format!("{{\"character_id\":\"{pcid}\"}}"),
        )
        .await;
        p.check("[P5] wire-only method -> NotFound", status_or_err(&p5, "NotFound"), "");
        // [P6] per-connection rate-limit + refill.
        p.check("[P6] user rate-limit + refill", client_burst(ctx).await, "");
        // [P7-ILLTYPED] the user twin of [D4-ILLTYPED]: the SAME 400 class over the
        // client QUIC plane. `handle_user`'s well-formedness gate rejects only MALFORMED
        // json (`from_slice::<&RawValue>`), so a well-formed body whose `name` is a JSON
        // number passes the front, dispatches Remote to characters-svc, and fails at that
        // svc's generated adapter decode — the `edge::InvalidRequestBody` site. The front
        // renders the mapped `opsapi::Error` verbatim, so the envelope status must be
        // `Invalid` (pre-fix: `Unavailable`). Not vacuous: [P1] proves the identical call
        // with a well-typed `name` succeeds over this same connection path.
        let p7 = client_call(ctx, Some(&tok), "characters.create", r#"{"name":123,"class":""}"#).await;
        let p7_status = p7
            .as_ref()
            .ok()
            .and_then(|v| v.get("status").and_then(|s| s.as_str()).map(String::from));
        p.check(
            "[P7-ILLTYPED] QUIC ill-typed body -> Invalid (400 class, not Unavailable)",
            p7_status.as_deref() == Some("Invalid"),
            format!(
                "status={p7_status:?} err={:?}",
                p7.as_ref().err().map(|e| e.to_string())
            ),
        );
    }

    // --- Admin portal (session auth) + audit ledger, cross-process over QUIC. ---
    let admin = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .cookie_store(true)
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let aproof = format!("AdminProof-{suffix}");
    // [AD0] a character for the admin table to render (through G -> A). Its uuid is
    // reused by [ADX3]'s character-modal fetch (`?owner=character:<uuid>&partial=modal`).
    let mut ad0_char_id: Option<String> = None;
    if let Some(tok) = token.clone() {
        let acid = create_character(ctx, &g, &tok, &aproof).await;
        p.check(
            "[AD0] admin-proof character created",
            acid.is_some(),
            format!("id={acid:?}"),
        );
        ad0_char_id = acid;
    }
    // [AD1] unauthenticated /admin -> 303 to /admin/login (session gate live on E).
    let ad1 = ctx.http_noredirect.get(format!("{g}/admin")).send().await?;
    let ad1_loc = ad1
        .headers()
        .get("location")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    p.check(
        "[AD1] unauthenticated /admin -> 303 /admin/login",
        ad1.status().as_u16() == 303 && ad1_loc.ends_with("/admin/login"),
        format!("code={} loc={ad1_loc}", ad1.status().as_u16()),
    );

    sqlx::query("DELETE FROM admin.login_attempts WHERE subject='user:prooflock' OR subject LIKE 'ip:%'")
        .execute(pool)
        .await?;
    let mut ad2_all401 = true;
    for i in 0..5 {
        let pw = format!("wrong-{i}");
        let r = ctx
            .http_noredirect
            .post(format!("{g}/admin/login"))
            .form(&[("username", "prooflock"), ("password", pw.as_str())])
            .send()
            .await?;
        if r.status().as_u16() != 401 {
            ad2_all401 = false;
        }
    }
    let ad2_created: Option<bool> = sqlx::query_scalar("SELECT fails = 5 AND locked_until = updated_at + interval '32 seconds' FROM admin.login_attempts WHERE subject='user:prooflock'").fetch_optional(pool).await?;
    // Freeze the proven lock so the denied-attempt probe cannot race its expiry.
    let ad2_frozen = sqlx::query("UPDATE admin.login_attempts SET locked_until = 'infinity'::timestamptz WHERE subject='user:prooflock' AND fails = 5 AND locked_until = updated_at + interval '32 seconds'")
        .execute(pool).await?.rows_affected() == 1;
    let ad2_denied = ctx
        .http_noredirect
        .post(format!("{g}/admin/login"))
        .form(&[("username", "prooflock"), ("password", "wrong-5")])
        .send()
        .await?
        .status()
        .as_u16();
    let ad2_fails: Option<i64> =
        sqlx::query_scalar("SELECT fails::bigint FROM admin.login_attempts WHERE subject='user:prooflock'")
            .fetch_optional(pool)
            .await?;
    let ad2_locked: Option<bool> = sqlx::query_scalar(
        "SELECT locked_until = 'infinity'::timestamptz FROM admin.login_attempts WHERE subject='user:prooflock'",
    )
    .fetch_optional(pool)
    .await?;
    let ad2_ip_locked: Option<i64> = sqlx::query_scalar(
        "SELECT count(*) FROM admin.login_attempts WHERE subject LIKE 'ip:%' AND locked_until IS NOT NULL",
    )
    .fetch_optional(pool)
    .await?;
    p.check(
        "[AD2] user locks at 5, ip does not",
        ad2_all401 && ad2_created == Some(true) && ad2_frozen && ad2_denied == 401 && ad2_fails == Some(5) && ad2_locked == Some(true) && ad2_ip_locked == Some(0),
        format!("all401={ad2_all401} created={ad2_created:?} frozen={ad2_frozen} denied={ad2_denied} fails={ad2_fails:?} locked={ad2_locked:?} ip_locked={ad2_ip_locked:?}"),
    );

    // [AD2b] 12 CONCURRENT wrong logins -> advisory-lock serializes to exactly 5 fails +
    // one login-locked event (the flow that HUNG the bash harness; deadlock-free in tokio).
    // Hit admin-svc DIRECTLY (:8085, which trusts XFF from 127.0.0.1): this exercises the
    // same lockout logic without the gateway's per-IP rate limiter — the harness fires
    // truly concurrently and would otherwise trip the gateway's 127.0.0.1 bucket, which
    // the slower curl-per-process shell never hit.
    let admin_direct = format!("http://127.0.0.1:{}/admin/login", ctx.http_port("admin-svc"));
    // A long-timeout client for the concurrent admin bursts: each login holds the
    // advisory lock across a 64 MiB Argon2 (~300-500ms) and 12/40 requests serialize,
    // so the tail can take several seconds — well past the 5s default (the curl-per-
    // process shell never saw this because process-spawn latency spread its requests).
    let slow = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    // NB: sqlx's extended protocol runs only ONE statement per query() — split the two.
    sqlx::query("DELETE FROM admin.login_attempts WHERE subject IN ('user:prooflock','ip:198.51.100.42')")
        .execute(pool)
        .await
        .ok();
    sqlx::query("DELETE FROM asyncevents.events WHERE topic='admin.action' AND payload->>'actor'='prooflock' AND payload->>'action'='login-locked'")
        .execute(pool).await.ok();
    let mut hs = Vec::new();
    for i in 0..12 {
        let http = slow.clone();
        let url = admin_direct.clone();
        hs.push(tokio::spawn(async move {
            let pw = format!("wrong-{i}");
            http.post(url)
                .header("X-Forwarded-For", "198.51.100.42")
                .form(&[("username", "prooflock"), ("password", pw.as_str())])
                .send()
                .await
                .map(|r| r.status().as_u16())
                .unwrap_or(0)
        }));
    }
    let mut ad2b_codes = Vec::new();
    for h in hs {
        if let Ok(c) = h.await {
            ad2b_codes.push(c);
        }
    }
    ad2b_codes.sort_unstable();
    let ad2b_fails: Option<i64> =
        sqlx::query_scalar("SELECT fails::bigint FROM admin.login_attempts WHERE subject='user:prooflock'")
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
    let ad2b_locked: Option<bool> =
        sqlx::query_scalar("SELECT locked_until > now() FROM admin.login_attempts WHERE subject='user:prooflock'")
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
    let ad2b_ev: Option<i64> = sqlx::query_scalar("SELECT count(*) FROM asyncevents.events WHERE topic='admin.action' AND payload->>'actor'='prooflock' AND payload->>'action'='login-locked'").fetch_optional(pool).await.ok().flatten();
    p.check(
        "[AD2b] concurrent lockout -> fails=5, one lock event",
        ad2b_fails == Some(5) && ad2b_locked == Some(true) && ad2b_ev == Some(1),
        format!("fails={ad2b_fails:?} locked={ad2b_locked:?} ev={ad2b_ev:?} codes={ad2b_codes:?}"),
    );

    // [AD2c] 40 CONCURRENT logins from one IP -> some 429, each carrying Retry-After: 1.
    let mut hs = Vec::new();
    for i in 0..40 {
        let http = slow.clone();
        let url = admin_direct.clone();
        hs.push(tokio::spawn(async move {
            let user = format!("ghost-{i}");
            match http
                .post(url)
                .header("X-Forwarded-For", "198.51.100.43")
                .form(&[("username", user.as_str()), ("password", "wrong")])
                .send()
                .await
            {
                Ok(r) => {
                    let code = r.status().as_u16();
                    let ra = r
                        .headers()
                        .get("retry-after")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_string();
                    (code, ra)
                }
                Err(_) => (0, String::new()),
            }
        }));
    }
    let (mut n429, mut n429_retry) = (0u32, 0u32);
    for h in hs {
        if let Ok((code, ra)) = h.await {
            if code == 429 {
                n429 += 1;
                if ra == "1" {
                    n429_retry += 1;
                }
            }
        }
    }
    p.check(
        "[AD2c] login burst -> 429 + Retry-After: 1",
        n429 >= 1 && n429 == n429_retry,
        format!("429={n429} retry={n429_retry}"),
    );

    // [AD3] session login -> 303 + admin_session cookie (AD3a proves the cookie works).
    let ad3 = admin
        .post(format!("{g}/admin/login"))
        .form(&[("username", "proofadmin"), ("password", "proofpass")])
        .send()
        .await?;
    p.check(
        "[AD3] admin login -> 303 + session",
        ad3.status().as_u16() == 303,
        ad3.status(),
    );
    // [AD3a] /admin/characters WITH session -> 200 + AProof (G passthrough -> E -> A QUIC).
    let ad3a = admin.get(format!("{g}/admin/characters")).send().await?;
    let (ad3a_code, ad3a_body) = (ad3a.status().as_u16(), ad3a.text().await.unwrap_or_default());
    p.check(
        "[AD3a] /admin/characters -> 200 + AProof",
        ad3a_code == 200 && ad3a_body.contains(&aproof),
        format!("code={ad3a_code}"),
    );

    // --- [ADX] Cross-process admin EXTENSION POINTS through the REAL split. ---
    // The at-risk topology: extension entries (`ExtensionEntry`) declared by
    // characters-svc / inventory-svc ride `admin.adminData` (ItemData.extensions) over
    // the edge into admin-svc, which merges them into the OWNER page's render (accounts'
    // Users page). The whole cross-process menu/modal seam is monolith-only unless
    // proven here. Params now cross the wire too, so a remote drill-down renders SCOPED.
    //
    // [ADX1] /admin/users (accounts page, slug = slugify("Users")) -> 200 carrying
    // ALL THREE extension labels — "View Characters" (characters-svc), "View Inventory"
    // (inventory-svc) and "View Friends" (friends-svc) — proving extensions travel the
    // edge into the owner's row `⋯` menu. The REMOTE path (`ItemData::extensions`) is
    // a different one from the local `Item::with_extensions`, so an entry lost in the glue,
    // an empty `extension_entries()`, or a link built from the item id instead of
    // `slug(LABEL)` is visible ONLY here.
    let adx1 = admin.get(format!("{g}/admin/users")).send().await?;
    let (adx1_code, adx1_body) = (adx1.status().as_u16(), adx1.text().await.unwrap_or_default());
    let adx1_chars = adx1_body.contains("View Characters");
    let adx1_inv = adx1_body.contains("View Inventory");
    let adx1_friends = adx1_body.contains("View Friends");
    p.check(
        "[ADX1] /admin/users -> 200 + cross-process row-menu extensions",
        adx1_code == 200 && adx1_chars && adx1_inv && adx1_friends,
        format!(
            "code={adx1_code} view_characters={adx1_chars} view_inventory={adx1_inv} \
             view_friends={adx1_friends}"
        ),
    );

    // [ADX2] scoped remote render: register a SECOND user + character (every character
    // seeded above belongs to the one AD0 test user, so the negative has no fixture
    // without this), then GET the characters page scoped to the AD0 user. The AD0 proof
    // character MUST appear and the second user's character MUST NOT — proving the
    // `owner` param crosses the wire and characters-svc renders per-user.
    let adx_other = format!("AdxOther-{suffix}");
    let adx2 = if let Some(pid) = user_id.as_deref() {
        if let Ok(other_tok) = register_login(ctx, &g, &format!("adxother-{suffix}@test.local")).await {
            let _ = create_character(ctx, &g, &other_tok, &adx_other).await;
        }
        let r = admin
            .get(format!("{g}/admin/characters?owner=user:{pid}"))
            .send()
            .await?;
        let (code, body) = (r.status().as_u16(), r.text().await.unwrap_or_default());
        (code, body.contains(&aproof), body.contains(&adx_other))
    } else {
        (0, false, false)
    };
    p.check(
        "[ADX2] /admin/characters?owner=user:<pid> -> scoped remote render",
        adx2.0 == 200 && adx2.1 && !adx2.2,
        format!("code={} has_aproof={} has_other={}", adx2.0, adx2.1, adx2.2),
    );

    // [ADX3] modal fragment vs no-JS degradation. WITH `HX-Request: true`, the
    // character-detail URL `?partial=modal` returns a FRAGMENT (modal chrome + the
    // inventory-svc "View Inventory" ModalActions footer, NO page shell). WITHOUT the
    // header the SAME URL degrades to the full page (progressive enhancement).
    let adx3 = if let Some(cid) = ad0_char_id.as_deref() {
        let url = format!("{g}/admin/characters?owner=character:{cid}&partial=modal");
        let frag = admin.get(&url).header("HX-Request", "true").send().await?;
        let (fc, fb) = (frag.status().as_u16(), frag.text().await.unwrap_or_default());
        let frag_ok = fc == 200
            && fb.contains("class=\"modal\"")
            && fb.contains("View Inventory")
            && !fb.contains("class=\"sidebar\"");
        let full = admin.get(&url).send().await?;
        let (pc, pb) = (full.status().as_u16(), full.text().await.unwrap_or_default());
        let full_ok = pc == 200 && pb.contains("class=\"sidebar\"");
        (fc, frag_ok, pc, full_ok)
    } else {
        (0, false, 0, false)
    };
    p.check(
        "[ADX3] modal fragment (HX-Request) -> chrome + inventory action, no shell",
        adx3.1,
        format!("frag_code={} ok={}", adx3.0, adx3.1),
    );
    p.check(
        "[ADX3b] no-HX-Request same URL -> full page (no-JS degradation)",
        adx3.3,
        format!("full_code={} ok={}", adx3.2, adx3.3),
    );

    // [AD5] admin.action durable trail: >=2 asyncevents rows AND audit.log has them.
    let ad5_events: Option<i64> =
        sqlx::query_scalar("SELECT count(*) FROM asyncevents.events WHERE topic='admin.action'")
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
    let ad5_audit: Option<i64> = sqlx::query_scalar("SELECT count(*) FROM audit.log WHERE topic='admin.action'")
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();
    p.check(
        "[AD5] admin.action durable trail",
        ad5_events.map(|e| e >= 2).unwrap_or(false) && ad5_audit.map(|a| a >= 1).unwrap_or(false),
        format!("events={ad5_events:?} audit={ad5_audit:?}"),
    );

    // --- [AD6a] The configurator session the admin panel checks below post through (the
    // apikeys checks AD3b-AD6i live in `apikeys_admin_checks`). A long-timeout, cookie-bearing,
    // redirect-none client drives them sequentially — never a shell-loop / short-timeout client
    // that could resurrect the AD2b/AD2c deadlock class.
    let cfg = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .cookie_store(true)
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let cfg_login = cfg
        .post(format!("{g}/admin/login"))
        .form(&[("username", "proofadmin"), ("password", "proofpass")])
        .send()
        .await?;
    p.check(
        "[AD6a] configurator admin session",
        cfg_login.status().as_u16() == 303,
        cfg_login.status(),
    );

    // --- Audit ledger (F pulls six subscriptions from the shared log). ---
    // [AU1] character.created + character.deleted recorded for the Batch B character.
    if let Some(cid) = &created_cid {
        let created = poll_count(
            pool,
            "SELECT count(*) FROM audit.log WHERE topic='character.created' AND payload->>'character_id'=$1",
            cid,
            1,
        )
        .await;
        let deleted = poll_count(
            pool,
            "SELECT count(*) FROM audit.log WHERE topic='character.deleted' AND payload->>'character_id'=$1",
            cid,
            1,
        )
        .await;
        p.check(
            "[AU1] audit character.created + deleted",
            created && deleted,
            format!("cid={cid}"),
        );
    }
    // [AU2] user.registered recorded for the registered user.
    if let Some(pid) = &user_id {
        let reg = poll_count(
            pool,
            "SELECT count(*) FROM audit.log WHERE topic='user.registered' AND payload->>'user_id'=$1",
            pid,
            1,
        )
        .await;
        p.check("[AU2] audit user.registered", reg, format!("pid={pid}"));
    }
    // [AU3]-[AU5] (the Audit log page and dashboard panel) live in `audit_admin_checks`.

    // --- Scheduler: data-driven schedule fires durably; audit pulls scheduler.fired. ---
    // [SC0] seed an immediately-due 2s schedule (epoch last_fired).
    sqlx::query("DELETE FROM asyncevents.events WHERE topic='scheduler.fired' AND payload->>'name'='proof-tick'")
        .execute(pool)
        .await
        .ok();
    sqlx::query("INSERT INTO scheduler.schedules (name, interval_seconds, last_fired) VALUES ('proof-tick', 2, to_timestamp(0)) ON CONFLICT (name) DO UPDATE SET interval_seconds=2, last_fired=to_timestamp(0)").execute(pool).await.ok();
    // [SC1] proof-tick fires durably AND audit's prune subscription cursor advances past it.
    let sc = {
        let mut ok = false;
        for _ in 0..30 {
            let fired: Option<i64> = sqlx::query_scalar("SELECT count(*) FROM asyncevents.events WHERE topic='scheduler.fired' AND payload->>'name'='proof-tick'").fetch_optional(pool).await.ok().flatten();
            let consumed: Option<i64> = sqlx::query_scalar("SELECT count(*) FROM asyncevents.subscriptions s, asyncevents.events e WHERE s.subscription_id='audit.prune-on-scheduler.v1' AND e.topic='scheduler.fired' AND e.payload->>'name'='proof-tick' AND (s.cursor_generation, s.cursor_xid, s.cursor_tie) >= (e.generation, e.producer_xid, e.tie_breaker)").fetch_optional(pool).await.ok().flatten();
            if fired.map(|f| f >= 1).unwrap_or(false) && consumed.map(|c| c >= 1).unwrap_or(false) {
                ok = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        ok
    };
    p.check("[SC1] scheduler.fired proof-tick + audit cursor advanced", sc, "");

    // --- Token prune: scheduler fires accounts-sessions-prune; D prunes on delivery. ---
    // [SP0] plant a throwaway user (the family's FK needs a real one), a dev-client token
    // family whose access token expired a day ago and that holds no refresh token (a family
    // that no longer grants), and a user revocation that expired a day ago.
    // Claims the handle in the same statement: a `users` row without one is exactly what
    // accounts' migrate refuses to boot on, and the monolith re-run migrates this DB again.
    let sp_pid: Option<String> = sqlx::query_scalar("WITH h AS (INSERT INTO accounts.handles (display_name_lower, discriminator, user_id) VALUES (lower($1), '0001', gen_random_uuid()) RETURNING user_id, discriminator) INSERT INTO accounts.users (id, display_name, discriminator) SELECT h.user_id, $1, h.discriminator FROM h RETURNING id::text")
        .bind(format!("prune-proof-{suffix}")).fetch_optional(pool).await.ok().flatten();
    let sp_family: Option<String> = match &sp_pid {
        Some(pid) => sqlx::query_scalar(
            "INSERT INTO accounts.token_families (id, user_id, client_id, access_expires_at) \
             VALUES (gen_random_uuid(), $1::uuid, $2, now() - interval '1 day') RETURNING id::text",
        )
        .bind(pid)
        .bind(accountsapi::DEV_GAME_CLIENT_ID)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten(),
        None => None,
    };
    let sp_revocation: Option<String> = match &sp_pid {
        Some(pid) => sqlx::query_scalar(
            "INSERT INTO accounts.token_revocations (user_id, revoked_at, expires_at) \
             VALUES ($1::uuid, now() - interval '2 days', now() - interval '1 day') RETURNING id::text",
        )
        .bind(pid)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten(),
        None => None,
    };
    if let (Some(family), Some(revocation)) = (&sp_family, &sp_revocation) {
        // [SP1] force the seeded prune schedule due NOW.
        sqlx::query(
            "UPDATE scheduler.schedules SET last_fired = to_timestamp(0) WHERE name = 'accounts-sessions-prune'",
        )
        .execute(pool)
        .await
        .ok();
        // [SP2] poll until D's prune handler removes both expired rows (durable H -> D).
        let family_gone = poll_count(
            pool,
            "SELECT count(*) FROM accounts.token_families WHERE id::text = $1",
            family,
            0,
        )
        .await;
        let revocation_gone = poll_count(
            pool,
            "SELECT count(*) FROM accounts.token_revocations WHERE id::text = $1",
            revocation,
            0,
        )
        .await;
        p.check(
            "[SP2] expired token family and revocation pruned (scheduler -> accounts)",
            family_gone && revocation_gone,
            format!("family_gone={family_gone} revocation_gone={revocation_gone}"),
        );
    } else {
        p.check(
            "[SP0] plant throwaway user, expired token family and expired revocation",
            false,
            format!("user={sp_pid:?} family={sp_family:?} revocation={sp_revocation:?}"),
        );
    }

    // --- Wallet ---------------------------------------------------------------------
    // [WL1]/[WL2] are the user-facing reads through gateway-svc (auth = "user", so a
    // real bearer AND the user-facing api key). [WL3]-[WL6] drive the money path on the
    // topology that is actually at risk: gateway-svc (/admin passthrough) -> admin-svc
    // (session + CSRF, renders the REMOTE form fetched over the edge) -> `admin.adminSubmit`
    // -> wallet-svc, which runs `apply_submit` store-local. [WL7] is the durable
    // cross-process grant (accounts-svc emits -> wallet-svc consumes).
    if let Some(tok) = &token {
        // [WL1] the catalog. The dev seed guarantees the CODES `gold`/`gems` exist; their
        // display_name/kind are operator data that permanently drifts once the admin form
        // is used (the seed is insert-if-absent), so nothing here asserts them.
        let wl1 = ctx
            .http
            .get(format!("{g}/wallet/currencies"))
            .header("X-Api-Key", "dev-key-client")
            .header("Authorization", format!("Bearer {tok}"))
            .send()
            .await?;
        let (wl1_code, wl1_body) = (wl1.status().as_u16(), wl1.text().await.unwrap_or_default());
        p.check(
            "[WL1] GET /wallet/currencies -> 200 + seeded gold/gems",
            wl1_code == 200 && wl1_body.contains("\"gold\"") && wl1_body.contains("\"gems\""),
            format!("code={wl1_code}"),
        );

        // [WL2] the caller's OWN balances, keyed by the gateway-verified identity — never a
        // body/query field, so a 200 carrying a JSON array is the whole contract here.
        let wl2 = ctx
            .http
            .get(format!("{g}/wallet/me"))
            .header("X-Api-Key", "dev-key-client")
            .header("Authorization", format!("Bearer {tok}"))
            .send()
            .await?;
        let wl2_code = wl2.status().as_u16();
        let wl2_body: serde_json::Value = wl2.json().await.unwrap_or(serde_json::Value::Null);
        p.check(
            "[WL2] GET /wallet/me (Bearer) -> 200 + balance array",
            wl2_code == 200 && wl2_body.is_array(),
            format!("code={wl2_code} body={wl2_body}"),
        );
    }

    // The admin money assertions grant to a fresh GUEST: the portal refuses a grant to a uuid
    // naming no user, and a registered user would ALSO receive [WL7]'s starter grant, so
    // [WL5]'s event count would no longer be exactly the grants made here.
    let wl_user = grant_target(ctx, &g).await?;

    // [WL3] THE cross-process mutating proof: the grant is applied by wallet-svc, in its own
    // process, from a form rendered and posted by admin-svc.
    let (wl_csrf, wl_idem, _) = wallet_form(&cfg, &g).await?;
    let wl3 = cfg
        .post(format!("{g}/admin/wallet"))
        .form(&[
            ("_csrf", wl_csrf.as_str()),
            ("_idem_grant", wl_idem.as_str()),
            ("_action", "grant"),
            ("user_id", wl_user.as_str()),
            ("currency", "gold"),
            ("amount", "250"),
            ("reason", "splitproof grant"),
        ])
        .send()
        .await?;
    let wl3_code = wl3.status().as_u16();
    let wl3_row = poll_count(
        pool,
        "SELECT count(*) FROM wallet.balances \
          WHERE user_id::text=$1 AND currency='gold' AND amount=250",
        &wl_user,
        1,
    )
    .await;
    p.check(
        "[WL3] remote admin grant -> 303 + wallet.balances 250 (admin-svc -> wallet-svc)",
        wl3_code == 303 && wl3_row,
        format!("status={wl3_code} balance_row={wl3_row} pid={wl_user}"),
    );

    // [WL4] a SECOND grant accumulates — from a SECOND render, because the key is minted per
    // render: replaying the first key with a different amount is the 409 arm, not a movement.
    let (wl_csrf, wl_idem, _) = wallet_form(&cfg, &g).await?;
    let wl4 = cfg
        .post(format!("{g}/admin/wallet"))
        .form(&[
            ("_csrf", wl_csrf.as_str()),
            ("_idem_grant", wl_idem.as_str()),
            ("_action", "grant"),
            ("user_id", wl_user.as_str()),
            ("currency", "gold"),
            ("amount", "150"),
            ("reason", "splitproof top-up"),
        ])
        .send()
        .await?;
    let wl4_code = wl4.status().as_u16();
    let wl4_row = poll_count(
        pool,
        "SELECT count(*) FROM wallet.balances \
          WHERE user_id::text=$1 AND currency='gold' AND amount=400",
        &wl_user,
        1,
    )
    .await;
    p.check(
        "[WL4] second grant with a fresh key -> 303 + balance 400",
        wl4_code == 303 && wl4_row,
        format!("status={wl4_code} balance_row={wl4_row}"),
    );

    // [WL5] the durable side: both movements' `wallet.changed` reach audit's raw sink.
    let wl5 = poll_count(
        pool,
        "SELECT count(*) FROM audit.log WHERE topic='wallet.changed' AND payload->>'user_id'=$1",
        &wl_user,
        2,
    )
    .await;
    let wl5_rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit.log WHERE topic='wallet.changed' AND payload->>'user_id'=$1")
            .bind(&wl_user)
            .fetch_one(pool)
            .await
            .unwrap_or(-1);
    p.check(
        "[WL5] wallet.changed reaches audit.log (2 movements)",
        wl5,
        format!("rows={wl5_rows} want=2"),
    );

    // [WL6] a revoke past the balance. The portal answers 200 WITH THE VERDICT RENDERED —
    // `render_conflict` hard-codes a "reload the page" remedy and drops the domain text, so
    // wallet reserves that arm for an idempotency conflict (where a fresh render IS the
    // remedy) and lets a money verdict ride the error card. The proof is therefore the exact
    // message plus an UNCHANGED balance; a status-code assertion would say nothing here.
    let (wl_csrf, _, wl_idem_revoke) = wallet_form(&cfg, &g).await?;
    let wl6 = cfg
        .post(format!("{g}/admin/wallet"))
        .form(&[
            ("_csrf", wl_csrf.as_str()),
            ("_idem_revoke", wl_idem_revoke.as_str()),
            ("_action", "revoke"),
            ("user_id", wl_user.as_str()),
            ("currency", "gold"),
            ("amount", "999999"),
            ("reason", "splitproof over-revoke"),
        ])
        .send()
        .await?;
    let wl6_code = wl6.status().as_u16();
    let wl6_body = wl6.text().await.unwrap_or_default();
    let wl6_balance: Option<i64> =
        sqlx::query_scalar("SELECT amount FROM wallet.balances WHERE user_id::text=$1 AND currency='gold'")
            .bind(&wl_user)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
    p.check(
        "[WL6] over-revoke -> verdict card 'insufficient funds', balance unchanged at 400",
        wl6_code == 200
            && wl6_body.contains("save failed: movement rejected: insufficient funds or balance ceiling exceeded")
            && wl6_balance == Some(400),
        format!("code={wl6_code} balance={wl6_balance:?}"),
    );

    // [WL7] the durable cross-process grant: accounts-svc emits `user.registered`,
    // wallet-svc's subscription consumes it, reads the config knobs seeded pre-spawn and
    // credits inside the DELIVERY transaction. One assertion, three seams.
    let wl7_email = format!("wallet-{suffix}@test.local");
    match register_capture(ctx, &g, &wl7_email, "W").await {
        Ok((wl7_pid, _)) => {
            let credited = poll_count(
                pool,
                "SELECT count(*) FROM wallet.balances \
                  WHERE user_id::text=$1 AND currency='gold' AND amount=100",
                &wl7_pid,
                1,
            )
            .await;
            // The DETERMINISTIC key is what makes a redelivery a no-op, so it is asserted by
            // being the thing looked up.
            let keyed = poll_count(
                pool,
                "SELECT count(*) FROM wallet.ledger WHERE idempotency_key = 'starter:' || $1",
                &wl7_pid,
                1,
            )
            .await;
            p.check(
                "[WL7] a new registration receives the configured starter grant (100 gold)",
                credited && keyed,
                format!("pid={wl7_pid} credited={credited} keyed={keyed}"),
            );
        }
        Err(e) => p.check("[WL7a] register a user for the starter grant", false, format!("{e:#}")),
    }

    // --- Notifications inbox ---------------------------------------------------------
    // The module consumes only — nothing it shows is produced in its own process — so the
    // topology at risk is exactly the one this harness boots. [NT1]-[NT3] drive the user
    // ops through gateway-svc and the operator write through the /admin passthrough;
    // [NT4] and [NT6] are the two durable fan-ins, each crossing from a DIFFERENT producer
    // process (wallet-svc, accounts-svc) into notifications-svc.
    //
    // Every inbox assertion is driven by a GUEST: a guest receives no starter grant
    // ([WL8]), so a fresh guest's inbox is empty BY CONSTRUCTION and stays empty. The same
    // assertion on a registered user would merely be racing that user's own grant
    // notification, and would pass for the wrong reason.
    let (nt_guest_code, nt_guest) = create_guest(ctx, &g).await?;

    // [NT1] the read op itself, end to end: gateway-svc verifies the bearer and the
    // user-facing api key, dispatches `notifications.list` Remote over the mTLS edge, and
    // notifications-svc answers its own store. An empty page must be `items: []` WITH an
    // empty `next_cursor` — a non-empty cursor on an empty page is the paging bug that
    // makes a client loop forever.
    let (nt1_code, nt1_items, nt1_cursor) = inbox_page(ctx, &g, &nt_guest.token, "", 0).await?;
    p.check(
        "[NT1] POST /notifications/list (fresh guest) -> 200 + empty page, empty cursor",
        nt_guest_code == 201 && nt1_code == 200 && nt1_items.is_empty() && nt1_cursor.is_empty(),
        format!(
            "guest={nt_guest_code} code={nt1_code} items={} cursor={nt1_cursor:?}",
            nt1_items.len()
        ),
    );

    // [NT2] operator mail over the REMOTE submit path: gateway-svc (/admin passthrough) ->
    // admin-svc (session + CSRF, form rendered from `admin.adminData`) -> `admin.adminSubmit`
    // over QUIC -> notifications-svc, which owns the only insert. The row is asserted in
    // `notifications.messages` because the durable half is the point of the write.
    //
    // The URL is `/admin/inbox`, NOT `/admin/notifications`: the portal routes a page on
    // `slugify(label)`, and `slugify` is private to `modules/admin`, so the module's
    // `ADMIN_SLUG` has NO mechanical pin anywhere in the tree — a live request on the real
    // URL is the only thing that can catch it drifting. The Users row-menu href is
    // checked from the SAME render for the same reason: a self-link built from the item id
    // would 404 and no gate would say so.
    let nt2_title = format!("Operator mail {suffix}");
    let (nt2_csrf, nt2_idem) = inbox_form(&cfg, &g).await?;
    let nt2 = cfg
        .post(format!("{g}/admin/inbox"))
        .form(&[
            ("_csrf", nt2_csrf.as_str()),
            ("_idem_send", nt2_idem.as_str()),
            ("_action", "send-mail"),
            ("user_id", nt_guest.user_id.as_str()),
            ("title", nt2_title.as_str()),
            ("body", "sent by splitproof"),
        ])
        .send()
        .await?;
    let nt2_code = nt2.status().as_u16();
    // The submit is synchronous (the 303 follows the committed write), so this is a direct
    // read, never a poll: polling here would let a write that lands LATE still pass.
    let nt2_rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM notifications.messages \
          WHERE user_id = $1::uuid AND kind = 'operator.mail' AND title = $2",
    )
    .bind(&nt_guest.user_id)
    .bind(&nt2_title)
    .fetch_one(pool)
    .await
    .unwrap_or(-1);
    let nt2_users = cfg
        .get(format!("{g}/admin/users"))
        .send()
        .await?
        .text()
        .await
        .unwrap_or_default();
    let nt2_href = nt2_users.contains("View Inbox") && nt2_users.contains("href=\"/admin/inbox?user=");
    let nt2_page = cfg
        .get(format!("{g}/admin/inbox?user={}", nt_guest.user_id))
        .send()
        .await?;
    let (nt2_page_code, nt2_page_body) = (nt2_page.status().as_u16(), nt2_page.text().await.unwrap_or_default());
    p.check(
        "[NT2] remote operator mail -> 303 + notifications.messages row; /admin/inbox slug resolves",
        nt2_code == 303 && nt2_rows == 1 && nt2_href && nt2_page_code == 200 && nt2_page_body.contains(&nt2_title),
        format!(
            "submit={nt2_code} rows={nt2_rows} users_href={nt2_href} \
             drilldown={nt2_page_code} shows_title={}",
            nt2_page_body.contains(&nt2_title)
        ),
    );

    // [NT2b] the REJECTION half of the remote submit, which is different code from the local
    // one: `Rejection::into_local` builds an `adminapi::SubmitError`, `Rejection::into_ops`
    // builds a typed `opsapi::Error` that crosses the edge and is re-classified by admin-svc.
    // Only the split runs the second mapping, and only the status CLASS proves it: the
    // portal turns `Status::NotFound` into 405 "not editable" (its graceful-absent contract
    // for a peer with no write surface), so a rejection that collapsed to `NotFound` would
    // silently degrade this page to read-only while hiding the domain verdict. Resubmitting
    // THIS render's key with an EDITED body is `Sent::KeyReused` -> `Rejection::Stale` ->
    // `Error::conflict`; 409 with the stale-form card is the only answer that is neither the
    // read-only degradation nor a masked success. Run before [NT3] deletes the row: the
    // reused key must find its original message still there to compare against.
    let nt2b = cfg
        .post(format!("{g}/admin/inbox"))
        .form(&[
            ("_csrf", nt2_csrf.as_str()),
            ("_idem_send", nt2_idem.as_str()),
            ("_action", "send-mail"),
            ("user_id", nt_guest.user_id.as_str()),
            ("title", nt2_title.as_str()),
            ("body", "edited after sending"),
        ])
        .send()
        .await?;
    let nt2b_code = nt2b.status().as_u16();
    let nt2b_body = nt2b.text().await.unwrap_or_default();
    let nt2b_rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM notifications.messages \
          WHERE user_id = $1::uuid AND kind = 'operator.mail'",
    )
    .bind(&nt_guest.user_id)
    .fetch_one(pool)
    .await
    .unwrap_or(-1);
    p.check(
        "[NT2b] remote resubmit of an edited form -> 409 stale card (not 405 read-only), no second row",
        nt2b_code == 409 && nt2b_body.contains("This form is stale. Reload the page and try again.") && nt2b_rows == 1,
        format!(
            "code={nt2b_code} stale_card={} rows={nt2b_rows}",
            nt2b_body.contains("This form is stale. Reload the page and try again.")
        ),
    );

    // [NT2c] the operator half of the tolerant `::uuid` cast, over the wire. A mistyped
    // user id reaches the insert authority, comes back `22P02` and is mapped to
    // `Rejection::Rejected` -> `Error::invalid`, which admin-svc renders as the page's error
    // card carrying the DOMAIN message — 405 would mean the rejection collapsed to
    // `NotFound`, and a missing message would mean the operator was told nothing actionable.
    // KNOWN GAP: `Status::Invalid` and `Status::Internal` are indistinguishable at this
    // surface — the portal renders both as the same card — so this pins the message and the
    // absence of a row, not the 400-vs-500 split, which nothing observable carries.
    let nt2c_title = format!("Bad user id {suffix}");
    let (nt2c_csrf, nt2c_idem) = inbox_form(&cfg, &g).await?;
    let nt2c = cfg
        .post(format!("{g}/admin/inbox"))
        .form(&[
            ("_csrf", nt2c_csrf.as_str()),
            ("_idem_send", nt2c_idem.as_str()),
            ("_action", "send-mail"),
            ("user_id", "oops"),
            ("title", nt2c_title.as_str()),
            ("body", "should never be stored"),
        ])
        .send()
        .await?;
    let nt2c_code = nt2c.status().as_u16();
    let nt2c_body = nt2c.text().await.unwrap_or_default();
    let nt2c_rows: i64 = sqlx::query_scalar("SELECT count(*) FROM notifications.messages WHERE title = $1")
        .bind(&nt2c_title)
        .fetch_one(pool)
        .await
        .unwrap_or(-1);
    let nt2c_card = nt2c_body.contains("save failed: user_id is not a valid uuid");
    p.check(
        "[NT2c] remote submit with a malformed user_id -> domain error card, no row",
        nt2c_code == 200 && nt2c_card && nt2c_rows == 0,
        format!("code={nt2c_code} card={nt2c_card} rows={nt2c_rows}"),
    );

    // [NT3] the user's own lifecycle on that row: list (it is unread), mark it read, then
    // delete it twice. The SECOND delete is the assertion that matters — `delete` is
    // deliberately NOT `#[retry_safe]`, so a replay after a successful delete must be a 404,
    // and a handler that answered 204 for an absent row would be indistinguishable from a
    // working one without it.
    let (nt3_code, nt3_items, _) = inbox_page(ctx, &g, &nt_guest.token, "", 0).await?;
    let nt3_id = nt3_items
        .first()
        .and_then(|i| i.get("id"))
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let nt3_unread = nt3_items
        .first()
        .and_then(|i| i.get("read_at"))
        .and_then(|v| v.as_str())
        == Some("");
    let (nt3_read, nt3_read_at, nt3_del1, nt3_del2, nt3_gone) = if nt3_id.is_empty() {
        (0, 0, 0, 0, -1)
    } else {
        let read = inbox_status(
            ctx,
            &g,
            &nt_guest.token,
            reqwest::Method::POST,
            &format!("/notifications/{nt3_id}/read"),
        )
        .await?;
        let read_at: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM notifications.messages WHERE id = $1::uuid AND read_at IS NOT NULL",
        )
        .bind(&nt3_id)
        .fetch_one(pool)
        .await
        .unwrap_or(-1);
        let del1 = inbox_status(
            ctx,
            &g,
            &nt_guest.token,
            reqwest::Method::DELETE,
            &format!("/notifications/{nt3_id}"),
        )
        .await?;
        let del2 = inbox_status(
            ctx,
            &g,
            &nt_guest.token,
            reqwest::Method::DELETE,
            &format!("/notifications/{nt3_id}"),
        )
        .await?;
        let gone: i64 = sqlx::query_scalar("SELECT count(*) FROM notifications.messages WHERE id = $1::uuid")
            .bind(&nt3_id)
            .fetch_one(pool)
            .await
            .unwrap_or(-1);
        (read, read_at, del1, del2, gone)
    };
    p.check(
        "[NT3] list -> unread row; markRead 204 + read_at set; delete 204 then 404, row gone",
        nt3_code == 200
            && nt3_items.len() == 1
            && nt3_unread
            && nt3_read == 204
            && nt3_read_at == 1
            && nt3_del1 == 204
            && nt3_del2 == 404
            && nt3_gone == 0,
        format!(
            "list={nt3_code} items={} unread={nt3_unread} read={nt3_read} read_at_rows={nt3_read_at} \
             delete={nt3_del1} replay={nt3_del2} remaining={nt3_gone}",
            nt3_items.len()
        ),
    );

    // [NT4] THE cross-process fan-in. An operator grant on the wallet page is applied by
    // wallet-svc, which appends `wallet.changed` to the shared log inside its own
    // transaction; notifications-svc — a different OS process, with its own subscription
    // cursor — pulls it and writes the inbox row in the DELIVERY transaction. Neither
    // process knows the other exists. A fresh guest of its own keeps this independent of
    // [WL3]/[WL4]'s balances, and the wait is a bounded poll on the ROW, never a sleep.
    let nt4_user = grant_target(ctx, &g).await?;
    let (nt4_csrf, nt4_idem, _) = wallet_form(&cfg, &g).await?;
    let nt4 = cfg
        .post(format!("{g}/admin/wallet"))
        .form(&[
            ("_csrf", nt4_csrf.as_str()),
            ("_idem_grant", nt4_idem.as_str()),
            ("_action", "grant"),
            ("user_id", nt4_user.as_str()),
            ("currency", "gold"),
            ("amount", "70"),
            ("reason", "splitproof notification fan-in"),
        ])
        .send()
        .await?;
    let nt4_code = nt4.status().as_u16();
    let nt4_row = poll_count(
        pool,
        "SELECT count(*) FROM notifications.messages \
          WHERE user_id::text = $1 AND kind = 'wallet.credit'",
        &nt4_user,
        1,
    )
    .await;
    p.check(
        "[NT4] wallet-svc grant -> wallet.changed -> notifications-svc inbox row (cross-process)",
        nt4_code == 303 && nt4_row,
        format!("grant={nt4_code} inbox_row={nt4_row} pid={nt4_user}"),
    );

    // [NT5] the keyset walk through the production read path. Rows are SEEDED in SQL (the
    // write paths are [NT2]/[NT4]'s job) at more than DEFAULT_PAGE_LIMIT, in colliding
    // `created_at` groups of three, then walked with a page size that divides neither the
    // total nor the groups. The proof is the exact sequence: equality with the DB's own
    // keyset order catches a duplicate, a dropped row and a re-ordered tie in one compare,
    // and termination is on an EMPTY cursor, with a page cap so a cursor that never
    // exhausts fails loudly instead of hanging.
    const NT5_ROWS: i64 = 30;
    const NT5_LIMIT: i64 = 7;
    const NT5_MAX_PAGES: usize = 12;
    let (nt5_guest_code, nt5_guest) = create_guest(ctx, &g).await?;
    let nt5_seeded = seed_inbox_rows(pool, &nt5_guest.user_id, NT5_ROWS).await?;
    let mut nt5_seen: Vec<String> = Vec::new();
    let mut nt5_cursor = String::new();
    let mut nt5_pages = 0usize;
    let mut nt5_exhausted = false;
    let mut nt5_bad_code: Option<u16> = None;
    while nt5_pages < NT5_MAX_PAGES {
        let (code, items, next) = inbox_page(ctx, &g, &nt5_guest.token, &nt5_cursor, NT5_LIMIT).await?;
        nt5_pages += 1;
        if code != 200 {
            nt5_bad_code = Some(code);
            break;
        }
        nt5_seen.extend(
            items
                .iter()
                .filter_map(|i| i.get("id").and_then(|v| v.as_str()).map(str::to_string)),
        );
        if next.is_empty() {
            nt5_exhausted = true;
            break;
        }
        nt5_cursor = next;
    }
    let mut nt5_unique = nt5_seen.clone();
    nt5_unique.sort();
    nt5_unique.dedup();
    p.check(
        "[NT5] cursor walk over 30 rows -> every id exactly once, in keyset order, cursor exhausts",
        nt5_guest_code == 201
            && nt5_bad_code.is_none()
            && nt5_exhausted
            && nt5_seen.len() == NT5_ROWS as usize
            && nt5_unique.len() == nt5_seen.len()
            && nt5_seen == nt5_seeded,
        format!(
            "pages={nt5_pages} exhausted={nt5_exhausted} bad_code={nt5_bad_code:?} \
             seen={} unique={} seeded={} order_matches={}",
            nt5_seen.len(),
            nt5_unique.len(),
            nt5_seeded.len(),
            nt5_seen == nt5_seeded
        ),
    );

    // [NT6] the SECOND fan-in topic, which otherwise ships with no split proof at all. A
    // guest linking its first real identity makes accounts-svc emit durable
    // `user.promoted` inside the link transaction; notifications-svc pulls it on a
    // SEPARATE subscription from [NT4]'s and writes the welcome row. Two topics, two
    // producer processes, one consumer — proving [NT4] alone would leave this half
    // monolith-only by omission.
    let (nt6_guest_code, nt6_guest) = create_guest(ctx, &g).await?;
    let nt6_credential = idp.token(&format!("nt6-epic-{suffix}"))?;
    let (nt6_link, _) = link_identity(ctx, &g, &nt6_guest.token, "epic", &nt6_credential).await?;
    let nt6_row = poll_count(
        pool,
        "SELECT count(*) FROM notifications.messages \
          WHERE user_id::text = $1 AND kind = 'account.promoted'",
        &nt6_guest.user_id,
        1,
    )
    .await;
    p.check(
        "[NT6] accounts-svc promotion -> user.promoted -> notifications-svc inbox row",
        nt6_guest_code == 201 && nt6_link == 200 && nt6_row,
        format!(
            "guest={nt6_guest_code} link={nt6_link} inbox_row={nt6_row} pid={}",
            nt6_guest.user_id
        ),
    );

    // --- Outbound mail ---------------------------------------------------------------
    // The durable ingress is the seam at risk: the producer is anything at all (here, this
    // harness, through the plane's own SQL writer) and the consumer is mail-svc, a process
    // that shares nothing with it. [ML3]/[ML4] add the operator faces, which in the split
    // are `admin.adminData`/`admin.adminSubmit` hops from admin-svc into mail-svc.
    mail_assertions(
        ctx,
        pool,
        p,
        &g,
        &format!("http://127.0.0.1:{}", ctx.http_port("mail-svc")),
        &cfg,
        "",
    )
    .await?;
    mail_prune_assertion(pool, p).await?;

    // --- The push hub. Runs BEFORE the rate-limit burst below: `[PH4]`/`[PH5]` open six
    // sockets through the front door, and `[RL1]`'s deliberate 60-request burst would
    // otherwise still be draining the shared 127.0.0.1 bucket when they upgrade.
    push_assertions(
        ctx,
        pool,
        p,
        &g,
        &cfg,
        Some(
            format!(
                "127.0.0.1:{}",
                ctx.service("gateway-svc").edge_port.context("gateway edge port")?
            )
            .parse()
            .context("gateway edge address")?,
        ),
        "",
    )
    .await?;

    // --- Federated providers, guest promotion and refresh rotation, through gateway-svc
    // (G -> accounts-svc over the mTLS edge; the promotion's durable event crosses to
    // audit-svc and wallet-svc). Re-run verbatim against the monolith below.
    federated_assertions(ctx, pool, &g, idp, p, "").await?;

    // --- The social graph. Four seams in one flow, all of them split-only: the ops are
    // Remote-dispatched to friends-svc, its `accountsapi::Directory` stub is a second edge
    // hop, `friend.accepted` fans out to audit-svc and notifications-svc through the durable
    // log, and admin-svc renders the page from friends-svc over `admin.adminData`.
    friends_assertions(ctx, pool, p, &g, &cfg, "").await?;

    // --- Social groups. The same four seams plus a fifth the friends pass has none of: a
    // WIRE-ONLY capability that must be reachable on groups-svc's internal edge and absent
    // from both front-door planes. `[GR6]`'s sweep crosses three processes (scheduler-svc
    // fires, the durable log carries it, groups-svc deletes).
    groups_assertions(
        ctx,
        pool,
        p,
        &g,
        &cfg,
        Some(
            format!(
                "127.0.0.1:{}",
                ctx.service("groups-svc").edge_port.context("groups edge port")?
            )
            .parse()
            .context("groups edge address")?,
        ),
        "",
    )
    .await?;

    storage_checks::assertions(ctx, pool, p, &g, "").await?;
    characters_admin_checks::assertions(ctx, pool, p, &g, &cfg, "").await?;
    inventory_admin_checks::assertions(ctx, pool, p, &g, &cfg, "").await?;
    friends_admin_checks::assertions(ctx, pool, p, &g, &cfg, "").await?;
    groups_admin_checks::assertions(ctx, pool, p, &g, &cfg, "").await?;
    // Boxed: keeps `run`'s future small.
    Box::pin(storage_admin_checks::assertions(ctx, pool, p, &g, &cfg, "")).await?;
    // Boxed inside `assertions`, out of line: see its doc.
    notifications_admin_checks::assertions(ctx, pool, p, &g, &cfg, "").await?;
    apikeys_admin_checks::assertions(ctx, pool, p, &g, &cfg, "").await?;
    Box::pin(tracker_admin_checks::assertions(ctx, pool, p, &g, &cfg, "")).await?;
    // Boxed: keeps `run`'s future small.
    Box::pin(scheduler_admin_checks::assertions(ctx, pool, p, &g, &cfg, "")).await?;
    Box::pin(audit_admin_checks::assertions(ctx, pool, p, &g, &cfg, "")).await?;
    wallet_ledger_checks::assertions(ctx, pool, p, &g, &cfg, "").await?;
    // Boxed: keeps `run`'s future small.
    Box::pin(accounts_admin_checks::assertions(ctx, pool, p, &g, &cfg, "")).await?;
    Box::pin(accounts_token_checks::assertions(ctx, pool, p, &g, &cfg, "")).await?;
    // [AG1]-[AG6] agent accounts: createAgent/listAgents on accounts-svc's edge, and tracker-svc
    // asking accounts-svc's `parents_of` for an agent's owner (split only: the wire is the risk).
    Box::pin(agent_accounts_checks::assertions(ctx, pool, p, &g, "")).await?;
    // The hosted sign-in through gateway-svc -> accounts-svc and the per-IP sign-in bucket; its
    // bursts run last in the pass (see the module doc).
    Box::pin(accounts_browser_checks::assertions(ctx, pool, p, &g, &cfg, "")).await?;
    // [OC1]-[OC11] the OIDC authorization code flow: /authorize, /token and /revoke through
    // gateway-svc's passthrough into accounts-svc, /accounts/refresh dispatched to it, and every
    // bearer checked by gateway-svc's own verifier.
    Box::pin(oidc_code_checks::assertions(ctx, pool, p, &g, &cfg, "")).await?;
    // [DG1]-[DG8] the OIDC device authorization grant: /device_authorization, /token and the
    // approval pages through gateway-svc's passthrough into accounts-svc, every bearer checked by
    // gateway-svc's own verifier.
    Box::pin(oidc_device_checks::assertions(
        ctx,
        pool,
        p,
        &g,
        &cfg,
        processctl::PROOF_ACCOUNTS_ISSUER_SPLIT,
        "",
    ))
    .await?;

    // --- Parties over the multiplexed socket: every invoke is Remote-dispatched from
    // gateway-svc to party-svc, whose post-commit pushes cross the backplane back to the
    // sockets on gateway-svc, and its lease sweep runs in party-svc.
    party_assertions(ctx, pool, p, &g, &cfg, "").await?;

    // --- Account deletion and the purge fan-out. The op is Remote-dispatched to accounts-svc,
    // its `user.deleted` fans out over the durable log to every other consuming process, the
    // sweeps are driven by scheduler-svc's fire, and `[DL2e]` dials accounts-svc's internal edge
    // directly. `[DL4c]`'s cascade crosses two more processes (characters-svc emits,
    // inventory-svc consumes).
    deletion_assertions(
        ctx,
        pool,
        p,
        &g,
        Some(
            format!(
                "127.0.0.1:{}",
                ctx.service("accounts-svc").edge_port.context("accounts edge port")?
            )
            .parse()
            .context("accounts edge address")?,
        ),
        "",
    )
    .await?;
    party_checks::deletion_assertion(ctx, pool, p, &g, "").await?;

    // --- [AZ1e]-[AZ4e] the authz wire ops over authz-svc's internal edge. Split-only: every
    // authz op is wire-only and the monolith hosts no internal edge; its half is the generated
    // glue over an in-process edge in `modules/authz/src/wire_tests.rs`.
    authz_checks::edge_assertions(
        ctx,
        pool,
        p,
        &g,
        format!(
            "127.0.0.1:{}",
            ctx.service("authz-svc").edge_port.context("authz edge port")?
        )
        .parse()
        .context("authz edge address")?,
    )
    .await;

    // --- [LO1]-[LO3e] lorehub's resource kind: lorehub-svc's /readyz (its declaration crossed its
    // authz stub), the declared row, and the lorehub catalog over authz-svc's internal edge.
    lorehub_checks::assertions(
        ctx,
        pool,
        p,
        &format!("http://127.0.0.1:{}", ctx.http_port("lorehub-svc")),
        &g,
        Some(
            format!(
                "127.0.0.1:{}",
                ctx.service("authz-svc").edge_port.context("authz edge port")?
            )
            .parse()
            .context("authz edge address")?,
        ),
        "",
    )
    .await;

    // --- [LX1]-[LX4] the Lore token exchange: lorehub-svc's resource-server declaration crossed its
    // authz stub, and the exchange through gateway-svc into accounts-svc crosses accounts-svc's
    // optional authz stub to authz-svc.
    let authz_edge = format!(
        "127.0.0.1:{}",
        ctx.service("authz-svc").edge_port.context("authz edge port")?
    )
    .parse()
    .context("authz edge address")?;
    Box::pin(lorehub_exchange_checks::assertions(
        ctx,
        pool,
        p,
        &g,
        &cfg,
        lorehub_exchange_checks::Topology::Split { authz_edge },
        "",
    ))
    .await;

    // --- [LU1]-[LU8] Lore's user_url: lore.user.v1 over h2c through gateway-svc's gRPC passthrough
    // into lorehub-svc, each token checked over accounts-svc's edge and the registry authorized over
    // lorehub-svc's authz stub.
    Box::pin(lorehub_user_checks::assertions(ctx, pool, p, &g, &cfg, "")).await;

    // --- [CC1]-[CC4] the client_credentials grant: the client's global role set through admin-svc
    // into authz-svc, which checks the client over accounts-svc's edge; the grant through
    // gateway-svc into accounts-svc and over its authz stub to authz-svc; the client delete's
    // client.deleted over the plane to authz-svc's purge.
    Box::pin(client_credentials_checks::assertions(ctx, pool, p, &g, &cfg, "")).await;

    // --- [LB1]-[LB3] the lorehub event bridge: lorehub-svc mints its service token from accounts-svc
    // over its edge, reads the fake loreserver, emits lorehub.* on the durable plane, and audit-svc's
    // sinks record them.
    Box::pin(lorehub_bridge_checks::assertions(
        pool,
        p,
        lore,
        processctl::PROOF_ACCOUNTS_ISSUER_SPLIT,
        "",
    ))
    .await;

    // --- [RV1]-[RV5] review: user ops through gateway-svc into review-svc, which reads grants
    // from authz-svc, handles from accounts-svc and heads from lorehub-svc over their edges; a target
    // push the lorehub-svc bridge emits drives review-svc's merge check through lorehub-svc's walk.
    Box::pin(review_checks::assertions(ctx, pool, p, lore, &g, "")).await;

    // --- [WH1]-[WH6] webhooks: user ops through gateway-svc into webhooks-svc, which asks authz-svc for
    // the caller's actions; lorehub-svc's bridge and review-svc emit dispatches on the durable plane,
    // webhooks-svc fans them out and its worker checks the creator over authz-svc before it dials.
    Box::pin(webhooks_checks::assertions(ctx, pool, p, lore, &g, "")).await;

    // --- [LP1]-[LP12] lorehub's user ops through gateway-svc's describe routes into lorehub-svc, which
    // asks authz-svc for the caller's actions and accounts-svc's directory for handles; publicList
    // with the API key alone; the lock reads over the fake loreserver's locks the bridge copied.
    Box::pin(lorehub_http_checks::assertions(ctx, pool, p, lore, &g, "")).await;

    // --- [AP1]-[AP3] profile display settings, own-sessions, and PAT exchange/revocation through
    // gateway-svc -> accounts-svc / lorehub-svc.
    Box::pin(accounts_profile_checks::assertions(ctx, pool, p, &g, &cfg, "")).await;

    // --- [TR1]-[TR12] tracker user ops, public reads, documents, milestones, saved views, commit bridge & purge.
    Box::pin(tracker_checks::assertions(ctx, pool, p, lore, &g, "")).await?;

    // --- [AZA1]-[AZA8] the authz admin page through admin-svc's `authz` peer into authz-svc,
    // its user cells labelled through admin-svc's `accounts` peer; the kind is declared over
    // authz-svc's internal edge.
    Box::pin(authz_admin_checks::assertions(
        ctx,
        pool,
        p,
        &g,
        &cfg,
        Some(
            format!(
                "127.0.0.1:{}",
                ctx.service("authz-svc").edge_port.context("authz edge port")?
            )
            .parse()
            .context("authz edge address")?,
        ),
        "",
    ))
    .await?;

    // --- The control-plane face's panel-refs cap, refused by accounts-svc's `LocalFace` on
    // its internal edge. Split-only: the monolith hosts no internal edge.
    panel_cap_assertions(
        ctx,
        p,
        format!(
            "127.0.0.1:{}",
            ctx.service("accounts-svc").edge_port.context("accounts edge port")?
        )
        .parse()
        .context("accounts edge address")?,
    )
    .await;

    // --- Metrics ---
    // [MX1] characters-svc /metrics -> 200 + http_requests_total (one recorded hit first).
    let characters_port = ctx.http_port("characters-svc");
    let _ = ctx
        .http
        .get(format!("http://127.0.0.1:{characters_port}/__metrics_probe"))
        .send()
        .await;
    let mx1 = ctx
        .http
        .get(format!("http://127.0.0.1:{characters_port}/metrics"))
        .send()
        .await?;
    let (mx1c, mx1b) = (mx1.status().as_u16(), mx1.text().await.unwrap_or_default());
    p.check(
        "[MX1] characters-svc /metrics -> http_requests_total",
        mx1c == 200 && mx1b.contains("http_requests_total"),
        format!("code={mx1c}"),
    );
    // [MX2] gateway-svc /metrics -> 200 + a per-op route label.
    let mx2 = ctx.http.get(format!("{g}/metrics")).send().await?;
    let (mx2c, mx2b) = (mx2.status().as_u16(), mx2.text().await.unwrap_or_default());
    p.check(
        "[MX2] gateway-svc /metrics -> http_requests_total + route label",
        mx2c == 200 && mx2b.contains("http_requests_total") && mx2b.contains("/leaderboard"),
        format!("code={mx2c}"),
    );

    // --- Rate limiting (gateway always-on 20rps/burst40; /healthz SkipInfra). ---
    // [RL1] 60 parallel /leaderboard -> >=1 429.
    let rl1 = burst_429(ctx, &format!("{g}/leaderboard"), Some("dev-key-client"), 60).await;
    p.check(
        "[RL1] 60 parallel /leaderboard -> >=1 429",
        rl1 >= 1,
        format!("429={rl1}"),
    );
    // [RL2] 60 parallel /healthz -> 0 429 (SkipInfra holds).
    let rl2 = burst_429(ctx, &format!("{g}/healthz"), None, 60).await;
    p.check("[RL2] 60 parallel /healthz -> 0 429", rl2 == 0, format!("429={rl2}"));
    // [RL3] pause -> bucket refills -> 200.
    tokio::time::sleep(Duration::from_millis(2500)).await;
    let rl3 = ctx
        .http
        .get(format!("{g}/leaderboard"))
        .header("X-Api-Key", "dev-key-client")
        .send()
        .await?;
    p.check(
        "[RL3] post-pause /leaderboard -> 200",
        rl3.status().as_u16() == 200,
        rl3.status(),
    );

    Ok(())
}

/// `[I-GATE]` — proves Step 1's impl-side `INVENTORY_DEV_GRANT` guard live in the
/// split, where `assertions` (fleet-wide `INVENTORY_DEV_GRANT=1`) structurally cannot:
/// drop ONLY the running inventory-svc, respawn it from the canonical named spec with
/// the flag stripped out, and prove a FULLY-AUTHED grant still 404s through gateway-svc.
async fn i_gate(ctx: &Ctx, fleet: &mut Vec<Running>, p: &mut Proof) -> Result<()> {
    println!("\n[splitproof] === [I-GATE] restart inventory-svc WITHOUT INVENTORY_DEV_GRANT ===");
    let idx = fleet
        .iter()
        .position(|running| running.name == "inventory-svc")
        .context("inventory-svc missing from fleet (preflight_fleet should have caught this)")?;

    // Kill only inventory-svc (Drop kills + waits) and give the OS a moment to free
    // its HTTP + edge ports before rebinding — gateway-svc's `remote::Stub` re-resolves
    // the peer on its next dial, so this restart is transparent to the front door.
    fleet.remove(idx);
    tokio::time::sleep(Duration::from_millis(800)).await;

    let original = ctx.service("inventory-svc");
    let env: BTreeMap<String, String> = original
        .env
        .iter()
        .filter(|(key, _)| key.as_str() != "INVENTORY_DEV_GRANT")
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    let mut restarted = original.clone();
    restarted.env = env;
    println!(
        "[splitproof] restarting {} on :{} without the dev-grant flag ...",
        restarted.name, restarted.http_port
    );
    // Same stale-listener guard as the boot loop: the killed inventory-svc must have
    // actually released its port before the respawn is trusted.
    ensure_no_stale_listener(restarted.name, restarted.http_port)?;
    let mut running = ctx.spawn(&restarted)?;
    ctx.wait_healthy(&restarted, &mut running.child).await?;
    fleet.insert(idx, running);
    println!("[splitproof] {} healthy (dev-grant OFF)", restarted.name);

    // A FULLY-AUTHED caller (real X-Api-Key + real user bearer, per M1 an unauthed
    // call is now 401) still gets 404 — the impl guard, not a key/auth failure.
    //
    // gateway-svc's cached `Reconnecting` conn to inventory-svc has no way to learn
    // its old peer died until it actually tries the dead connection (QUIC is UDP —
    // there is no TCP RST). `grant` is RetryMode::Never (a mutation), so the FIRST
    // post-restart call may transport-fail or hang past our client timeout while that
    // dead conn is detected and reset; only the call AFTER that redials fresh and
    // reaches the new process. Poll instead of asserting on a single shot.
    let g = format!("http://127.0.0.1:{}", ctx.http_port("gateway-svc"));
    let email = format!("igate-{}@test.local", std::process::id());
    let token = register_login(ctx, &g, &email).await.context("i-gate register/login")?;
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut last: Option<u16> = None;
    let mut ok = false;
    loop {
        if let Ok(r) = ctx
            .http
            .post(format!("{g}/inventory/me/grant"))
            .header("X-Api-Key", "dev-key-client")
            .header("Authorization", format!("Bearer {token}"))
            .json(&serde_json::json!({"item_id": "coin", "qty": 1}))
            .send()
            .await
        {
            // Err(_) falls through: transient — gateway's cached conn to the killed
            // process is dying and hasn't been reset+redialed yet.
            let code = r.status().as_u16();
            last = Some(code);
            if code == 404 {
                ok = true;
                break;
            }
        }
        if Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    p.check(
        "[I-GATE] fully-authed grant -> 404 with INVENTORY_DEV_GRANT off",
        ok,
        format!("last_code={last:?}"),
    );
    Ok(())
}

/// `[RDY-BASE]`, `[RDY-ALIVE]`, `[RDY-DEAD]` and `[RDY-BACK]` — prove the /readyz
/// amplification fix (commits f5eea2d/1262d51/7f3e631)
/// on the at-risk topology (split, where stubs exist; the monolith holds none). gateway-svc
/// holds a `remote::Stub` per fronted domain provider (see cmd/gateway-svc/src/lib.rs), and
/// each stub's `/readyz` check reads a CACHED reachability verdict stamped by a BACKGROUND
/// probe loop in core/remote — never a request-driven dial. Kill ONE gateway peer
/// (characters-svc — a stub gateway-svc holds, deliberately distinct from the inventory-svc
/// that [I-GATE] restarts) with no respawn, and assert gateway `/readyz` flips to 503
/// NAMING the dead `stub:characters` driven by the probe alone; then respawn and assert
/// /readyz recovers to 200. This scenario proves readiness ACCURACY + RECOVERY end-to-end on
/// the split (gateway-svc's 6 stubs); it makes NO behavioral fixed-vs-unfixed assertion,
/// because a killed peer leaves a CLOSED loopback port whose QUIC dial fast-fails — so even the
/// OLD in-request-dial path would be fast here, and any latency threshold would be unsound
/// (false-pass the unfixed, false-fail the fixed under jitter). The exhaustive by-construction
/// anti-amplification proof is the sequential core/remote `readiness_verdict_*` unit tests.
async fn rdy_dead(ctx: &Ctx, fleet: &mut Vec<Running>, p: &mut Proof) -> Result<()> {
    println!("\n[splitproof] === [RDY-DEAD] kill characters-svc; gateway /readyz must flip via background probe ===");
    let g = format!("http://127.0.0.1:{}", ctx.http_port("gateway-svc"));

    // Baseline: wait for gateway /readyz to be 200 before we kill the peer. This POLLS
    // (not a single shot) on purpose: [I-GATE] just respawned inventory-svc, and the new
    // background probe recovers gateway's `stub:inventory` verdict only ~1-2s after that
    // peer's edge is back (its own PROBE_INTERVAL_UNREADY cadence) — `i_gate`'s wait_healthy
    // gates on inventory's OWN /readyz, not on gateway's stub reflecting it. A single-shot
    // read here could catch a transient stub-recovery 503 and flake. 10s is generous.
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut base_ok = false;
    let mut last: Option<u16> = None;
    loop {
        if let Ok(r) = ctx.http.get(format!("{g}/readyz")).send().await {
            last = Some(r.status().as_u16());
            if r.status().is_success() {
                base_ok = true;
                break;
            }
        }
        if Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    p.check(
        "[RDY-BASE] baseline gateway /readyz 200",
        base_ok,
        format!("last_code={last:?}"),
    );

    let idx = fleet
        .iter()
        .position(|running| running.name == "characters-svc")
        .context("characters-svc missing from fleet (preflight_fleet should have caught this)")?;

    // Guard: characters-svc must be ALIVE before we intentionally kill it. The baseline
    // /readyz==200 poll above already implies this (gateway cannot be 200 with stub:characters
    // down), but assert it explicitly so a spontaneous EARLIER crash can never be silently
    // "healed" by our respawn below and hidden from the later [LV2] liveness sweep.
    let alive_before = matches!(fleet[idx].child.try_wait(), Ok(None));
    p.check(
        "[RDY-ALIVE] characters-svc alive before intentional kill",
        alive_before,
        format!("alive={alive_before}"),
    );

    // Kill ONLY characters-svc (Drop kills + waits), NO respawn yet, and let the OS free
    // its HTTP + edge ports so the recovery respawn below rebinds cleanly.
    fleet.remove(idx);
    tokio::time::sleep(Duration::from_millis(800)).await;

    // Poll gateway /readyz until it flips to 503 naming the dead stub. The flip is driven by
    // the stub's BACKGROUND probe loop (core/remote), NOT by these requests — each GET just
    // OBSERVES the cached verdict. Budget must exceed core/remote PROBE_INTERVAL_READY (5s) +
    // probe_peer dial timeout (1s); bump if those grow — this asserts the flip, not the exact
    // interval, so it fails LOUD on drift rather than silently.
    let deadline = Instant::now() + Duration::from_secs(12);
    let mut got503 = false;
    let mut names_stub = false;
    let mut last: Option<u16> = None;
    loop {
        if let Ok(r) = ctx.http.get(format!("{g}/readyz")).send().await {
            last = Some(r.status().as_u16());
            if r.status() == reqwest::StatusCode::SERVICE_UNAVAILABLE {
                got503 = true;
                // The 503 body maps each failed check_name -> "failed" or "timed out" (httpmw readiness):
                // assert it is characters' stub that flipped, not some other check.
                let body = r.text().await.unwrap_or_default();
                names_stub = body.contains("stub:characters");
                if names_stub {
                    break;
                }
            }
        }
        if Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    p.check(
        "[RDY-DEAD] dead peer flips gateway /readyz to 503 (background probe)",
        got503 && names_stub,
        format!("last_code={last:?} names_stub={names_stub}"),
    );

    // NOTE: [RDY-BASE]-[RDY-BACK] make NO behavioral fixed-vs-unfixed assertion on purpose. A killed svc
    // leaves a CLOSED loopback port, and a QUIC dial to it fast-fails (see
    // `probe_unreachable_peer_errs_fast` in core/remote) rather than consuming the 1s timeout —
    // so even the OLD in-request-dial /readyz would return quickly here. A latency threshold
    // would therefore be unsound in BOTH directions (false-pass the unfixed path, false-fail the
    // fixed one under CI jitter). The exhaustive anti-amplification proof is the SEQUENTIAL
    // core/remote `readiness_verdict_*` unit tests (zero-I/O by construction); this split
    // scenario proves readiness ACCURACY + RECOVERY end-to-end across gateway-svc's 6 stubs.

    // [PH14] the remote pool's own failure reaches a /push client as a result, and the
    // socket keeps serving. The first call may hang on the dead peer's cached connection
    // until the QUIC idle timeout or the front's 30s invoke timeout, whichever comes first,
    // so it gets 45s and only absorbs that. Until the route pool's probe marks the peer
    // down, a call can still fail as a dial error, so the follow-up is polled until the
    // pool's own answer; each attempt is bounded and `characters.list` is retry-safe. The
    // 500ms pacing keeps fast dial failures from spending the attempts before the probe
    // flips, and at 2 rps stays well inside the inbound and per-IP invoke buckets.
    // This typically adds ~30s inside the kill window.
    let ws = format!("ws://{}", g.trim_start_matches("http://"));
    let (ph14_code, ph14_guest) = create_guest(ctx, &g).await?;
    let mut ph14 = PushClient::connect(&ws, &ph14_guest.token, "dev-key-client").await?;
    let ph14_ack = matches!(
        ph14.next_frame(Duration::from_secs(10)).await,
        Ok(Some(Frame::Ack { .. }))
    );
    let field = |r: &Result<serde_json::Value>, key: &str| -> Option<String> {
        r.as_ref()
            .ok()
            .and_then(|v| v.get(key).and_then(|s| s.as_str()).map(str::to_string))
    };
    let ph14_absorb = ph14
        .invoke(1, "characters.list", serde_json::json!({}), Duration::from_secs(45))
        .await;
    let ph14_deadline = Instant::now() + Duration::from_secs(15);
    let mut ph14_id = 1i64;
    let mut ph14_attempts = 0u32;
    let mut ph14_all_unavailable = true;
    let mut ph14_pool = false;
    let mut ph14_last: Option<Result<serde_json::Value>> = None;
    while ph14_attempts < 30 && Instant::now() < ph14_deadline {
        ph14_id += 1;
        ph14_attempts += 1;
        let r = ph14
            .invoke(
                ph14_id,
                "characters.list",
                serde_json::json!({}),
                Duration::from_secs(10),
            )
            .await;
        ph14_all_unavailable &= field(&r, "status").as_deref() == Some("Unavailable");
        ph14_pool = field(&r, "err").is_some_and(|e| e.starts_with("remote pool: no reachable instance"));
        ph14_last = Some(r);
        if ph14_pool || !ph14_all_unavailable {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let ph14_last_err = ph14_last.as_ref().and_then(|r| field(r, "err"));
    let ph14_get = ph14
        .invoke(
            ph14_id + 1,
            "storage.get",
            serde_json::json!({
                "collection": "splitproof",
                "key": format!("absent-ph14-{}", std::process::id()),
                "owner_id": "",
            }),
            Duration::from_secs(15),
        )
        .await;
    p.check(
        "[PH14] characters-svc dead: characters.list over gateway-svc /push -> an Unavailable \
         result carrying the remote pool's no-reachable-instance error; storage.get on the \
         same socket -> NotFound",
        ph14_code == 201
            && ph14_ack
            && field(&ph14_absorb, "status").as_deref() == Some("Unavailable")
            && ph14_all_unavailable
            && ph14_pool
            && field(&ph14_get, "status").as_deref() == Some("NotFound"),
        format!(
            "guest={ph14_code} ack={ph14_ack} absorb={ph14_absorb:?} attempts={ph14_attempts} \
             all_unavailable={ph14_all_unavailable} last_err={ph14_last_err:?} \
             last={ph14_last:?} get={ph14_get:?}"
        ),
    );
    ph14.disconnect().await;

    // Recovery: respawn characters-svc from its canonical spec and wait for it healthy.
    let restarted = ctx.service("characters-svc").clone();
    ensure_no_stale_listener(restarted.name, restarted.http_port)?;
    let mut running = ctx.spawn(&restarted)?;
    ctx.wait_healthy(&restarted, &mut running.child).await?;
    fleet.insert(idx, running);
    println!("[splitproof] characters-svc respawned; waiting for gateway /readyz to recover ...");

    // Poll until gateway /readyz recovers to 200. The stub loop is in its 1s-unready cadence
    // (core/remote PROBE_INTERVAL_UNREADY), so it re-probes and re-stamps ready within ~1-2s
    // of the peer's edge coming back — 10s is generous headroom against CI jitter.
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut recovered = false;
    let mut last: Option<u16> = None;
    loop {
        if let Ok(r) = ctx.http.get(format!("{g}/readyz")).send().await {
            last = Some(r.status().as_u16());
            if r.status().is_success() {
                recovered = true;
                break;
            }
        }
        if Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    p.check(
        "[RDY-BACK] gateway /readyz recovers to 200 after peer returns",
        recovered,
        format!("last_code={last:?}"),
    );
    Ok(())
}

/// `[REPLICAS]` — an END-TO-END BELT for durable-plane replica safety on the at-risk
/// topology (split, TWO real processes of one module). It is NOT the primary
/// contention/lock proof: the deterministic by-construction proof already exists in
/// `core/asyncevents/src/worker_tests.rs:317`
/// (`skip_locked_single_owner_and_failover_from_checkpoint` — worker A holds the
/// subscription row via `pg_sleep`, worker B's `deliver_one` is asserted `== Step::Skipped`;
/// remove the `FOR UPDATE SKIP LOCKED` and B delivers → that unit test fails
/// deterministically). This split scenario BELTS that authority end-to-end, proving two
/// things over two REAL processes sharing `leaderboard.match-finished.v1`:
///
/// - **(a) exactly-once aggregate.** A SECOND leaderboard-svc boots against the SAME Postgres
///   and a batch of N `match.finished` events is driven concurrently (N `POST /match/report`,
///   SAME winner, distinct `ReportId`s). leaderboard's durable effect is a DB-observable
///   `wins+1` upsert per delivered event, so `leaderboard.scores.wins == N` (never overshoots)
///   is a falsifiable aggregate: a plane that double-delivered would reach 2N and FAIL it.
///   (Honest caveat: `/readyz` is seeded green at plane start BEFORE any worker polls —
///   `core/asyncevents/src/lib.rs:332` `mark_pass_ok()` runs before the worker tasks spawn at
///   `:333` — so "both /readyz 200" certifies HTTP + plane-started, NOT that both durable
///   workers are already polling. Contention here is timing-emergent, not forced; the FORCED,
///   deterministic contention proof is the cited unit test, not this belt.)
/// - **(b) `#2` is a genuine failover-capable delivering participant** — a DETERMINISTIC
///   witness (no scheduling-outcome flake). After (a) settles at N, KILL instance `#1` (the
///   base leaderboard-svc), then drive M MORE events with the same winner: only `#2` remains
///   alive, so `wins` MUST climb to N+M. A decoy `#2` that never delivered would leave `wins`
///   stuck at N (the base's own two workers can't run once `#1` is dead) → the assertion FAILS.
///   This pins that the second REAL process actually consumes the shared subscription, which
///   (a) alone cannot show (the base's `WORKERS = 2` could deliver all N by itself).
///
/// Deliberately NOT asserted: "both instances each deliver ≥1" — a correct system may have one
/// process win every race, so asserting a scheduling outcome would be flaky (timing-sensitive-
/// tests doctrine). The failover witness is the deterministic substitute.
///
/// The second `ServiceSpec` is built INLINE from the canonical spec (like `i_gate` builds its
/// respawn spec) and is NEVER added to the centralized processctl fleet — that would trip the
/// fleet-drift preflight; two runtime leaderboard processes sharing one subscription id are
/// replicas (same module, one host) and do NOT trip topiccheck either.
async fn replicas_exactly_once(ctx: &Ctx, pool: &PgPool, fleet: &mut Vec<Running>, p: &mut Proof) -> Result<()> {
    println!("\n[splitproof] === [REPLICAS] second leaderboard-svc; exactly-once + failover witness ===");
    const N: u32 = 20;
    const M: u32 = 10;
    // Distinct bind ports for the second instance — collide with nothing in the fleet
    // (http 8080-8094, edge 9000-9013, user 9100). Same executable + same DATABASE_URL as
    // the base instance, so both run a durable worker holding the SAME subscription id; only
    // the bind ports differ. Its Postgres sessions are charged to the budget as
    // `processctl`'s `SPLITPROOF_REPLICA_SESSIONS` — the fleet model would otherwise miss
    // this 15th DB-backed process entirely.
    const REPLICA_HTTP: u16 = 8190;
    const REPLICA_EDGE: u16 = 9108;

    let mut replica = ctx.service("leaderboard-svc").clone();
    replica.name = "leaderboard-svc#2";
    replica.http_port = REPLICA_HTTP;
    replica.edge_port = Some(REPLICA_EDGE);
    replica.env.insert("PORT".into(), format!("127.0.0.1:{REPLICA_HTTP}"));
    replica
        .env
        .insert("EDGE_ADDR".into(), format!("127.0.0.1:{REPLICA_EDGE}"));

    // Base leaderboard-svc is already up in `fleet`. Bring the SECOND instance up and wait for
    // its OWN /readyz — both processes then serve (HTTP + plane started; see the caveat above,
    // this does NOT certify both durable workers are polling).
    ensure_no_stale_listener(replica.name, replica.http_port)?;
    let mut replica_running = ctx.spawn(&replica)?;
    ctx.wait_healthy(&replica, &mut replica_running.child).await?;
    println!("[splitproof] second leaderboard-svc healthy on :{REPLICA_HTTP}");

    // [REPLICAS-1] BOTH instances SERVE (both /readyz 200) before the batch.
    let base_url = format!("http://127.0.0.1:{}/readyz", ctx.http_port("leaderboard-svc"));
    let repl_url = format!("http://127.0.0.1:{REPLICA_HTTP}/readyz");
    let base_rdy = ctx
        .http
        .get(&base_url)
        .send()
        .await
        .map(|r| r.status().is_success())
        .unwrap_or(false);
    let repl_rdy = ctx
        .http
        .get(&repl_url)
        .send()
        .await
        .map(|r| r.status().is_success())
        .unwrap_or(false);
    p.check(
        "[REPLICAS-1] both leaderboard instances serve /readyz 200 before batch",
        base_rdy && repl_rdy,
        format!("base={base_rdy} replica={repl_rdy}"),
    );

    let winner = harness_player(&format!("replicas-{}", std::process::id()));
    let loser = harness_player(&format!("replicas-loser-{}", std::process::id()));
    let g = format!("http://127.0.0.1:{}", ctx.http_port("gateway-svc"));

    // Phase (a): enqueue the batch of N events (concurrently, so a backlog piles into the
    // shared log) with both processes up, then DB-assert the exactly-once aggregate.
    let accepted = drive_reports(ctx, &g, &winner, &loser, &format!("replicas-{}", std::process::id()), N).await;
    p.check(
        "[REPLICAS-2] all N match reports accepted (batch enqueued, both instances up)",
        accepted == N,
        format!("accepted={accepted}/{N}"),
    );
    let (final_wins, max_seen) = settle_wins(pool, &winner, N as i64).await;
    p.check(
        "[REPLICAS-3] two-process durable delivery is exactly-once: wins == N, never 2N",
        final_wins == N as i64 && max_seen == N as i64,
        format!(
            "final_wins={final_wins} max_seen={max_seen} N={N} (a double-apply would reach {})",
            2 * N
        ),
    );

    // Phase (b): FAILOVER witness (deterministic). Kill instance #1 (the base leaderboard-svc
    // in `fleet`), then drive M MORE events. With #1 dead, ONLY #2 can deliver — so wins MUST
    // climb to N+M. A decoy #2 leaves wins stuck at N. Mirrors the rdy_dead kill pattern.
    let base_idx = fleet
        .iter()
        .position(|running| running.name == "leaderboard-svc")
        .context("leaderboard-svc missing from fleet (preflight_fleet should have caught this)")?;
    println!("[splitproof] killing base leaderboard-svc (#1); only #2 (:{REPLICA_HTTP}) can deliver now");
    fleet.remove(base_idx); // Drop kills + waits.
    tokio::time::sleep(Duration::from_millis(800)).await; // let the OS free #1's ports.

    let fo_accepted = drive_reports(
        ctx,
        &g,
        &winner,
        &loser,
        &format!("replicas-fo-{}", std::process::id()),
        M,
    )
    .await;
    p.check(
        "[REPLICAS-4a] M failover reports accepted (base #1 dead; match-svc still routes)",
        fo_accepted == M,
        format!("accepted={fo_accepted}/{M}"),
    );
    let target = (N + M) as i64;
    let (fo_final, fo_max) = settle_wins(pool, &winner, target).await;
    p.check(
        "[REPLICAS-4b] #2 delivers after #1 dies: wins climbs to N+M (decoy #2 => stuck at N)",
        fo_final == target && fo_max == target,
        format!("final_wins={fo_final} max_seen={fo_max} target={target} (a dead/decoy #2 leaves {N})"),
    );

    // Restore the fleet: respawn base leaderboard-svc from its canonical spec and re-insert it
    // so [LV2]'s liveness sweep sees a complete fleet. THEN tear the scenario-local #2 down
    // (kill-on-drop). Order matters only for tidiness — both ports are distinct.
    let restarted = ctx.service("leaderboard-svc").clone();
    ensure_no_stale_listener(restarted.name, restarted.http_port)?;
    let mut running = ctx.spawn(&restarted)?;
    ctx.wait_healthy(&restarted, &mut running.child).await?;
    fleet.insert(base_idx, running);
    println!("[splitproof] base leaderboard-svc restored");
    drop(replica_running);
    Ok(())
}

/// Fire `count` concurrent match reports (SAME winner, distinct `ReportId`s from `id_prefix`),
/// each retrying past a transient gateway 429 (mirrors `report`). Returns the count accepted
/// (202). A concurrent burst piles a real backlog into the shared event log.
async fn drive_reports(ctx: &Ctx, g: &str, winner: &str, loser: &str, id_prefix: &str, count: u32) -> u32 {
    assert_harness_player(winner);
    assert_harness_player(loser);
    let mut handles = Vec::new();
    for i in 0..count {
        let http = ctx.http.clone();
        let g = g.to_string();
        let winner = winner.to_string();
        let loser = loser.to_string();
        let rid = format!("{id_prefix}-{i}");
        handles.push(tokio::spawn(async move {
            for _ in 0..15 {
                let code = match http
                    .post(format!("{g}/match/report"))
                    .header("X-Api-Key", "dev-key-server")
                    .json(&serde_json::json!({"ReportId": rid, "Winner": winner, "Loser": loser}))
                    .send()
                    .await
                {
                    Ok(r) => r.status().as_u16(),
                    Err(_) => 0,
                };
                if code == 429 {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    continue;
                }
                return code;
            }
            429
        }));
    }
    let mut accepted = 0u32;
    for h in handles {
        if let Ok(202) = h.await {
            accepted += 1;
        }
    }
    accepted
}

/// Bounded settle WITHOUT racing the clock: poll `leaderboard.scores.wins` for `user` until
/// it reaches `target`, THEN hold a settle window so a would-be OVERSHOOT (a double-apply) has
/// time to manifest, tracking the max ever observed. Returns `(final_wins, max_seen)`. Callers
/// assert `final_wins == target && max_seen == target` — the equality catches under-delivery,
/// the max catches over-delivery.
async fn settle_wins(pool: &PgPool, user: &str, target: i64) -> (i64, i64) {
    let deadline = Instant::now() + Duration::from_secs(45);
    let mut max_seen: i64 = 0;
    let mut reached_at: Option<Instant> = None;
    loop {
        let wins = leaderboard_wins(pool, user).await;
        max_seen = max_seen.max(wins);
        if wins >= target {
            let since = *reached_at.get_or_insert_with(Instant::now);
            if since.elapsed() >= Duration::from_secs(5) {
                break;
            }
        } else {
            reached_at = None;
        }
        if Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
    let final_wins = leaderboard_wins(pool, user).await;
    (final_wins, max_seen.max(final_wins))
}

/// Reads `leaderboard.scores.wins` for one user (0 if absent) — the DB-observable
/// durable effect the `[REPLICAS]` belt asserts an exact aggregate over.
async fn leaderboard_wins(pool: &PgPool, user: &str) -> i64 {
    sqlx::query_scalar::<_, i64>("SELECT wins FROM leaderboard.scores WHERE player=$1")
        .bind(user)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .unwrap_or(0)
}

/// After a config change, create fresh characters until one is granted `needle` (the
/// grant spec reloads eventually-consistently, so early characters may still get the
/// old item).
async fn poll_fresh_grant(ctx: &Ctx, g: &str, token: &str, name: &str, needle: &str) -> bool {
    for _ in 0..30 {
        if let Some(cc) = create_character(ctx, g, token, name).await {
            for _ in 0..4 {
                let (_, b) = inventory_of(ctx, g, token, &cc).await;
                if b.contains(needle) {
                    return true;
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    false
}

async fn current_revision(pool: &PgPool) -> Option<i64> {
    sqlx::query("SELECT revision FROM config.revision")
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .and_then(|r| r.try_get::<i64, _>("revision").ok())
}

/// Register + login a user through the gateway front, returning the bearer.
/// Retries past a transient gateway 429 (see `create_character`).
async fn register_login(ctx: &Ctx, g: &str, email: &str) -> Result<String> {
    for _ in 0..15 {
        let reg = ctx.http.post(format!("{g}/accounts/register"))
            .header("X-Api-Key", "dev-key-client")
            .json(&serde_json::json!({"email": email, "password": USER_PASSWORD, "displayName": "P", "clientId": accountsapi::DEV_GAME_CLIENT_ID}))
            .send().await?;
        if reg.status().as_u16() == 429 {
            tokio::time::sleep(Duration::from_millis(300)).await;
            continue;
        }
        break;
    }
    for _ in 0..15 {
        let login = ctx
            .http
            .post(format!("{g}/accounts/login"))
            .header("X-Api-Key", "dev-key-client")
            .json(&serde_json::json!({"email": email, "password": USER_PASSWORD, "clientId": accountsapi::DEV_GAME_CLIENT_ID}))
            .send()
            .await?;
        if login.status().as_u16() == 429 {
            tokio::time::sleep(Duration::from_millis(300)).await;
            continue;
        }
        let body: serde_json::Value = login.json().await.unwrap_or(serde_json::Value::Null);
        return body
            .get("token")
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .context("no token from login");
    }
    bail!("login rate-limited out")
}

/// Register + login a user, returning `(user_id, bearer)`. [WL7] must DB-assert a
/// grant keyed by the user id, which `register_login` (token only) cannot supply.
/// `display_name` is a parameter because a user's handle is `<display_name>#<4 digits>`
/// and the friends ops address a target by that handle.
/// Retries past the gateway's always-on 429 exactly as `register_login` does.
async fn register_capture(ctx: &Ctx, base: &str, email: &str, display_name: &str) -> Result<(String, String)> {
    let mut user_id: Option<String> = None;
    for _ in 0..15 {
        let reg = ctx
            .http
            .post(format!("{base}/accounts/register"))
            .header("X-Api-Key", "dev-key-client")
            .json(&serde_json::json!({"email": email, "password": USER_PASSWORD, "displayName": display_name, "clientId": accountsapi::DEV_GAME_CLIENT_ID}))
            .send()
            .await?;
        if reg.status().as_u16() == 429 {
            tokio::time::sleep(Duration::from_millis(300)).await;
            continue;
        }
        let body: serde_json::Value = reg.json().await.unwrap_or(serde_json::Value::Null);
        user_id = body.get("user_id").and_then(|v| v.as_str()).map(str::to_string);
        break;
    }
    let user_id = user_id.context("no user_id from register")?;
    for _ in 0..15 {
        let login = ctx
            .http
            .post(format!("{base}/accounts/login"))
            .header("X-Api-Key", "dev-key-client")
            .json(&serde_json::json!({"email": email, "password": USER_PASSWORD, "clientId": accountsapi::DEV_GAME_CLIENT_ID}))
            .send()
            .await?;
        if login.status().as_u16() == 429 {
            tokio::time::sleep(Duration::from_millis(300)).await;
            continue;
        }
        let body: serde_json::Value = login.json().await.unwrap_or(serde_json::Value::Null);
        let token = body
            .get("token")
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .context("no token from login")?;
        return Ok((user_id, token));
    }
    bail!("login rate-limited out")
}

/// Create a character through G -> A, returning its id. Retries on the gateway's
/// always-on 429 (the harness drives requests far faster than the curl-per-process
/// shell, so a preceding burst can transiently empty the 127.0.0.1 token bucket).
async fn create_character(ctx: &Ctx, g: &str, token: &str, name: &str) -> Option<String> {
    for _ in 0..15 {
        let r = ctx
            .http
            .post(format!("{g}/characters"))
            .header("X-Api-Key", "dev-key-client")
            .header("Authorization", format!("Bearer {token}"))
            .json(&serde_json::json!({"name": name, "class": "mage"}))
            .send()
            .await
            .ok()?;
        match r.status().as_u16() {
            429 => {
                tokio::time::sleep(Duration::from_millis(300)).await;
                continue;
            }
            201 => {
                let body: serde_json::Value = r.json().await.ok()?;
                return body.get("id").and_then(|v| v.as_str()).map(str::to_string);
            }
            _ => return None,
        }
    }
    None
}

/// Like `create_character` but returns the final HTTP status (retrying only past the
/// always-on 429), so a caller can assert the cap-rejection 409.
async fn create_character_status(ctx: &Ctx, g: &str, token: &str, name: &str) -> u16 {
    for _ in 0..15 {
        let r = ctx
            .http
            .post(format!("{g}/characters"))
            .header("X-Api-Key", "dev-key-client")
            .header("Authorization", format!("Bearer {token}"))
            .json(&serde_json::json!({"name": name, "class": "mage"}))
            .send()
            .await;
        match r {
            Ok(resp) => {
                let code = resp.status().as_u16();
                if code == 429 {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    continue;
                }
                return code;
            }
            Err(_) => return 0,
        }
    }
    429
}

/// GET a character's inventory through G -> B: (status, body).
async fn inventory_of(ctx: &Ctx, g: &str, token: &str, cid: &str) -> (u16, String) {
    match ctx
        .http
        .get(format!("{g}/inventory/character/{cid}"))
        .header("X-Api-Key", "dev-key-client")
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
    {
        Ok(r) => {
            let c = r.status().as_u16();
            (c, r.text().await.unwrap_or_default())
        }
        Err(_) => (0, String::new()),
    }
}

/// Poll a character's inventory (through G) until its body contains `needle`.
async fn poll_inventory_has(ctx: &Ctx, g: &str, token: &str, cid: &str, needle: &str) -> bool {
    for _ in 0..30 {
        let (code, body) = inventory_of(ctx, g, token, cid).await;
        if code == 200 && body.contains(needle) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    false
}

/// Poll a scalar count query until it equals `want`.
/// One `create_guest` answer, kept whole because [A7], [A8], [WL8] and [A9] each need a
/// different field of it.
struct Guest {
    user_id: String,
    token: String,
    refresh_token: String,
    device_secret: String,
}

/// POST json through a front door, retrying only past the always-on 429 (the same bound
/// `register_capture` uses), and answer `(status, body)`. The body is `Null` when the
/// response is not json, so a caller asserts a status without unwrapping.
async fn post_json(ctx: &Ctx, url: &str, body: serde_json::Value) -> Result<(u16, serde_json::Value)> {
    for _ in 0..15 {
        let r = ctx
            .http
            .post(url)
            .header("X-Api-Key", "dev-key-client")
            .json(&body)
            .send()
            .await?;
        let code = r.status().as_u16();
        if code == 429 {
            tokio::time::sleep(Duration::from_millis(300)).await;
            continue;
        }
        let parsed: serde_json::Value = r.json().await.unwrap_or(serde_json::Value::Null);
        return Ok((code, parsed));
    }
    bail!("{url} rate-limited out")
}

/// The status `login_federated` answers for one `(provider, credential)` pair — the
/// three-way provider resolution ([A6]) reduced to the number a client sees.
async fn federated_status(ctx: &Ctx, base: &str, provider: &str, credential: &str) -> Result<u16> {
    let (code, _) = post_json(
        ctx,
        &format!("{base}/accounts/login/federated"),
        serde_json::json!({"provider": provider, "credential": credential, "clientId": accountsapi::DEV_GAME_CLIENT_ID}),
    )
    .await?;
    Ok(code)
}

/// A fresh guest's user id, the target of an operator wallet grant: a real user (the portal
/// refuses a grant to a uuid naming none) that receives no starter grant ([WL8]), so the grants
/// made to it are its only movements and its only inbox rows.
async fn grant_target(ctx: &Ctx, base: &str) -> Result<String> {
    let (code, guest) = create_guest(ctx, base).await?;
    if code != 201 || guest.user_id.is_empty() {
        bail!("create a guest to grant to at {base}: status {code}");
    }
    Ok(guest.user_id)
}

async fn create_guest(ctx: &Ctx, base: &str) -> Result<(u16, Guest)> {
    let (code, body) = post_json(
        ctx,
        &format!("{base}/accounts/guest"),
        serde_json::json!({"clientId": accountsapi::DEV_GAME_CLIENT_ID}),
    )
    .await?;
    let pick = |k: &str| body.get(k).and_then(|v| v.as_str()).unwrap_or_default().to_string();
    Ok((
        code,
        Guest {
            user_id: pick("user_id"),
            token: pick("token"),
            refresh_token: pick("refresh_token"),
            device_secret: pick("device_secret"),
        },
    ))
}

/// Attach a verified identity to the CALLING user through the Step 9 `link` op — the
/// only production link path this harness can drive (the Epic web flow is a browser
/// redirect nobody here follows). Bearer + user api key, `register_capture`'s 429 retry.
async fn link_identity(
    ctx: &Ctx,
    base: &str,
    bearer: &str,
    provider: &str,
    credential: &str,
) -> Result<(u16, serde_json::Value)> {
    for _ in 0..15 {
        let r = ctx
            .http
            .post(format!("{base}/accounts/link"))
            .header("X-Api-Key", "dev-key-client")
            .header("Authorization", format!("Bearer {bearer}"))
            .json(&serde_json::json!({"provider": provider, "credential": credential}))
            .send()
            .await?;
        let code = r.status().as_u16();
        if code == 429 {
            tokio::time::sleep(Duration::from_millis(300)).await;
            continue;
        }
        let body: serde_json::Value = r.json().await.unwrap_or(serde_json::Value::Null);
        return Ok((code, body));
    }
    bail!("accounts.link rate-limited out")
}

/// Recursively finds the first string-valued `name` field — the user envelope nests the
/// op's answer under a status wrapper (`find_id`'s shape, generalized to any key).
fn find_str(v: &serde_json::Value, name: &str) -> Option<String> {
    match v {
        serde_json::Value::Object(m) => {
            if let Some(found) = m.get(name).and_then(|x| x.as_str()) {
                return Some(found.to_string());
            }
            m.values().find_map(|child| find_str(child, name))
        }
        serde_json::Value::Array(a) => a.iter().find_map(|child| find_str(child, name)),
        _ => None,
    }
}

/// Runs `calls` over ONE user-QUIC connection. [P8] spends five calls, and dialling per
/// call would charge the per-IP CONNECTION bucket (burst 20) that [P1]-[P7] already drew
/// on; one connection charges the request bucket only.
async fn client_session(ctx: &Ctx, calls: &[(&str, String)]) -> Result<Vec<serde_json::Value>> {
    let ca = ctx.ca_cert.to_str().context("CA cert path not UTF-8")?;
    let trust = DevCA::load_cert_only(ca).map_err(|e| anyhow::anyhow!("load CA: {e}"))?;
    let addr = format!("127.0.0.1:{}", ctx.client_port())
        .parse()
        .context("user addr")?;
    let client = ClientPlaneClient::dial(addr, "localhost", &trust)
        .await
        .map_err(|e| anyhow::anyhow!("dial: {e}"))?;
    let mut out = Vec::new();
    for (method, payload) in calls {
        let mut answer = serde_json::Value::Null;
        for _ in 0..10 {
            match client
                .call(method, None, Some("dev-key-client"), payload.as_bytes())
                .await
            {
                Ok(resp) => {
                    answer = serde_json::from_slice(&resp).unwrap_or(serde_json::Value::Null);
                    break;
                }
                Err(e) if e.to_string().contains("rate limit") => {
                    tokio::time::sleep(Duration::from_millis(400)).await;
                }
                Err(e) => bail!("user call {method}: {e}"),
            }
        }
        out.push(answer);
    }
    Ok(out)
}

/// `[CP1]`, split-only: the remote `LocalFace` refuses a `cp.panel` carrying more
/// `PanelQuery.refs` than the cap, over the wire, before the provider runs. The portal
/// never sends one (it splits a longer list), so the harness dials accounts-svc's internal
/// mTLS edge directly — the face `core/app` registers on every edge peer — and sends the
/// raw request; no production route exists to carry it.
///
/// The two probes differ ONLY in the ref count: the same `accounts`/`label`
/// contribution (an `EntityLabel` that reads `req.refs`), the same body shape, the same
/// connection. The at-cap control answering `Ok` proves the body decodes, the face is
/// served and the contribution exists, so the over-cap `Invalid` can only be the cap —
/// not an undecodable body (`edge::Error::InvalidRequest`, which would also fail the
/// control), an unknown module (`NotFound`) or a dead peer (`Unavailable`/transport).
/// The cap, the request envelope and the method name all come from `controlplane` itself
/// (`MAX_PANEL_REFS`, the generated `control_plane_rpc::PanelRequest` around a typed
/// `PanelQuery`, `METHOD_PANEL`), so a contract change breaks this harness's build rather
/// than leaving the probe to send a stale shape. The refusal's message must carry the
/// over-cap count as a second witness; its wording is not restated here.
///
/// The monolith hosts no internal edge and the portal never sends an over-cap list, so
/// there is no parity run (the `[GR4e]`/`[DL2e]` convention); the monolith refusal is
/// `core/admin/src/tests.rs`'s. Transport errors collapse into one failing check, the
/// `[DL0]` convention.
async fn panel_cap_assertions(ctx: &Ctx, p: &mut Proof, edge: std::net::SocketAddr) {
    match panel_cap_probes(ctx, edge).await {
        Ok((over, at_cap)) => {
            let over_status = envelope_status(&over).unwrap_or("").to_string();
            let over_err = over.get("err").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let cap_status = envelope_status(&at_cap).unwrap_or("").to_string();
            let cap_err = at_cap.get("err").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let cap_value = at_cap.get("value").is_some_and(|v| !v.is_null());
            let over_count = (controlplane::MAX_PANEL_REFS + 1).to_string();
            p.check(
                "[CP1] cp.panel over accounts-svc's internal edge: MAX_PANEL_REFS+1 refs -> Invalid (the cap), MAX_PANEL_REFS refs -> Ok",
                over_status == "Invalid"
                    && over_err.contains(&over_count)
                    && cap_status == "Ok"
                    && cap_value,
                format!(
                    "over_cap: status={over_status} err={over_err:?} | at_cap: status={cap_status} \
                     err={cap_err:?} value={cap_value}"
                ),
            );
        }
        Err(e) => p.check(
            "[CP1] cp.panel over accounts-svc's internal edge: MAX_PANEL_REFS+1 refs -> Invalid (the cap), MAX_PANEL_REFS refs -> Ok",
            false,
            format!("{e:#}"),
        ),
    }
}

/// The over-cap probe's and the at-cap control's response envelopes, in that order, from
/// one connection to `edge`.
async fn panel_cap_probes(ctx: &Ctx, edge: std::net::SocketAddr) -> Result<(serde_json::Value, serde_json::Value)> {
    let ca = DevCA::load(
        ctx.ca_cert.to_str().context("CA cert path not UTF-8")?,
        ctx.ca_key.to_str().context("CA key path not UTF-8")?,
    )
    .map_err(|e| anyhow::anyhow!("load dev CA: {e}"))?;
    let client = edge::Client::dial(edge, &ca)
        .await
        .map_err(|e| anyhow::anyhow!("dial accounts-svc edge: {e}"))?;
    // Canonical uuids no registration mints (registrations are v4, these are v0), each
    // distinct, so the at-cap control reads the users table and answers an empty label set.
    let refs = |n: usize| -> Vec<String> { (0..n).map(|i| format!("00000000-0000-0000-0000-{i:012}")).collect() };
    // The generated `cp.panel` request envelope around a typed `PanelQuery`, serialized
    // exactly as the portal's `control_plane_rpc::Client` would.
    let body = |refs: Vec<String>| -> Result<Vec<u8>> {
        let req = controlplane::control_plane_rpc::PanelRequest {
            req: controlplane::PanelQuery {
                module: "accounts".to_string(),
                contribution: "label".to_string(),
                entity: None,
                search: None,
                cursor: None,
                before: None,
                queue_state: None,
                range: None,
                params: Default::default(),
                refs,
            },
        };
        serde_json::to_vec(&req).context("serialize cp.panel request")
    };
    let mut answers = Vec::with_capacity(2);
    for n in [controlplane::MAX_PANEL_REFS + 1, controlplane::MAX_PANEL_REFS] {
        let body = match body(refs(n)) {
            Ok(body) => body,
            Err(e) => {
                client.close();
                return Err(e);
            }
        };
        let raw = client
            .call_raw(controlplane::control_plane_rpc::METHOD_PANEL, &body)
            .await;
        let raw = match raw {
            Ok(raw) => raw,
            Err(e) => {
                client.close();
                bail!("cp.panel with {n} refs over the edge: {e}");
            }
        };
        let answer: serde_json::Value = match serde_json::from_slice(&raw) {
            Ok(answer) => answer,
            Err(e) => {
                client.close();
                bail!("cp.panel with {n} refs: response is not JSON: {e}");
            }
        };
        answers.push(answer);
    }
    client.close();
    let at_cap = answers.pop().unwrap_or_default();
    let over = answers.pop().unwrap_or_default();
    Ok((over, at_cap))
}

fn envelope_status(v: &serde_json::Value) -> Option<&str> {
    v.get("status").and_then(|s| s.as_str())
}

/// The federated-provider, guest, promotion and refresh proofs, driven through whatever
/// front `base` names so the split (gateway-svc → accounts-svc over the mTLS edge) and the
/// monolith (all Local) execute the same assertions. `m` is the parity suffix — `""` in the
/// split, `"m"` in the monolith. The one expectation it changes is google's answer in
/// `[A6]` and `[P8]`: the Proof fleet configures google in the split only, so the split
/// asserts a configured provider rejecting a garbage credential and the monolith the known
/// but unconfigured one (`processctl`'s `GOOGLE_ENV_PREFIX`, cleared from both proof fleets).
async fn federated_assertions(ctx: &Ctx, pool: &PgPool, base: &str, idp: &Idp, p: &mut Proof, m: &str) -> Result<()> {
    let suffix = format!("{}{m}", std::process::id());

    // [A6] the three-way provider resolution, as a client sees it. `google` is in
    // KNOWN_PROVIDERS. The monolith Proof leaves it unconfigured (its overlay clears
    // GOOGLE_* and pins none precisely so this arm exists), so there it must answer 503,
    // not the 400 an unbuildable name earns. The split Proof configures it against the
    // loopback fixture, so there the garbage credential reaches its verifier: 401.
    let (a6_google_want, a6_google_reads) = if m.is_empty() {
        (401, "401 (configured, garbage credential)")
    } else {
        (503, "503 (known, unconfigured)")
    };
    let a6_google = federated_status(ctx, base, "google", "irrelevant").await?;
    let a6_unknown = federated_status(ctx, base, "nope", "irrelevant").await?;
    p.check(
        &format!("[A6{m}] login_federated google -> {a6_google_reads}, nope -> 400"),
        a6_google == a6_google_want && a6_unknown == 400,
        format!("google={a6_google} nope={a6_unknown}"),
    );

    // [A7] the guest device: minted server-side, its ticket revealed once and replayable
    // as a credential under the `guest` provider.
    let (guest_code, guest) = create_guest(ctx, base).await?;
    let a7_login = federated_status(ctx, base, "guest", &guest.device_secret).await?;
    p.check(
        &format!("[A7{m}] create_guest -> 201 + device secret; login_federated guest -> 200"),
        guest_code == 201
            && !guest.user_id.is_empty()
            && !guest.device_secret.is_empty()
            && !guest.refresh_token.is_empty()
            && a7_login == 200,
        format!("create={guest_code} pid={} login={a7_login}", guest.user_id),
    );

    // [WL8] first half. The guest's `user.registered` must reach wallet's subscription
    // and credit NOTHING — a negative only worth asserting once the event has actually
    // been consumed, so the wait is on that subscription's cursor passing the event, never
    // on a sleep.
    let registered_consumed = poll_count(
        pool,
        "SELECT count(*) FROM asyncevents.subscriptions s, asyncevents.events e \
          WHERE s.subscription_id='wallet.user-registered.v1' \
            AND e.topic='user.registered' AND e.payload->>'user_id'=$1 \
            AND (s.cursor_generation, s.cursor_xid, s.cursor_tie) \
                >= (e.generation, e.producer_xid, e.tie_breaker)",
        &guest.user_id,
        1,
    )
    .await;
    let ledger_before: i64 =
        sqlx::query_scalar("SELECT count(*) FROM wallet.ledger WHERE idempotency_key = 'starter:' || $1")
            .bind(&guest.user_id)
            .fetch_one(pool)
            .await?;

    // [A8] the promotion. A guest gaining its FIRST non-guest identity emits durable
    // `user.promoted` inside the link transaction; audit's raw sink records it from the
    // shared log — in the split, written by accounts-svc and read by audit-svc.
    let a8_credential = idp.token(&format!("epic-{suffix}"))?;
    let (link_code, _) = link_identity(ctx, base, &guest.token, "epic", &a8_credential).await?;
    let promoted = poll_count(
        pool,
        "SELECT count(*) FROM audit.log WHERE topic='user.promoted' \
           AND payload->>'user_id'=$1",
        &guest.user_id,
        1,
    )
    .await;
    p.check(
        &format!("[A8{m}] guest links a real identity -> user.promoted reaches audit.log"),
        link_code == 200 && promoted,
        format!("link={link_code} pid={} promoted={promoted}", guest.user_id),
    );

    // [WL8] second half: the promotion — not the registration — is what grants, and the
    // deterministic `starter:<user_id>` key means the count is exactly one even though
    // BOTH subscriptions have now seen this user.
    let granted = poll_count(
        pool,
        "SELECT count(*) FROM wallet.ledger WHERE idempotency_key = 'starter:' || $1",
        &guest.user_id,
        1,
    )
    .await;
    p.check(
        &format!("[WL8{m}] guest registration credits nothing; promotion credits exactly one starter row"),
        registered_consumed && ledger_before == 0 && granted,
        format!("consumed={registered_consumed} before={ledger_before} after_promotion_is_one={granted}"),
    );

    // [A9] refresh rotation, the grace window and the family kill, on a user of its own
    // so no other login shares its family. The out-of-grace replay is produced by AGEING
    // the consumed row in SQL — the window is 30s and a harness that slept through it
    // would be asserting the clock, not the branch.
    let (_, a9_reg) = post_json(
        ctx,
        &format!("{base}/accounts/register"),
        serde_json::json!({
            "email": format!("refresh-{suffix}@test.local"),
            "password": USER_PASSWORD,
            "displayName": "R",
            "clientId": accountsapi::DEV_GAME_CLIENT_ID
        }),
    )
    .await?;
    let a9_pid = a9_reg
        .get("user_id")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let r0 = a9_reg
        .get("refresh_token")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let refresh_url = format!("{base}/accounts/refresh");

    let (c1, s1) = post_json(ctx, &refresh_url, serde_json::json!({"refresh_token": r0})).await?;
    let r1 = s1
        .get("refresh_token")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let t1 = s1.get("token").and_then(|v| v.as_str()).unwrap_or_default().to_string();
    let rotated = c1 == 200 && !r1.is_empty() && r1 != r0;

    // The positive control that isolates the ONE variable [A9] changes: the same consumed
    // token, replayed IN the window, is the lost-response case — 200 with the recorded
    // successor handed back and nothing revoked.
    let (c2, s2) = post_json(ctx, &refresh_url, serde_json::json!({"refresh_token": r0})).await?;
    let grace = c2 == 200 && s2.get("refresh_token").and_then(|v| v.as_str()) == Some(r1.as_str());

    // The family the kill must revoke, read while its rows still exist.
    let a9_family: String = sqlx::query_scalar("SELECT family_id::text FROM accounts.refresh_tokens WHERE token = $1")
        .bind(&r0)
        .fetch_optional(pool)
        .await?
        .unwrap_or_default();
    sqlx::query("UPDATE accounts.refresh_tokens SET used_at = now() - interval '10 minutes' WHERE token = $1")
        .bind(&r0)
        .execute(pool)
        .await?;

    let (c3, _) = post_json(ctx, &refresh_url, serde_json::json!({"refresh_token": r0})).await?;
    let killed_since = Instant::now();
    // The family kill commits on the 401 path, so it is observable from OUTSIDE: the
    // successor no longer refreshes, the family's rows are gone and its revocation row is
    // written, and the access token minted at rotation stops authenticating once the gateway's
    // next `token_state` pull brings that row, within `REFUSAL_BOUND` of the kill.
    let (c4, _) = post_json(ctx, &refresh_url, serde_json::json!({"refresh_token": r1})).await?;
    let surviving: i64 = sqlx::query_scalar("SELECT count(*) FROM accounts.refresh_tokens WHERE user_id::text = $1")
        .bind(&a9_pid)
        .fetch_one(pool)
        .await?;
    let families: i64 = sqlx::query_scalar("SELECT count(*) FROM accounts.token_families WHERE user_id::text = $1")
        .bind(&a9_pid)
        .fetch_one(pool)
        .await?;
    let family_revocations: i64 =
        sqlx::query_scalar("SELECT count(*) FROM accounts.token_revocations WHERE family_id::text = $1")
            .bind(&a9_family)
            .fetch_one(pool)
            .await?;
    let me = accounts_token_checks::until_refused(killed_since, || async { Ok(accounts_me(ctx, base, &t1).await?.0) })
        .await?;
    p.check(
        &format!("[A9{m}] refresh rotates; in-grace replay 200; late replay -> 401 + family dead, its bearer 401 within the pull bound"),
        rotated
            && grace
            && c3 == 401
            && c4 == 401
            && surviving == 0
            && families == 0
            && family_revocations == 1
            && me.refused,
        format!(
            "rotate={c1} grace={c2}/{grace} late={c3} successor={c4} me=({me}) \
             surviving_refresh_rows={surviving} families={families} family_revocations={family_revocations}"
        ),
    );

    // [P8] the same auth ops on the user-QUIC plane. All four are `auth = "none"`, so
    // they are reachable WITHOUT a bearer — the plane's api-key gate still applies — and
    // the provider resolution renders as the envelope statuses the HTTP front maps to
    // [A6]'s codes: google `Unauthorized` (401) where the split configures it,
    // `Unavailable` (503) in the monolith, which does not; `nope` `Invalid` (400).
    let p8_google = if m.is_empty() { "Unauthorized" } else { "Unavailable" };
    let p8_guest_call = (
        "accounts.createGuest",
        serde_json::json!({"clientId": accountsapi::DEV_GAME_CLIENT_ID}).to_string(),
    );
    let p8 = client_session(ctx, &[p8_guest_call]).await?;
    let p8_secret = p8
        .first()
        .and_then(|v| find_str(v, "device_secret"))
        .unwrap_or_default();
    let p8_refresh = p8
        .first()
        .and_then(|v| find_str(v, "refresh_token"))
        .unwrap_or_default();
    let p8_rest = client_session(
        ctx,
        &[
            (
                "accounts.loginFederated",
                serde_json::json!({"provider": "guest", "credential": p8_secret, "clientId": accountsapi::DEV_GAME_CLIENT_ID}).to_string(),
            ),
            (
                "accounts.loginFederated",
                serde_json::json!({"provider": "google", "credential": "irrelevant", "clientId": accountsapi::DEV_GAME_CLIENT_ID}).to_string(),
            ),
            (
                "accounts.loginFederated",
                serde_json::json!({"provider": "nope", "credential": "irrelevant", "clientId": accountsapi::DEV_GAME_CLIENT_ID}).to_string(),
            ),
            (
                "accounts.refresh",
                serde_json::json!({"refresh_token": p8_refresh}).to_string(),
            ),
        ],
    )
    .await?;
    let statuses: Vec<Option<&str>> = p8.iter().chain(p8_rest.iter()).map(envelope_status).collect();
    p.check(
        &format!("[P8{m}] QUIC createGuest/loginFederated/refresh -> Ok, Ok, {p8_google}, Invalid, Ok"),
        !p8_secret.is_empty() && statuses == vec![Some("Ok"), Some("Ok"), Some(p8_google), Some("Invalid"), Some("Ok")],
        format!("secret={} statuses={statuses:?}", !p8_secret.is_empty()),
    );

    Ok(())
}

async fn poll_count(pool: &PgPool, sql: impl sqlx::SqlSafeStr, cid: &str, want: i64) -> bool {
    let sql = sql.into_sql_str();
    for _ in 0..30 {
        let n: Option<i64> = sqlx::query_scalar(sql.clone())
            .bind(cid)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
        if n == Some(want) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    false
}

async fn client_call(ctx: &Ctx, token: Option<&str>, method: &str, payload: &str) -> Result<serde_json::Value> {
    let ca = ctx.ca_cert.to_str().context("CA cert path not UTF-8")?;
    let trust = DevCA::load_cert_only(ca).map_err(|e| anyhow::anyhow!("load CA: {e}"))?;
    let addr = format!("127.0.0.1:{}", ctx.client_port())
        .parse()
        .context("user addr")?;
    let client = ClientPlaneClient::dial(addr, "localhost", &trust)
        .await
        .map_err(|e| anyhow::anyhow!("dial: {e}"))?;
    let resp = client
        .call(method, token, Some("dev-key-client"), payload.as_bytes())
        .await
        .map_err(|e| anyhow::anyhow!("call: {e}"))?;
    Ok(serde_json::from_slice(&resp).unwrap_or(serde_json::Value::Null))
}

/// Recursively finds the first `"id": "<string>"` field in a JSON value (the QUIC
/// characters.create envelope nests the created character under a status wrapper).
fn find_id(v: &serde_json::Value) -> Option<String> {
    match v {
        serde_json::Value::Object(m) => {
            if let Some(id) = m.get("id").and_then(|x| x.as_str()) {
                return Some(id.to_string());
            }
            m.values().find_map(find_id)
        }
        serde_json::Value::Array(a) => a.iter().find_map(find_id),
        _ => None,
    }
}

/// POST a match report (server key) and return the HTTP status. Retries past a
/// transient gateway 429 (see `create_character`).
async fn report(ctx: &Ctx, g: &str, rid: &str, winner: &str, loser: &str) -> u16 {
    assert_harness_player(winner);
    assert_harness_player(loser);
    for _ in 0..15 {
        let code = match ctx
            .http
            .post(format!("{g}/match/report"))
            .header("X-Api-Key", "dev-key-server")
            .json(&serde_json::json!({"ReportId": rid, "Winner": winner, "Loser": loser}))
            .send()
            .await
        {
            Ok(r) => r.status().as_u16(),
            Err(_) => 0,
        };
        if code == 429 {
            tokio::time::sleep(Duration::from_millis(300)).await;
            continue;
        }
        return code;
    }
    429
}

/// Send one built request, retrying only the gateway's always-on rate-limit 429 (20rps/burst
/// 40) so a single-shot status assertion (D4-404/D4-ILLTYPED) reads the ROUTING outcome, not an
/// incidental rate-limit collision. `RequestBuilder` is not `Clone`-cheap across a body, so this
/// takes the builder once and re-clones it (the bodies here are tiny JSON, cheaply `try_clone`d);
/// a non-clonable body would just send once. Returns `0` on a transport error.
async fn send_status_retrying_429(req: reqwest::RequestBuilder) -> u16 {
    for _ in 0..15 {
        let attempt = match req.try_clone() {
            Some(cloned) => cloned,
            None => return req.send().await.map(|r| r.status().as_u16()).unwrap_or(0),
        };
        let code = attempt.send().await.map(|r| r.status().as_u16()).unwrap_or(0);
        if code == 429 {
            tokio::time::sleep(Duration::from_millis(300)).await;
            continue;
        }
        return code;
    }
    429
}

/// Poll `leaderboard.scores` until `winner`'s row holds exactly `wins`. Reads the ROW, not
/// the `GET /leaderboard` top-100 projection: that list is truncated (`LIMIT 100`) and holds
/// rows this harness does not own, so a freshly reported champion at wins=1 can be a real, correct row
/// that is simply outside the served page. Bounded and fail-closed — a value that never lands
/// returns `false` rather than waiting.
async fn poll_leaderboard_wins(pool: &PgPool, winner: &str, wins: i64) -> bool {
    poll_count(
        pool,
        "SELECT wins FROM leaderboard.scores WHERE player=$1",
        winner,
        wins,
    )
    .await
}

/// `GET /leaderboard` through G, retrying only the always-on rate-limit 429. Returns the
/// status and body.
async fn leaderboard_top(ctx: &Ctx, g: &str) -> (u16, String) {
    for _ in 0..15 {
        if let Ok(r) = ctx
            .http
            .get(format!("{g}/leaderboard"))
            .header("X-Api-Key", "dev-key-client")
            .send()
            .await
        {
            let code = r.status().as_u16();
            if code == 429 {
                tokio::time::sleep(Duration::from_millis(300)).await;
                continue;
            }
            return (code, r.text().await.unwrap_or_default());
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    (429, String::new())
}

/// Fire `n` concurrent GETs at `url` (optional api key) and return how many got 429.
async fn burst_429(ctx: &Ctx, url: &str, api_key: Option<&str>, n: u32) -> u32 {
    let mut hs = Vec::new();
    for _ in 0..n {
        let http = ctx.http.clone();
        let url = url.to_string();
        let key = api_key.map(|s| s.to_string());
        hs.push(tokio::spawn(async move {
            let mut req = http.get(url);
            if let Some(k) = key {
                req = req.header("X-Api-Key", k);
            }
            req.send().await.map(|r| r.status().as_u16()).unwrap_or(0)
        }));
    }
    let mut n429 = 0;
    for h in hs {
        if let Ok(429) = h.await {
            n429 += 1;
        }
    }
    n429
}

/// True if a user call's DOMAIN status equals `want` (auth/routing failures ride the
/// Ok envelope as `{"status":"..."}`), or a transport Err mentions it.
fn status_or_err(r: &Result<serde_json::Value>, want: &str) -> bool {
    match r {
        Ok(v) => v.get("status").and_then(|s| s.as_str()) == Some(want),
        Err(e) => e.to_string().contains(want),
    }
}

/// [P6] one persistent user connection depletes the per-connection bucket (burst 20)
/// by CONCURRENCY, not call speed: it fans out 60 simultaneous calls on the one
/// connection, so the limiter is observable under any realistic load (the old
/// sequential 22-call version only ever saw a denial if avg call latency stayed
/// <5ms — green on an idle box, red under load; a 60-wide burst would need the
/// server to spread admission over >4s of refill to dodge every denial). At least
/// one call must be rate-limited. Then, after a refill pause, a single sequential
/// call must succeed again — proving the limiter is per-connection and transient,
/// not sticky. Same fan-out idiom as `burst_429` / [AD2b]/[AD2c].
async fn client_burst(ctx: &Ctx) -> bool {
    let Some(ca) = ctx.ca_cert.to_str() else { return false };
    let Ok(trust) = DevCA::load_cert_only(ca) else {
        return false;
    };
    let Ok(addr) = format!("127.0.0.1:{}", ctx.client_port()).parse() else {
        return false;
    };
    let Ok(client) = ClientPlaneClient::dial(addr, "localhost", &trust).await else {
        return false;
    };
    let client = std::sync::Arc::new(client);

    // Fan out 60 concurrent calls on the ONE connection (burst 20, refill 10 rps).
    // For ALL of them to pass, the server would have to spread admission over >4s
    // of refill — margin against load, not a guarantee (a wall-clock-free proof
    // would need a clock seam in the limiter); 60 vs the old 25 turns "the server
    // stalls >500ms and the denial vanishes" into "the server stalls >4s".
    let mut hs = Vec::new();
    for _ in 0..60 {
        let client = client.clone();
        hs.push(tokio::spawn(async move {
            client
                .call("leaderboard.topScores", None, Some("dev-key-client"), b"{}")
                .await
        }));
    }
    let mut limited = false;
    for h in hs {
        if let Ok(Err(e)) = h.await {
            if e.to_string().contains("rate limit") {
                limited = true;
            }
        }
    }

    // Refill pause, then ONE sequential call must succeed again — the bucket refilled,
    // so the earlier denials were transient, not a sticky per-connection ban.
    tokio::time::sleep(Duration::from_millis(2000)).await;
    let refilled = match client
        .call("leaderboard.topScores", None, Some("dev-key-client"), b"{}")
        .await
    {
        Ok(resp) => serde_json::from_slice::<serde_json::Value>(&resp)
            .ok()
            .and_then(|v| v.get("status").and_then(|s| s.as_str()).map(|s| s == "Ok"))
            .unwrap_or(false),
        Err(_) => false,
    };

    limited && refilled
}
