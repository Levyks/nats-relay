//! Checks passwords by signing in to an LDAP directory with them. Nothing is read or
//! written there: who the users are and what they may do is in Relay.

use ldap3::{LdapConnAsync, LdapConnSettings, dn_escape, drive};
use relay_api::{ApiError, Code};
use relay_backend::PasswordCheck;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

/// How long the directory may take for one sign-in.
const PATIENCE: Duration = Duration::from_secs(10);

type Failure = Box<dyn std::error::Error + Send + Sync>;

#[derive(Clone)]
pub struct Ldap {
    settings: LdapConnSettings,
    url: String,
    /// What a user is called there, with `{name}` for their name in Relay.
    user: String,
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
            user,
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

    async fn connect(&self) -> Result<ldap3::Ldap, Failure> {
        let (connection, ldap) =
            LdapConnAsync::with_settings(self.settings.clone(), &self.url).await?;
        drive!(connection);
        Ok(ldap)
    }

    async fn sign_in(&self, name: &str, password: &str) -> Result<bool, Failure> {
        let mut ldap = self.connect().await?;
        let answer = ldap.simple_bind(&self.called(name), password).await?;
        let _ = ldap.unbind().await;
        match answer.rc {
            0 => Ok(true),
            // A fault, a name of the wrong form, or it is busy or going down: none of
            // it says anything about the password.
            1..=3 | 8 | 13 | 34 | 51 | 52 | 80.. => Err(answer.to_string().into()),
            _ => Ok(false),
        }
    }

    /// Says in the log whether the directory can be reached.
    pub async fn try_out(&self) {
        match tokio::time::timeout(PATIENCE, self.connect()).await {
            Ok(Ok(mut ldap)) => {
                let _ = ldap.unbind().await;
                tracing::info!("LDAP: {} answers", self.url);
            }
            Ok(Err(error)) => tracing::error!("LDAP: {}: {error}", self.url),
            Err(_) => tracing::error!("LDAP: {} does not answer", self.url),
        }
    }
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
            let answer = tokio::time::timeout(PATIENCE, self.sign_in(name, password)).await;
            answer
                .unwrap_or_else(|_| Err("no answer in time".into()))
                .map_err(|error| {
                    tracing::error!("LDAP: {error}");
                    ApiError::Offline(Code::LdapOffline.say())
                })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[tokio::test]
    async fn an_empty_password_is_never_taken_to_the_directory() {
        // Nothing listens there, so asking would be an error.
        let ldap = read(&[("URL", "ldap://127.0.0.1:1"), ("USER", "uid={name}")]);
        let ldap = ldap.unwrap().unwrap();
        assert_eq!(ldap.check("ann", "").await, Ok(false));
        assert!(ldap.check("ann", "x").await.is_err());
    }
}
