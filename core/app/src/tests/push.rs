use super::super::*;
use super::support::*;

// ============================================================================
// `select_push_sink` (push hub, Step 2): the ONE authority deciding which sink a
// process installs on `ctx.push()`. Zero/one/two are three different startup
// outcomes and the two-sink arm is otherwise reachable only by booting a fleet
// mis-wired with both a front-door sink and a backplane sender.
// ============================================================================

#[test]
fn no_contributed_push_sink_is_legal_and_installs_nothing() {
    // The common split process: it hosts neither the front door's local sink nor a
    // backplane sender, so `ctx.push().send` answers `NoSink` rather than failing boot.
    assert!(select_push_sink(Vec::new()).unwrap().is_none());
}

#[test]
fn one_contributed_push_sink_is_the_one_installed() {
    let sink = counting_sink();
    let picked = select_push_sink(vec![sink.clone()])
        .unwrap()
        .expect("a single contribution installs");
    assert!(
        Arc::ptr_eq(&picked, &sink),
        "the contributed sink itself is installed, not a substitute"
    );
}

#[test]
fn two_contributed_push_sinks_fail_startup_naming_the_count() {
    // A process resolving a target two ways has no right answer; silently picking one
    // would make the losing wiring invisible. The count is in the message so an
    // operator can tell a double-contribution from a missing one.
    let Err(err) = select_push_sink(vec![counting_sink(), counting_sink()]) else {
        panic!("two sinks must fail startup");
    };
    let msg = err.to_string();
    assert!(msg.contains('2'), "the failure names how many were contributed: {msg}");
    assert!(msg.contains("push::SINK_SLOT"), "{msg}");
}



