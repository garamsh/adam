//! Which checkers stand before which devices, and which of them are there.

use std::collections::{BTreeMap, BTreeSet};

/// What the spec says of one route.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Route {
    /// The checkers of every device of the connection.
    pub all: BTreeSet<String>,
    /// Those of single devices beside them, by the device's name.
    pub devices: BTreeMap<String, BTreeSet<String>>,
}

/// The checkers of a body.
#[derive(Debug, Default)]
pub struct Checkers {
    /// By the name of the connection.
    routes: BTreeMap<String, Route>,
    /// Those that were welcomed and have not ended.
    there: BTreeSet<String>,
}

impl Checkers {
    /// Takes the routes of a spec. Says whether they are others than before.
    pub fn set_routes(&mut self, routes: BTreeMap<String, Route>) -> bool {
        let changed = self.routes != routes;
        self.routes = routes;
        changed
    }

    /// A checker was welcomed, or has ended.
    pub fn set_there(&mut self, checker: &str, there: bool) {
        if there {
            self.there.insert(checker.to_owned());
        } else {
            self.there.remove(checker);
        }
    }

    /// The checkers of a device, each once.
    pub fn of(&self, connection: &str, device: &str) -> BTreeSet<&str> {
        let Some(route) = self.routes.get(connection) else {
            return BTreeSet::new();
        };
        let own = route.devices.get(device).into_iter().flatten();
        route.all.iter().chain(own).map(String::as_str).collect()
    }

    /// Whether every checker of a device is there.
    pub fn are_there(&self, connection: &str, device: &str) -> bool {
        self.of(connection, device)
            .iter()
            .all(|checker| self.there.contains(*checker))
    }

    /// The connections with a device that this checker stands before.
    pub fn before(&self, checker: &str) -> BTreeSet<&str> {
        let routes = self.routes.iter().filter(|(_, route)| {
            route.all.contains(checker)
                || route
                    .devices
                    .values()
                    .any(|checkers| checkers.contains(checker))
        });
        routes.map(|(connection, _)| connection.as_str()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    fn checkers() -> Checkers {
        let route = Route {
            all: names(&["rules"]),
            devices: [("pc.command".to_owned(), names(&["rules", "strict"]))].into(),
        };
        let mut checkers = Checkers::default();
        assert!(checkers.set_routes([("pc".to_owned(), route)].into()));
        checkers
    }

    #[test]
    fn a_device_has_the_checkers_of_its_route_and_its_own() {
        let checkers = checkers();
        assert_eq!(checkers.of("pc", "pc.files"), ["rules"].into());
        assert_eq!(checkers.of("pc", "pc.command"), ["rules", "strict"].into());
        assert!(checkers.of("phone", "phone.screen").is_empty());
        assert_eq!(checkers.before("strict"), ["pc"].into());
    }

    #[test]
    fn a_device_waits_for_each_of_its_checkers() {
        let mut checkers = checkers();
        assert!(checkers.are_there("phone", "phone.screen"));
        assert!(!checkers.are_there("pc", "pc.files"));
        checkers.set_there("rules", true);
        assert!(checkers.are_there("pc", "pc.files"));
        assert!(!checkers.are_there("pc", "pc.command"));
        checkers.set_there("strict", true);
        assert!(checkers.are_there("pc", "pc.command"));
        checkers.set_there("rules", false);
        assert!(!checkers.are_there("pc", "pc.command"));
    }
}
