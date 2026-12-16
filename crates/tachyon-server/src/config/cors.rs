use http::{HeaderName, HeaderValue, Method};
use laravel::config::cors::{Allowed, Cors};
use laravel::config::{self, Env};
use laravel::time::ToSpan;

#[config::section]
fn cors(env: &Env) -> Cors {
    let origins = parse_allowed_origins(env);

    Cors {
        paths: vec!["api/v1/*".to_owned()],
        methods: Allowed::Only(vec![
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
        ]),
        origins: Allowed::Only(origins),
        origin_patterns: Vec::new(),
        headers: Allowed::Only(vec![
            HeaderName::from_static("accept"),
            HeaderName::from_static("authorization"),
            HeaderName::from_static("content-type"),
            HeaderName::from_static("x-csrf-token"),
            HeaderName::from_static("x-inertia"),
            HeaderName::from_static("x-inertia-version"),
            HeaderName::from_static("x-requested-with"),
        ]),
        exposed_headers: Vec::new(),
        max_age: Some(0.seconds().into()),
        credentials: false,
    }
}

fn parse_allowed_origins(env: &Env) -> Vec<HeaderValue> {
    let raw: Option<String> = env.get("TACHYON_CORS_ALLOWED_ORIGINS");
    let source = raw
        .filter(|value| !value.trim().is_empty())
        .or_else(|| env.get::<String>("APP_URL"));

    source
        .into_iter()
        .flat_map(|list| {
            list.split(',')
                .map(|entry| entry.trim().trim_end_matches('/').to_owned())
                .collect::<Vec<_>>()
        })
        .filter(|entry| !entry.is_empty() && entry != "*")
        .filter_map(|entry| HeaderValue::from_str(&entry).ok())
        .collect()
}
