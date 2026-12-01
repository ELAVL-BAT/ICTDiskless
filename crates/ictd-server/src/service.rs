//! Windows Service Control Manager integration for `ictd-server.exe` (§9.14).

use crate::app::run_server_until_shutdown;
use anyhow::Context;
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::{mpsc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::watch;
use tracing::{error, info, warn};
use windows_service::service::{
    ServiceAccess, ServiceAction, ServiceActionType, ServiceControl, ServiceControlAccept,
    ServiceErrorControl, ServiceExitCode, ServiceFailureActions, ServiceFailureResetPeriod,
    ServiceInfo, ServiceStartType, ServiceState, ServiceStatus, ServiceType,
};
use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
use windows_service::service_dispatcher;
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};

pub const SERVICE_NAME: &str = "ICTDiskless";
pub const SERVICE_DISPLAY_NAME: &str = "ICTDiskless Server";
pub const SERVICE_DESCRIPTION: &str =
    "Hosts diskless Windows labs via PXE/iPXE, HTTP boot, and iSCSI.";

static SERVICE_CONFIG_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Registers or updates the `ICTDiskless` Windows service (LocalSystem, delayed auto-start, failure recovery).
pub fn install_service(config_dir: Option<PathBuf>) -> anyhow::Result<()> {
    let exe_path = std::env::current_exe().context("failed to resolve ictd-server.exe path")?;
    let manager = ServiceManager::local_computer(
        None::<&str>,
        ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE,
    )
    .context("failed to open Service Control Manager (run as Administrator)")?;

    let mut args = Vec::new();
    if let Some(dir) = config_dir {
        args.push(OsString::from("--config-dir"));
        args.push(dir.into_os_string());
    }
    args.push(OsString::from("service"));

    let info = ServiceInfo {
        name: OsString::from(SERVICE_NAME),
        display_name: OsString::from(SERVICE_DISPLAY_NAME),
        service_type: ServiceType::OWN_PROCESS,
        start_type: ServiceStartType::AutoStart,
        error_control: ServiceErrorControl::Normal,
        executable_path: exe_path,
        launch_arguments: args,
        dependencies: Vec::new(),
        account_name: None,
        account_password: None,
    };

    let service = match manager.open_service(
        SERVICE_NAME,
        ServiceAccess::CHANGE_CONFIG | ServiceAccess::START,
    ) {
        Ok(existing) => {
            existing
                .change_config(&info)
                .context("failed to update existing ICTDiskless service")?;
            existing
        }
        Err(_) => manager
            .create_service(&info, ServiceAccess::CHANGE_CONFIG | ServiceAccess::START)
            .context("failed to create ICTDiskless service")?,
    };

    let _ = service.set_description(SERVICE_DESCRIPTION);
    let _ = service.set_delayed_auto_start(true);
    let failure_actions = ServiceFailureActions {
        reset_period: ServiceFailureResetPeriod::After(Duration::from_secs(86_400)),
        reboot_msg: None,
        command: None,
        actions: Some(vec![
            ServiceAction {
                action_type: ServiceActionType::Restart,
                delay: Duration::from_secs(5),
            },
            ServiceAction {
                action_type: ServiceActionType::Restart,
                delay: Duration::from_secs(15),
            },
            ServiceAction {
                action_type: ServiceActionType::Restart,
                delay: Duration::from_secs(30),
            },
        ]),
    };
    if let Err(e) = service.update_failure_actions(failure_actions) {
        warn!(error = %e, "failed to set service failure recovery actions");
    }

    println!("Installed service '{SERVICE_NAME}' ({SERVICE_DISPLAY_NAME}).");
    Ok(())
}

/// Stops (if running) and deletes the `ICTDiskless` Windows service.
pub fn uninstall_service() -> anyhow::Result<()> {
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
        .context("failed to open Service Control Manager (run as Administrator)")?;

    let service = manager
        .open_service(
            SERVICE_NAME,
            ServiceAccess::QUERY_STATUS | ServiceAccess::STOP | ServiceAccess::DELETE,
        )
        .with_context(|| format!("service '{SERVICE_NAME}' is not installed"))?;

    if let Ok(status) = service.query_status() {
        if status.current_state != ServiceState::Stopped {
            let _ = service.stop();
            let deadline = Instant::now() + Duration::from_secs(10);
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

/// Connects to the Windows Service Control Manager dispatcher.
pub fn run_service(config_dir: Option<PathBuf>) -> anyhow::Result<()> {
    if let Ok(mut guard) = SERVICE_CONFIG_DIR.lock() {
        *guard = config_dir;
    }
    service_dispatcher::start(SERVICE_NAME, ffi_service_main)
        .context("failed to start Windows service control dispatcher")?;
    Ok(())
}

extern "system" fn ffi_service_main(_argc: u32, _argv: *mut *mut u16) {
    if let Err(err) = service_main() {
        error!(error = %err, "ICTDiskless service exited with error");
    }
}

fn service_main() -> anyhow::Result<()> {
    let (stop_tx, stop_rx) = mpsc::channel::<()>();
    let status_handle =
        service_control_handler::register(SERVICE_NAME, move |control| match control {
            ServiceControl::Stop | ServiceControl::Shutdown => {
                let _ = stop_tx.send(());
                ServiceControlHandlerResult::NoError
            }
            ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
            _ => ServiceControlHandlerResult::NotImplemented,
        })?;

    status_handle.set_service_status(ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: ServiceState::StartPending,
        controls_accepted: ServiceControlAccept::empty(),
        exit_code: ServiceExitCode::Win32(0),
        checkpoint: 0,
        wait_hint: Duration::from_secs(10),
        process_id: None,
    })?;

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    std::thread::spawn(move || {
        let _ = stop_rx.recv();
        let _ = shutdown_tx.send(true);
    });

    let config_dir = SERVICE_CONFIG_DIR.lock().ok().and_then(|g| g.clone());

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;

    let sh_ready = status_handle;
    let res = rt.block_on(run_server_until_shutdown(
        config_dir,
        shutdown_rx,
        Some(Box::new(move || {
            let _ = sh_ready.set_service_status(ServiceStatus {
                service_type: ServiceType::OWN_PROCESS,
                current_state: ServiceState::Running,
                controls_accepted: ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN,
                exit_code: ServiceExitCode::Win32(0),
                checkpoint: 0,
                wait_hint: Duration::default(),
                process_id: None,
            });
            info!("Windows Service ICTDiskless reported Running");
        })),
    ));

    let exit_code = if res.is_ok() {
        ServiceExitCode::Win32(0)
    } else {
        ServiceExitCode::ServiceSpecific(1)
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

    res
}
