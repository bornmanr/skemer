use std::sync::{Arc, Mutex};

use anyhow::Result;
use serde::de::DeserializeOwned;
use skemer_core::models::{
    ApplyOutcome, ApplyRequest, PackageOutcome, PackageQuery, PackageRequest, UpdateSource,
};
use skemer_core::{packages, CancelHandle};
use tokio::sync::{mpsc, Semaphore};
use zbus::message::Header;
use zbus::object_server::SignalEmitter;
use zbus::{connection, fdo, interface, Connection};

use crate::{polkit, system};

const MAX_REQUEST_BYTES: usize = 64 * 1024;
const MAX_READ_OPERATIONS: usize = 4;
const MAX_PACKAGE_NAME_LEN: usize = 128;
const MAX_SEARCH_QUERY_LEN: usize = 256;
const MAX_REPO_FILTER_LEN: usize = 64;

pub struct SkemerService {
    /// One libalpm transaction at a time. The lock covers check, hold
    /// validation, and apply so callers cannot race on the pacman database.
    transaction_lock: Arc<tokio::sync::Mutex<()>>,
    /// Bounds concurrent read-only database work so an unprivileged local user
    /// cannot exhaust memory or CPU with parallel searches.
    read_slots: Arc<Semaphore>,
    /// The running apply, if any.
    running: Arc<Mutex<Option<RunningJob>>>,
}

struct RunningJob {
    cancel: CancelHandle,
    uid: u32,
}

impl Default for SkemerService {
    fn default() -> Self {
        Self {
            transaction_lock: Arc::new(tokio::sync::Mutex::new(())),
            read_slots: Arc::new(Semaphore::new(MAX_READ_OPERATIONS)),
            running: Arc::new(Mutex::new(None)),
        }
    }
}

/// Clear the running job when the apply method returns, including on an early
/// validation error.
struct RunningGuard {
    running: Arc<Mutex<Option<RunningJob>>>,
}

impl Drop for RunningGuard {
    fn drop(&mut self) {
        if let Ok(mut running) = self.running.lock() {
            *running = None;
        }
    }
}

#[interface(name = "org.veldmuislinux.skemer")]
impl SkemerService {
    /// Read-only plan. Allowed for local users and must never apply anything.
    /// Refreshing the sync databases is a separate polkit action: active local
    /// sessions are allowed without a prompt; other callers fall back to the
    /// cached databases.
    async fn check(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> Result<String, fdo::Error> {
        let sender = header
            .sender()
            .map(ToString::to_string)
            .ok_or_else(|| fdo::Error::Failed("missing D-Bus sender".to_string()))?;
        let uid = connection_uid(connection, &sender).await.map_err(failed)?;
        let allow_refresh =
            polkit::check(connection, &sender, polkit::REFRESH_DATABASES_ACTION, false)
                .await
                .unwrap_or(false);
        tracing::info!(
            target: "audit",
            action = "check",
            uid,
            refresh_authorized = allow_refresh,
            "read-only plan requested"
        );
        let _guard = self.transaction_lock.lock().await;
        let plan = tokio::task::spawn_blocking(move || system::check_with_refresh(allow_refresh))
            .await
            .map_err(failed)?
            .map_err(failed)?;
        serde_json::to_string(&plan).map_err(failed)
    }

    /// Validate a proposed hold set with libalpm. This is read-only; the UI
    /// calls it before offering "hold and retry".
    async fn prepare(&self, request: String) -> Result<String, fdo::Error> {
        let request: ApplyRequest = parse_request(&request)?;
        packages::validate_holds(&request.holds).map_err(fdo::Error::InvalidArgs)?;
        let _guard = self.transaction_lock.lock().await;
        let decision = tokio::task::spawn_blocking(move || system::prepare(&request.holds))
            .await
            .map_err(failed)?
            .map_err(failed)?;
        serde_json::to_string(&decision).map_err(failed)
    }

    /// Apply the selected sources. Requires polkit authorization. Progress and
    /// log lines are emitted as signals while the method runs; the outcome is
    /// the method reply.
    async fn apply(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        request: String,
    ) -> Result<String, fdo::Error> {
        let request: ApplyRequest = parse_request(&request)?;
        packages::validate_holds(&request.holds).map_err(fdo::Error::InvalidArgs)?;
        let sender = header
            .sender()
            .map(ToString::to_string)
            .ok_or_else(|| fdo::Error::Failed("missing D-Bus sender".to_string()))?;

        let uid = connection_uid(connection, &sender).await.map_err(failed)?;
        polkit::authorize(connection, &sender, polkit::APPLY_ACTION)
            .await
            .map_err(failed)?;
        tracing::info!(
            target: "audit",
            action = "apply",
            uid,
            sources = ?request.sources,
            holds = ?request.holds,
            result = "authorized",
            "privileged action authorized"
        );

        // Register the cancel handle before waiting for the transaction lock so
        // a second apply is rejected immediately.
        let cancel = CancelHandle::default();
        {
            let mut running = self
                .running
                .lock()
                .map_err(|_| fdo::Error::Failed("the update lock is poisoned".to_string()))?;
            if running.is_some() {
                return Err(fdo::Error::Failed(
                    "an update is already running".to_string(),
                ));
            }
            *running = Some(RunningJob {
                cancel: cancel.clone(),
                uid,
            });
        }
        let _running_guard = RunningGuard {
            running: self.running.clone(),
        };

        let _guard = self.transaction_lock.lock().await;

        let wants_system = request.sources.contains(&UpdateSource::System);
        let mut reboot_suggested = false;

        if wants_system {
            // Holds are validated before pacman starts. A rejected hold is a
            // hard error; the UI asks for confirmation and calls Prepare first.
            let holds = request.holds.clone();
            let decision = tokio::task::spawn_blocking(move || system::prepare(&holds))
                .await
                .map_err(failed)?
                .map_err(failed)?;
            if !decision.safe {
                return Err(fdo::Error::Failed(decision.reason));
            }

            reboot_suggested = tokio::task::spawn_blocking(system::check)
                .await
                .map_err(failed)?
                .map(|plan| plan.reboot_suggested)
                .unwrap_or(false);
        }

        let (events_tx, mut events_rx) = mpsc::channel::<system::ApplyEvent>(256);
        let emitter = emitter.to_owned();
        let forwarder = tokio::spawn(async move {
            while let Some(event) = events_rx.recv().await {
                match event {
                    system::ApplyEvent::Progress { percent, message } => {
                        let _ = SkemerService::progress(emitter.clone(), percent, message).await;
                    }
                    system::ApplyEvent::Log(line) => {
                        let _ = SkemerService::log_line(emitter.clone(), line).await;
                    }
                }
            }
        });

        let result = system::apply_streaming(
            &request,
            reboot_suggested,
            system::PACMAN_BIN,
            system::FLATPAK_BIN,
            events_tx,
            cancel,
        )
        .await;

        // Flush the log/progress signals before returning the outcome.
        let _ = forwarder.await;

        let outcome = match result {
            Ok(outcome) => outcome,
            Err(error) => ApplyOutcome {
                success: false,
                cancelled: false,
                held_packages: request.holds.clone(),
                reboot_suggested,
                log_tail: String::new(),
                error: Some(error.to_string()),
                candidates: Vec::new(),
                helper_updated: None,
            },
        };
        if outcome.helper_updated.is_some() {
            schedule_helper_exit();
        }

        tracing::info!(
            target: "audit",
            action = "apply",
            uid,
            success = outcome.success,
            cancelled = outcome.cancelled,
            error = ?outcome.error,
            "privileged action finished"
        );
        serde_json::to_string(&outcome).map_err(failed)
    }

    /// Search the enabled official repositories. Read-only.
    async fn search_packages(&self, request: String) -> Result<String, fdo::Error> {
        let request: PackageQuery = parse_request(&request)?;
        validate_query(&request)?;
        let _permit = self.read_slots.acquire().await.map_err(failed)?;
        let hits = tokio::task::spawn_blocking(move || system::search(&request))
            .await
            .map_err(failed)?
            .map_err(failed)?;
        serde_json::to_string(&hits).map_err(failed)
    }

    /// Full metadata for one package. Read-only.
    async fn package_info(&self, name: String) -> Result<String, fdo::Error> {
        if name.len() > MAX_PACKAGE_NAME_LEN || !packages::is_valid_name(&name) {
            return Err(fdo::Error::InvalidArgs(
                "not a valid package name".to_string(),
            ));
        }
        let _permit = self.read_slots.acquire().await.map_err(failed)?;
        let details = tokio::task::spawn_blocking(move || system::details(&name))
            .await
            .map_err(failed)?
            .map_err(failed)?;
        serde_json::to_string(&details).map_err(failed)
    }

    /// Resolve an install or removal without changing anything. Read-only, but
    /// serialized with updates so it cannot race a transaction.
    async fn preview_packages(&self, request: String) -> Result<String, fdo::Error> {
        let request: PackageRequest = parse_request(&request)?;
        packages::validate_names(&request.names).map_err(fdo::Error::InvalidArgs)?;
        let _guard = self.transaction_lock.lock().await;
        let preview = tokio::task::spawn_blocking(move || system::preview(&request))
            .await
            .map_err(failed)?
            .map_err(failed)?;
        serde_json::to_string(&preview).map_err(failed)
    }

    /// Install or remove packages. Requires polkit authorization and shares the
    /// single transaction lock with updates. Progress and log lines are emitted
    /// as the same signals used by Apply.
    async fn apply_packages(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        request: String,
    ) -> Result<String, fdo::Error> {
        let request: PackageRequest = parse_request(&request)?;
        packages::validate_names(&request.names).map_err(fdo::Error::InvalidArgs)?;
        let sender = header
            .sender()
            .map(ToString::to_string)
            .ok_or_else(|| fdo::Error::Failed("missing D-Bus sender".to_string()))?;

        let uid = connection_uid(connection, &sender).await.map_err(failed)?;
        polkit::authorize(connection, &sender, polkit::MANAGE_PACKAGES_ACTION)
            .await
            .map_err(failed)?;
        tracing::info!(
            target: "audit",
            action = "apply_packages",
            uid,
            package_action = ?request.action,
            names = ?request.names,
            result = "authorized",
            "privileged action authorized"
        );

        let cancel = CancelHandle::default();
        {
            let mut running = self
                .running
                .lock()
                .map_err(|_| fdo::Error::Failed("the update lock is poisoned".to_string()))?;
            if running.is_some() {
                return Err(fdo::Error::Failed(
                    "an update is already running".to_string(),
                ));
            }
            *running = Some(RunningJob {
                cancel: cancel.clone(),
                uid,
            });
        }
        let _running_guard = RunningGuard {
            running: self.running.clone(),
        };

        let _guard = self.transaction_lock.lock().await;

        let (events_tx, mut events_rx) = mpsc::channel::<system::ApplyEvent>(256);
        let emitter = emitter.to_owned();
        let forwarder = tokio::spawn(async move {
            while let Some(event) = events_rx.recv().await {
                match event {
                    system::ApplyEvent::Progress { percent, message } => {
                        let _ = SkemerService::progress(emitter.clone(), percent, message).await;
                    }
                    system::ApplyEvent::Log(line) => {
                        let _ = SkemerService::log_line(emitter.clone(), line).await;
                    }
                }
            }
        });

        let result = system::apply_packages(&request, events_tx, cancel).await;
        let _ = forwarder.await;

        let outcome = match result {
            Ok(outcome) => outcome,
            Err(error) => PackageOutcome {
                success: false,
                cancelled: false,
                action: request.action,
                names: request.names.clone(),
                reboot_suggested: false,
                log_tail: String::new(),
                error: Some(error.to_string()),
                helper_updated: None,
            },
        };
        if outcome.helper_updated.is_some() {
            schedule_helper_exit();
        }

        tracing::info!(
            target: "audit",
            action = "apply_packages",
            uid,
            package_action = ?outcome.action,
            success = outcome.success,
            cancelled = outcome.cancelled,
            error = ?outcome.error,
            "privileged action finished"
        );
        serde_json::to_string(&outcome).map_err(failed)
    }

    /// Effective repository and pacman option state. Read-only.
    async fn repository_status(&self) -> Result<String, fdo::Error> {
        let _permit = self.read_slots.acquire().await.map_err(failed)?;
        let status = tokio::task::spawn_blocking(system::repository_status)
            .await
            .map_err(failed)?
            .map_err(failed)?;
        serde_json::to_string(&status).map_err(failed)
    }

    /// Enable or disable multilib. Requires polkit authorization.
    async fn set_repository(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
        name: String,
        enabled: bool,
    ) -> Result<String, fdo::Error> {
        let sender = header
            .sender()
            .map(ToString::to_string)
            .ok_or_else(|| fdo::Error::Failed("missing D-Bus sender".to_string()))?;
        let uid = connection_uid(connection, &sender).await.map_err(failed)?;
        polkit::authorize(connection, &sender, polkit::MANAGE_REPOSITORIES_ACTION)
            .await
            .map_err(failed)?;
        tracing::info!(
            target: "audit",
            action = "set_repository",
            uid,
            repository = %name,
            enabled,
            result = "authorized",
            "privileged action authorized"
        );

        let _guard = self.transaction_lock.lock().await;
        let result = tokio::task::spawn_blocking(move || system::set_repository(&name, enabled))
            .await
            .map_err(failed)?
            .map_err(failed);
        tracing::info!(
            target: "audit",
            action = "set_repository",
            uid,
            success = result.is_ok(),
            error = ?result.as_ref().err().map(ToString::to_string),
            "privileged action finished"
        );
        let status = result?;
        serde_json::to_string(&status).map_err(failed)
    }

    /// Set an allowlisted pacman option. Requires polkit authorization.
    async fn set_pacman_option(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
        name: String,
        value: String,
    ) -> Result<String, fdo::Error> {
        let sender = header
            .sender()
            .map(ToString::to_string)
            .ok_or_else(|| fdo::Error::Failed("missing D-Bus sender".to_string()))?;
        let uid = connection_uid(connection, &sender).await.map_err(failed)?;
        polkit::authorize(connection, &sender, polkit::MANAGE_REPOSITORIES_ACTION)
            .await
            .map_err(failed)?;

        let option = name.to_ascii_lowercase();
        if option != "paralleldownloads" && option != "parallel-downloads" {
            return Err(fdo::Error::InvalidArgs(format!(
                "the option {name} cannot be changed from Skemer"
            )));
        }
        let value: u32 = value.parse().map_err(|_| {
            fdo::Error::InvalidArgs("ParallelDownloads must be a number".to_string())
        })?;

        tracing::info!(
            target: "audit",
            action = "set_pacman_option",
            uid,
            option = %option,
            value,
            result = "authorized",
            "privileged action authorized"
        );

        let _guard = self.transaction_lock.lock().await;
        let result = tokio::task::spawn_blocking(move || system::set_parallel_downloads(value))
            .await
            .map_err(failed)?
            .map_err(failed);
        tracing::info!(
            target: "audit",
            action = "set_pacman_option",
            uid,
            success = result.is_ok(),
            error = ?result.as_ref().err().map(ToString::to_string),
            "privileged action finished"
        );
        let status = result?;
        serde_json::to_string(&status).map_err(failed)
    }

    /// Cancel the running transaction. Only the user that started the update
    /// may cancel it. SIGINT lets pacman release its lock and transaction
    /// before exiting.
    async fn cancel(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> Result<(), fdo::Error> {
        let sender = header
            .sender()
            .map(ToString::to_string)
            .ok_or_else(|| fdo::Error::Failed("missing D-Bus sender".to_string()))?;
        let uid = connection_uid(connection, &sender).await.map_err(failed)?;

        let handle = {
            let running = self
                .running
                .lock()
                .map_err(|_| fdo::Error::Failed("the update lock is poisoned".to_string()))?;
            match running.as_ref() {
                Some(job) if job.uid == uid => Some(job.cancel.clone()),
                Some(_) => {
                    return Err(fdo::Error::AccessDenied(
                        "only the user that started the update can cancel it".to_string(),
                    ));
                }
                None => None,
            }
        };

        if let Some(handle) = handle {
            handle.cancel();
        }
        Ok(())
    }

    /// Refresh the Arch mirrorlist. This lands with the mirror phase.
    async fn refresh_mirrors(&self) -> Result<(), fdo::Error> {
        Err(fdo::Error::NotSupported(
            "mirror refresh is not implemented yet".to_string(),
        ))
    }

    /// One package progressed in the running transaction.
    #[zbus(signal)]
    async fn progress(
        emitter: SignalEmitter<'_>,
        percent: u32,
        message: String,
    ) -> zbus::Result<()>;

    /// One line of pacman output.
    #[zbus(signal)]
    async fn log_line(emitter: SignalEmitter<'_>, line: String) -> zbus::Result<()>;
}

fn parse_request<T: DeserializeOwned>(raw: &str) -> Result<T, fdo::Error> {
    if raw.len() > MAX_REQUEST_BYTES {
        return Err(fdo::Error::InvalidArgs(
            "request is larger than the allowed limit".to_string(),
        ));
    }
    serde_json::from_str(raw).map_err(|error| fdo::Error::InvalidArgs(error.to_string()))
}

fn validate_query(request: &PackageQuery) -> Result<(), fdo::Error> {
    if request.query.len() > MAX_SEARCH_QUERY_LEN {
        return Err(fdo::Error::InvalidArgs(
            "search query is too long".to_string(),
        ));
    }
    if let Some(repo) = &request.repo {
        if repo.len() > MAX_REPO_FILTER_LEN
            || (!repo.is_empty()
                && !repo
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')))
        {
            return Err(fdo::Error::InvalidArgs(
                "not a valid repository name".to_string(),
            ));
        }
    }
    Ok(())
}

async fn connection_uid(connection: &Connection, sender: &str) -> Result<u32, zbus::Error> {
    let reply = connection
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "GetConnectionUnixUser",
            &(sender,),
        )
        .await?;
    reply.body().deserialize::<u32>()
}

fn failed(error: impl std::fmt::Display) -> fdo::Error {
    fdo::Error::Failed(error.to_string())
}

/// After the response is on the bus, exit so the next retry D-Bus-activates
/// the helper with the newly installed unit and namespace. The package
/// post-install script normally restarts it too, but this covers an install
/// script that cannot schedule that from inside the helper's sandbox.
fn schedule_helper_exit() {
    tokio::spawn(async {
        tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
        std::process::exit(0);
    });
}

pub async fn serve() -> Result<()> {
    let _connection = connection::Builder::system()
        .name("org.veldmuislinux.skemer")
        .serve_at("/org/veldmuislinux/skemer", SkemerService::default())
        .build()
        .await?;

    tracing::info!("skemer-helper is listening on the system bus");
    tokio::signal::ctrl_c().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use skemer_core::models::UpdatePlan;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "needs a session bus"]
    async fn check_round_trips_over_dbus() {
        let connection = connection::Builder::session()
            .build()
            .await
            .expect("connect");
        connection
            .object_server()
            .at("/org/veldmuislinux/skemer", SkemerService::default())
            .await
            .expect("serve the interface");

        let destination = connection.unique_name().expect("unique name").to_string();
        let proxy = zbus::Proxy::new(
            &connection,
            destination,
            "/org/veldmuislinux/skemer",
            "org.veldmuislinux.skemer",
        )
        .await
        .expect("proxy");

        let reply: String = proxy.call("Check", &()).await.expect("Check");
        let plan: UpdatePlan = serde_json::from_str(&reply).expect("plan JSON");
        assert!(!plan.checked_at.is_empty());
    }
}
