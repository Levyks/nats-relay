//! Every page has an address, which works in the browser and as an argument on the
//! desktop.

use relay_api::ClusterId;
use sagui::prelude::*;

#[derive(Debug, Clone, PartialEq)]
pub enum Route {
    /// All clusters.
    Clusters,
    /// The settings of one, or a new one.
    ClusterSettings(Option<ClusterId>),
    Cluster(ClusterId, Page),
    Users,
    Groups,
    Audit,
    Settings,
    NotFound(String),
}

/// A tab of the page of a stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StreamTab {
    #[default]
    Overview,
    Consumers,
    Configuration,
}

impl StreamTab {
    /// The tab at this place, from the left.
    pub(crate) fn at(place: usize) -> Self {
        match place {
            1 => Self::Consumers,
            2 => Self::Configuration,
            _ => Self::Overview,
        }
    }
}

/// A page about one cluster.
#[derive(Debug, Clone, PartialEq)]
pub enum Page {
    Overview,
    Events,
    Live,
    Subjects(Option<String>),
    Connections,
    /// The id of the server, and the number of the connection there.
    Connection(String, u64),
    Servers,
    Server(String),
    /// The connections of the server with this name.
    ServerConnections(String),
    Streams,
    /// A stream, and the tab of its page.
    Stream(String, StreamTab),
    /// The messages of a stream, and the one that is open.
    Messages(String, Option<u64>),
    Consumers,
    /// Its stream, and its name.
    Consumer(String, String),
    Buckets,
    /// A bucket, and the key that is open.
    Bucket(String, Option<String>),
    Calls(Option<String>),
    Schemas(Option<String>),
    Profiles,
    Lab,
}

impl Page {
    /// Whether both are the same page, on which only something else is open.
    fn same_page(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Stream(a, _), Self::Stream(b, _))
            | (Self::Messages(a, _), Self::Messages(b, _))
            | (Self::Bucket(a, _), Self::Bucket(b, _)) => a == b,
            (Self::Subjects(_), Self::Subjects(_))
            | (Self::Calls(_), Self::Calls(_))
            | (Self::Schemas(_), Self::Schemas(_)) => true,
            _ => false,
        }
    }
}

impl Route {
    /// This route with `page` in it, if that is the page on show already.
    pub(crate) fn on_same_page(&self, cluster: ClusterId, page: Page) -> Option<Self> {
        match self {
            Self::Cluster(id, shown) if *id == cluster && shown.same_page(&page) => {
                Some(Self::Cluster(cluster, page))
            }
            _ => None,
        }
    }

    pub fn cluster(&self) -> Option<ClusterId> {
        match self {
            Self::Cluster(id, _) => Some(*id),
            _ => None,
        }
    }
}

impl RoutePath for Route {
    fn to_path(&self) -> String {
        let path = |segments: &[&str]| PathParts::new(segments.iter().copied()).to_string();
        let (id, page) = match self {
            Self::Clusters => return "/".into(),
            Self::ClusterSettings(None) => return path(&["clusters", "new"]),
            Self::ClusterSettings(Some(id)) => {
                return path(&["clusters", &id.0.to_string(), "settings"]);
            }
            Self::Users => return path(&["users"]),
            Self::Groups => return path(&["groups"]),
            Self::Audit => return path(&["audit"]),
            Self::Settings => return path(&["settings"]),
            Self::NotFound(path) => return path.clone(),
            Self::Cluster(id, page) => (id.0.to_string(), page),
        };
        let under = |rest: &[&str]| path(&[&["c", id.as_str()], rest].concat());
        match page {
            Page::Overview => under(&[]),
            Page::Events => under(&["events"]),
            Page::Live => under(&["live"]),
            Page::Subjects(None) => under(&["subjects"]),
            Page::Subjects(Some(subject)) => under(&["subjects", subject]),
            Page::Connections => under(&["connections"]),
            Page::Connection(server, cid) => under(&["connections", server, &cid.to_string()]),
            Page::Servers => under(&["servers"]),
            Page::Server(name) => under(&["servers", name]),
            Page::ServerConnections(name) => under(&["servers", name, "connections"]),
            Page::Streams => under(&["streams"]),
            Page::Stream(name, StreamTab::Overview) => under(&["streams", name]),
            Page::Stream(name, StreamTab::Consumers) => under(&["streams", name, "consumers"]),
            Page::Stream(name, StreamTab::Configuration) => {
                under(&["streams", name, "configuration"])
            }
            Page::Messages(name, None) => under(&["streams", name, "messages"]),
            Page::Messages(name, Some(seq)) => {
                under(&["streams", name, "messages", &seq.to_string()])
            }
            Page::Consumers => under(&["consumers"]),
            Page::Consumer(stream, name) => under(&["consumers", stream, name]),
            Page::Buckets => under(&["kv"]),
            Page::Bucket(name, None) => under(&["kv", name]),
            Page::Bucket(name, Some(key)) => under(&["kv", name, key]),
            Page::Calls(None) => under(&["calls"]),
            Page::Calls(Some(call)) => under(&["calls", call]),
            Page::Schemas(None) => under(&["schemas"]),
            Page::Schemas(Some(file)) => under(&["schemas", file]),
            Page::Profiles => under(&["profiles"]),
            Page::Lab => under(&["lab"]),
        }
    }

    fn from_path(path: &str) -> Option<Self> {
        let parts = PathParts::parse(path);
        let own = |text: &str| Some(text.to_owned());
        Some(match parts.segments()[..] {
            [] => Self::Clusters,
            ["clusters", "new"] => Self::ClusterSettings(None),
            ["clusters", id, "settings"] => {
                Self::ClusterSettings(Some(ClusterId(id.parse().ok()?)))
            }
            ["users"] => Self::Users,
            ["groups"] => Self::Groups,
            ["audit"] => Self::Audit,
            ["settings"] => Self::Settings,
            ["c", id, ref rest @ ..] => {
                let page = match *rest {
                    [] => Page::Overview,
                    ["events"] => Page::Events,
                    ["live"] => Page::Live,
                    ["subjects"] => Page::Subjects(None),
                    ["subjects", subject] => Page::Subjects(own(subject)),
                    ["connections"] => Page::Connections,
                    ["connections", server, cid] => {
                        Page::Connection(server.into(), cid.parse().ok()?)
                    }
                    ["servers"] => Page::Servers,
                    ["servers", name] => Page::Server(name.into()),
                    ["servers", name, "connections"] => Page::ServerConnections(name.into()),
                    ["streams"] => Page::Streams,
                    ["streams", name] => Page::Stream(name.into(), StreamTab::Overview),
                    ["streams", name, "consumers"] => {
                        Page::Stream(name.into(), StreamTab::Consumers)
                    }
                    ["streams", name, "configuration"] => {
                        Page::Stream(name.into(), StreamTab::Configuration)
                    }
                    ["streams", name, "messages"] => Page::Messages(name.into(), None),
                    ["streams", name, "messages", seq] => {
                        Page::Messages(name.into(), Some(seq.parse().ok()?))
                    }
                    ["consumers"] => Page::Consumers,
                    ["consumers", stream, name] => Page::Consumer(stream.into(), name.into()),
                    ["kv"] => Page::Buckets,
                    ["kv", name] => Page::Bucket(name.into(), None),
                    ["kv", name, key] => Page::Bucket(name.into(), own(key)),
                    ["calls"] => Page::Calls(None),
                    ["calls", call] => Page::Calls(own(call)),
                    ["schemas"] => Page::Schemas(None),
                    ["schemas", file] => Page::Schemas(own(file)),
                    ["profiles"] => Page::Profiles,
                    ["lab"] => Page::Lab,
                    _ => return None,
                };
                Self::Cluster(ClusterId(id.parse().ok()?), page)
            }
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_route_survives_its_address() {
        let hard = "a.b/c d>*%é".to_owned();
        let pages = [
            Page::Overview,
            Page::Events,
            Page::Live,
            Page::Subjects(None),
            Page::Subjects(Some(hard.clone())),
            Page::Connections,
            Page::Connection("NA2B".into(), 847),
            Page::Servers,
            Page::Server(hard.clone()),
            Page::ServerConnections(hard.clone()),
            Page::Streams,
            Page::Stream(hard.clone(), StreamTab::Overview),
            Page::Stream(hard.clone(), StreamTab::Consumers),
            Page::Stream(hard.clone(), StreamTab::Configuration),
            Page::Messages("S".into(), None),
            Page::Messages("S".into(), Some(12)),
            Page::Consumers,
            Page::Consumer("S".into(), hard.clone()),
            Page::Buckets,
            Page::Bucket("B".into(), None),
            Page::Bucket("B".into(), Some(hard.clone())),
            Page::Calls(None),
            Page::Calls(Some(hard.clone())),
            Page::Schemas(None),
            Page::Schemas(Some(hard)),
            Page::Profiles,
            Page::Lab,
        ];
        let id = ClusterId(7);
        let others = [
            Route::Clusters,
            Route::ClusterSettings(None),
            Route::ClusterSettings(Some(id)),
            Route::Users,
            Route::Groups,
            Route::Audit,
            Route::Settings,
        ];
        for route in pages
            .map(|page| Route::Cluster(id, page))
            .into_iter()
            .chain(others)
        {
            let path = route.to_path();
            assert_eq!(Route::from_path(&path), Some(route), "{path}");
        }
        assert_eq!(Route::from_path("/c/seven"), None);
        assert_eq!(Route::from_path("/nowhere"), None);
    }
}
