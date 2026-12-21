use super::extract_form_fields;

#[test]
fn form_extractor_decodes_minijinja_attributes_once() {
    let html = r#"<form><input type="hidden" name="_expected_state" value="{&quot;name&quot;:&quot;dev&amp;ops&quot;,&quot;literal&quot;:&quot;&amp;quot;&quot;,&quot;path&quot;:&quot;a&#x2f;b&quot;,&quot;quote&quot;:&quot;&#x27;&quot;,&quot;tag&quot;:&quot;&lt;&gt;&quot;}"></form>"#;

    assert_eq!(
        extract_form_fields(html),
        vec![(
            "_expected_state".to_string(),
            r#"{"name":"dev&ops","literal":"&quot;","path":"a/b","quote":"'","tag":"<>"}"#.to_string(),
        )],
    );
}

/// The failing branch of the pre-spawn probe: a port that already has a listener
/// (a stale process from a previous hung run) must bail loudly, naming the port and
/// the service about to be spawned.
#[test]
fn stale_listener_probe_bails_when_the_port_is_already_bound() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    let port = listener.local_addr().expect("local addr").port();

    let error = super::ensure_no_stale_listener("probe-svc", port).expect_err("occupied port must be rejected");
    let message = format!("{error:#}");
    assert!(
        message.contains(&format!(":{port}")) && message.contains("probe-svc"),
        "error must name the port and service: {message}"
    );

    // Positive control: once the listener is gone, the same port passes.
    drop(listener);
    super::ensure_no_stale_listener("probe-svc", port).expect("freed port must pass");
}

/// [LG1]'s once-wrong branch: a User cell whose label never arrived. The portal then draws
/// the plain id as the cell text (core admin `ref_cell`); the predicate must refuse it, and
/// accept the same cell drawing the handle, with the uuid left only in the link. The markup is
/// the portal's user cell (`primitives.html.tmpl` `cell_one`), `/` escaped in the href as
/// minijinja draws it.
#[test]
fn ledger_user_cell_refuses_an_unlabelled_uuid() {
    use super::wallet_ledger_checks::user_cell_ok;
    let pid = "0b6f3c2e-7a41-4d8e-9c55-1f2a3b4c5d6e";
    let cell = |href: &str, initials: &str, value: &str| {
        format!(
            r#"<a href="{href}" style="color:inherit"><span class="user-cell"><span class="avatar" style="background:#6b8afd">{initials}</span><span>{value}</span></span></a>"#
        )
    };
    let link = format!("&#x2f;admin&#x2f;e&#x2f;user&#x2f;{pid}");

    assert!(user_cell_ok(&cell(&link, "L", "Ledger#1812"), pid, "Ledger#1812"));
    // The unlabelled draw: the uuid as the text.
    assert!(!user_cell_ok(&cell(&link, "0", pid), pid, "Ledger#1812"));
    // Another user's label, a link to another user, or no link at all is no pass either.
    assert!(!user_cell_ok(&cell(&link, "L", "Ledger#0001"), pid, "Ledger#1812"));
    assert!(!user_cell_ok(
        &cell("&#x2f;admin&#x2f;e&#x2f;user&#x2f;other", "L", "Ledger#1812"),
        pid,
        "Ledger#1812"
    ));
    assert!(!user_cell_ok(
        r#"<span class="user-cell"><span>Ledger#1812</span></span>"#,
        pid,
        "Ledger#1812"
    ));
    // The uuid outside the link, even in markup only, is refused.
    let leaked =
        cell(&link, "L", "Ledger#1812").replace(r#"class="user-cell""#, &format!(r#"class="user-cell" title="{pid}""#));
    assert!(!user_cell_ok(&leaked, pid, "Ledger#1812"));
}

#[test]
fn inventory_holding_read_takes_exactly_one_row() {
    use super::inventory_admin_checks::only;
    assert_eq!(only(vec!["coin"], "user holding").unwrap(), "coin");
    // A second holding fails the fixture instead of letting the first row pass (a fetch_one
    // would take it), and so does none.
    let two = only(vec!["coin", "sword"], "user holding").unwrap_err();
    assert!(two.to_string().contains("2 user holding rows"), "{two}");
    assert!(only(Vec::<&str>::new(), "character holding").is_err());
}

/// `Proof::check` records the name of a PASSING check too, so a red check cannot hide behind
/// an id it shares with a green one: the sort refuses the pair although only one failed.
#[test]
fn proof_records_passing_names_so_the_sort_refuses_a_shared_id() {
    let mut p = super::Proof::default();
    p.check("[NT1m] monolith create_guest for the inbox read", true, "guest=201");
    p.check("[NT1m] monolith POST /notifications/list", false, "code=500");
    p.check("unnamed", true, "");
    assert_eq!(p.pass, 2);
    assert_eq!(p.fail.len(), 1);
    assert_eq!(p.names["NT1m"].len(), 2, "{:?}", p.names);
    let err = super::expected_red::sort(&super::expected_red::ExpectedRed::new(), &p.names, &p.fail)
        .expect_err("one id under two names must be refused")
        .to_string();
    assert!(
        err.contains("NT1m") && err.contains("create_guest") && err.contains("/notifications/list"),
        "{err}"
    );
}

/// The macro now draws `<div class="toast" data-toast>` with an icon svg before the text; the
/// reader finds it by the attribute, drops the icon and trims. A page without one reads empty.
#[test]
fn toast_reader_finds_the_data_toast_attribute_and_strips_the_icon() {
    use super::characters_admin_checks::toast;

    let drawn = r#"<main><h1>Roles</h1></main><div class="toast" data-toast><svg viewBox="0 0 24 24"><path d="M5 12l5 5L20 7"/></svg> Role saved &amp; applied</div>"#;
    assert_eq!(toast(drawn), "Role saved & applied");

    let reordered = r#"<div data-toast class="toast err"><svg><circle cx="1"/></svg> Denied</div>"#;
    assert_eq!(toast(reordered), "Denied");

    let none = r#"<main><p>data-toast is only prose here</p><div class="state">empty</div></main>"#;
    assert_eq!(toast(none), "");
}
