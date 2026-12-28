//! Access tokens: who sees them, what is sent to make one, and that it is shown once.

mod common;

use common::{cluster, open, signed_in};
use relay_api::access::*;
use relay_api::clusters::ClusterList;
use relay_api::{ApiError, ClusterId, Right, Rights, Time};
use relay_ui::testing::Fake;
use relay_ui::{Route, root, theme};
use sagui::headless::TestApp;
use sagui::localization::packs;

const WIDTHS: [u32; 2] = [1280, 420];
const SECRET: &str = "relay_Zm9yIHRoZSB0ZXN0cyBvbmx5LCBub3QgYSB0b2tlbg";
/// Far in the future.
const LATER: Time = Time(4_000_000_000_000);

fn me(admin: bool) -> Me {
    Me {
        user: Some(User {
            id: UserId(1),
            name: "ann".into(),
            admin,
            can_add_clusters: admin,
            disabled: false,
            ldap: false,
            created: Time(0),
        }),
        can_add_clusters: admin,
        ldap: false,
        version: "test".into(),
    }
}

fn token(id: i64, user: &str, name: &str, expires: Time) -> Token {
    Token {
        id: TokenId(id),
        user: user.into(),
        name: name.into(),
        created: Time(0),
        expires,
        used: (id == 1).then_some(Time(1_000_000_000_000)),
        access: vec![("prod".into(), Rights::READ)],
    }
}

/// The web console for somebody with these rights on `prod`, who sees `staging` too.
fn web(admin: bool, rights: Rights) -> Fake {
    Fake::new()
        .signing_in()
        .on::<WhoAmI>(move |_| Ok(me(admin)))
        .on::<ClusterList>(move |_| {
            let mut prod = cluster(1, "prod");
            prod.rights = rights;
            Ok(vec![prod, cluster(2, "staging")])
        })
        .on::<TokenList>(|op| {
            let mut all = vec![
                token(1, "ann", "script", LATER),
                token(2, "ann", "old", Time(0)),
            ];
            if op.everybody {
                all.push(token(3, "bo", "script", LATER));
            }
            Ok(all)
        })
        .on::<TokenCreate>(|_| Ok(SECRET.into()))
        .on::<TokenDelete>(|_| Ok(()))
}

fn settings(fake: &Fake, width: u32) -> TestApp {
    let (_, ui) = open(fake, Route::Settings, width);
    ui
}

/// As `open` does, in the other language.
fn in_portuguese(fake: &Fake, width: u32) -> TestApp {
    let relay = fake.relay();
    relay.router.replace(Route::Settings);
    let [_, brazilian] = relay_ui::languages();
    relay.locale.set(brazilian);
    let mut ui = TestApp::builder()
        .size(width, 800)
        .reduced_motion(true)
        .locale(packs::brazilian_portuguese())
        .theme(theme(false))
        .mount(move || root(relay));
    for _ in 0..4 {
        ui.run_tasks();
    }
    ui
}

fn click(ui: &mut TestApp, name: &str) {
    ui.button(name).scroll_into_view();
    ui.button(name).click();
    ui.run_tasks();
}

fn tick(ui: &mut TestApp, name: &str) {
    ui.checkbox(name).scroll_into_view();
    ui.checkbox(name).click();
    ui.run_tasks();
}

fn check(ui: &mut TestApp) {
    ui.expect_no_overflow();
    ui.assert_accessible();
}

/// Opens the form and asks for a token that only reads `prod`.
fn create(ui: &mut TestApp) {
    click(ui, "New token");
    ui.input("Name").fill("script");
    tick(ui, "prod");
    tick(ui, "Read contents");
    click(ui, "Create token");
}

#[test]
fn the_tokens_are_listed_with_what_they_may_do() {
    for width in WIDTHS {
        let fake = web(false, Rights::ALL);
        let mut ui = settings(&fake, width);
        ui.by_text("Access tokens").expect_count(1);
        ui.by_text("prod: Look, Read contents").expect_count(2);
        ui.by_text("Never used").expect_count(1);
        ui.by_text("Expired").expect_count(1);
        ui.button("Delete token script").expect_count(1);
        // Only an administrator sees those of everybody.
        ui.radio("Everybody").expect_count(0);
        assert!(!fake.asked::<TokenList>()[0].everybody);
        check(&mut ui);
    }
}

#[test]
fn loading_empty_and_failed_are_said() {
    let fake = web(false, Rights::ALL).on::<TokenList>(|_| Ok(Vec::new()));
    let mut ui = settings(&fake, 1280);
    ui.by_text("You have no tokens.").expect_count(1);
    check(&mut ui);

    let fake = web(false, Rights::ALL)
        .on::<TokenList>(|_| Err(ApiError::Offline("The connection was lost.".into())));
    let mut ui = settings(&fake, 420);
    ui.by_text("Could not load").expect_count(1);
    ui.by_text("The connection was lost.").expect_count(1);
    ui.button("Try again").expect_count(1);
    check(&mut ui);

    let fake = web(false, Rights::ALL);
    let (relay, mut ui) = open(&fake, Route::Clusters, 1280);
    fake.hold();
    relay.router.go(Route::Settings);
    ui.run_tasks();
    ui.by_text("Loading…").expect_count(1);
    fake.release();
    ui.run_tasks();
    ui.by_text("Loading…").expect_count(0);
    ui.button("Delete token old").expect_count(1);
}

#[test]
fn a_new_token_gets_only_what_was_ticked() {
    for width in WIDTHS {
        let fake = web(false, Rights::ALL);
        let mut ui = settings(&fake, width);
        click(&mut ui, "New token");
        // No cluster is on by itself, and without one nothing is made.
        ui.by_text("Choose at least one cluster.").expect_count(1);
        ui.checkbox("Read contents").expect_count(0);
        ui.input("Name").fill("  script ");
        click(&mut ui, "Create token");
        assert!(fake.asked::<TokenCreate>().is_empty());
        check(&mut ui);

        tick(&mut ui, "prod");
        ui.checkbox("Look").expect_disabled();
        ui.checkbox("Look").expect_checked();
        for right in ["Read contents", "Send messages", "Write keys"] {
            ui.checkbox(right).expect_unchecked();
        }
        // Only those that a token can have.
        ui.checkbox("Delete data").expect_count(0);
        ui.by_text("What is read goes to whoever runs the program, for an AI to its provider.")
            .expect_count(1);
        ui.radio("90 days").expect_checked();
        check(&mut ui);
        click(&mut ui, "Create token");
        let asked = fake.asked::<TokenCreate>();
        assert_eq!(asked[0].name, "script");
        assert_eq!(asked[0].days, 90);
        assert_eq!(asked[0].access, [(ClusterId(1), Rights::LOOK)]);
    }
}

#[test]
fn a_life_and_rights_are_chosen_and_only_what_one_has_is_offered() {
    let fake = web(false, Rights::of(&[Right::View, Right::Publish]));
    let mut ui = settings(&fake, 1280);
    click(&mut ui, "New token");
    ui.input("Name").fill("sender");
    tick(&mut ui, "prod");
    ui.checkbox("Read contents").expect_count(0);
    ui.checkbox("Write keys").expect_count(0);
    tick(&mut ui, "Send messages");
    ui.radio("7 days").scroll_into_view();
    ui.radio("7 days").click();
    click(&mut ui, "Create token");
    let asked = &fake.asked::<TokenCreate>()[0];
    assert_eq!(asked.days, 7);
    let wanted = Rights::of(&[Right::View, Right::Publish]);
    assert_eq!(asked.access, [(ClusterId(1), wanted)]);
}

#[test]
fn a_refusal_stays_in_the_form() {
    let fake = web(false, Rights::ALL).on::<TokenCreate>(|_| {
        Err(ApiError::Invalid(
            "You have 50 tokens, which is the most. Delete one first.".into(),
        ))
    });
    let mut ui = settings(&fake, 420);
    create(&mut ui);
    ui.by_text("You have 50 tokens, which is the most. Delete one first.")
        .expect_count(1);
    ui.input("Name").expect_value("script");
    ui.button("Create token").scroll_into_view();
    check(&mut ui);
}

#[test]
fn the_token_is_shown_once_with_the_command_for_it() {
    for width in WIDTHS {
        let fake = web(false, Rights::ALL).at("https://relay.example.com");
        let mut ui = settings(&fake, width);
        create(&mut ui);
        ui.by_text("Copy the token now. It is not shown again.")
            .expect_count(1);
        ui.by_text(SECRET).expect_count(1);
        // Over https nothing is read on the way.
        ui.button("Copy token").expect_count(1);
        ui.by_text(PLAIN).expect_count(0);
        check(&mut ui);
        click(&mut ui, "Copy token");
        assert_eq!(ui.clipboard_text().as_deref(), Some(SECRET));
        click(&mut ui, "Copy command");
        let command = format!(
            "claude mcp add --scope user --transport http relay \
             https://relay.example.com/mcp --header \"Authorization: Bearer {SECRET}\""
        );
        assert_eq!(ui.clipboard_text(), Some(command));
        click(&mut ui, "Done");
        assert!(!ui.dump().to_string().contains(SECRET));
        ui.by_text(SECRET).expect_count(0);
        // The word that it was copied covers the button for a while.
        ui.advance_time(std::time::Duration::from_secs(20));
        // Nor does it come back with another one being made.
        click(&mut ui, "New token");
        assert!(!ui.dump().to_string().contains(SECRET));
    }
}

const PLAIN: &str = "This page came over plain http, so a token can be read on its way there, \
                     as a password can.";

#[test]
fn plain_http_is_said_and_leaving_takes_the_token_away() {
    let fake = web(false, Rights::ALL);
    let (relay, mut ui) = open(&fake, Route::Settings, 420);
    create(&mut ui);
    ui.by_text(PLAIN).expect_count(1);
    check(&mut ui);
    // The browser can go back with the dialog open.
    relay.router.go(Route::Clusters);
    ui.run_tasks();
    relay.router.go(Route::Settings);
    ui.run_tasks();
    assert!(!ui.dump().to_string().contains(SECRET));
    ui.by_text(SECRET).expect_count(0);
}

#[test]
fn deleting_asks_first() {
    for width in WIDTHS {
        let fake = web(false, Rights::ALL);
        let mut ui = settings(&fake, width);
        click(&mut ui, "Delete token script");
        ui.dialog("Delete the token script?").expect_count(1);
        ui.by_text("Programs that use it stop working at once.")
            .expect_count(1);
        assert!(fake.asked::<TokenDelete>().is_empty());
        check(&mut ui);
        click(&mut ui, "Cancel");
        assert!(fake.asked::<TokenDelete>().is_empty());
        click(&mut ui, "Delete token old");
        click(&mut ui, "Delete token");
        assert_eq!(fake.asked::<TokenDelete>()[0].id, TokenId(2));
        ui.dialog("Delete the token old?").expect_count(0);
        assert_eq!(fake.asked::<TokenList>().len(), 2, "the list is read again");
    }
}

#[test]
fn an_administrator_sees_and_deletes_those_of_everybody() {
    for width in WIDTHS {
        let fake = web(true, Rights::ALL);
        let mut ui = settings(&fake, width);
        ui.by_text("Belongs to bo").expect_count(0);
        ui.radio("Everybody").scroll_into_view();
        ui.radio("Everybody").click();
        ui.run_tasks();
        assert!(fake.asked::<TokenList>().last().unwrap().everybody);
        ui.by_text("Belongs to bo").expect_count(1);
        check(&mut ui);
        click(&mut ui, "Delete token script of bo");
        ui.dialog("Delete the token script?").expect_count(1);
        ui.by_text("Belongs to bo").expect_count(1);
        check(&mut ui);
        click(&mut ui, "Delete token");
        assert_eq!(fake.asked::<TokenDelete>()[0].id, TokenId(3));
    }
}

#[test]
fn the_desktop_has_no_tokens() {
    let fake = signed_in();
    let mut ui = settings(&fake, 1280);
    ui.by_text("Access tokens").expect_count(0);
    ui.button("New token").expect_count(0);
    assert!(fake.asked::<TokenList>().is_empty());
}

#[test]
fn everything_is_said_in_portuguese() {
    for width in WIDTHS {
        let fake = web(true, Rights::ALL);
        let mut ui = in_portuguese(&fake, width);
        ui.by_text("Tokens de acesso").expect_count(1);
        ui.by_text("Nunca usado").expect_count(1);
        ui.by_text("Vencido").expect_count(1);
        ui.radio("De todos").expect_count(1);
        check(&mut ui);
        click(&mut ui, "Excluir o token old");
        ui.by_text("Os programas que o usam param de funcionar imediatamente.")
            .expect_count(1);
        click(&mut ui, "Cancelar");
        click(&mut ui, "Novo token");
        ui.input("Nome").fill("roteiro");
        tick(&mut ui, "prod");
        ui.radio("365 dias").expect_count(1);
        check(&mut ui);
        tick(&mut ui, "staging");
        check(&mut ui);
        click(&mut ui, "Criar token");
        ui.by_text("Copie o token agora. Ele não será mostrado de novo.")
            .expect_count(1);
        ui.button("Copiar comando").expect_count(1);
        check(&mut ui);
    }
}

#[test]
fn the_audit_log_names_the_token() {
    let fake = web(true, Rights::ALL).on::<AuditPage>(|_| {
        Ok(vec![AuditEntry {
            id: 1,
            at: Time(0),
            user: "ann".into(),
            token: Some("script".into()),
            cluster: "prod".into(),
            action: "Publish".into(),
            target: "orders.new".into(),
            error: None,
        }])
    });
    let (_, mut ui) = open(&fake, Route::Audit, 1280);
    ui.by_text("ann · script").expect_count(1);
    check(&mut ui);
}

#[test]
fn the_longest_names_fit_a_narrow_window() {
    const NAME: &str = "report-of-the-orders-that-were-sent-every-night-from-the-laptop";
    let fake = web(false, Rights::ALL)
        .on::<ClusterList>(|_| {
            Ok(vec![cluster(
                1,
                "warehouse-sensors-of-the-northern-region-production",
            )])
        })
        .on::<TokenList>(|_| Ok(vec![token(1, "ann", NAME, Time(0))]));
    let mut ui = settings(&fake, 420);
    check(&mut ui);
    click(&mut ui, &format!("Delete token {NAME}"));
    check(&mut ui);
    click(&mut ui, "Cancel");
    click(&mut ui, "New token");
    tick(
        &mut ui,
        "warehouse-sensors-of-the-northern-region-production",
    );
    check(&mut ui);
}

#[test]
fn a_read_only_cluster_offers_nothing_that_changes_it() {
    let fake = web(false, Rights::ALL).on::<ClusterList>(|_| {
        let mut sealed = cluster(1, "prod");
        sealed.read_only = true;
        Ok(vec![sealed])
    });
    let mut ui = settings(&fake, 420);
    click(&mut ui, "New token");
    tick(&mut ui, "prod");
    ui.checkbox("Read contents").expect_count(1);
    ui.checkbox("Send messages").expect_count(0);
    ui.checkbox("Write keys").expect_count(0);
    ui.by_text("This cluster is read-only, so a token cannot change anything on it.")
        .expect_count(1);
    check(&mut ui);
}
