//! Against a real `nats-server`, when `RELAY_TEST_NATS_SERVER` names one.

use relay_api::clusters::*;
use relay_api::{ApiError, Caller, ClusterId, Listen, LiveEvent, Op};
use relay_backend::{Backend, Config};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn program() -> Option<PathBuf> {
    let program = std::env::var_os("RELAY_TEST_NATS_SERVER").map(PathBuf::from);
    if program.is_none() {
        eprintln!("RELAY_TEST_NATS_SERVER is not set: not tried");
    }
    program
}

fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

/// A server of the test's own, stopped when dropped, also when the test fails.
struct Server {
    program: PathBuf,
    folder: tempfile::TempDir,
    port: u16,
    monitor: u16,
    child: Option<Child>,
}

impl Server {
    /// `settings` is what the configuration says besides where to listen.
    fn start(program: &std::path::Path, settings: &str) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let (port, monitor) = (free_port(), free_port());
        let settings = settings.replace("{folder}", &slashes(folder.path()));
        let text =
            format!("listen: \"127.0.0.1:{port}\"\nhttp: \"127.0.0.1:{monitor}\"\n{settings}");
        std::fs::write(folder.path().join("nats.conf"), text).unwrap();
        let mut server = Self {
            program: program.to_owned(),
            folder,
            port,
            monitor,
            child: None,
        };
        server.run();
        server
    }

    fn run(&mut self) {
        let child = Command::new(&self.program)
            .arg("-c")
            .arg(self.folder.path().join("nats.conf"))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        self.child = Some(child);
        let until = Instant::now() + Duration::from_secs(10);
        while TcpStream::connect(("127.0.0.1", self.port)).is_err() {
            assert!(Instant::now() < until, "nats-server did not start");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn config(&self, name: &str, auth: Auth) -> ClusterConfig {
        ClusterConfig {
            name: name.into(),
            urls: vec![format!("nats://127.0.0.1:{}", self.port)],
            auth,
            ..ClusterConfig::default()
        }
    }

    fn monitoring(&self) -> Vec<String> {
        vec![format!("http://127.0.0.1:{}", self.monitor)]
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

fn slashes(path: &std::path::Path) -> String {
    path.display().to_string().replace('\\', "/")
}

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

async fn ask<O: Op>(backend: &Backend, op: O) -> Result<O::Out, ApiError> {
    let body = serde_json::to_string(&op).unwrap();
    let answer = backend.call(&Caller::Local, O::NAME, &body).await?;
    Ok(serde_json::from_str(&answer).unwrap())
}

async fn test(backend: &Backend, config: ClusterConfig) -> Result<TestResult, ApiError> {
    ask(backend, ClusterTest { config, like: None }).await
}

fn password(user: &str, password: &str) -> Auth {
    Auth::Password {
        user: user.into(),
        password: Secret::New(password.into()),
    }
}

/// Waits until the cluster's state is as `wanted` says.
async fn until(backend: &Backend, cluster: ClusterId, wanted: impl Fn(&Link) -> bool) -> Link {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        let link = ask(backend, ClusterGet { cluster }).await.unwrap().link;
        if wanted(&link) {
            return link;
        }
        assert!(Instant::now() < end, "still {link:?}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test]
async fn without_a_login_and_without_jetstream() {
    let Some(program) = program() else { return };
    let (backend, _dir) = backend().await;
    let server = Server::start(&program, "server_name: plain\n");
    let mut config = server.config("plain", Auth::None);
    config.monitoring = server.monitoring();
    let result = test(&backend, config).await.unwrap();
    assert_eq!(result.server, "plain");
    assert!(result.version.starts_with("2."), "{}", result.version);
    assert!(result.rtt_us > 0);
    let abilities = result.abilities;
    assert!(!abilities.jetstream && !abilities.system);
    assert!(abilities.monitoring, "{:?}", abilities.notes);
    assert!(
        abilities.notes.iter().any(|n| n.contains("JetStream")),
        "{:?}",
        abilities.notes
    );
}

#[tokio::test]
async fn a_password_right_and_wrong_with_jetstream_and_a_system_account() {
    let Some(program) = program() else { return };
    let (backend, _dir) = backend().await;
    let server = Server::start(
        &program,
        r#"
jetstream { store_dir: "{folder}/js" }
accounts {
  APP { jetstream: enabled, users: [ { user: app, password: app-secret } ] }
  SYS { users: [ { user: sys, password: sys-secret } ] }
}
system_account: SYS
"#,
    );
    let mut config = server.config("orders", password("app", "app-secret"));
    config.system = password("sys", "sys-secret");
    config.monitoring = server.monitoring();
    let abilities = test(&backend, config.clone()).await.unwrap().abilities;
    assert!(
        abilities.jetstream && abilities.system && abilities.monitoring,
        "{abilities:?}"
    );
    assert!(abilities.notes.is_empty(), "{:?}", abilities.notes);

    let mut wrong = config.clone();
    wrong.auth = password("app", "not-the-secret");
    let error = test(&backend, wrong).await.unwrap_err();
    assert!(matches!(error, ApiError::Offline(_)), "{error:?}");
    assert!(
        error.to_string().to_lowercase().contains("authorization"),
        "{error}"
    );
    assert!(!error.to_string().contains("not-the-secret"));

    // A system account that cannot sign in, or is none, leaves the cluster usable.
    let mut broken = config.clone();
    broken.system = password("sys", "not-the-secret");
    let abilities = test(&backend, broken.clone()).await.unwrap().abilities;
    assert!(abilities.jetstream && !abilities.system, "{abilities:?}");
    broken.system = password("app", "app-secret");
    let abilities = test(&backend, broken).await.unwrap().abilities;
    assert!(!abilities.system, "{abilities:?}");

    // Kept, and used again by a test of the same cluster.
    let cluster = ask(&backend, ClusterAdd { config }).await.unwrap();
    let kept = ask(&backend, ClusterConfigGet { cluster }).await.unwrap();
    let like = ClusterTest {
        config: kept,
        like: Some(cluster),
    };
    assert!(ask(&backend, like).await.unwrap().abilities.system);
    let abilities = ask(&backend, ClusterAbilities { cluster }).await.unwrap();
    assert!(abilities.jetstream && abilities.system, "{abilities:?}");
}

#[tokio::test]
async fn a_token_and_an_nkey() {
    let Some(program) = program() else { return };
    let (backend, _dir) = backend().await;
    let server = Server::start(&program, "authorization { token: \"the-token\" }\n");
    let token = |text: &str| Auth::Token {
        token: Secret::New(text.into()),
    };
    test(&backend, server.config("token", token("the-token")))
        .await
        .unwrap();
    assert!(
        test(&backend, server.config("token", token("another")))
            .await
            .is_err()
    );
    assert!(
        test(&backend, server.config("token", Auth::None))
            .await
            .is_err()
    );

    let pair = nkeys::KeyPair::new_user();
    let server = Server::start(
        &program,
        &format!(
            "authorization {{ users: [ {{ nkey: {} }} ] }}\n",
            pair.public_key()
        ),
    );
    let nkey = |seed: String| Auth::NKey {
        seed: Secret::New(seed),
    };
    test(&backend, server.config("nkey", nkey(pair.seed().unwrap())))
        .await
        .unwrap();
    let other = nkeys::KeyPair::new_user().seed().unwrap();
    let error = test(&backend, server.config("nkey", nkey(other.clone())))
        .await
        .unwrap_err();
    assert!(!error.to_string().contains(&other), "{error}");
}

#[tokio::test]
async fn a_certificate_authority_of_ones_own() {
    use rcgen::{BasicConstraints, CertificateParams, IsCa, KeyPair};
    let Some(program) = program() else { return };
    let (backend, _dir) = backend().await;
    let authority_key = KeyPair::generate().unwrap();
    let mut authority = CertificateParams::new(Vec::new()).unwrap();
    authority.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let authority = authority.self_signed(&authority_key).unwrap();
    let key = KeyPair::generate().unwrap();
    let certificate = CertificateParams::new(vec!["127.0.0.1".to_owned()])
        .unwrap()
        .signed_by(&key, &authority, &authority_key)
        .unwrap();
    let files = tempfile::tempdir().unwrap();
    let cert_file = files.path().join("server.pem");
    let key_file = files.path().join("server.key");
    std::fs::write(&cert_file, certificate.pem()).unwrap();
    std::fs::write(&key_file, key.serialize_pem()).unwrap();
    let server = Server::start(
        &program,
        &format!(
            "tls {{ cert_file: \"{}\", key_file: \"{}\" }}\n",
            slashes(&cert_file),
            slashes(&key_file)
        ),
    );
    let mut config = server.config("tls", Auth::None);
    config.urls = vec![format!("tls://127.0.0.1:{}", server.port)];
    let error = test(&backend, config.clone()).await.unwrap_err();
    assert!(matches!(error, ApiError::Offline(_)), "{error:?}");
    config.tls_ca = Some(authority.pem());
    test(&backend, config).await.unwrap();
}

#[tokio::test]
async fn a_server_that_goes_and_comes_back() {
    let Some(program) = program() else { return };
    let (backend, _dir) = backend().await;
    let mut server = Server::start(&program, "server_name: comes-back\n");
    let config = server.config("flaky", Auth::None);
    let cluster = ask(&backend, ClusterAdd { config }).await.unwrap();
    let connected =
        |link: &Link| matches!(link, Link::Connected { server, .. } if server == "comes-back");

    server.stop();
    // Never reached: it says so instead of connecting for ever.
    let error = ask(&backend, ClusterAbilities { cluster })
        .await
        .unwrap_err();
    assert!(matches!(error, ApiError::Offline(_)), "{error:?}");
    until(&backend, cluster, |link| matches!(link, Link::Lost { .. })).await;
    server.run();
    ask(&backend, ClusterAbilities { cluster }).await.unwrap();
    until(&backend, cluster, connected).await;

    // Lost while connected, and found again by itself, with its name.
    server.stop();
    until(&backend, cluster, |link| matches!(link, Link::Lost { .. })).await;
    server.run();
    until(&backend, cluster, connected).await;
}

#[tokio::test]
async fn a_cluster_changed_while_somebody_listens() {
    let Some(program) = program() else { return };
    let (backend, _dir) = backend().await;
    backend.hold_listeners();
    let first = Server::start(&program, "server_name: first\n");
    let second = Server::start(&program, "server_name: second\n");
    let cluster = ask(
        &backend,
        ClusterAdd {
            config: first.config("moving", Auth::None),
        },
    )
    .await
    .unwrap();
    ask(&backend, ClusterAbilities { cluster }).await.unwrap();
    let mut listener = backend
        .listen(&Caller::Local, Listen::Rates { cluster })
        .await
        .unwrap();
    assert_eq!(listener.next().await, Some(LiveEvent::Started));
    let config = second.config("moving", Auth::None);
    ask(&backend, ClusterChange { cluster, config })
        .await
        .unwrap();
    let end = tokio::time::timeout(Duration::from_secs(5), listener.next()).await;
    assert!(matches!(end, Ok(Some(LiveEvent::Ended { .. }))), "{end:?}");
    // The next question connects to the new place.
    ask(&backend, ClusterAbilities { cluster }).await.unwrap();
    until(
        &backend,
        cluster,
        |link| matches!(link, Link::Connected { server, .. } if server == "second"),
    )
    .await;
}
