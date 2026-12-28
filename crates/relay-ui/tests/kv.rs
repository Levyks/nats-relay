//! The key-value pages.

mod common;

use common::{cluster, open, signed_in};
use relay_api::clusters::ClusterList;
use relay_api::jetstream::Storage;
use relay_api::kv::*;
use relay_api::messages::{Payload, Reading};
use relay_api::{ApiError, Blob, ClusterId, Rights, Time};
use relay_ui::testing::Fake;
use relay_ui::{Page, Route};

fn bucket() -> Bucket {
    Bucket {
        config: BucketConfig {
            name: "FLAGS".into(),
            description: "Switches of the shop".into(),
            history: 5,
            ttl_ms: None,
            max_bytes: None,
            max_value_size: None,
            storage: Storage::File,
            replicas: 1,
        },
        entries: 12,
        bytes: 4096,
        replicas: Vec::new(),
    }
}

fn row(key: &str, revision: u64) -> KeyRow {
    KeyRow {
        key: key.into(),
        revision,
        at: Time(0),
        operation: Operation::Put,
        size: 3,
    }
}

fn revision(number: u64, value: &str) -> Revision {
    Revision {
        revision: number,
        at: Time(0),
        operation: Operation::Put,
        value: Some(Payload {
            size: value.len() as u64,
            bytes: Blob(value.as_bytes().to_vec()),
            read: Reading::Text { text: value.into() },
            steps: Vec::new(),
        }),
    }
}

fn answered() -> Fake {
    signed_in()
        .on::<BucketList>(|_| Ok(vec![bucket()]))
        .on::<KeyList>(|_| {
            Ok(KeyPage {
                rows: vec![row("shop.checkout.enabled", 1842), row("shop.theme", 7)],
                after: None,
            })
        })
        .on::<KeyHistory>(|_| Ok(vec![revision(1842, "on"), revision(1700, "off")]))
}

fn key_route() -> Route {
    Route::Cluster(
        ClusterId(1),
        Page::Bucket("FLAGS".into(), Some("shop.theme".into())),
    )
}

#[test]
fn the_buckets_fit_wide_and_narrow() {
    for width in [1280, 420] {
        let (_, mut ui) = open(
            &answered(),
            Route::Cluster(ClusterId(1), Page::Buckets),
            width,
        );
        ui.by_text("FLAGS").expect_visible();
        ui.expect_no_overflow();
        ui.assert_accessible();
    }
}

#[test]
fn a_bucket_with_a_key_fits_wide_and_narrow() {
    for width in [1280, 420] {
        let (_, mut ui) = open(&answered(), key_route(), width);
        ui.button("Edit").expect_visible();
        ui.expect_no_overflow();
        ui.assert_accessible();
    }
}

#[test]
fn a_viewer_is_offered_nothing_that_writes() {
    let fake = answered().on::<ClusterList>(|_| {
        let mut only_look = cluster(1, "prod");
        only_look.rights = Rights::READ;
        Ok(vec![only_look])
    });
    let (_, mut ui) = open(&fake, key_route(), 1280);
    ui.by_text("shop.theme").expect_count(2);
    for name in ["Edit", "Delete", "Purge", "New key", "Delete bucket"] {
        ui.by_role(sagui::headless::Role::Button)
            .name(name)
            .expect_count(0);
    }
}

#[test]
fn a_change_by_somebody_else_is_told_and_overwriting_is_at_what_was_seen() {
    use std::cell::Cell;
    use std::rc::Rc;
    let latest = Rc::new(Cell::new(1842));
    let seen = latest.clone();
    let server = latest.clone();
    let fake = answered()
        .on::<KeyHistory>(move |_| Ok(vec![revision(seen.get(), "on")]))
        .on::<KeyPut>(move |put| match put.expect {
            Expect::Revision { revision } if revision == server.get() => Ok(revision + 1),
            _ => Err(ApiError::Conflict("changed".into())),
        });
    let (_, mut ui) = open(&fake, key_route(), 1280);
    ui.button("Edit").click();
    ui.run_tasks();
    // Somebody else writes while the dialog is open.
    latest.set(1857);
    ui.button("Save").click();
    for _ in 0..4 {
        ui.run_tasks();
    }
    ui.expect_text(
        "This key has changed since you opened it. You had revision 1842, now it is 1857.",
    );
    ui.button("Overwrite").click();
    for _ in 0..4 {
        ui.run_tasks();
    }
    let puts = fake.asked::<KeyPut>();
    let expected: Vec<_> = puts.iter().map(|p| p.expect).collect();
    assert_eq!(
        expected,
        [
            Expect::Revision { revision: 1842 },
            Expect::Revision { revision: 1857 }
        ]
    );
}

#[test]
fn a_cut_value_cannot_be_edited_and_is_restored_by_the_backend() {
    let fake = answered()
        .on::<KeyHistory>(|_| {
            let mut latest = revision(1842, "only the beginning");
            let mut older = revision(1700, "also only the beginning");
            for r in [&mut latest, &mut older] {
                if let Some(value) = &mut r.value {
                    value.size = 1_000_000;
                }
            }
            Ok(vec![latest, older])
        })
        .on::<KeyRestore>(|_| Ok(1843));
    for width in [1280, 420] {
        let (_, mut ui) = open(&fake, key_route(), width);
        ui.button("Edit").expect_disabled();
        ui.button("Download").expect_visible();
        ui.expect_no_overflow();
        ui.assert_accessible();
    }
    let (_, mut ui) = open(&fake, key_route(), 1280);
    ui.tab("History").click();
    ui.run_tasks();
    ui.by_text("1700").click();
    ui.run_tasks();
    ui.button("Restore as a new revision").scroll_into_view();
    ui.button("Restore as a new revision").click();
    ui.run_tasks();
    let asked = fake.asked::<KeyRestore>();
    assert_eq!(asked[0].revision, 1700);
    assert_eq!(asked[0].expect, Expect::Revision { revision: 1842 });
    assert!(fake.asked::<KeyPut>().is_empty());
}

#[test]
fn a_deletion_is_asked_about_and_happens_at_the_revision_on_screen() {
    let fake = answered().on::<KeyDelete>(|_| Ok(()));
    let (_, mut ui) = open(&fake, key_route(), 420);
    ui.button("Delete").click();
    ui.run_tasks();
    assert!(fake.asked::<KeyDelete>().is_empty());
    ui.expect_no_overflow();
    ui.dialog("Delete this key?").button("Delete").click();
    ui.run_tasks();
    let asked = fake.asked::<KeyDelete>();
    assert_eq!(asked[0].expect, Expect::Revision { revision: 1842 });
}
