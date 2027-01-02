use std::{net::SocketAddr, time::Duration};

use charitynest_api::{
    anchoring, app, config::Config, maintenance, routes::platform, state::AppState,
};
use sqlx::postgres::PgPoolOptions;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Log level comes from RUST_LOG (e.g. RUST_LOG=debug); defaults to info.
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let config = Config::from_env()?;

    let db = PgPoolOptions::new()
        .max_connections(10)
        .acquire_timeout(Duration::from_secs(5))
        .connect(&config.database_url)
        .await?;

    // Applies any pending SQL files in backend/migrations at startup.
    sqlx::migrate!().run(&db).await?;

    // Commands: `cargo run -- <command> <args>`. With no command, start the server.
    // Matching on a slice of `&str` lets each pattern spell out the exact arguments.
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        [] => {}
        ["make-super-admin", email] => {
            match platform::make_super_admin(&db, email).await {
                Ok(name) => println!("{name} <{email}> is now the super admin."),
                Err(e) => {
                    eprintln!("error: {e}");
                    std::process::exit(1);
                }
            }
            return Ok(());
        }
        _ => {
            eprintln!(
                "usage:\n  cargo run                               start the API\n  \
                 cargo run -- make-super-admin <email>   make that account the super admin"
            );
            std::process::exit(2);
        }
    }

    // Hourly clean-up of expired sessions, reset links and rate-limit rows.
    tokio::spawn(maintenance::run_hourly(db.clone()));
    // Hourly: seal finished months and publish their fingerprints.
    if config.chain.is_none() {
        tracing::info!("no blockchain configured: months are sealed but not published");
    }
    tokio::spawn(anchoring::run_hourly(db.clone(), config.chain.clone()));

    let state = AppState::from_config(db, &config)?;
    if config.smtp_url.is_none() {
        tracing::warn!("SMTP_URL not set: emails will be written to the log, not sent");
    }

    let listener = tokio::net::TcpListener::bind(config.bind_addr).await?;
    tracing::info!(addr = %config.bind_addr, docs = "/docs", "CharityNest API listening");

    // `with_connect_info` makes each client's IP address available (rate limiting).
    let service = app(state).into_make_service_with_connect_info::<SocketAddr>();
    axum::serve(listener, service)
        .with_graceful_shutdown(shutdown_signal())
        .await?;

    Ok(())
}

/// Resolves on Ctrl+C or SIGTERM (what Docker/ECS send), so in-flight requests finish first.
async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("install Ctrl+C handler");
    };
    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("install SIGTERM handler")
            .recv()
            .await;
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    tracing::info!("shutting down");
}
