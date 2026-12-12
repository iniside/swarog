//! Every op the CLI calls: wire name, HTTP method and gateway path (`{wildcard}` segments are
//! filled from arguments). One `Route { .. }` literal per entry.

use crate::http::Method;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Route {
    pub wire: &'static str,
    pub method: Method,
    pub path: &'static str,
}

pub const ROUTES: &[Route] = &[];

#[allow(dead_code)]
pub fn route(wire: &str) -> &'static Route {
    ROUTES.iter().find(|route| route.wire == wire).unwrap_or_else(|| panic!("tracker-cli: no route for {wire}"))
}
