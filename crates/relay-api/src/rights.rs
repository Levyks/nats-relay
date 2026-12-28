//! What somebody may do on one cluster: a set of rights, given to users and to groups.

use serde::{Deserialize, Serialize};

/// One thing that somebody may do on a cluster.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum Right {
    /// See what there is and how it is doing: servers, connections, streams, consumers
    /// and buckets, but not what is in messages and keys.
    View,
    /// See messages and the values of keys, stored and live.
    Read,
    /// Publish messages and send requests.
    Publish,
    /// Write, delete and restore keys.
    Keys,
    /// Create, change, pause and delete consumers.
    Consumers,
    /// Create and change streams and buckets.
    Streams,
    /// Delete and purge streams, buckets, messages and the history of keys.
    Delete,
    /// Change the connection, the schemas and the profiles, see every account, and
    /// decide who may do what. Whoever may do this may do everything.
    Configure,
}

impl Right {
    pub const ALL: [Self; 8] = [
        Self::View,
        Self::Read,
        Self::Publish,
        Self::Keys,
        Self::Consumers,
        Self::Streams,
        Self::Delete,
        Self::Configure,
    ];

    /// As it is stored.
    pub fn name(self) -> &'static str {
        match self {
            Self::View => "view",
            Self::Read => "read",
            Self::Publish => "publish",
            Self::Keys => "keys",
            Self::Consumers => "consumers",
            Self::Streams => "streams",
            Self::Delete => "delete",
            Self::Configure => "configure",
        }
    }

    /// Whether it changes something in NATS, which nobody may on a read-only cluster.
    pub fn changes_nats(self) -> bool {
        !matches!(self, Self::View | Self::Read | Self::Configure)
    }
}

/// A set of rights. In JSON it is the list of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(from = "Vec<Right>", into = "Vec<Right>")]
pub struct Rights(u8);

impl Rights {
    pub const NONE: Self = Self(0);
    pub const ALL: Self = Self(0xff);
    /// See how it is doing, and no contents.
    pub const LOOK: Self = Self::of(&[Right::View]);
    pub const READ: Self = Self::of(&[Right::View, Right::Read]);
    /// Also send messages and write keys.
    pub const WRITE: Self = Self::of(&[Right::View, Right::Read, Right::Publish, Right::Keys]);
    /// Also run consumers.
    pub const OPERATE: Self = Self(Self::WRITE.0 | Self::of(&[Right::Consumers]).0);
    /// Everything in NATS, but not Relay's own settings of the cluster.
    pub const MANAGE: Self = Self(!Self::of(&[Right::Configure]).0);

    /// Exactly these.
    pub const fn of(rights: &[Right]) -> Self {
        let mut bits = 0;
        let mut i = 0;
        while i < rights.len() {
            bits |= 1 << rights[i] as u8;
            i += 1;
        }
        Self(bits)
    }

    pub fn has(self, right: Right) -> bool {
        self.0 & (1 << right as u8) != 0
    }

    pub fn has_all(self, others: Self) -> bool {
        self.0 & others.0 == others.0
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    #[must_use]
    pub fn and(self, others: Self) -> Self {
        Self(self.0 | others.0)
    }

    /// Those that are in both sets.
    #[must_use]
    pub fn both(self, others: Self) -> Self {
        Self(self.0 & others.0)
    }

    #[must_use]
    pub fn without(self, right: Right) -> Self {
        Self(self.0 & !(1 << right as u8))
    }

    /// With what these bring along: nobody does anything on a cluster that they do not
    /// see, and who decides about rights has them all.
    #[must_use]
    pub fn complete(self) -> Self {
        if self.has(Right::Configure) {
            Self::ALL
        } else if self.is_empty() {
            self
        } else {
            self.and(Self::LOOK)
        }
    }

    pub fn iter(self) -> impl Iterator<Item = Right> {
        Right::ALL.into_iter().filter(move |right| self.has(*right))
    }

    /// As they are stored: their names with a space between them.
    pub fn text(self) -> String {
        self.iter().map(Right::name).collect::<Vec<_>>().join(" ")
    }

    /// What [`Rights::text`] wrote. A name that is not known gives nothing.
    pub fn from_text(text: &str) -> Self {
        let known = |name| Right::ALL.into_iter().find(|right| right.name() == name);
        text.split_whitespace().filter_map(known).collect()
    }
}

impl FromIterator<Right> for Rights {
    fn from_iter<T: IntoIterator<Item = Right>>(rights: T) -> Self {
        rights
            .into_iter()
            .fold(Self::NONE, |all, right| all.and(Self::of(&[right])))
    }
}

impl From<Vec<Right>> for Rights {
    fn from(rights: Vec<Right>) -> Self {
        rights.into_iter().collect()
    }
}

impl From<Rights> for Vec<Right> {
    fn from(rights: Rights) -> Self {
        rights.iter().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rights_come_back_as_they_were_written() {
        for bits in 0..=u8::MAX {
            let rights = Rights(bits);
            assert_eq!(Rights::from_text(&rights.text()), rights);
            let json = serde_json::to_string(&rights).unwrap();
            assert_eq!(serde_json::from_str::<Rights>(&json).unwrap(), rights);
        }
        assert_eq!(Rights::from_text("read fly view"), Rights::READ);
        assert_eq!(
            serde_json::to_string(&Rights::READ).unwrap(),
            r#"["view","read"]"#
        );
    }

    #[test]
    fn each_usual_choice_has_more_than_the_one_before() {
        let usual = [
            Rights::NONE,
            Rights::LOOK,
            Rights::READ,
            Rights::WRITE,
            Rights::OPERATE,
            Rights::MANAGE,
            Rights::ALL,
        ];
        for pair in usual.windows(2) {
            assert!(pair[1].has_all(pair[0]) && pair[1] != pair[0]);
            assert_eq!(pair[1].complete(), pair[1]);
        }
        assert!(!Rights::MANAGE.has(Right::Configure));
        assert_eq!(Rights::of(&[Right::Keys]).complete().text(), "view keys");
        assert_eq!(Rights::of(&[Right::Configure]).complete(), Rights::ALL);
        assert_eq!(Rights::NONE.complete(), Rights::NONE);
    }
}
