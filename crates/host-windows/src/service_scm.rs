use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

use tracing::{debug, info, warn};
use windows::Win32::System::Services::{
    RegisterServiceCtrlHandlerExW, SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP,
    SERVICE_CONTROL_INTERROGATE, SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STOP, SERVICE_RUNNING,
    SERVICE_START_PENDING, SERVICE_STATUS, SERVICE_STATUS_HANDLE, SERVICE_STOP_PENDING,
    SERVICE_STOPPED, SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS, SetServiceStatus,
    StartServiceCtrlDispatcherW,
};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, DESKTOP_ACCESS_FLAGS, OpenInputDesktop, SetThreadDesktop,
};
use windows::core::{PCWSTR, PWSTR};

const SERVICE_NAME_UTF16: &[u16] = &[
    b'P' as u16,
    b'r' as u16,
    b'i' as u16,
    b's' as u16,
    b'm' as u16,
    b'L' as u16,
    b'i' as u16,
    b'n' as u16,
    b'k' as u16,
    b'H' as u16,
    b'o' as u16,
    b's' as u16,
    b't' as u16,
    0,
];

static SERVICE_STOP_REQUESTED: AtomicBool = AtomicBool::new(false);
static SERVICE_SHUTDOWN_OS: AtomicBool = AtomicBool::new(false);
static SERVICE_STATUS_HANDLE_RAW: AtomicIsize = AtomicIsize::new(0);
static SERVICE_ENTRY_CALLBACK: Mutex<Option<fn()>> = Mutex::new(None);

/// Attach the calling thread to the currently active Windows input desktop (`Default`, `Winlogon`
/// lockscreen, or `UAC` secure desktop) so DXGI capture and `SendInput` continue seamlessly across
/// lock screens and UAC prompts when running under the PrismLink Windows Service.
pub fn ensure_active_input_desktop() -> bool {
    unsafe {
        // Request minimal input/desktop switch rights rather than `DESKTOP_ALL_ACCESS` (0x01FF).
        let flags = DESKTOP_ACCESS_FLAGS(0x0001 | 0x0002 | 0x0040 | 0x0100);
        let Ok(hdesk) = OpenInputDesktop(Default::default(), false, flags) else {
            return false;
        };
        let ok = SetThreadDesktop(hdesk).is_ok();
        let _ = CloseDesktop(hdesk);
        if ok {
            debug!("Switched thread desktop to active Windows input desktop");
        }
        ok
    }
}

pub fn service_stop_requested() -> bool {
    SERVICE_STOP_REQUESTED.load(Ordering::Acquire)
}

pub fn service_shutdown_is_os_poweroff() -> bool {
    SERVICE_SHUTDOWN_OS.load(Ordering::Acquire)
}

unsafe extern "system" fn service_ctrl_handler(
    control: u32,
    _event_type: u32,
    _event_data: *mut std::ffi::c_void,
    _context: *mut std::ffi::c_void,
) -> u32 {
    match control {
        SERVICE_CONTROL_STOP => {
            SERVICE_STOP_REQUESTED.store(true, Ordering::Release);
            unsafe { report_service_status(SERVICE_STOP_PENDING.0, 0, 5000) };
            0
        }
        SERVICE_CONTROL_SHUTDOWN => {
            SERVICE_SHUTDOWN_OS.store(true, Ordering::Release);
            SERVICE_STOP_REQUESTED.store(true, Ordering::Release);
            unsafe { report_service_status(SERVICE_STOP_PENDING.0, 0, 5000) };
            0
        }
        SERVICE_CONTROL_INTERROGATE => 0,
        _ => 120, // ERROR_CALL_NOT_IMPLEMENTED
    }
}

unsafe fn report_service_status(state: u32, exit_code: u32, wait_hint: u32) {
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: windows::Win32::System::Services::SERVICE_STATUS_CURRENT_STATE(state),
        dwControlsAccepted: if state == SERVICE_RUNNING.0 {
            SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN
        } else {
            0
        },
        dwWin32ExitCode: exit_code,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: 0,
        dwWaitHint: wait_hint,
    };
    let raw = SERVICE_STATUS_HANDLE_RAW.load(Ordering::Acquire);
    if raw != 0 {
        let handle = SERVICE_STATUS_HANDLE(raw as *mut std::ffi::c_void);
        let _ = unsafe { SetServiceStatus(handle, &status) };
    }
}

unsafe extern "system" fn service_main(_argc: u32, _argv: *mut PWSTR) {
    unsafe {
        let handle = match RegisterServiceCtrlHandlerExW(
            PCWSTR(SERVICE_NAME_UTF16.as_ptr()),
            Some(service_ctrl_handler),
            None,
        ) {
            Ok(h) => h,
            Err(e) => {
                warn!(error = %e, "RegisterServiceCtrlHandlerExW failed");
                return;
            }
        };
        SERVICE_STATUS_HANDLE_RAW.store(handle.0 as isize, Ordering::Release);
        report_service_status(SERVICE_START_PENDING.0, 0, 5000);
        report_service_status(SERVICE_RUNNING.0, 0, 0);
        info!("PrismLink Windows Service entered SERVICE_RUNNING state");
        let cb = *SERVICE_ENTRY_CALLBACK.lock().unwrap();
        if let Some(cb) = cb {
            cb();
        }
        report_service_status(SERVICE_STOPPED.0, 0, 0);
    }
}

/// Attempt to start as a Windows SCM Service when launched with `--windows-service`.
pub fn run_as_windows_service(entry: fn()) -> Result<(), String> {
    *SERVICE_ENTRY_CALLBACK.lock().unwrap() = Some(entry);
    let mut svc_name = SERVICE_NAME_UTF16.to_vec();
    unsafe {
        let table = [
            SERVICE_TABLE_ENTRYW {
                lpServiceName: PWSTR(svc_name.as_mut_ptr()),
                lpServiceProc: Some(service_main),
            },
            SERVICE_TABLE_ENTRYW::default(),
        ];
        StartServiceCtrlDispatcherW(table.as_ptr())
            .map_err(|e| format!("StartServiceCtrlDispatcherW failed: {e}"))
    }
}
