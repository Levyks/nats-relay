//! The questions of this slice, asked as a transport asks them.

use crate::schema::users;
use crate::{Backend, Config};
use queria_sqlite::prelude::*;
use relay_api::access::*;
use relay_api::clusters::*;
use relay_api::{ApiError, Caller, ClusterId, Level, Listen, LiveEvent, Op};

async fn backend() -> (Backend, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let backend = Backend::open(Config {
        data_dir: dir.path().to_owned(),
        key: Some([1; 32]),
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
    };
    let maker = Caller::User(ask(&backend, &Caller::Local, op).await.unwrap().id);
    let ann = add_user(&backend, "ann", false).await;
    let cluster = ask(&backend, &maker, ClusterAdd { config: config() })
        .await
        .unwrap();
    let set = GrantSet {
        cluster,
        user: ann,
        level: Some(Level::View),
    };
    ask(&backend, &maker, set).await.unwrap();
    let granted = ask(&backend, &maker, GrantList { cluster }).await.unwrap();
    assert_eq!(granted.len(), 2);
    let ann = Caller::User(ann);
    let seen = ask(&backend, &ann, ClusterList {}).await.unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].level, Level::View);
    // Looking does not give the settings, nor who else may look.
    assert!(
        ask(&backend, &ann, ClusterConfigGet { cluster })
            .await
            .is_err()
    );
    assert!(ask(&backend, &ann, UserNames { cluster }).await.is_err());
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
        ("GrantList", format!("{{\"cluster\":{}}}", cluster.0)),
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
