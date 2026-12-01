//! The admin provider: its manifest, and what it answers with no bridge configured.

use super::*;
use crate::admin::{manifest, BILLING, EVENTS, LOCKS, NO_LORESERVER, REPOS, SECTION, SERVER};
use controlplane::{InvokeCall, Point, Provider, PROVIDER_SLOT};

/// The one provider `init` contributed.
fn provider(ctx: &Context) -> Arc<dyn Provider> {
    let mut providers = ctx.contributions(PROVIDER_SLOT);
    assert_eq!(providers.len(), 1, "lore contributes one provider");
    providers.remove(0)
}

#[test]
fn manifest_lists_the_five_lore_pages() {
    let m = manifest();
    assert_eq!(m.module, "lore");
    assert!(m.writes, "force unlock, protect and create are writes");
    assert_eq!(m.sections.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), [SECTION]);
    let pages: Vec<&str> = m.pages.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(pages, [REPOS, LOCKS, SERVER, EVENTS, BILLING]);
    for entry in &m.entries {
        assert_eq!(entry.section, SECTION, "{} sits in the Lore section", entry.id);
        assert!(pages.contains(&entry.page.as_str()), "{} opens a declared page", entry.id);
    }
    assert_eq!(m.entries.len(), pages.len(), "one nav entry per page");
    for page in &m.pages {
        for id in page.layout.ids() {
            let decl = m.contributions.iter().find(|c| &c.id == id).unwrap_or_else(|| panic!("{id} is declared"));
            assert_eq!(decl.point, Point::Page(page.id.clone()), "{id} sits on {}", page.id);
        }
    }
}

#[tokio::test]
async fn without_a_bridge_the_provider_builds_and_a_loreserver_write_is_unavailable() {
    let (ctx, _module) = try_wired(Arc::new(Silent), env(&[])).unwrap();
    let provider = provider(&ctx);
    assert_eq!(provider.manifest(), manifest());
    let call = InvokeCall {
        module: "lore".into(),
        action: "lock.force-unlock".into(),
        entity: None,
        input: Default::default(),
        expected_revision: None,
        reason: None,
        operator: "op".into(),
        item: None,
        request_id: None,
    };
    let e = provider.invoke(call).await.expect_err("no loreserver to call");
    assert_eq!(e.status, Status::Unavailable, "{e:?}");
    assert!(e.msg.contains(NO_LORESERVER), "{e:?}");
}
