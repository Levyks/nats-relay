//! The audit log: what is asked for with each filter, paging, and one entry in full.

mod common;

use common::open;
use relay_api::Time;
use relay_api::access::*;
use relay_api::audit::*;
use relay_ui::testing::Fake;
use relay_ui::{Route, root, theme};
use sagui::headless::{Locator, TestApp};
use sagui::localization::packs;
use std::time::Duration;

fn entry(id: i64) -> AuditEntry {
    let (action, target, token, error) = match id % 4 {
        0 => ("MessageGet", "ORDERS / seq 42", Some("Claude Code"), None),
        1 => ("StreamPurge", "INVOICES", None, None),
        // The third from above, and the only one of its action.
        2 if id == 118 => (
            "KeyPut",
            "FLAGS / new.checkout",
            Some("nightly report"),
            Some("You do not have the permission for this on this cluster."),
        ),
        2 => ("KeyDelete", "FLAGS / beta.search", None, None),
        _ => ("UserSave", "bo", None, None),
    };
    AuditEntry {
        id,
        at: Time(1_798_400_000_000 + id * 61_000),
        user: if id % 3 == 0 { "bo" } else { "ann" }.into(),
        token: token.map(str::to_owned),
        cluster: if action == "UserSave" { "" } else { "shop-eu" }.into(),
        action: action.into(),
        target: target.into(),
        error: error.map(str::to_owned),
    }
}

/// A log of 120 entries, which answers without looking at the filter.
fn web() -> Fake {
    common::signed_in()
        .signing_in()
        .on::<WhoAmI>(|_| {
            Ok(Me {
                user: Some(User {
                    id: UserId(1),
                    name: "ann".into(),
                    admin: true,
                    can_add_clusters: true,
                    disabled: false,
                    ldap: false,
                    created: Time(0),
                }),
                can_add_clusters: true,
                ldap: false,
                version: "test".into(),
            })
        })
        .on::<AuditNamesGet>(|_| {
            Ok(AuditNames {
                users: vec!["ann".into(), "bo".into()],
                clusters: vec!["shop-eu".into(), "gone".into()],
            })
        })
        .on::<AuditPage>(|op| {
            if op.filter.search.iter().any(|w| w.text == "nothing") {
                return Ok(Vec::new());
            }
            let newest = op.before.unwrap_or(121) - 1;
            let ids = (1..=newest).rev().take(op.limit as usize);
            Ok(ids.map(entry).collect())
        })
}

fn last(fake: &Fake) -> AuditPage {
    fake.asked::<AuditPage>().last().unwrap().clone()
}

/// Also where the page has to be scrolled for it.
fn click(what: &mut Locator<'_>) {
    what.scroll_into_view();
    what.click();
}

fn settle(ui: &mut TestApp) {
    ui.advance_time(Duration::from_millis(400));
    ui.run_tasks();
}

#[test]
fn it_is_read_in_pages_and_a_filter_begins_at_the_newest() {
    let fake = web();
    let (_, mut ui) = open(&fake, Route::Audit, 1280);
    assert_eq!((last(&fake).before, last(&fake).limit), (None, 51));
    assert_eq!(last(&fake).filter, AuditFilter::default());
    ui.button("Newer").expect_disabled();
    ui.button("Clear filters").expect_count(0);
    click(&mut ui.button("Older"));
    settle(&mut ui);
    assert_eq!(last(&fake).before, Some(71));
    click(&mut ui.button("Older"));
    settle(&mut ui);
    assert_eq!(last(&fake).before, Some(21));
    ui.button("Older").expect_disabled();
    click(&mut ui.button("Newer"));
    settle(&mut ui);
    assert_eq!(last(&fake).before, Some(71));

    click(&mut ui.checkbox("Failed only"));
    settle(&mut ui);
    let asked = last(&fake);
    assert!(asked.filter.failed && asked.before.is_none());
    ui.button("Newer").expect_disabled();
    click(&mut ui.button("Clear filters"));
    settle(&mut ui);
    assert_eq!(last(&fake).filter, AuditFilter::default());
}

#[test]
fn a_word_of_the_screen_finds_the_action_in_each_language() {
    for (pack, language, label, typed) in [
        (packs::english(), 0, "Search", "purge invoices"),
        (
            packs::brazilian_portuguese(),
            1,
            "Buscar",
            "limpar invoices",
        ),
    ] {
        let fake = web();
        let relay = fake.relay();
        relay.locale.set(relay_ui::languages()[language].clone());
        relay.router.replace(Route::Audit);
        let mut ui = TestApp::builder()
            .size(1280, 900)
            .reduced_motion(true)
            .locale(pack)
            .mount(move || root(relay));
        settle(&mut ui);
        ui.input(label).fill(typed);
        settle(&mut ui);
        let search = last(&fake).filter.search;
        assert_eq!(search[0].also, ["StreamPurge"]);
        assert_eq!((&*search[1].text, search[1].also.len()), ("invoices", 0));
    }
}

#[test]
fn what_is_chosen_is_asked_for() {
    let fake = web();
    let (_, mut ui) = open(&fake, Route::Audit, 1280);
    ui.select("Kind").choose("Read by programs");
    ui.select("User").choose("bo");
    ui.select("Cluster").choose("gone");
    settle(&mut ui);
    let filter = last(&fake).filter;
    assert_eq!(filter.kind, Some(AuditKind::Read));
    assert_eq!(filter.user.as_deref(), Some("bo"));
    assert_eq!(filter.cluster.as_deref(), Some("gone"));
    ui.input("Search").fill("nothing");
    settle(&mut ui);
    ui.by_text("No entry fits these filters.").expect_count(1);
}

#[test]
fn an_entry_opens_with_all_of_it() {
    for width in [1280, 420] {
        let fake = web();
        let (_, mut ui) = open(&fake, Route::Audit, width);
        ui.expect_no_overflow();
        ui.assert_accessible();
        click(&mut ui.by_text("Write key"));
        settle(&mut ui);
        ui.expect_text("Failed: You do not have the permission for this on this cluster.");
        ui.expect_text("nightly report");
        ui.expect_text("KeyPut");
        ui.expect_no_overflow();
        ui.assert_accessible();
        ui.button("Close").click();
        settle(&mut ui);
        ui.by_text("KeyPut").expect_count(0);
    }
}

#[test]
fn the_desktop_has_no_users_to_choose() {
    let fake = common::signed_in()
        .on::<AuditNamesGet>(|_| Ok(AuditNames::default()))
        .on::<AuditPage>(|_| Ok(Vec::new()));
    let (_, mut ui) = open(&fake, Route::Audit, 1280);
    settle(&mut ui);
    ui.by_text("Nothing is written down yet.").expect_count(1);
    ui.by_text("Programs").expect_count(0);
    ui.expect_text("What was changed through Relay. Messages and values are never written down.");
    ui.by_text("User").expect_count(0);
    ui.expect_text("The newest 100,000 entries are kept.");
}

/// `RELAY_PICTURES=folder cargo test -p relay-ui --test audit -- --ignored`
#[test]
#[ignore = "writes pictures"]
fn pictures() {
    let folder = std::env::var("RELAY_PICTURES").unwrap();
    std::fs::create_dir_all(&folder).unwrap();
    for (dark, width, height) in [(false, 1280, 900), (true, 1280, 900), (true, 420, 900)] {
        let relay = web().relay();
        relay.router.replace(Route::Audit);
        let mut ui = TestApp::builder()
            .size(width, height)
            .theme(theme(dark))
            .locale(packs::english())
            .reduced_motion(true)
            .utc_offset(0)
            .pixels()
            .mount(move || root(relay));
        settle(&mut ui);
        let name = format!(
            "{folder}/audit-{width}-{}",
            if dark { "dark" } else { "light" }
        );
        ui.save_png(format!("{name}.png")).unwrap();
        ui.checkbox("Failed only").click();
        settle(&mut ui);
        click(&mut ui.by_text("Write key"));
        settle(&mut ui);
        ui.save_png(format!("{name}-entry.png")).unwrap();
    }
}
