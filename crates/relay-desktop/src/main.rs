//! Relay on the desktop: the screens and the backend in one process. Nobody signs in.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use relay_api::{ApiError, Caller, Listen, LiveEvent};
use relay_backend::{Backend, Config};
use relay_ui::{Client, Relay, Reply, Route, Sink, Transport, root, theme};
use sagui::prelude::*;
use std::path::PathBuf;
use tokio::runtime::Handle;

/// Makes the program smaller; memory comes from the system as before.
#[global_allocator]
static ALLOCATOR: sagui::Allocator = sagui::Allocator::system();

/// Asks the backend directly.
struct Local {
    backend: Backend,
    runtime: Handle,
}

impl Transport for Local {
    fn call(&self, name: &'static str, body: String) -> Reply<String> {
        let backend = self.backend.clone();
        Box::pin(async move { backend.call(&Caller::Local, name, &body).await })
    }

    fn listen(&self, what: Listen, sink: Sink) -> Box<dyn std::any::Any> {
        let backend = self.backend.clone();
        let work = self.runtime.spawn(async move {
            match backend.listen(&Caller::Local, what).await {
                Ok(mut events) => {
                    while let Some(event) = events.next().await {
                        if !sink(event) {
                            break;
                        }
                    }
                }
                Err(error) => {
                    sink(LiveEvent::Ended { error: Some(error) });
                }
            }
        });
        Box::new(Stop(work))
    }
}

/// Ends the work when it is dropped.
struct Stop(tokio::task::JoinHandle<()>);

impl Drop for Stop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn data_dir() -> Result<PathBuf, ApiError> {
    if let Some(dir) = std::env::var_os("RELAY_DATA") {
        return Ok(dir.into());
    }
    directories::ProjectDirs::from("dev", "", "Relay")
        .map(|dirs| dirs.data_local_dir().to_owned())
        .ok_or_else(|| ApiError::Internal("There is no folder for Relay's data.".into()))
}

fn main() {
    let filter =
        tracing_subscriber::EnvFilter::try_from_env("RELAY_LOG").unwrap_or_else(|_| "warn".into());
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();

    let runtime = tokio::runtime::Runtime::new().expect("tokio starts");
    let opened = data_dir().and_then(|data_dir| {
        runtime.block_on(Backend::open(Config {
            data_dir,
            key: None,
            ldap: None,
        }))
    });
    let app = App::new()
        .title("Relay")
        .app_id("dev.levyks.relay")
        .size(1280.0, 800.0)
        .min_size(360.0, 480.0)
        .theme((theme(false), theme(true)));
    // On Windows the window takes the icon of the program file.
    #[cfg(not(windows))]
    let app = app.icon_rgba(include_bytes!("../icon/window.rgba").to_vec(), 64, 64);
    let backend = match opened {
        Ok(backend) => backend,
        // Without its data Relay cannot work, but it can say why.
        Err(error) => {
            tracing::error!(%error, "cannot open the data");
            return app
                .run(move || empty_state("Relay cannot start").description(error.to_string()));
        }
    };
    let handle = runtime.handle().clone();
    let backend_of_preferences = backend.clone();
    let relay = Relay::new(Client::new(Local {
        backend,
        runtime: handle.clone(),
    }));
    // Before the first frame, so that nothing flashes.
    let chosen =
        runtime.block_on(backend_of_preferences.call(&Caller::Local, "PreferencesGet", "{}"));
    if let Some(preferences) = chosen
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
    {
        relay.apply(preferences);
    }
    app.localization_signal(relay.locale)
        .theme_mode(relay.theme)
        .spawner(move |future| {
            handle.spawn(future);
        })
        .routes(relay.router, |path| Route::NotFound(path.into()))
        .run(move || root(relay));
}
