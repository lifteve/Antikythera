//! Local, single-profile UI. Never serve this from the public demo or the relay.
use super::{MAX_TEXT, Profile, Relay, Session, fresh, send_text, stream};
use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    body::Body,
    extract::{DefaultBodyLimit, Request, State},
    http::{StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{convert::Infallible, sync::Arc};
use tokio::sync::{Mutex, mpsc};

struct Chat {
    relay: Relay,
    profile: Profile,
    session: Mutex<Session>,
    host: String,
    bearer: String,
}
type Shared = Arc<Chat>;

pub(super) async fn serve(relay: Relay, profile: Profile) -> Result<()> {
    let session = relay.session(&profile).await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let host = listener.local_addr()?.to_string();
    let token = fresh();
    let state = Arc::new(Chat {
        relay,
        profile,
        session: Mutex::new(session),
        host: host.clone(),
        bearer: format!("Bearer {token}"),
    });
    roster(&state).await?;
    let app = Router::new()
        .route("/", get(async || Html(include_str!("index.html"))))
        .route(
            "/room.js",
            get(async || {
                (
                    [(header::CONTENT_TYPE, "text/javascript")],
                    include_str!("room.js"),
                )
            }),
        )
        .route(
            "/room.css",
            get(async || {
                (
                    [(header::CONTENT_TYPE, "text/css")],
                    include_str!("room.css"),
                )
            }),
        )
        .route("/members", post(members))
        .route("/send", post(send))
        .route("/listen", post(listen))
        .layer(DefaultBodyLimit::max(32768))
        .layer(middleware::from_fn_with_state(state.clone(), guard))
        .with_state(state);
    eprintln!("Private chat link grants read and send access. Keep it private. Stop with Ctrl+C.");
    println!("http://{host}/#{token}");
    axum::serve(listener, app).await?;
    Ok(())
}

async fn guard(State(s): State<Shared>, request: Request, next: Next) -> Response {
    let headers = request.headers();
    if headers.get(header::HOST).and_then(|h| h.to_str().ok()) != Some(s.host.as_str()) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if request.method() == axum::http::Method::POST {
        if headers.get(header::ORIGIN).and_then(|h| h.to_str().ok())
            != Some(format!("http://{}", s.host).as_str())
        {
            return StatusCode::FORBIDDEN.into_response();
        }
        if headers
            .get(header::AUTHORIZATION)
            .and_then(|h| h.to_str().ok())
            != Some(s.bearer.as_str())
        {
            return StatusCode::UNAUTHORIZED.into_response();
        }
    }
    let mut response = next.run(request).await;
    for (key, value) in [
        ("cache-control", "no-store"),
        ("referrer-policy", "no-referrer"),
        ("x-content-type-options", "nosniff"),
        (
            "content-security-policy",
            "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; worker-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
        ),
    ] {
        response.headers_mut().insert(key, value.parse().unwrap());
    }
    response
}

async fn roster(s: &Chat) -> Result<Value> {
    let mut session = s.session.lock().await;
    let list = match s.relay.members(&s.profile, &session).await {
        Err(err)
            if err
                .downcast_ref::<reqwest::Error>()
                .and_then(|e| e.status())
                == Some(StatusCode::UNAUTHORIZED) =>
        {
            *session = s.relay.session(&s.profile).await?;
            s.relay.members(&s.profile, &session).await?
        }
        result => result?,
    };
    let own = s.profile.id()?;
    ensure!(
        list.iter().any(|m| m.id == own),
        "profile not admitted to this room"
    );
    let members: Vec<_> = list
        .iter()
        .map(|m| json!({"id":m.id,"name":m.label}))
        .collect();
    Ok(json!({"room":s.profile.room()?,"me":own,"members":members}))
}

async fn members(State(s): State<Shared>) -> Result<Json<Value>, StatusCode> {
    roster(&s)
        .await
        .map(Json)
        .map_err(|_| StatusCode::BAD_GATEWAY)
}

#[derive(Deserialize)]
struct Message {
    text: String,
}
async fn send(
    State(s): State<Shared>,
    Json(input): Json<Message>,
) -> Result<Json<Value>, StatusCode> {
    if input.text.trim().is_empty() || input.text.len() > MAX_TEXT {
        return Err(StatusCode::BAD_REQUEST);
    }
    send_text(&s.relay, &s.profile, input.text.as_bytes())
        .await
        .map(Json)
        .map_err(|_| StatusCode::BAD_GATEWAY)
}

#[derive(Deserialize)]
struct Cursor {
    after: i64,
}
async fn listen(
    State(s): State<Shared>,
    Json(cursor): Json<Cursor>,
) -> Result<Response, StatusCode> {
    if cursor.after < 0 {
        return Err(StatusCode::BAD_REQUEST);
    }
    let room = s.profile.room().map_err(|_| StatusCode::BAD_GATEWAY)?;
    let (tx, mut rx) = mpsc::channel::<Value>(16);
    tokio::spawn(async move {
        tokio::select! {
            _ = tx.closed() => {},
            result = stream(&s.relay,&s.profile,Some(&room),cursor.after,None,Some(&tx)) => {
                if result.is_err() { let _ = tx.send(json!({"error":true})).await; }
            }
        }
    });
    let body = Body::from_stream(async_stream::stream! {
        while let Some(value) = rx.recv().await {
            yield Ok::<_,Infallible>(format!("{value}\n"));
        }
    });
    Ok(([(header::CONTENT_TYPE, "application/x-ndjson")], body).into_response())
}
