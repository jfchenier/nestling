use std::{env, path::PathBuf};

use nestling::{app, connect, AppState, Config, NaraConfig};
use tracing_subscriber::EnvFilter;

fn env_bool(key: &str, default: bool) -> bool {
    match env::var(key) {
        Ok(v) => matches!(v.to_lowercase().as_str(), "1" | "true" | "yes" | "on"),
        Err(_) => default,
    }
}

/// Ctrl-C, or SIGTERM from `docker stop`.
async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let term = async {
        if let Ok(mut s) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            s.recv().await;
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! { _ = ctrl_c => {}, _ = term => {} }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("nestling=info,tower_http=info")))
        .init();

    let database_url = env::var("NESTLING_DATABASE_URL").unwrap_or_else(|_| "sqlite://nestling.db".into());
    let bind = env::var("NESTLING_BIND").unwrap_or_else(|_| "0.0.0.0:8080".into());
    let web_dir = env::var("NESTLING_WEB_DIR").ok().map(PathBuf::from).filter(|p| p.join("index.html").exists());
    let config = Config {
        open_registration: env_bool("NESTLING_OPEN_REGISTRATION", false),
        nara: NaraConfig::default(),
    };

    let db = connect(&database_url, 8).await?;

    // Recovery from the command line (e.g. `docker exec <container> nestling make-admin me@example.com`).
    let args: Vec<String> = env::args().skip(1).collect();
    if !args.is_empty() {
        return admin_command(&db, &args).await;
    }

    let mut state = AppState::new(db, config);
    if let Some(push) = nestling::push::PushConfig::from_env()? {
        tracing::info!("notifications to phones are on (Firebase project {})", push.account.project_id);
        state = state.with_push(nestling::push::Push::new(push));
    }
    if let Some(sso) = nestling::sso::SsoConfig::from_env() {
        for p in &sso.providers {
            tracing::info!("single sign-on with {} (id {}, issuer {})", p.name, p.id, p.issuer);
        }
        if !sso.password_login {
            tracing::info!("signing in with a password is off");
        }
        state = state.with_sso(sso);
    }
    let ice = nestling::monitor::ice_servers_from_env()?;
    if !ice.is_empty() {
        tracing::info!("baby monitor: {} STUN/TURN server(s)", ice.len());
    }
    let turn = match nestling::turn::TurnConfig::from_env()? {
        // On by default: a relay that can't start (no network yet?) mustn't keep the server down,
        // unless it was set up on purpose.
        Some(cfg) => match nestling::turn::Turn::start(cfg.clone()).await {
            Ok(turn) => Some(turn),
            Err(e) if cfg.port.is_none() => {
                tracing::warn!("baby monitor relay is off: {e:#}");
                None
            }
            Err(e) => return Err(e),
        },
        None => None,
    };
    state = state.with_monitor(ice, turn);
    let listener = tokio::net::TcpListener::bind(&bind).await?;
    tracing::info!("Nestling listening on http://{bind} (database: {database_url})");
    let server = axum::serve(listener, app(state, web_dir).into_make_service_with_connect_info::<std::net::SocketAddr>())
        .with_graceful_shutdown(shutdown_signal());
    // Graceful shutdown waits for every open connection to finish, and the apps' SSE live-update
    // streams never do, so `docker stop` used to hit its timeout and kill the server. Give
    // in-flight requests a few seconds after the stop signal, then exit anyway.
    tokio::select! {
        result = server => result?,
        _ = async {
            shutdown_signal().await;
            tokio::time::sleep(SHUTDOWN_GRACE).await;
        } => tracing::info!("live connections still open {}s after the stop signal; exiting", SHUTDOWN_GRACE.as_secs()),
    }
    Ok(())
}

const SHUTDOWN_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

async fn admin_command(db: &sqlx::SqlitePool, args: &[String]) -> anyhow::Result<()> {
    let (query, value, done) = match args {
        [cmd, email] if cmd == "make-admin" => ("UPDATE users SET is_admin = 1 WHERE email = ? AND kind = 'person'", None, "is now an admin"),
        [cmd, email, password] if cmd == "set-password" => {
            if password.chars().count() < 8 {
                anyhow::bail!("password must be at least 8 characters");
            }
            ("UPDATE users SET password_hash = ? WHERE email = ? AND kind = 'person'", Some(nestling::auth::hash_password(password)?), "has a new password")
        }
        _ => anyhow::bail!("usage: nestling [make-admin <email> | set-password <email> <password>]"),
    };
    let email = args[1].trim().to_lowercase();
    let mut q = sqlx::query(query);
    if let Some(v) = &value {
        q = q.bind(v);
    }
    if q.bind(&email).execute(db).await?.rows_affected() == 0 {
        anyhow::bail!("no account with email {email}");
    }
    println!("{email} {done}");
    Ok(())
}
