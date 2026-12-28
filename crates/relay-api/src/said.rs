//! The sentences of Relay's own that a person meets often. The backend says them in
//! English, for logs and for whoever asks the API, and the screens know them again
//! and say them in the language of the user. What NATS says stays in its own words.

use std::fmt::Display;

macro_rules! sentences {
    ($($name:ident => $english:literal,)*) => {
        /// One of the sentences.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum Code {
            $($name,)*
        }

        impl Code {
            pub const ALL: &[Code] = &[$(Code::$name,)*];

            /// With `{0}` and `{1}` where something is put in.
            pub fn english(self) -> &'static str {
                match self {
                    $(Code::$name => $english,)*
                }
            }
        }
    };
}

sentences! {
    WrongPassword => "Wrong name or password.",
    LdapOffline => "The LDAP directory that checks your password does not answer. Try again later.",
    LdapPassword => "Your password is in the LDAP directory and is changed there.",
    LdapOff => "This server has no LDAP directory.",
    TooManyAttempts => "Too many attempts. Try again in {0} minutes.",
    CurrentPassword => "The current password is not right.",
    PasswordShort => "A password needs at least {0} characters.",
    PasswordLong => "This password is too long.",
    NewUserPassword => "A new user needs a password.",
    AdminOnly => "Only an administrator may do this.",
    NoRight => "You do not have the permission for this on this cluster.",
    NoGroup => "There is no such group.",
    GroupNameTaken => "Another group has this name.",
    ReadOnly => "This cluster is read-only in Relay. Its settings can change that.",
    NotAddClusters => "You may not add clusters.",
    NotForTokens => "An access token cannot do this.",
    TokenName => "A token needs a name of up to 64 characters.",
    TokenDays => "A token lives for 1 to {0} days.",
    TokenAccess => "Choose at least one cluster, and only permissions that you have yourself.",
    TokensFull => "You have {0} tokens, which is the most. Delete one first.",
    NoToken => "There is no such token.",
    NoLongerSee => "You may no longer see this.",
    DraftOwner => "Only who saved a draft, or an administrator, may change it.",
    NatsSubscribe => "NATS does not let this connection subscribe to {0}. Watching stopped.",
    LastAdmin => "This is the last administrator who can sign in. Make another one first.",
    DisableSelf => "You cannot disable yourself.",
    DeleteSelf => "You cannot delete yourself.",
    NoCluster => "There is no such cluster.",
    NoUser => "There is no such user.",
    NoFile => "There is no file {0}.",
    NoType => "No schema declares the type {0}.",
    NoProfile => "There is no such profile.",
    NoDraft => "There is no such draft.",
    NoBucket => "There is no bucket {0}.",
    NoMessage => "The stream does not keep message {0}.",
    NoServer => "There is no such server.",
    ServerSilent => "This server did not answer.",
    NoConnection => "This connection is not there any more.",
    CallGone => "This call is not recorded any more.",
    NoRevision => "Revision {0} of this key is no longer kept.",
    UserNameTaken => "Another user has this name.",
    ClusterNameTaken => "Another cluster has this name.",
    ClusterChanged => "Somebody else changed this cluster. Look again.",
    StreamExists => "There is a stream {0} already.",
    ConsumerExists => "There is a consumer {0} already.",
    BucketExists => "There is already a bucket {0}.",
    KeyExists => "There is a key of this name already, at revision {0}.",
    KeyChanged => "This key has changed. You had revision {0}, now it is {1}.",
    KeyGone => "This key has changed. You had revision {0}, now it has none.",
    ImportedBy => "{0} is imported by {1}.",
    CannotConnect => "Cannot connect: {0}",
    ConnectTimeout => "Cannot connect: no answer in time.",
    NatsTimeout => "NATS did not answer in time.",
    NatsTimeoutWhy => "NATS did not answer in time: {0}",
    ConnectionLost => "The connection was lost.",
    NothingSent => "The connection to the cluster is lost. Nothing was sent.",
    WatchLost => "The connection was lost, so messages may be missing. Watch again.",
    RelayUnreachable => "The server of Relay cannot be reached.",
    RelayAnswered => "The server of Relay answered with {0}.",
    NoJetStream => "JetStream does not answer here. It is not enabled for this account.",
    NoJetStreamAccount => "JetStream is not there for this account.",
    SettingsChanged => "The settings of this cluster changed, or it was forgotten.",
    ClusterNameLength => "A cluster needs a name of up to 80 characters.",
    UserNameLength => "A user needs a name of up to 64 characters.",
    DraftNameLength => "A draft has a name of 1 to 100 characters.",
    EnterAddress => "Enter at least one address.",
    AddressForm => "An address looks like nats://host:4222.",
    MonitoringForm => "A monitoring address looks like http://host:8222.",
    AddressNoUser => "An address must not contain a user or a password. Enter them under Authentication.",
    TooManyAddresses => "There are too many addresses.",
    EnterUserName => "Enter the user name.",
    EnterSecret => "Enter the secret.",
    NameToken => "A {0} name has no spaces, dots, wildcards or slashes, and is not empty.",
    NotASubject => "\u{201c}{0}\u{201d} is not a subject: no spaces or empty parts, and > only at the end.",
    EnterSubject => "Enter a subject.",
    SubjectSpaces => "A subject has no spaces.",
    SubjectEmptyPart => "A subject has no empty part between dots.",
    SubjectLiteral => "A message goes to one subject, without * and >.",
    SubjectTail => "> only ends a subject.",
    OneSubject => "Enter one subject, without wildcards, such as orders.eu.new.",
    BucketName => "A bucket name has letters, digits, - and _ only.",
    KeyName => "A key has letters, digits, - / _ = and dots between parts.",
    StreamSubjects => "A stream needs at least one subject.",
    ConfigureMonitoring => "Server figures need the system account or the monitoring address. Set one in the cluster's settings.",
    MonitoringSilent => "The monitoring address {0} did not answer: {1}",
    SystemAccountGot => "The system account got: {0}",
    UnknownAccount => "Relay cannot tell which NATS account is its own, so only somebody who owns this cluster can see its connections.",
    RelayLost => "Relay lost its connection.",
}

impl Code {
    /// The sentence as it is.
    pub fn say(self) -> String {
        self.english().to_owned()
    }

    /// With these put in, in this order.
    pub fn with(self, values: &[&dyn Display]) -> String {
        let mut rest = self.english();
        let mut out = String::new();
        while let Some((before, after)) = rest.split_once('{') {
            out.push_str(before);
            let Some((number, after)) = after.split_once('}') else {
                break;
            };
            let value = number.parse().ok().and_then(|n: usize| values.get(n));
            if let Some(value) = value {
                out.push_str(&value.to_string());
            }
            rest = after;
        }
        out.push_str(rest);
        out
    }
}
