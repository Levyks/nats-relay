//! The questions of this slice, asked as a transport asks them.

use crate::schema::users;
use crate::{Backend, Config};
use queria_sqlite::prelude::*;
use relay_api::access::*;
use relay_api::clusters::*;
use relay_api::{ApiError, Caller, ClusterId, Listen, LiveEvent, Op, Right, Rights};

async fn backend() -> (Backend, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let backend = Backend::open(Config {
        data_dir: dir.path().to_owned(),
        key: Some([1; 32]),
        ldap: None,
    })
    .await
    .unwrap();
    (backend, dir)
}

async fn ask<O: Op>(backend: &Backend, who: &Caller, op: O) -> Result<O::Out, ApiError> {
    let body = serde_json::to_string(&op).unwrap();
    let answer = backend.call(who, O::NAME, &body).await?;
    Ok(serde_json::from_str(&answer).unwrap())
}

async fn add_user(backend: &Backend, name: &str, admin: bool) -> UserId {
    let op = UserSave {
        id: None,
        name: name.into(),
        password: Some("long enough".into()),
        admin,
        can_add_clusters: false,
        disabled: false,
        ldap: false,
    };
    ask(backend, &Caller::Local, op).await.unwrap().id
}

fn change_user(id: UserId, name: &str, admin: bool, disabled: bool) -> UserSave {
    UserSave {
        id: Some(id),
        name: name.into(),
        password: None,
        admin,
        can_add_clusters: false,
        disabled,
        ldap: false,
    }
}

/// An address where nothing listens.
const NOWHERE: &str = "nats://127.0.0.1:1";

fn config() -> ClusterConfig {
    ClusterConfig {
        name: "orders".into(),
        urls: vec![NOWHERE.into()],
        auth: Auth::Password {
            user: "ann".into(),
            password: Secret::New("hunter2-secret".into()),
        },
        system: Auth::Token {
            token: Secret::New("system-t0ken".into()),
        },
        ..ClusterConfig::default()
    }
}

async fn add(backend: &Backend) -> ClusterId {
    ask(backend, &Caller::Local, ClusterAdd { config: config() })
        .await
        .unwrap()
}

/// The configuration as a screen reads it, with every secret kept.
async fn read(backend: &Backend, cluster: ClusterId) -> ClusterConfig {
    ask(backend, &Caller::Local, ClusterConfigGet { cluster })
        .await
        .unwrap()
}

#[tokio::test]
async fn the_last_administrator_stays() {
    let (backend, _dir) = backend().await;
    let root = add_user(&backend, "root", true).await;
    let other = add_user(&backend, "other", true).await;
    let me = Caller::User(root);
    // Nobody deletes or disables themselves, however many administrators there are.
    for op in [change_user(root, "root", true, true)] {
        assert!(matches!(
            ask(&backend, &me, op).await,
            Err(ApiError::Invalid(_))
        ));
    }
    assert!(ask(&backend, &me, UserDelete { id: root }).await.is_err());
    // With another one disabled, this one is the last.
    ask(&backend, &me, change_user(other, "other", true, true))
        .await
        .unwrap();
    for op in [
        change_user(root, "root", false, false),
        change_user(root, "root", true, true),
    ] {
        assert!(ask(&backend, &Caller::Local, op).await.is_err());
    }
    assert!(
        ask(&backend, &Caller::Local, UserDelete { id: root })
            .await
            .is_err()
    );
    // A disabled one can go, and a second one that can sign in frees the first.
    ask(&backend, &me, change_user(other, "other", true, false))
        .await
        .unwrap();
    ask(&backend, &me, change_user(root, "root", false, false))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_name_is_taken_once_whatever_its_case() {
    let (backend, _dir) = backend().await;
    add_user(&backend, "Ann", false).await;
    let again = UserSave {
        id: None,
        name: " ann ".into(),
        password: Some("long enough".into()),
        admin: false,
        can_add_clusters: false,
        disabled: false,
        ldap: false,
    };
    assert!(matches!(
        ask(&backend, &Caller::Local, again).await,
        Err(ApiError::Conflict(_))
    ));
}

#[tokio::test]
async fn a_new_password_ends_the_sessions() {
    let (backend, _dir) = backend().await;
    let ann = add_user(&backend, "ann", false).await;
    let token = backend.sign_in("ann", "long enough").await.unwrap();
    let wrong = ChangePassword {
        current: "not it at all".into(),
        new: "another one".into(),
    };
    assert!(ask(&backend, &Caller::User(ann), wrong).await.is_err());
    assert_eq!(backend.session(&token).await.unwrap(), Caller::User(ann));
    let right = ChangePassword {
        current: "long enough".into(),
        new: "another one".into(),
    };
    ask(&backend, &Caller::User(ann), right).await.unwrap();
    assert_eq!(backend.session(&token).await.unwrap(), Caller::Nobody);
    assert!(backend.sign_in("ann", "another one").await.is_ok());
}

#[tokio::test]
async fn a_disabled_user_is_signed_out_and_cannot_sign_in() {
    let (backend, _dir) = backend().await;
    add_user(&backend, "root", true).await;
    let ann = add_user(&backend, "ann", false).await;
    let token = backend.sign_in("ann", "long enough").await.unwrap();
    ask(
        &backend,
        &Caller::Local,
        change_user(ann, "ann", false, true),
    )
    .await
    .unwrap();
    assert_eq!(backend.session(&token).await.unwrap(), Caller::Nobody);
    assert!(backend.sign_in("ann", "long enough").await.is_err());
}

#[tokio::test]
async fn a_user_without_a_grant_cannot_tell_that_a_cluster_exists() {
    let (backend, _dir) = backend().await;
    let cluster = add(&backend).await;
    let ann = Caller::User(add_user(&backend, "ann", false).await);
    let list = ask(&backend, &ann, ClusterList {}).await.unwrap();
    assert!(list.is_empty());
    let there = ask(&backend, &ann, ClusterGet { cluster }).await;
    let nowhere = ask(
        &backend,
        &ann,
        ClusterGet {
            cluster: ClusterId(99),
        },
    )
    .await;
    assert_eq!(there, nowhere);
    let like = ClusterTest {
        config: config(),
        like: Some(cluster),
    };
    let like_nowhere = ClusterTest {
        config: config(),
        like: Some(ClusterId(99)),
    };
    assert_eq!(
        ask(&backend, &ann, like).await.unwrap_err(),
        ask(&backend, &ann, like_nowhere).await.unwrap_err()
    );
    assert!(
        ask(&backend, &ann, ClusterForget { cluster })
            .await
            .is_err()
    );
    // And cannot add one either.
    let added = ask(&backend, &ann, ClusterAdd { config: config() }).await;
    assert!(matches!(added, Err(ApiError::Forbidden(_))));
}

#[tokio::test]
async fn whoever_adds_a_cluster_manages_it_and_shares_it() {
    let (backend, _dir) = backend().await;
    let op = UserSave {
        id: None,
        name: "maker".into(),
        password: Some("long enough".into()),
        admin: false,
        can_add_clusters: true,
        disabled: false,
        ldap: false,
    };
    let maker = Caller::User(ask(&backend, &Caller::Local, op).await.unwrap().id);
    let ann = add_user(&backend, "ann", false).await;
    let cluster = ask(&backend, &maker, ClusterAdd { config: config() })
        .await
        .unwrap();
    let set = AccessSet {
        cluster,
        holder: Holder::User(ann),
        rights: Some(Rights::LOOK),
    };
    ask(&backend, &maker, set).await.unwrap();
    let granted = ask(&backend, &maker, AccessList { cluster }).await.unwrap();
    assert_eq!(granted.len(), 2);
    let ann = Caller::User(ann);
    let seen = ask(&backend, &ann, ClusterList {}).await.unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].rights, Rights::LOOK);
    // Looking does not give the settings, nor who else may look.
    assert!(
        ask(&backend, &ann, ClusterConfigGet { cluster })
            .await
            .is_err()
    );
    assert!(ask(&backend, &ann, AccessNames { cluster }).await.is_err());
}

#[tokio::test]
#[queries]
async fn no_answer_and_no_row_holds_a_secret() {
    let (backend, _dir) = backend().await;
    let cluster = add(&backend).await;
    let root = Caller::User(add_user(&backend, "root", true).await);
    let mut answers = String::new();
    for (name, body) in [
        ("ClusterList", "{}".to_owned()),
        ("ClusterGet", format!("{{\"cluster\":{}}}", cluster.0)),
        ("ClusterConfigGet", format!("{{\"cluster\":{}}}", cluster.0)),
        ("AccessList", format!("{{\"cluster\":{}}}", cluster.0)),
        ("UserList", "{}".to_owned()),
        ("WhoAmI", "{}".to_owned()),
        ("AuditPage", "{\"before\":null,\"limit\":100}".to_owned()),
    ] {
        answers += &backend.call(&root, name, &body).await.unwrap();
    }
    for secret in ["hunter2-secret", "system-t0ken", "long enough", "argon2"] {
        assert!(!answers.contains(secret), "{secret} in {answers}");
    }
    let rows = backend
        .store
        .run(|db| {
            use crate::schema::{audit, clusters};
            Ok(format!(
                "{:?}{:?}{:?}",
                clusters().filter(|c| c.id > 0).to_vec(db)?,
                audit().filter(|a| a.id > 0).to_vec(db)?,
                users().filter(|u| u.id > 0).to_vec(db)?
            ))
        })
        .await
        .unwrap();
    for secret in ["hunter2-secret", "system-t0ken", "long enough"] {
        assert!(!rows.contains(secret), "{secret} in {rows}");
    }
}

#[tokio::test]
async fn a_kept_secret_goes_only_where_it_went_before() {
    let (backend, _dir) = backend().await;
    let cluster = add(&backend).await;
    let kept = read(&backend, cluster).await;
    let change = |config: ClusterConfig| ClusterChange { cluster, config };
    let test = |config: ClusterConfig| ClusterTest {
        config,
        like: Some(cluster),
    };
    let elsewhere = ClusterConfig {
        urls: vec!["nats://evil.example:4222".into()],
        ..kept.clone()
    };
    let one_more = ClusterConfig {
        urls: vec![NOWHERE.into(), "nats://evil.example:4222".into()],
        ..kept.clone()
    };
    let other_trust = ClusterConfig {
        tls_ca: Some("-----BEGIN CERTIFICATE-----".into()),
        ..kept.clone()
    };
    let in_the_clear = ClusterConfig {
        auth: Auth::Token {
            token: Secret::Kept,
        },
        ..kept.clone()
    };
    // Only the system secret is kept: that one must not travel either.
    let system_only = ClusterConfig {
        auth: Auth::None,
        ..elsewhere.clone()
    };
    for config in [elsewhere, one_more, other_trust, in_the_clear, system_only] {
        let changed = ask(&backend, &Caller::Local, change(config.clone())).await;
        assert!(matches!(changed, Err(ApiError::Invalid(_))), "{config:?}");
        let tested = ask(&backend, &Caller::Local, test(config.clone())).await;
        assert!(matches!(tested, Err(ApiError::Invalid(_))), "{config:?}");
    }
    assert_eq!(read(&backend, cluster).await, kept);
    // The same places: the stored secrets are used, and the test gets as far as the network.
    let tested = ask(&backend, &Caller::Local, test(kept.clone())).await;
    assert!(matches!(tested, Err(ApiError::Offline(_))), "{tested:?}");
    let renamed = ClusterConfig {
        name: "renamed".into(),
        ..kept.clone()
    };
    ask(&backend, &Caller::Local, change(renamed))
        .await
        .unwrap();
    let row = backend.cluster_row(cluster).await.unwrap();
    let whole = backend.whole_config(&row).unwrap();
    assert_eq!(whole.auth, config().auth);
    assert_eq!(whole.system, config().system);
    // Without `like` there is nothing to keep.
    let alone = ClusterTest {
        config: kept,
        like: None,
    };
    assert!(matches!(
        ask(&backend, &Caller::Local, alone).await,
        Err(ApiError::Invalid(_))
    ));
}

#[tokio::test]
async fn an_address_with_a_password_is_refused() {
    let (backend, _dir) = backend().await;
    let config = ClusterConfig {
        urls: vec!["nats://ann:hunter2@127.0.0.1:4222".into()],
        ..config()
    };
    let added = ask(&backend, &Caller::Local, ClusterAdd { config }).await;
    assert!(matches!(added, Err(ApiError::Invalid(_))));
}

#[tokio::test]
async fn changing_or_forgetting_ends_who_listens() {
    let (backend, _dir) = backend().await;
    backend.hold_listeners();
    let cluster = add(&backend).await;
    let other = ClusterConfig {
        name: "other".into(),
        ..config()
    };
    let other = ask(&backend, &Caller::Local, ClusterAdd { config: other })
        .await
        .unwrap();
    let kept = read(&backend, cluster).await;
    for forget in [false, true] {
        let mut listener = backend
            .listen(&Caller::Local, Listen::Rates { cluster })
            .await
            .unwrap();
        assert_eq!(listener.next().await, Some(LiveEvent::Started));
        // Another cluster is not this one.
        ask(&backend, &Caller::Local, ClusterForget { cluster: other })
            .await
            .ok();
        let soon = std::time::Duration::from_millis(200);
        assert!(tokio::time::timeout(soon, listener.next()).await.is_err());
        if forget {
            ask(&backend, &Caller::Local, ClusterForget { cluster })
                .await
                .unwrap();
        } else {
            let config = kept.clone();
            ask(&backend, &Caller::Local, ClusterChange { cluster, config })
                .await
                .unwrap();
        }
        let end = tokio::time::timeout(std::time::Duration::from_secs(5), listener.next()).await;
        assert!(
            matches!(
                end,
                Ok(Some(LiveEvent::Ended {
                    error: Some(ApiError::Unavailable(_))
                }))
            ),
            "{end:?}"
        );
    }
}

#[tokio::test]
async fn groups_give_rights_until_they_are_gone() {
    let (backend, _dir) = backend().await;
    let cluster = add(&backend).await;
    let ann = add_user(&backend, "ann", false).await;
    let bob = add_user(&backend, "bob", false).await;
    let local = Caller::Local;
    let save = |id, name: &str, members: Vec<UserId>| GroupSave {
        id,
        name: name.into(),
        members,
    };
    // Twice the same one, and one who is not there.
    let members = vec![ann, ann, UserId(99)];
    let group = ask(&backend, &local, save(None, "Readers", members)).await;
    let group = group.unwrap();
    assert_eq!(group.members, [ann]);
    let again = ask(&backend, &local, save(None, "readers", Vec::new())).await;
    assert!(matches!(again, Err(ApiError::Conflict(_))));

    let give = |holder, rights| AccessSet {
        cluster,
        holder,
        rights,
    };
    let readers = Holder::Group(group.id);
    ask(&backend, &local, give(readers, Some(Rights::READ)))
        .await
        .unwrap();
    // Only what goes with seeing the cluster at all is added.
    let keys = Rights::of(&[Right::Keys]);
    ask(&backend, &local, give(Holder::User(bob), Some(keys)))
        .await
        .unwrap();
    let list = ask(&backend, &local, AccessList { cluster }).await.unwrap();
    let said: Vec<_> = list
        .iter()
        .map(|a| (a.name.as_str(), a.rights.text()))
        .collect();
    assert_eq!(
        said,
        [
            ("Readers", "view read".to_owned()),
            ("bob", "view keys".to_owned())
        ]
    );
    let sees = async |id| {
        let seen = ask(&backend, &Caller::User(id), ClusterList {}).await;
        seen.unwrap().first().map(|c| c.rights.text())
    };
    assert_eq!(sees(ann).await.unwrap(), "view read");

    // Another one inside, the first one out, by the same name in another case.
    let changed = save(Some(group.id), "READERS", vec![bob]);
    ask(&backend, &local, changed).await.unwrap();
    assert_eq!(sees(ann).await, None);
    assert_eq!(sees(bob).await.unwrap(), "view read keys");
    ask(&backend, &local, GroupDelete { id: group.id })
        .await
        .unwrap();
    assert_eq!(sees(bob).await.unwrap(), "view keys");
    ask(&backend, &local, give(Holder::User(bob), None))
        .await
        .unwrap();
    assert_eq!(sees(bob).await, None);
    // Only an administrator makes groups, and only an owner gives access.
    let bob = Caller::User(bob);
    assert!(ask(&backend, &bob, GroupList {}).await.is_err());
    assert!(ask(&backend, &bob, give(readers, None)).await.is_err());
}

/// Knows one password for everybody but Eve, about whom it cannot say anything.
struct Directory;

impl crate::PasswordCheck for Directory {
    fn check<'a>(
        &'a self,
        name: &'a str,
        password: &'a str,
    ) -> std::pin::Pin<Box<dyn Future<Output = Result<bool, ApiError>> + Send + 'a>> {
        Box::pin(async move {
            assert!(!password.is_empty() && name != "bob", "never asked");
            match name {
                "eve" => Err(ApiError::Offline("gone".into())),
                _ => Ok(password == "from the directory"),
            }
        })
    }
}

#[tokio::test]
async fn ldap_checks_the_password_of_those_who_are_marked_and_nothing_else() {
    let dir = tempfile::tempdir().unwrap();
    let open = async |ldap: Option<Box<dyn crate::PasswordCheck>>| {
        Backend::open(Config {
            data_dir: dir.path().to_owned(),
            key: Some([1; 32]),
            ldap,
        })
        .await
        .unwrap()
    };
    let backend = open(Some(Box::new(Directory))).await;
    let local = Caller::Local;
    let save = |id, name: &str, password: Option<&str>, ldap| UserSave {
        id,
        name: name.into(),
        password: password.map(Into::into),
        admin: false,
        can_add_clusters: false,
        disabled: false,
        ldap,
    };
    let ann = ask(&backend, &local, save(None, "ann", None, true)).await;
    let ann = ann.unwrap();
    ask(&backend, &local, save(None, "eve", None, true))
        .await
        .unwrap();
    ask(
        &backend,
        &local,
        save(None, "bob", Some("bob's own one"), false),
    )
    .await
    .unwrap();
    let token = backend.sign_in("ANN", "from the directory").await.unwrap();
    assert!(backend.sign_in("bob", "bob's own one").await.is_ok());
    for (name, password) in [
        ("ann", ""),
        ("ann", "wrong"),
        ("bob", "from the directory"),
        // Nobody is made by signing in.
        ("carl", "from the directory"),
    ] {
        let said = backend.sign_in(name, password).await.unwrap_err();
        assert_eq!(
            said,
            ApiError::Forbidden(relay_api::Code::WrongPassword.say())
        );
    }
    assert!(matches!(
        backend.sign_in("eve", "from the directory").await,
        Err(ApiError::Offline(_))
    ));
    let users = ask(&backend, &local, UserList {}).await.unwrap();
    assert_eq!(users.len(), 3);
    let who = Caller::User(ann.id);
    let change = ChangePassword {
        current: "from the directory".into(),
        new: "long enough".into(),
    };
    assert!(ask(&backend, &who, change).await.is_err());

    // Saved again they stay signed in; with a password of their own they do not.
    ask(&backend, &local, save(Some(ann.id), "ann", None, true))
        .await
        .unwrap();
    assert_eq!(backend.session(&token).await.unwrap(), who);
    let without = save(Some(ann.id), "ann", None, false);
    assert!(ask(&backend, &local, without).await.is_err());
    let own = save(Some(ann.id), "ann", Some("ann's own one"), false);
    ask(&backend, &local, own).await.unwrap();
    assert_eq!(backend.session(&token).await.unwrap(), Caller::Nobody);
    assert!(backend.sign_in("ann", "ann's own one").await.is_ok());
    assert!(backend.sign_in("ann", "from the directory").await.is_err());

    // A server without LDAP lets those in who have a password here, and nobody else.
    drop(backend);
    let backend = open(None).await;
    assert!(backend.sign_in("ann", "ann's own one").await.is_ok());
    let said = backend.sign_in("eve", "from the directory").await;
    assert!(matches!(said, Err(ApiError::Forbidden(_))));
    let more = save(None, "dan", None, true);
    assert!(ask(&backend, &local, more).await.is_err());
}

#[tokio::test]
async fn what_reaches_a_subject_takes_the_rights_for_that_subject() {
    use relay_api::jetstream::{ConsumerConfig, ConsumerCreate};
    use relay_api::messages::{Draft, Publish};
    let (backend, _dir) = backend().await;
    // Nothing listens there: what gets past the rights cannot connect.
    let mut nowhere = config();
    nowhere.urls = vec!["nats://127.0.0.1:1".into()];
    let add = ClusterAdd { config: nowhere };
    let cluster = ask(&backend, &Caller::Local, add).await.unwrap();
    let ann = add_user(&backend, "ann", false).await;
    let refused = async |rights: &[Right], subject: &str, push: bool| {
        let set = AccessSet {
            cluster,
            holder: Holder::User(ann),
            rights: Some(Rights::of(rights)),
        };
        ask(&backend, &Caller::Local, set).await.unwrap();
        let ann = Caller::User(ann);
        let error = if push {
            let config = ConsumerConfig {
                name: "c".into(),
                push_to: Some(subject.into()),
                ..ConsumerConfig::default()
            };
            let stream = "S".into();
            let op = ConsumerCreate {
                cluster,
                stream,
                config,
            };
            ask(&backend, &ann, op).await.unwrap_err()
        } else {
            let draft = Draft {
                subject: subject.into(),
                ..Draft::default()
            };
            let op = Publish {
                cluster,
                draft,
                confirm: false,
            };
            ask(&backend, &ann, op).await.unwrap_err()
        };
        matches!(error, ApiError::Forbidden(_))
    };
    use Right::{Consumers, Delete, Keys, Publish as Send, Read, Streams};
    let all = [Read, Send, Keys, Consumers, Streams, Delete];
    for (rights, subject, push, no) in [
        (&[Send][..], "orders.new", false, false),
        (&[Keys], "orders.new", false, true),
        (&[Send], "$KV.flags.beta", false, true),
        (&[Send, Keys], "$KV.flags.beta", false, false),
        (
            &[Send, Keys, Streams],
            "$JS.API.STREAM.PURGE.S",
            false,
            true,
        ),
        (&all, "$JS.API.STREAM.PURGE.S", false, false),
        (&[Consumers], "deliver.here", true, true),
        (&[Consumers, Send], "deliver.here", true, false),
        (&[Consumers, Send], "$KV.flags.beta", true, true),
    ] {
        let said = refused(rights, subject, push).await;
        assert_eq!(said, no, "{rights:?} {subject} {push}");
    }
}

/// A cluster, a user who may do `rights` there, and what makes tokens for them.
async fn with_ann(rights: Rights) -> (Backend, tempfile::TempDir, ClusterId, UserId) {
    let (backend, dir) = backend().await;
    let cluster = ask(&backend, &Caller::Local, ClusterAdd { config: config() })
        .await
        .unwrap();
    let ann = add_user(&backend, "ann", false).await;
    give(&backend, cluster, ann, Some(rights)).await;
    (backend, dir, cluster, ann)
}

async fn give(backend: &Backend, cluster: ClusterId, user: UserId, rights: Option<Rights>) {
    let holder = Holder::User(user);
    let op = AccessSet {
        cluster,
        holder,
        rights,
    };
    ask(backend, &Caller::Local, op).await.unwrap();
}

fn token(name: &str, cluster: ClusterId, rights: Rights) -> TokenCreate {
    TokenCreate {
        name: name.into(),
        days: 90,
        access: vec![(cluster, rights)],
    }
}

/// A new token, as the server sees who holds it.
async fn program(backend: &Backend, who: &Caller, op: TokenCreate) -> Caller {
    let secret = ask(backend, who, op).await.unwrap();
    backend.token(&secret).await.unwrap()
}

async fn rights_on(backend: &Backend, who: &Caller) -> Option<Rights> {
    let list = ask(backend, who, ClusterList {}).await.unwrap();
    list.first().map(|c| c.rights)
}

#[tokio::test]
async fn a_token_may_do_what_it_and_its_user_may() {
    let (backend, _dir, cluster, ann) = with_ann(Rights::MANAGE).await;
    let person = Caller::User(ann);
    let who = program(&backend, &person, token("script", cluster, Rights::READ)).await;
    assert_eq!(rights_on(&backend, &who).await, Some(Rights::READ));

    // Less for the user is less for the token, at once, and more is not more.
    give(&backend, cluster, ann, Some(Rights::LOOK)).await;
    assert_eq!(rights_on(&backend, &who).await, Some(Rights::LOOK));
    give(&backend, cluster, ann, Some(Rights::ALL)).await;
    assert_eq!(rights_on(&backend, &who).await, Some(Rights::READ));
    give(&backend, cluster, ann, None).await;
    assert_eq!(rights_on(&backend, &who).await, None);
}

#[tokio::test]
async fn a_token_of_an_administrator_is_none() {
    let (backend, _dir, cluster, _) = with_ann(Rights::LOOK).await;
    let root = Caller::User(add_user(&backend, "root", true).await);
    let other = ClusterConfig {
        name: "other".into(),
        ..config()
    };
    let hidden = ask(&backend, &root, ClusterAdd { config: other }).await;
    assert!(hidden.is_ok());
    let who = program(&backend, &root, token("ai", cluster, Rights::LOOK)).await;
    // It sees the one cluster it was given.
    let seen = ask(&backend, &who, ClusterList {}).await.unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!((seen[0].id, seen[0].rights), (cluster, Rights::LOOK));
    let publish = backend
        .allow_all(&who, Rights::of(&[Right::Publish]), cluster)
        .await;
    assert!(matches!(publish, Err(ApiError::Forbidden(_))));
}

#[tokio::test]
async fn a_token_asks_only_what_is_on_the_list() {
    use relay_api::{access, clusters, decode, jetstream, kv, messages, monitor};
    let (backend, _dir, cluster, _) = with_ann(Rights::ALL).await;
    let root = Caller::User(add_user(&backend, "root", true).await);
    let who = program(&backend, &root, token("ai", cluster, TOKEN_RIGHTS)).await;
    let all = [
        access::NAMES,
        clusters::NAMES,
        decode::NAMES,
        jetstream::NAMES,
        kv::NAMES,
        messages::NAMES,
        monitor::NAMES,
    ]
    .concat();
    assert!(TOKEN_QUESTIONS.iter().all(|name| all.contains(name)));
    let refused = Err(ApiError::Forbidden(relay_api::Code::NotForTokens.say()));
    for name in all {
        // Refused before the question is read, and the others only for its content.
        let answer = backend.call(&who, name, "nonsense").await;
        assert_eq!(
            answer == refused,
            !TOKEN_QUESTIONS.contains(&name),
            "{name}"
        );
    }
    let rates = Listen::Rates { cluster };
    assert!(backend.listen(&who, rates.clone()).await.is_err());
}

#[tokio::test]
async fn a_token_ends_with_its_time_and_with_its_user() {
    let (backend, _dir, cluster, ann) = with_ann(Rights::READ).await;
    let person = Caller::User(ann);
    let secret = ask(&backend, &person, token("a", cluster, Rights::LOOK))
        .await
        .unwrap();
    let who = backend.token(&secret).await.unwrap();
    assert!(matches!(who, Caller::Token(_, user) if user == ann));
    assert_eq!(backend.token("relay_other").await, Ok(Caller::Nobody));
    assert_eq!(backend.token(&secret[6..]).await, Ok(Caller::Nobody));
    // It signs nobody in, and a session is no token.
    assert_eq!(backend.session(&secret).await, Ok(Caller::Nobody));
    let list = |everybody| TokenList { everybody };
    let mine = ask(&backend, &person, list(false)).await.unwrap();
    assert!(mine[0].used.is_some());
    assert_eq!(mine[0].access, [("orders".to_owned(), Rights::LOOK)]);

    let save = change_user(ann, "ann", false, true);
    ask(&backend, &Caller::Local, save).await.unwrap();
    assert_eq!(backend.token(&secret).await, Ok(Caller::Nobody));
    let asked = ask(&backend, &who, ClusterList {}).await;
    assert_eq!(asked, Err(ApiError::SignedOut));
    let save = change_user(ann, "ann", false, false);
    ask(&backend, &Caller::Local, save).await.unwrap();
    // It does not come back with the user.
    assert_eq!(backend.token(&secret).await, Ok(Caller::Nobody));

    let secret = ask(&backend, &person, token("b", cluster, Rights::LOOK))
        .await
        .unwrap();
    let who = backend.token(&secret).await.unwrap();
    assert!(matches!(who, Caller::Token(..)));
    let past = crate::now().0;
    expire(&backend, past).await;
    assert_eq!(backend.token(&secret).await, Ok(Caller::Nobody));
    let asked = ask(&backend, &who, ClusterList {}).await;
    assert_eq!(asked, Err(ApiError::SignedOut));
}

#[queries]
async fn expire(backend: &Backend, at: i64) {
    backend
        .store
        .run(move |db| {
            crate::schema::tokens()
                .filter(|t| t.id > 0)
                .update(db, |t| [t.expires_ms.set(at)])?;
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn tokens_belong_to_who_made_them() {
    let (backend, _dir, cluster, ann) = with_ann(Rights::READ).await;
    let ann = Caller::User(ann);
    let bob = Caller::User(add_user(&backend, "bob", false).await);
    let root = Caller::User(add_user(&backend, "root", true).await);
    // Only what one has, only what a token can have, and something at all.
    for (rights, who) in [
        (Rights::WRITE, &ann),
        (Rights::NONE, &ann),
        (Rights::LOOK, &bob),
        (Rights::MANAGE, &root),
    ] {
        let answer = ask(&backend, who, token("x", cluster, rights)).await;
        assert!(matches!(answer, Err(ApiError::Invalid(_))), "{answer:?}");
    }
    for days in [0, TOKEN_DAYS + 1] {
        let op = TokenCreate {
            days,
            ..token("x", cluster, Rights::LOOK)
        };
        assert!(ask(&backend, &ann, op).await.is_err());
    }
    let op = token("ann's", cluster, Rights::READ);
    ask(&backend, &ann, op).await.unwrap();
    let list = |everybody| TokenList { everybody };
    let id = ask(&backend, &ann, list(false)).await.unwrap()[0].id;
    assert!(ask(&backend, &bob, list(false)).await.unwrap().is_empty());
    assert!(ask(&backend, &bob, list(true)).await.is_err());
    assert_eq!(ask(&backend, &root, list(true)).await.unwrap().len(), 1);
    let gone = ask(&backend, &bob, TokenDelete { id }).await;
    assert!(matches!(gone, Err(ApiError::NotFound(_))));
    ask(&backend, &root, TokenDelete { id }).await.unwrap();
    assert!(ask(&backend, &ann, list(false)).await.unwrap().is_empty());
    let made = ask(&backend, &Caller::Local, token("x", cluster, Rights::LOOK));
    assert!(made.await.is_err());
}

#[tokio::test]
async fn what_a_token_reads_is_written_down_once_a_minute() {
    let (backend, _dir, cluster, ann) = with_ann(Rights::READ).await;
    let person = Caller::User(ann);
    let who = program(&backend, &person, token("ai", cluster, Rights::READ)).await;
    let look = |seq| relay_api::jetstream::MessageGet {
        cluster,
        stream: "ORDERS".into(),
        seq,
    };
    // Nothing answers there, which changes nothing about the log.
    for seq in [1, 2] {
        let _ = ask(&backend, &who, look(seq)).await;
        let _ = ask(&backend, &person, look(seq)).await;
    }
    // Written in another way it is the same, and hides nothing.
    let list = format!(r#"[{}, "ORDERS", 3]"#, cluster.0);
    let _ = backend.call(&who, "MessageGet", &list).await;
    let list = format!(r#"[{}, "SECRETS", 3]"#, cluster.0);
    let _ = backend.call(&who, "MessageGet", &list).await;
    let page = AuditPage {
        before: None,
        limit: 50,
        filter: Default::default(),
    };
    let log = ask(&backend, &Caller::Local, page).await.unwrap();
    let read: Vec<_> = log.iter().filter(|e| e.action == "MessageGet").collect();
    let targets: Vec<_> = read.iter().map(|e| &*e.target).collect();
    assert_eq!(targets, ["SECRETS / seq 3", "ORDERS / seq 1"]);
    for entry in read {
        assert_eq!(entry.token.as_deref(), Some("ai"));
        assert_eq!((&*entry.user, &*entry.cluster), ("ann", "orders"));
    }
    let made = log.iter().find(|e| e.action == "TokenCreate").unwrap();
    assert_eq!((&*made.target, &made.token), ("ai", &None));
}

#[tokio::test]
async fn the_log_is_searched_by_everything_in_it() {
    use relay_api::audit::*;
    let (backend, _dir, cluster, ann) = with_ann(Rights::READ).await;
    let person = Caller::User(ann);
    let who = program(&backend, &person, token("nightly", cluster, Rights::READ)).await;
    let look = relay_api::jetstream::MessageGet {
        cluster,
        stream: "ORDERS".into(),
        seq: 7,
    };
    let _ = ask(&backend, &who, look).await;
    let gone = relay_api::jetstream::StreamDelete {
        cluster,
        stream: "INVOICES_100%".into(),
    };
    let _ = ask(&backend, &person, gone).await;
    let find = async |filter: AuditFilter| -> Vec<String> {
        let page = AuditPage {
            before: None,
            limit: 50,
            filter,
        };
        let page = ask(&backend, &Caller::Local, page).await.unwrap();
        page.into_iter().map(|e| e.action).collect()
    };
    let words = |words: &[(&str, &[&str])]| AuditFilter {
        search: words
            .iter()
            .map(|(text, also)| AuditWord {
                text: (*text).into(),
                also: also.iter().map(|a| (*a).into()).collect(),
            })
            .collect(),
        ..AuditFilter::default()
    };
    // In the target, the name of the token and the cluster, whatever the case.
    assert_eq!(find(words(&[("invoices", &[])])).await, ["StreamDelete"]);
    // `%` is a letter like others.
    assert_eq!(find(words(&[("100%", &[])])).await, ["StreamDelete"]);
    assert_eq!(find(words(&[("%s", &[])])).await, [""; 0]);
    assert_eq!(
        find(words(&[("NIGHTLY", &[]), ("orders", &[])])).await,
        ["MessageGet", "TokenCreate"][..1]
    );
    assert_eq!(
        find(words(&[("nightly", &[])])).await,
        ["MessageGet", "TokenCreate"]
    );
    // A word that the screen has for an action.
    assert_eq!(
        find(words(&[("apagou", &["StreamDelete"])])).await,
        ["StreamDelete"]
    );
    let all = AuditFilter::default;
    let filter = AuditFilter {
        program: Some(true),
        ..all()
    };
    assert_eq!(find(filter).await, ["MessageGet"]);
    let filter = AuditFilter {
        user: Some("Ann".into()),
        program: Some(false),
        ..all()
    };
    assert_eq!(find(filter).await, ["StreamDelete", "TokenCreate"]);
    let filter = AuditFilter {
        kind: Some(AuditKind::Settings),
        cluster: Some("orders".into()),
        ..all()
    };
    assert_eq!(find(filter).await, [""; 0], "it was added without a name");
    let filter = AuditFilter {
        kind: Some(AuditKind::Streams),
        failed: true,
        ..all()
    };
    assert_eq!(find(filter).await, ["StreamDelete"]);
    let now = crate::now();
    let filter = AuditFilter {
        until: Some(relay_api::Time(now.0 - 3_600_000)),
        ..all()
    };
    assert_eq!(find(filter).await, [""; 0]);
    let filter = AuditFilter {
        from: Some(relay_api::Time(now.0 - 3_600_000)),
        ..all()
    };
    assert!(find(filter).await.len() >= 5);

    let names = ask(&backend, &Caller::Local, AuditNamesGet {}).await;
    let names = names.unwrap();
    assert_eq!(names.users, ["ann", "local"]);
    assert_eq!(names.clusters, ["orders"]);
}
