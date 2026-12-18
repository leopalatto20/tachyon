use laravel::prelude::*;

use crate::http::handlers::shell;

pub fn routes(route: &mut Router) {
    route.get("/", shell::live);
    route.get("/runs", shell::runs);
    route.get("/repos", shell::repos);
    route.get("/host", shell::host);
}
