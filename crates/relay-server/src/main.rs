//! `relay-server`: the web console. Settings come from the environment, and all but
//! the secrets also as flags.

use relay_backend::{Backend, Config};
use relay_server::{Ldap, Options, Server};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

const USAGE: &str =
    "relay-server [--listen ADDRESS] [--data FOLDER] [--public-url URL] [--insecure-cookies]
relay-server health      asks the server of RELAY_LISTEN whether it runs, for a container

RELAY_LISTEN             where to listen, 127.0.0.1:8480 if not set
RELAY_DATA               the folder of the database, relay-data if not set
RELAY_PUBLIC_URL         the address people type, behind a proxy
RELAY_TRUSTED_PROXIES    addresses and networks of proxies, whose X-Forwarded-For is believed
RELAY_INSECURE_COOKIES   1 to sign in over plain HTTP
RELAY_SECRET_KEY         64 hex digits that encrypt the secrets; else a key file in the data folder
RELAY_ADMIN_PASSWORD     the password of the user admin at the very first start
RELAY_LOG                what to log, info if not set

The password of users who sign in with LDAP, see the documentation:
RELAY_LDAP_URL           ldaps://ldap.example.com, or ldap://
RELAY_LDAP_USER          what users are called there, such as uid={name},ou=people,dc=example,dc=com
RELAY_LDAP_STARTTLS      1 to encrypt a connection of ldap://
RELAY_LDAP_CA_FILE       certificates in PEM form to trust besides those of the system";

struct Settings {
    listen: String,
    data: PathBuf,
    options: Options,
    ldap: Option<Ldap>,
}

fn variable(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

fn settings() -> Result<Option<Settings>, String> {
    let trusted = variable("RELAY_TRUSTED_PROXIES").unwrap_or_default();
    let trusted_proxies = relay_server::networks(&trusted)
        .map_err(|error| format!("RELAY_TRUSTED_PROXIES: {error}"))?;
    let mut out = Settings {
        listen: variable("RELAY_LISTEN").unwrap_or_else(|| "127.0.0.1:8480".into()),
        data: variable("RELAY_DATA")
            .unwrap_or_else(|| "relay-data".into())
            .into(),
        options: Options {
            public_url: variable("RELAY_PUBLIC_URL"),
            insecure_cookies: variable("RELAY_INSECURE_COOKIES").as_deref() == Some("1"),
            live_check: None,
            trusted_proxies,
        },
        ldap: Ldap::from_variables(variable)?,
    };
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        let mut value = || arguments.next().ok_or(format!("{argument} needs a value"));
        match argument.as_str() {
            "--listen" => out.listen = value()?,
            "--data" => out.data = value()?.into(),
            "--public-url" => out.options.public_url = Some(value()?),
            "--insecure-cookies" => out.options.insecure_cookies = true,
            "--help" | "-h" => return Ok(None),
            _ => return Err(format!("unknown argument {argument}\n\n{USAGE}")),
        }
    }
    Ok(Some(out))
}

/// The key of `RELAY_SECRET_KEY`. An error never repeats what was given.
fn key() -> Result<Option<[u8; 32]>, String> {
    let Some(text) = variable("RELAY_SECRET_KEY") else {
        return Ok(None);
    };
    let text = text.trim();
    let wrong = || "RELAY_SECRET_KEY must be 64 hex digits".to_owned();
    if text.len() != 64 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(wrong());
    }
    let mut key = [0; 32];
    for (i, byte) in key.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[2 * i..2 * i + 2], 16).map_err(|_| wrong())?;
    }
    Ok(Some(key))
}

/// Whether the server of these settings answers, for the health check of a container
/// without a shell.
fn healthy() -> Result<(), String> {
    use std::io::{Read as _, Write as _};
    let listen = variable("RELAY_LISTEN").unwrap_or_else(|| "127.0.0.1:8480".into());
    let port = listen.rsplit(':').next().unwrap_or_default();
    // A server that listens everywhere is asked on this computer.
    let everywhere = listen.starts_with("0.0.0.0:") || listen.starts_with("[::]:");
    let address = if everywhere {
        format!("127.0.0.1:{port}")
    } else {
        listen.clone()
    };
    let asked = || -> std::io::Result<String> {
        let wait = Some(Duration::from_secs(3));
        let mut stream = std::net::TcpStream::connect(&address)?;
        stream.set_read_timeout(wait)?;
        stream.set_write_timeout(wait)?;
        write!(
            stream,
            "GET /healthz HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n"
        )?;
        let mut said = String::new();
        stream.take(4096).read_to_string(&mut said)?;
        Ok(said)
    };
    match asked() {
        Ok(said) if said.starts_with("HTTP/1.1 200 ") => Ok(()),
        Ok(_) => Err(format!("{address} answered, but not that it is well")),
        Err(error) => Err(format!("{address}: {error}")),
    }
}

/// Ctrl+C, or the signal that stops a service or a container.
async fn stopped() {
    let interrupted = tokio::signal::ctrl_c();
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut terminate = signal(SignalKind::terminate()).expect("signals can be heard");
        tokio::select! {
            _ = interrupted => {}
            _ = terminate.recv() => {}
        }
    }
    #[cfg(not(unix))]
    let _ = interrupted.await;
}

async fn run(settings: Settings) -> Result<(), String> {
    if let Some(ldap) = settings.ldap.clone() {
        tokio::spawn(async move { ldap.try_out().await });
    }
    let backend = Backend::open(Config {
        data_dir: settings.data,
        key: key()?,
        ldap: settings.ldap.map(|ldap| Box::new(ldap) as _),
    })
    .await
    .map_err(|error| error.to_string())?;
    let made = backend
        .ensure_admin(variable("RELAY_ADMIN_PASSWORD"))
        .await
        .map_err(|error| format!("the first user: {error}"))?;
    if let Some(password) = made {
        // Beside the log, so that no filter of it can swallow the only copy.
        eprintln!(
            "Made the user \"admin\" with the password {password} (shown only now; change it after signing in)."
        );
    }
    if settings.options.insecure_cookies {
        tracing::warn!("cookies also go over plain HTTP");
    }
    let server = Server::new(backend, settings.options)?;
    let listener = tokio::net::TcpListener::bind(&settings.listen)
        .await
        .map_err(|error| format!("cannot listen on {}: {error}", settings.listen))?;
    let address = listener.local_addr().map_err(|error| error.to_string())?;
    tracing::info!("listening on http://{address}");
    let (stopping, stop) = tokio::sync::oneshot::channel();
    let closing = server.clone();
    let service = server
        .router()
        .into_make_service_with_connect_info::<SocketAddr>();
    let serve = axum::serve(listener, service).with_graceful_shutdown(async move {
        stopped().await;
        tracing::info!("stopping");
        closing.stop();
        let _ = stopping.send(());
    });
    // Requests under way get a while to finish, not for ever.
    let patience = async {
        let _ = stop.await;
        tokio::time::sleep(Duration::from_secs(10)).await;
    };
    tokio::select! {
        served = serve => served.map_err(|error| error.to_string()),
        () = patience => Ok(()),
    }
}

fn main() -> ExitCode {
    if std::env::args().nth(1).as_deref() == Some("health") {
        return match healthy() {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{error}");
                ExitCode::FAILURE
            }
        };
    }
    let filter =
        tracing_subscriber::EnvFilter::try_from_env("RELAY_LOG").unwrap_or_else(|_| "info".into());
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();
    let settings = match settings() {
        Ok(Some(settings)) => settings,
        Ok(None) => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    let outcome = tokio::runtime::Runtime::new()
        .map_err(|error| error.to_string())
        .and_then(|runtime| runtime.block_on(run(settings)));
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error}");
            ExitCode::FAILURE
        }
    }
}
