//! Checks passwords by signing in to an LDAP directory with them. Nothing is read or
//! written there: who the users are and what they may do is in Relay.

use axum::http::Uri;
use ldap3::{LdapConnAsync, LdapConnSettings, LdapResult, StdStream, dn_escape, drive};
use relay_api::{ApiError, Code};
use relay_backend::PasswordCheck;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How long one address of the directory may take for a sign-in.
const PATIENCE: Duration = Duration::from_secs(4);
/// The addresses that are tried for one sign-in.
const ADDRESSES: usize = 4;

type Failure = Box<dyn std::error::Error + Send + Sync>;

#[derive(Clone)]
pub struct Ldap {
    settings: LdapConnSettings,
    url: String,
    host: String,
    port: u16,
    /// What a user is called there, with `{name}` for their name in Relay.
    user: String,
    /// The address that answered last, which is asked first.
    good: Arc<Mutex<Option<SocketAddr>>>,
}

impl Ldap {
    /// The settings from the variables that begin with `RELAY_LDAP_`, or `None`
    /// without `RELAY_LDAP_URL`.
    pub fn from_variables(get: impl Fn(&str) -> Option<String>) -> Result<Option<Self>, String> {
        let Some(url) = get("RELAY_LDAP_URL") else {
            return Ok(None);
        };
        let encrypted = url.starts_with("ldaps://");
        if !encrypted && !url.starts_with("ldap://") {
            return Err("RELAY_LDAP_URL must begin with ldaps:// or ldap://".into());
        }
        let parts: Option<Uri> = url.parse().ok();
        let host = parts.as_ref().and_then(Uri::host).unwrap_or_default();
        if host.is_empty() {
            return Err("RELAY_LDAP_URL has no host".into());
        }
        // An IPv6 address stands in brackets in an address of the web, and only there.
        let host = host.trim_matches(['[', ']']).to_owned();
        let usual = if encrypted { 636 } else { 389 };
        let port = parts.and_then(|p| p.port_u16()).unwrap_or(usual);
        let starttls = get("RELAY_LDAP_STARTTLS").as_deref() == Some("1");
        if encrypted && starttls {
            return Err("RELAY_LDAP_STARTTLS is for ldap://, not for ldaps://".into());
        }
        if !encrypted && !starttls {
            tracing::warn!(
                "LDAP: passwords go to the directory unencrypted; use ldaps:// or RELAY_LDAP_STARTTLS=1"
            );
        }
        let user = get("RELAY_LDAP_USER").unwrap_or_default();
        if !user.contains("{name}") {
            return Err(
                "RELAY_LDAP_USER must say what a user is called in the directory, \
                 such as uid={name},ou=people,dc=example,dc=com"
                    .into(),
            );
        }
        let authorities = get("RELAY_LDAP_CA_FILE")
            .map(|path| {
                std::fs::read_to_string(&path)
                    .map_err(|error| format!("RELAY_LDAP_CA_FILE: cannot read {path}: {error}"))
            })
            .transpose()?;
        let tls = relay_backend::tls(authorities.as_deref())
            .map_err(|error| format!("RELAY_LDAP_CA_FILE: {error}"))?;
        Ok(Some(Self {
            settings: LdapConnSettings::new()
                .set_conn_timeout(PATIENCE)
                .set_starttls(starttls)
                .set_config(Arc::new(tls)),
            url,
            host,
            port,
            user,
            good: Arc::default(),
        }))
    }

    /// The whole name in the directory. In a DN, a name cannot add parts of its own.
    fn called(&self, name: &str) -> String {
        if self.user.contains('=') {
            self.user.replace("{name}", &dn_escape(name))
        } else {
            self.user.replace("{name}", name)
        }
    }

    /// Every address of the host, the one that answered last first. A name often stands
    /// for several servers, and not all of them need to be well.
    async fn addresses(&self) -> Result<Vec<SocketAddr>, Failure> {
        let found = tokio::net::lookup_host((self.host.as_str(), self.port));
        let found = tokio::time::timeout(PATIENCE, found)
            .await
            .map_err(|_| format!("{} was not found in time", self.host))??;
        let mut all: Vec<SocketAddr> = Vec::new();
        for address in found {
            if !all.contains(&address) {
                all.push(address);
            }
        }
        let good = *self.good.lock().unwrap();
        all.sort_by_key(|address| Some(*address) != good);
        all.truncate(ADDRESSES);
        Ok(all)
    }

    /// Signs in at one address, and says what the directory answered.
    async fn ask(
        &self,
        address: SocketAddr,
        dn: &str,
        password: &str,
    ) -> Result<LdapResult, Failure> {
        let asking = async {
            let stream = tokio::net::TcpStream::connect(address).await?.into_std()?;
            // The certificate is still checked for the name in the settings.
            let settings = self.settings.clone().set_std_stream(StdStream::Tcp(stream));
            let (connection, mut ldap) = LdapConnAsync::with_settings(settings, &self.url).await?;
            drive!(connection);
            let answer = ldap.simple_bind(dn, password).await?;
            let _ = ldap.unbind().await;
            Ok(answer)
        };
        match tokio::time::timeout(PATIENCE, asking).await {
            Ok(answer) => answer,
            Err(_) => Err("no answer in time".into()),
        }
    }

    /// Asks one address after the other until one can tell. A password that is wrong at
    /// one of them is wrong, and is not taken to the next: a directory counts those.
    async fn sign_in(
        &self,
        addresses: &[SocketAddr],
        name: &str,
        password: &str,
    ) -> Result<bool, Failure> {
        let dn = self.called(name);
        for address in addresses {
            match self.ask(*address, &dn, password).await {
                Ok(answer) if is_fault(answer.rc) => tracing::warn!("LDAP: {address}: {answer}"),
                Ok(answer) => {
                    *self.good.lock().unwrap() = Some(*address);
                    return Ok(answer.rc == 0);
                }
                Err(error) => tracing::warn!("LDAP: {address}: {error}"),
            }
        }
        Err(format!("no address of {} could check a password", self.url).into())
    }

    /// Says in the log which addresses of the directory answer. Each is asked to sign in
    /// nobody, for some take a connection and hang up at the first question.
    pub async fn try_out(&self) {
        let addresses = match self.addresses().await {
            Ok(addresses) => addresses,
            Err(error) => {
                tracing::error!("LDAP: {}: {error}", self.url);
                return;
            }
        };
        let mut good = None;
        for address in addresses {
            match self.ask(address, "", "").await {
                Ok(_) => {
                    tracing::info!("LDAP: {} answers at {address}", self.url);
                    good = good.or(Some(address));
                }
                Err(error) => {
                    tracing::warn!("LDAP: {} does not answer at {address}: {error}", self.url);
                }
            }
        }
        match good {
            Some(address) => *self.good.lock().unwrap() = Some(address),
            None => tracing::error!("LDAP: {} answers nowhere", self.url),
        }
    }
}

/// Whether an answer says nothing about the password: a fault, a name of the wrong form,
/// an encryption that is asked for, or a server that is busy or going down.
fn is_fault(rc: u32) -> bool {
    matches!(rc, 1..=3 | 8 | 13 | 34 | 51 | 52 | 80..)
}

impl PasswordCheck for Ldap {
    fn check<'a>(
        &'a self,
        name: &'a str,
        password: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<bool, ApiError>> + Send + 'a>> {
        Box::pin(async move {
            // A directory says yes to an empty password without checking anything.
            if password.is_empty() {
                return Ok(false);
            }
            let answer = match self.addresses().await {
                Ok(addresses) => self.sign_in(&addresses, name, password).await,
                Err(error) => Err(error),
            };
            answer.map_err(|error| {
                tracing::error!("LDAP: {error}");
                ApiError::Offline(Code::LdapOffline.say())
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    fn read(variables: &[(&str, &str)]) -> Result<Option<Ldap>, String> {
        Ldap::from_variables(|name| {
            let name = name.strip_prefix("RELAY_LDAP_").unwrap();
            let found = variables.iter().find(|(key, _)| *key == name);
            found.map(|(_, value)| (*value).to_owned())
        })
    }

    #[test]
    fn settings_that_cannot_work_are_refused() {
        assert!(read(&[]).unwrap().is_none());
        let good = [
            ("URL", "ldaps://ldap.example.com"),
            ("USER", "uid={name},ou=people,dc=example,dc=com"),
        ];
        assert!(read(&good).unwrap().is_some());
        for bad in [
            ("URL", "https://ldap.example.com"),
            ("STARTTLS", "1"),
            ("USER", "uid=ann,dc=example"),
            ("CA_FILE", "/nowhere/ca.pem"),
        ] {
            assert!(read(&[&[bad][..], &good].concat()).is_err(), "{bad:?}");
        }
        assert!(read(&good[..1]).is_err());
    }

    #[test]
    fn a_name_stays_one_name() {
        let ldap = |user| {
            read(&[("URL", "ldap://a"), ("USER", user)])
                .unwrap()
                .unwrap()
        };
        let dn = ldap("uid={name},dc=example");
        assert_eq!(dn.called("ann"), "uid=ann,dc=example");
        assert_eq!(
            dn.called("ann,ou=admins"),
            "uid=ann\\2cou\\3dadmins,dc=example"
        );
        assert_eq!(ldap("{name}@example.com").called("ann"), "ann@example.com");
    }

    #[test]
    fn the_address_has_its_usual_port() {
        for (url, host, port) in [
            ("ldap://a.example", "a.example", 389),
            ("ldaps://a.example/", "a.example", 636),
            ("ldap://10.0.0.1:3890", "10.0.0.1", 3890),
            ("ldap://[::1]:3890", "::1", 3890),
        ] {
            let ldap = read(&[("URL", url), ("USER", "{name}")]).unwrap().unwrap();
            assert_eq!((ldap.host.as_str(), ldap.port), (host, port));
        }
        assert!(read(&[("URL", "ldap://"), ("USER", "{name}")]).is_err());
    }

    /// A server that answers every sign-in with `rc`, or hangs up instead. It counts them.
    async fn stand_in(rc: Option<u8>) -> (SocketAddr, Arc<AtomicUsize>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let asked = Arc::new(AtomicUsize::new(0));
        let count = asked.clone();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut question = [0; 512];
                if stream.read(&mut question).await.unwrap_or(0) == 0 {
                    continue;
                }
                count.fetch_add(1, Ordering::SeqCst);
                if let Some(rc) = rc {
                    let answer = [0x30, 12, 2, 1, 1, 0x61, 7, 10, 1, rc, 4, 0, 4, 0];
                    let _ = stream.write_all(&answer).await;
                    let _ = stream.read(&mut question).await;
                }
            }
        });
        (address, asked)
    }

    #[tokio::test]
    async fn a_server_that_cannot_tell_is_passed_over() {
        let hangs_up = stand_in(None).await;
        let busy = stand_in(Some(51)).await;
        let yes = stand_in(Some(0)).await;
        let no = stand_in(Some(49)).await;
        let nobody = SocketAddr::from(([127, 0, 0, 1], 1));
        let ldap = read(&[("URL", "ldap://127.0.0.1"), ("USER", "{name}@example.com")]);
        let ldap = ldap.unwrap().unwrap();

        let order = [nobody, hangs_up.0, busy.0, yes.0, no.0];
        assert!(ldap.sign_in(&order, "ann", "right").await.unwrap());
        assert_eq!(*ldap.good.lock().unwrap(), Some(yes.0));
        // A wrong password is said once, for a directory counts them.
        let order = [hangs_up.0, no.0, yes.0];
        assert!(!ldap.sign_in(&order, "ann", "wrong").await.unwrap());
        assert_eq!(yes.1.load(Ordering::SeqCst), 1);
        assert_eq!(no.1.load(Ordering::SeqCst), 1);
        assert_eq!(hangs_up.1.load(Ordering::SeqCst), 2);
        // When none can tell it is a fault, and not a wrong password.
        assert!(
            ldap.sign_in(&[hangs_up.0, busy.0], "ann", "x")
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn the_address_that_answered_is_asked_first() {
        let ldap = read(&[("URL", "ldap://localhost"), ("USER", "{name}")]);
        let ldap = ldap.unwrap().unwrap();
        let all = ldap.addresses().await.unwrap();
        for address in &all {
            *ldap.good.lock().unwrap() = Some(*address);
            assert_eq!(ldap.addresses().await.unwrap()[0], *address);
        }
    }

    #[tokio::test]
    async fn an_empty_password_is_never_taken_to_the_directory() {
        // Nothing listens there, so asking would be an error.
        let ldap = read(&[("URL", "ldap://127.0.0.1:1"), ("USER", "uid={name}")]);
        let ldap = ldap.unwrap().unwrap();
        assert_eq!(ldap.check("ann", "").await, Ok(false));
        assert!(ldap.check("ann", "x").await.is_err());
    }
}
