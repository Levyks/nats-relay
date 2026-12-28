//! What Relay's backend says of itself, in the language of the screen.

use relay_api::{ApiError, Code};
use sagui::prelude::*;
use std::fmt;
use std::sync::LazyLock;

sagui_i18n::load! {
    en: "locales/said/en.toml",
    pt_br: "locales/said/pt-BR.toml",
}

fn sentence(code: Code) -> sagui_i18n::Text {
    let t = translations();
    match code {
        Code::WrongPassword => t.wrong_password,
        Code::LdapOffline => t.ldap_offline,
        Code::LdapPassword => t.ldap_password,
        Code::LdapOff => t.ldap_off,
        Code::TooManyAttempts => t.too_many_attempts,
        Code::CurrentPassword => t.current_password,
        Code::PasswordShort => t.password_short,
        Code::PasswordLong => t.password_long,
        Code::NewUserPassword => t.new_user_password,
        Code::AdminOnly => t.admin_only,
        Code::NoRight => t.no_right,
        Code::NoGroup => t.no_group,
        Code::GroupNameTaken => t.group_name_taken,
        Code::ReadOnly => t.read_only,
        Code::NotAddClusters => t.not_add_clusters,
        Code::NotForTokens => t.not_for_tokens,
        Code::TokenName => t.token_name,
        Code::TokenDays => t.token_days,
        Code::TokenAccess => t.token_access,
        Code::TokensFull => t.tokens_full,
        Code::NoToken => t.no_token,
        Code::NoLongerSee => t.no_longer_see,
        Code::DraftOwner => t.draft_owner,
        Code::NatsSubscribe => t.nats_subscribe,
        Code::LastAdmin => t.last_admin,
        Code::DisableSelf => t.disable_self,
        Code::DeleteSelf => t.delete_self,
        Code::NoCluster => t.no_cluster,
        Code::NoUser => t.no_user,
        Code::NoFile => t.no_file,
        Code::NoType => t.no_type,
        Code::NoProfile => t.no_profile,
        Code::NoDraft => t.no_draft,
        Code::NoBucket => t.no_bucket,
        Code::NoMessage => t.no_message,
        Code::NoServer => t.no_server,
        Code::ServerSilent => t.server_silent,
        Code::NoConnection => t.no_connection,
        Code::CallGone => t.call_gone,
        Code::NoRevision => t.no_revision,
        Code::UserNameTaken => t.user_name_taken,
        Code::ClusterNameTaken => t.cluster_name_taken,
        Code::ClusterChanged => t.cluster_changed,
        Code::StreamExists => t.stream_exists,
        Code::ConsumerExists => t.consumer_exists,
        Code::BucketExists => t.bucket_exists,
        Code::KeyExists => t.key_exists,
        Code::KeyChanged => t.key_changed,
        Code::KeyGone => t.key_gone,
        Code::ImportedBy => t.imported_by,
        Code::CannotConnect => t.cannot_connect,
        Code::ConnectTimeout => t.connect_timeout,
        Code::NatsTimeout => t.nats_timeout,
        Code::NatsTimeoutWhy => t.nats_timeout_why,
        Code::ConnectionLost => t.connection_lost,
        Code::NothingSent => t.nothing_sent,
        Code::WatchLost => t.watch_lost,
        Code::RelayUnreachable => t.relay_unreachable,
        Code::RelayAnswered => t.relay_answered,
        Code::NoJetStream => t.no_jet_stream,
        Code::NoJetStreamAccount => t.no_jet_stream_account,
        Code::SettingsChanged => t.settings_changed,
        Code::ClusterNameLength => t.cluster_name_length,
        Code::UserNameLength => t.user_name_length,
        Code::DraftNameLength => t.draft_name_length,
        Code::EnterAddress => t.enter_address,
        Code::AddressForm => t.address_form,
        Code::MonitoringForm => t.monitoring_form,
        Code::AddressNoUser => t.address_no_user,
        Code::TooManyAddresses => t.too_many_addresses,
        Code::EnterUserName => t.enter_user_name,
        Code::EnterSecret => t.enter_secret,
        Code::NameToken => t.name_token,
        Code::NotASubject => t.not_a_subject,
        Code::EnterSubject => t.enter_subject,
        Code::SubjectSpaces => t.subject_spaces,
        Code::SubjectEmptyPart => t.subject_empty_part,
        Code::SubjectLiteral => t.subject_literal,
        Code::SubjectTail => t.subject_tail,
        Code::OneSubject => t.one_subject,
        Code::BucketName => t.bucket_name,
        Code::KeyName => t.key_name,
        Code::StreamSubjects => t.stream_subjects,
        Code::ConfigureMonitoring => t.configure_monitoring,
        Code::MonitoringSilent => t.monitoring_silent,
        Code::SystemAccountGot => t.system_account_got,
        Code::UnknownAccount => t.unknown_account,
        Code::RelayLost => t.relay_lost,
    }
}

/// Where the values of `template` are in `text`, if `text` is that sentence.
fn values<'a>(template: &str, text: &'a str) -> Option<Vec<(usize, &'a str)>> {
    let mut parts = template.split('{');
    let mut rest = text.strip_prefix(parts.next()?)?;
    let mut found = Vec::new();
    let mut parts = parts.peekable();
    while let Some(part) = parts.next() {
        let (number, literal) = part.split_once('}')?;
        let number = number.parse().ok()?;
        let end = match (literal.is_empty(), parts.peek().is_none()) {
            // The value is the end of the sentence.
            (true, true) => rest.len(),
            (false, true) => rest.strip_suffix(literal)?.len(),
            _ => rest.find(literal)?,
        };
        found.push((number, &rest[..end]));
        rest = &rest[(end + literal.len()).min(rest.len())..];
    }
    rest.is_empty().then_some(found)
}

/// The one that says the most first: it is the closest.
static CODES: LazyLock<Vec<Code>> = LazyLock::new(|| {
    let mut all = Code::ALL.to_vec();
    all.sort_by_key(|code| {
        let said = code.english();
        std::cmp::Reverse(said.len() - said.matches('{').count() * 3)
    });
    all
});

/// `text` in the language of the screen, which is followed, or as it is where it is not
/// a sentence of Relay's. Call on the thread of the screen.
pub(crate) fn shown(text: &str) -> String {
    for code in CODES.iter().copied() {
        if let Some(found) = values(code.english(), text) {
            let mut out = sentence(code).get();
            for (number, value) in found {
                out = out.replace(&format!("{{{number}}}"), value);
            }
            return out;
        }
    }
    text.to_owned()
}

/// Why something failed. It is worded when it is shown, so that it changes with the
/// language while it is on screen.
#[derive(Debug, Clone, PartialEq)]
pub struct Failed(pub ApiError);

impl Failed {
    /// With words of the screen itself.
    pub(crate) fn because(text: impl Into<String>) -> Self {
        Self(ApiError::Invalid(text.into()))
    }
}

impl fmt::Display for Failed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&shown(&self.0.to_string()))
    }
}

/// Puts the error of `action` into `failed`, where something else can take it away.
pub(crate) fn tell<A: 'static, T: 'static>(
    action: Action<A, T>,
    failed: RwSignal<Option<Failed>>,
) -> Action<A, T> {
    action.on_error(move |text| {
        let error = action.error_as::<Failed>();
        failed.set(Some(
            error.map_or_else(|| Failed::because(text), |e| (*e).clone()),
        ));
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sagui::headless::TestApp;
    use sagui::localization::packs;
    use std::cell::RefCell;
    use std::rc::Rc;

    /// What is shown for each of `texts` in that language.
    fn in_language(portuguese: bool, texts: Vec<String>) -> Vec<String> {
        let found = Rc::new(RefCell::new(Vec::new()));
        let keep = found.clone();
        let locale = if portuguese {
            packs::brazilian_portuguese()
        } else {
            packs::english()
        };
        let _ui = TestApp::builder().locale(locale).mount(move || {
            *keep.borrow_mut() = texts.iter().map(|text| shown(text)).collect();
            text("")
        });
        found.take()
    }

    /// Every sentence, in both languages, with something put in.
    #[test]
    fn every_sentence_is_known_again_in_both_languages() {
        let codes = Code::ALL.iter().copied();
        let said: Vec<_> = codes
            .clone()
            .map(|c| c.with(&[&"zebra", &"4321"]))
            .collect();
        assert_eq!(in_language(false, said.clone()), said);
        let all = codes.zip(&said).zip(in_language(true, said.clone()));
        for ((code, said), ours) in all {
            assert_ne!(&ours, said, "{code:?} is not translated");
            assert!(!ours.contains('{'), "{code:?}: {ours}");
            for (number, value) in [(0, "zebra"), (1, "4321")] {
                let asked = code.english().contains(&format!("{{{number}}}"));
                assert_eq!(ours.contains(value), asked, "{code:?}: {ours}");
            }
        }
    }

    #[test]
    fn what_is_not_relays_stays_as_it_is() {
        let nats = "maximum consumers limit exceeded (code 400, error 10026)";
        let ours = in_language(
            true,
            vec![nats.into(), "Cannot connect: connection refused".into()],
        );
        assert_eq!(
            ours,
            [nats, "Não foi possível conectar: connection refused"]
        );
    }
}
