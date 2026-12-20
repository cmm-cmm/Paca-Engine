//! Run a Paca server as a Windows service, or normally everywhere else.
//!
//! ```no_run
//! use paca_core::{App, Context, Server};
//! fn main() -> paca_core::Result<()> {
//!     paca_service::run("my-site", || {
//!         let app = App::new().get("/", |_c: Context| async { "hello" });
//!         Ok(Server::from_config("paca.toml")?.mount("localhost", app))
//!     })
//! }
//! ```
//!
//! On Windows, when the Service Control Manager starts the program, the
//! server runs as service `name`: Stop and system shutdown drain
//! connections like Ctrl+C does, and the working directory becomes the
//! executable's folder before `make` runs, so `paca.toml`, `public/` and
//! `templates/` next to it are found (a service starts in System32). Started from a console, it runs as a normal program. On other
//! systems this is `Server::run`. Registering the service is a separate,
//! one-time step that needs an administrator (see doc/DEPLOY.md).
//!
//! This crate is separate because `windows-service` needs a small `unsafe`
//! entry point, and the core crate forbids `unsafe` code.

#![deny(unsafe_code)]

use paca_core::{Result, Server};

/// Builds the server with `make` and runs it: as the Windows service `name`
/// when the Service Control Manager started this process, and as a normal
/// program otherwise. `make` runs after the working directory is set, so
/// relative paths in it (such as `paca.toml`) resolve next to the executable
/// under the service.
pub fn run<F>(name: &'static str, make: F) -> Result<()>
where
    F: FnOnce() -> Result<Server> + Send + 'static,
{
    #[cfg(windows)]
    {
        windows::run(name, Box::new(make))
    }
    #[cfg(not(windows))]
    {
        let _ = name;
        make()?.run()
    }
}

#[cfg(windows)]
mod windows {
    use paca_core::{Error, Result, Server};
    use std::sync::Mutex;
    use std::time::Duration;
    use windows_service::service::{
        ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus,
        ServiceType,
    };
    use windows_service::service_control_handler::{self, ServiceControlHandlerResult};

    /// Builds the server once the working directory is set.
    pub(super) type Make = Box<dyn FnOnce() -> Result<Server> + Send>;

    /// The name and builder, handed to the service thread the system starts.
    static SLOT: Mutex<Option<(&'static str, Make)>> = Mutex::new(None);
    /// What the service thread reports back.
    static OUTCOME: Mutex<Option<Result<()>>> = Mutex::new(None);

    /// Windows: "The service process could not connect to the service
    /// controller", i.e. started from a console.
    const NOT_A_SERVICE: i32 = 1063;

    #[allow(unsafe_code)]
    mod entry {
        windows_service::define_windows_service!(ffi_service_main, service_main);

        fn service_main(_arguments: Vec<std::ffi::OsString>) {
            super::service_main();
        }

        /// Hands this thread to the Service Control Manager.
        pub(super) fn start(name: &str) -> Result<(), windows_service::Error> {
            windows_service::service_dispatcher::start(name, ffi_service_main)
        }
    }

    pub(super) fn run(name: &'static str, make: Make) -> Result<()> {
        *SLOT.lock().unwrap() = Some((name, make));
        match entry::start(name) {
            Ok(()) => OUTCOME.lock().unwrap().take().unwrap_or(Ok(())),
            Err(windows_service::Error::Winapi(e)) if e.raw_os_error() == Some(NOT_A_SERVICE) => {
                let (_, make) = SLOT.lock().unwrap().take().expect("set above");
                make()?.run()
            }
            Err(e) => Err(Error::internal("cannot start the Windows service").with_source(e)),
        }
    }

    fn status(state: ServiceState, accept: ServiceControlAccept, code: u32) -> ServiceStatus {
        ServiceStatus {
            service_type: ServiceType::OWN_PROCESS,
            current_state: state,
            controls_accepted: accept,
            exit_code: ServiceExitCode::Win32(code),
            checkpoint: 0,
            wait_hint: Duration::from_secs(40),
            process_id: None,
        }
    }

    fn service_main() {
        let Some((name, make)) = SLOT.lock().unwrap().take() else {
            return;
        };
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let stop_tx = Mutex::new(Some(stop_tx));
        let handler = move |control| match control {
            ServiceControl::Stop | ServiceControl::Shutdown | ServiceControl::Preshutdown => {
                if let Some(tx) = stop_tx.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                ServiceControlHandlerResult::NoError
            }
            ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
            _ => ServiceControlHandlerResult::NotImplemented,
        };
        let status_handle = match service_control_handler::register(name, handler) {
            Ok(handle) => handle,
            Err(e) => {
                *OUTCOME.lock().unwrap() = Some(Err(Error::internal(
                    "cannot register the service handler",
                )
                .with_source(e)));
                return;
            }
        };
        if let Some(dir) = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|d| d.to_path_buf()))
        {
            let _ = std::env::set_current_dir(dir);
        }
        let result = make().and_then(|server| {
            let _ = status_handle.set_service_status(status(
                ServiceState::Running,
                ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN,
                0,
            ));
            server.run_until(async {
                let _ = stop_rx.await;
            })
        });
        let code = if result.is_ok() { 0 } else { 1 };
        let _ = status_handle.set_service_status(status(
            ServiceState::Stopped,
            ServiceControlAccept::empty(),
            code,
        ));
        *OUTCOME.lock().unwrap() = Some(result);
    }
}
