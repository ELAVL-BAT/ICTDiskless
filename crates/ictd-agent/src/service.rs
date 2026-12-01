//! Windows Service Control Manager integration for `ictd-agent` (`ICTDisklessAgent`, §9.13).

use crate::config::default_config_dir;
use crate::heartbeat::run_agent_loop;
use anyhow::{Context, Result};
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::path::PathBuf;
use std::sync::{mpsc, Mutex};
use std::time::{Duration, Instant};
use tracing::{error, info};
use tracing_subscriber::EnvFilter;
use windows_service::service::{
    ServiceAccess, ServiceControl, ServiceControlAccept, ServiceErrorControl, ServiceExitCode,
    ServiceInfo, ServiceStartType, ServiceState, ServiceStatus, ServiceType,
};
use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
use windows_service::service_dispatcher;
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};

/// Windows Service name for the client agent.
pub const SERVICE_NAME: &str = "ICTDisklessAgent";
/// Windows Service display name.
pub const SERVICE_DISPLAY_NAME: &str = "ICTDiskless Agent";
/// Windows Service description.
pub const SERVICE_DESCRIPTION: &str =
    "Reports diskless client telemetry to ICTDiskless Server and executes remote commands.";

/// Registers or updates the `ICTDisklessAgent` Windows service (LocalSystem, AutoStart).
pub fn install_service() -> Result<()> {
    let exe_path = std::env::current_exe().context("failed to resolve ictd-agent.exe path")?;
    let manager = ServiceManager::local_computer(
        None::<&str>,
        ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE,
    )
    .context("failed to open Windows Service Control Manager (run as Administrator)")?;

    let info = ServiceInfo {
        name: OsString::from(SERVICE_NAME),
        display_name: OsString::from(SERVICE_DISPLAY_NAME),
        service_type: ServiceType::OWN_PROCESS,
        start_type: ServiceStartType::AutoStart,
        error_control: ServiceErrorControl::Normal,
        executable_path: exe_path,
        launch_arguments: vec![OsString::from("service")],
        dependencies: Vec::new(),
        account_name: None,
        account_password: None,
    };

    let service = match manager.open_service(SERVICE_NAME, ServiceAccess::CHANGE_CONFIG) {
        Ok(existing) => {
            existing
                .change_config(&info)
                .context("failed to update existing ICTDisklessAgent service configuration")?;
            existing
        }
        Err(_) => manager
            .create_service(&info, ServiceAccess::CHANGE_CONFIG)
            .context("failed to create ICTDisklessAgent service")?,
    };

    if let Err(err) = service.set_description(SERVICE_DESCRIPTION) {
        tracing::warn!(error = %err, "failed to set ICTDisklessAgent service description");
    }

    println!("Installed service '{SERVICE_NAME}' ({SERVICE_DISPLAY_NAME}).");
    Ok(())
}

/// Stops (if running) and deletes the `ICTDisklessAgent` Windows service.
pub fn uninstall_service() -> Result<()> {
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
        .context("failed to open Windows Service Control Manager (run as Administrator)")?;

    let service = manager
        .open_service(
            SERVICE_NAME,
            ServiceAccess::QUERY_STATUS | ServiceAccess::STOP | ServiceAccess::DELETE,
        )
        .with_context(|| format!("service '{SERVICE_NAME}' is not installed or inaccessible"))?;

    if let Ok(status) = service.query_status() {
        if status.current_state != ServiceState::Stopped {
            let _ = service.stop();
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                if let Ok(s) = service.query_status() {
                    if s.current_state == ServiceState::Stopped {
                        break;
                    }
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
    }

    service
        .delete()
        .with_context(|| format!("failed to delete service '{SERVICE_NAME}'"))?;
    println!("Uninstalled service '{SERVICE_NAME}'.");
    Ok(())
}

/// Connects to the Windows Service Control Manager dispatcher (blocks until stopped).
pub fn run_service() -> Result<()> {
    service_dispatcher::start(SERVICE_NAME, ffi_service_main)
        .context("failed to start Windows service control dispatcher")?;
    Ok(())
}

extern "system" fn ffi_service_main(_argc: u32, _argv: *mut *mut u16) {
    if let Err(err) = service_main() {
        error!(error = %err, "ICTDisklessAgent service exited with error");
    }
}

fn init_service_logging() {
    let log_dir = PathBuf::from(default_config_dir()).join("logs");
    let _ = fs::create_dir_all(&log_dir);
    let log_path = log_dir.join("ictd-agent.log");

    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));

    if let Ok(file) = OpenOptions::new().create(true).append(true).open(&log_path) {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_ansi(false)
            .with_writer(Mutex::new(file))
            .try_init();
    } else {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_ansi(false)
            .try_init();
    }
}

fn service_main() -> Result<()> {
    init_service_logging();
    let (stop_tx, stop_rx) = mpsc::channel::<()>();
    let stop_slot = Mutex::new(Some(stop_tx));

    let status_handle =
        service_control_handler::register(SERVICE_NAME, move |control| match control {
            ServiceControl::Stop | ServiceControl::Shutdown => {
                if let Ok(mut guard) = stop_slot.lock() {
                    if let Some(tx) = guard.take() {
                        let _ = tx.send(());
                    }
                }
                ServiceControlHandlerResult::NoError
            }
            ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
            _ => ServiceControlHandlerResult::NotImplemented,
        })
        .context("failed to register service control handler")?;

    status_handle
        .set_service_status(ServiceStatus {
            service_type: ServiceType::OWN_PROCESS,
            current_state: ServiceState::Running,
            controls_accepted: ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN,
            exit_code: ServiceExitCode::Win32(0),
            checkpoint: 0,
            wait_hint: Duration::default(),
            process_id: None,
        })
        .context("failed to report Running status to SCM")?;

    info!("ICTDisklessAgent Windows service running");
    let run_result = run_agent_loop(&stop_rx);
    let exit_code = match &run_result {
        Ok(()) => ServiceExitCode::Win32(0),
        Err(_) => ServiceExitCode::Win32(1),
    };

    let _ = status_handle.set_service_status(ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: ServiceState::Stopped,
        controls_accepted: ServiceControlAccept::empty(),
        exit_code,
        checkpoint: 0,
        wait_hint: Duration::default(),
        process_id: None,
    });

    run_result
}
