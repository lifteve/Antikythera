//! Opt-in terminal diagnostics. Log only server-owned labels and numeric metadata.
use axum::{
    Router,
    extract::{MatchedPath, Request},
    middleware::{self, Next},
    response::Response,
};
use std::{fmt, io::Write, time::Instant};

#[derive(Clone, Copy)]
pub struct Stage(pub &'static str);

pub fn emit(enabled: bool, event: fmt::Arguments<'_>) {
    if enabled {
        let _ = writeln!(std::io::stdout().lock(), "{event}");
    }
}

pub fn with_http(router: Router, enabled: bool, service: &'static str) -> Router {
    if enabled {
        router.layer(middleware::from_fn(move |req, next| {
            http(req, next, service)
        }))
    } else {
        router
    }
}

async fn http(req: Request, next: Next, service: &'static str) -> Response {
    let route = req.extensions().get::<MatchedPath>().cloned();
    let method = match req.method().as_str() {
        "GET" => "GET",
        "POST" => "POST",
        "HEAD" => "HEAD",
        "DELETE" => "DELETE",
        _ => "OTHER",
    };
    let started = Instant::now();
    let response = next.run(req).await;
    let stage = response.extensions().get::<Stage>().map_or("-", |s| s.0);
    emit(
        true,
        format_args!(
            "{service} http method={method} route={} status={} stage={stage} elapsed_ms={}",
            route.as_ref().map_or("<unmatched>", MatchedPath::as_str),
            response.status().as_u16(),
            started.elapsed().as_millis()
        ),
    );
    response
}
