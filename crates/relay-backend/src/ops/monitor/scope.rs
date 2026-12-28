//! Whose connections a caller may see. The system account and the monitoring
//! addresses show every account; who does not own the cluster sees Relay's own.

use super::{parse, sources};
use crate::hub::Nats;
use crate::{Backend, Result};
use relay_api::Code;
use relay_api::{ApiError, Caller, ClusterId, Right, Rights};
use sources::{Ask, Endpoint};
use std::time::Duration;

/// The account of those who are in none, which monitoring leaves unnamed.
pub(crate) const GLOBAL: &str = "$G";

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Scope {
    All,
    Only(String),
}

impl Scope {
    pub fn sees(&self, account: &str) -> bool {
        match self {
            Self::All => true,
            Self::Only(own) => own == account,
        }
    }

    /// The one account, where the view is narrowed to one.
    pub fn only(&self) -> Option<&str> {
        match self {
            Self::All => None,
            Self::Only(own) => Some(own),
        }
    }
}

/// What somebody with these rights may see, given Relay's own account. Closed where that is not known.
pub(crate) fn narrow(rights: Rights, own: Option<String>) -> Result<Scope> {
    match own {
        _ if rights.has(Right::Configure) => Ok(Scope::All),
        Some(own) => Ok(Scope::Only(own)),
        None => Err(ApiError::Unavailable(Code::UnknownAccount.say())),
    }
}

/// Whether the caller owns the cluster. A read-only cluster does not change it.
pub(crate) async fn manages(backend: &Backend, who: &Caller, cluster: ClusterId) -> Result<bool> {
    Ok(backend.rights(who, cluster).await?.0.has(Right::Configure))
}

pub(crate) async fn of(
    backend: &Backend,
    who: &Caller,
    cluster: ClusterId,
    nats: &Nats,
) -> Result<Scope> {
    let (rights, _) = backend.rights(who, cluster).await?;
    if rights.has(Right::Configure) {
        return Ok(Scope::All);
    }
    narrow(rights, own_account(nats).await)
}

/// The account of Relay's own connection. Subjects of others are not the same
/// subjects. Asked each time, since a new connection may be another's.
pub(crate) async fn own_account(nats: &Nats) -> Option<String> {
    let answer = tokio::time::timeout(
        Duration::from_millis(700),
        nats.client.request("$SYS.REQ.USER.INFO", "".into()),
    );
    if let Ok(Ok(message)) = answer.await {
        let value: serde_json::Value = serde_json::from_slice(&message.payload).ok()?;
        let account = parse::text(value.get("data")?, "account");
        return (!account.is_empty()).then_some(account);
    }
    // Before 2.10 the server does not say; monitoring may.
    let info = nats.client.server_info();
    let options = Ask {
        auth: true,
        limit: 1,
        cid: Some(info.client_id),
        ..Ask::default()
    };
    sources::check_id(&info.server_id).ok()?;
    let answers = sources::ask(nats, Endpoint::Connz, &options, Some(&info.server_id), 1);
    let answers = answers.await.ok()?;
    let (.., value) = answers.values.first()?;
    let row = parse::list(value, "connections").first()?;
    Some(parse::connection(row, ("", "")).account)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_who_manages_sees_every_account() {
        let own = || Some("ORDERS".to_owned());
        assert_eq!(narrow(Rights::ALL, own()), Ok(Scope::All));
        assert_eq!(narrow(Rights::ALL, None), Ok(Scope::All));
        for rights in [Rights::LOOK, Rights::MANAGE] {
            let scope = narrow(rights, own()).unwrap();
            assert_eq!(scope.only(), Some("ORDERS"));
            assert!(scope.sees("ORDERS"));
            assert!(!scope.sees("BILLING") && !scope.sees("") && !scope.sees("orders"));
            // Without knowing the own account nothing is shown, and it says why.
            let error = narrow(rights, None).unwrap_err().to_string();
            assert!(error.contains("owns this cluster"), "{error}");
        }
    }
}
