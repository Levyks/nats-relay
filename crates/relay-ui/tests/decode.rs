//! Schemas, decode profiles and the RPC inspector.

mod common;

use common::{open, signed_in};
use relay_api::decode::*;
use relay_api::messages::{Payload, Reading, Step};
use relay_api::{Blob, ClusterId, Listen, LiveEvent, Time};
use relay_ui::{Page, Route};
use sagui::headless::{Role, TestApp};

const ID: ClusterId = ClusterId(1);
const WIDTHS: [u32; 2] = [1280, 420];

fn settle(ui: &mut TestApp) {
    for _ in 0..4 {
        ui.run_tasks();
    }
}

fn check(ui: &mut TestApp) {
    ui.expect_no_overflow();
    ui.assert_accessible();
}

fn get_method() -> Method {
    Method {
        path: "shop.v1.Orders/Get".into(),
        input: "shop.v1.GetOrderRequest".into(),
        output: "shop.v1.Order".into(),
        client_streams: false,
        server_streams: false,
    }
}

fn schema() -> Schema {
    Schema {
        path: "shop/v1/orders.proto".into(),
        package: "shop.v1".into(),
        messages: vec!["shop.v1.Order".into(), "shop.v1.GetOrderRequest".into()],
        methods: vec![get_method()],
        changed: Time(0),
    }
}

fn profile() -> Profile {
    Profile {
        id: 3,
        name: "Shop".into(),
        enabled: true,
        calls: Some(CallRules {
            call: "rpc.{service}.{caller}.{method}".into(),
            ..CallRules::default()
        }),
        mappings: vec![Mapping {
            pattern: "orders.>".into(),
            format: Format::Protobuf {
                type_name: "shop.v1.Order".into(),
                reply_type: None,
            },
        }],
    }
}

fn step(what: &str, from: &str, result: &str) -> Step {
    Step {
        what: what.into(),
        from: from.into(),
        result: result.into(),
    }
}

fn call(outcome: Outcome) -> Call {
    Call {
        id: "c-1".into(),
        at: Time(52_330_842),
        subject: "rpc.Orders.web.Get".into(),
        method: Some(get_method()),
        caller: Some("web".into()),
        outcome,
        duration_ms: Some(8.0),
        frames: 2,
    }
}

fn frame(after_ms: f64, direction: Direction, kind: FrameKind) -> Frame {
    Frame {
        after_ms,
        direction,
        kind,
        subject: "rpc.Orders.web.Get".into(),
        headers: vec![("Rpc-Call-Id".into(), "c-1".into())],
        payload: Payload {
            size: 3,
            bytes: Blob(vec![10, 1, 97]),
            read: Reading::Protobuf {
                type_name: "shop.v1.GetOrderRequest".into(),
                messages: vec!["{\n  \"orderId\": \"a\"\n}".into()],
                unknown_fields: false,
            },
            steps: vec![step("method", "Get", "shop.v1.Orders/Get")],
        },
        seq: None,
        count: 1,
        expected: None,
    }
}

#[test]
fn schemas_show_source_and_methods_and_refuse_a_delete_with_the_reason() {
    for width in WIDTHS {
        let fake = signed_in()
            .on::<SchemaList>(|_| Ok(vec![schema()]))
            .on::<SchemaSource>(|_| Ok("syntax = \"proto3\";\npackage shop.v1;".into()))
            .on::<SchemaDelete>(|_| {
                Err(relay_api::ApiError::Conflict(
                    "orders.proto is imported by carts.proto.".into(),
                ))
            });
        let route = Route::Cluster(ID, Page::Schemas(None));
        let (_, mut ui) = open(&fake, route, width);
        check(&mut ui);
        ui.by_text("shop/v1/orders.proto").click();
        settle(&mut ui);
        ui.by_text("Methods").expect_count(2);
        check(&mut ui);
        ui.button("Delete").click();
        settle(&mut ui);
        ui.by_role(Role::Dialog).expect_count(1);
        check(&mut ui);
    }
}

#[test]
fn a_schema_that_does_not_compile_says_which_line() {
    let fake = signed_in()
        .on::<SchemaList>(|_| Ok(Vec::new()))
        .on::<SchemaAdd>(|_| {
            Err(relay_api::ApiError::Invalid(
                "a.proto:3:3: expected a type".into(),
            ))
        });
    let (_, mut ui) = open(&fake, Route::Cluster(ID, Page::Schemas(None)), 420);
    ui.by_text("No schemas yet").expect_visible();
    ui.button("Paste").click();
    settle(&mut ui);
    check(&mut ui);
    ui.input("Path").fill("a.proto");
    ui.button("Add").click();
    settle(&mut ui);
    ui.by_text("a.proto:3:3: expected a type").expect_visible();
    assert_eq!(fake.asked::<SchemaAdd>()[0].files[0].path, "a.proto");
}

#[test]
fn a_profile_is_edited_tried_and_saved() {
    for width in WIDTHS {
        let fake = signed_in()
            .on::<TypeNames>(|_| Ok(vec!["shop.v1.Order".into()]))
            .on::<ProfileList>(|_| Ok(vec![profile()]))
            .on::<ProfileSave>(|_| Ok(3))
            .on::<SubjectResolve>(|_| {
                Ok(Resolved {
                    profile: Some("Shop".into()),
                    format: Format::Guess,
                    method: None,
                    tokens: Vec::new(),
                    steps: vec![step("method", "Get", "shop.v1.Orders/Get")],
                })
            });
        let (_, mut ui) = open(&fake, Route::Cluster(ID, Page::Profiles), width);
        check(&mut ui);
        ui.button("Edit").click();
        settle(&mut ui);
        check(&mut ui);
        ui.input("Subject").scroll_into_view();
        ui.input("Subject").fill("rpc.Orders.web.Get");
        settle(&mut ui);
        ui.by_text("Get → shop.v1.Orders/Get").expect_count(1);
        let asked = fake.asked::<SubjectResolve>();
        assert_eq!(asked.last().unwrap().draft.as_ref().unwrap().name, "Shop");
        ui.input("Name").scroll_into_view();
        ui.input("Name").fill("Store");
        ui.button("Save").scroll_into_view();
        ui.button("Save").click();
        settle(&mut ui);
        assert_eq!(fake.asked::<ProfileSave>()[0].profile.name, "Store");
    }
}

#[test]
fn a_call_shows_its_gap_and_news_while_recording() {
    for width in WIDTHS {
        let fake = signed_in()
            .on::<CallList>(|_| Ok(vec![call(Outcome::Gap)]))
            .on::<CallFrames>(|_| {
                let mut lost = frame(8.0, Direction::Down, FrameKind::Data);
                (lost.seq, lost.expected) = (Some(8), Some(5));
                Ok(vec![frame(0.0, Direction::Up, FrameKind::Request), lost])
            });
        let route = Route::Cluster(ID, Page::Calls(None));
        let (_, mut ui) = open(&fake, route, width);
        check(&mut ui);
        ui.by_text("Orders/Get").click();
        settle(&mut ui);
        ui.by_role(Role::Alert)
            .name("Frames are missing. Expected sequence 5, got 8, on the way Down.")
            .expect_count(1);
        check(&mut ui);
        ui.button("Start recording").click();
        settle(&mut ui);
        let mut news = call(Outcome::NoReply);
        news.id = "c-2".into();
        let listen = Listen::Calls { cluster: ID };
        assert_eq!(fake.emit(&listen, LiveEvent::Call(news)), 1);
        settle(&mut ui);
        ui.by_text("Stop recording").expect_count(1);
        check(&mut ui);
    }
}
