//! What Relay's backend says of itself, in the language of the screen. Every answer
//! that failed passes here, so that the screens show it as it comes.

use relay_api::{ApiError, Code};
use sagui::core::reactive::untracked;

sagui_i18n::load! {
    en: "locales/said/en.toml",
    pt_br: "locales/said/pt-BR.toml",
}

fn sentence(code: Code) -> sagui_i18n::Text {
    let t = translations();
    match code {
        Code::WrongPassword => t.wrong_password,
        Code::TooManyAttempts => t.too_many_attempts,
        Code::CurrentPassword => t.current_password,
        Code::PasswordShort => t.password_short,
        Code::PasswordLong => t.password_long,
        Code::NewUserPassword => t.new_user_password,
        Code::AdminOnly => t.admin_only,
        Code::OnlyLook => t.only_look,
        Code::NotManage => t.not_manage,
        Code::ReadOnly => t.read_only,
        Code::NotAddClusters => t.not_add_clusters,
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

/// The sentences of one language, which an answer can take with it to where it
/// arrives. Only the thread of the screen knows the language.
#[derive(Clone)]
pub(crate) struct Words(Vec<(Code, String)>);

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

impl Words {
    /// Of the language that is on now. Call on the thread of the screen.
    pub fn now() -> Self {
        // Not followed: a question is not asked again for another language.
        let mut all: Vec<_> = untracked(|| {
            let all = Code::ALL.iter();
            all.map(|code| (*code, sentence(*code).get())).collect()
        });
        // The one that says the most first: it is the closest.
        all.sort_by_key(|(code, _)| {
            let said = code.english();
            std::cmp::Reverse(said.len() - said.matches('{').count() * 3)
        });
        Self(all)
    }

    /// `text` in this language, or as it is where it is not a sentence of Relay's.
    pub fn say(&self, text: &str) -> String {
        for (code, ours) in &self.0 {
            if let Some(found) = values(code.english(), text) {
                let mut out = ours.clone();
                for (number, value) in found {
                    out = out.replace(&format!("{{{number}}}"), value);
                }
                return out;
            }
        }
        text.to_owned()
    }

    /// The error with its text in this language; the kind of error stays.
    pub fn error(&self, error: ApiError) -> ApiError {
        use ApiError as E;
        match error {
            E::Forbidden(t) => E::Forbidden(self.say(&t)),
            E::NotFound(t) => E::NotFound(self.say(&t)),
            E::Invalid(t) => E::Invalid(self.say(&t)),
            E::Conflict(t) => E::Conflict(self.say(&t)),
            E::Timeout(t) => E::Timeout(self.say(&t)),
            E::Offline(t) => E::Offline(self.say(&t)),
            E::Unavailable(t) => E::Unavailable(self.say(&t)),
            E::Internal(t) => E::Internal(self.say(&t)),
            // NATS's own words, and those without any.
            other @ (E::Nats(_) | E::SignedOut | E::NoResponders) => other,
        }
    }
}

/// `text` in the language that is on now.
pub(crate) fn shown(text: &str) -> String {
    Words::now().say(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sagui::headless::TestApp;
    use sagui::localization::packs;
    use sagui::prelude::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn in_language(portuguese: bool) -> Words {
        let found = Rc::new(RefCell::new(None));
        let keep = found.clone();
        let locale = if portuguese {
            packs::brazilian_portuguese()
        } else {
            packs::english()
        };
        let _ui = TestApp::builder().locale(locale).mount(move || {
            *keep.borrow_mut() = Some(Words::now());
            text("")
        });
        found.take().expect("the view was built")
    }

    /// Every sentence, in both languages, with something put in.
    #[test]
    fn every_sentence_is_known_again_in_both_languages() {
        let (english, portuguese) = (in_language(false), in_language(true));
        for code in Code::ALL.iter().copied() {
            let said = code.with(&[&"zebra", &"4321"]);
            assert_eq!(english.say(&said), said, "{code:?} in English");
            let ours = portuguese.say(&said);
            assert_ne!(ours, said, "{code:?} is not translated");
            assert!(!ours.contains('{'), "{code:?}: {ours}");
            for (number, value) in [(0, "zebra"), (1, "4321")] {
                let asked = code.english().contains(&format!("{{{number}}}"));
                assert_eq!(ours.contains(value), asked, "{code:?}: {ours}");
            }
        }
    }

    #[test]
    fn what_is_not_relays_stays_as_it_is() {
        let portuguese = in_language(true);
        let nats = "maximum consumers limit exceeded (code 400, error 10026)";
        assert_eq!(portuguese.say(nats), nats);
        assert_eq!(
            portuguese.say("Cannot connect: connection refused"),
            "Não foi possível conectar: connection refused"
        );
    }
}
