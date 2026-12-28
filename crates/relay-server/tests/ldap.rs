//! Signing in with a real directory: `tests/lldap/run.sh` starts one and sets the
//! variables. Without them these tests say so and pass.

use relay_api::Code;
use relay_backend::PasswordCheck as _;
use relay_server::Ldap;

const VARIABLE: &str = "RELAY_TEST_LDAP_PLAIN";

/// The settings of the environment, with some of them changed.
fn ldap(changed: &[(&str, &str)]) -> Ldap {
    let read = |name: &str| match changed.iter().find(|(key, _)| *key == name) {
        Some((_, value)) => Some((*value).to_owned()).filter(|value| !value.is_empty()),
        None => std::env::var(name).ok(),
    };
    Ldap::from_variables(read).unwrap().unwrap()
}

#[tokio::test]
async fn a_directory_checks_passwords() {
    let Ok(plain) = std::env::var(VARIABLE) else {
        eprintln!("{VARIABLE} is not set: no directory was asked.");
        return;
    };
    // Why a directory was not asked is only in the log.
    let _ = tracing_subscriber::fmt().with_test_writer().try_init();
    let without_tls = [
        ("RELAY_LDAP_URL", plain.as_str()),
        ("RELAY_LDAP_CA_FILE", ""),
        ("RELAY_LDAP_STARTTLS", ""),
    ];
    for directory in [ldap(&[]), ldap(&without_tls)] {
        for (name, password, right) in [
            ("ann", "ann-password", true),
            ("Ann", "ann-password", true),
            ("boss", "boss-password", true),
            ("ann", "boss-password", false),
            ("ann", "wrong", false),
            ("ann", "", false),
            ("nobody", "x", false),
            // Parts of a name stay part of the name.
            ("ann,ou=people", "ann-password", false),
            ("*", "ann-password", false),
        ] {
            let answer = directory.check(name, password).await;
            assert_eq!(answer, Ok(right), "{name} {password}");
        }
    }

    let encrypted = plain.replace("ldap://", "ldaps://");
    for (what, changed) in [
        (
            "nobody listens",
            vec![("RELAY_LDAP_URL", "ldap://127.0.0.1:1")],
        ),
        ("an unknown authority", vec![("RELAY_LDAP_CA_FILE", "")]),
        (
            "TLS to the plain port",
            vec![
                ("RELAY_LDAP_URL", encrypted.as_str()),
                ("RELAY_LDAP_STARTTLS", ""),
            ],
        ),
    ] {
        let error = ldap(&changed).check("ann", "ann-password").await;
        let error = error.expect_err(what);
        assert_eq!(error.to_string(), Code::LdapOffline.say(), "{what}");
    }
}
