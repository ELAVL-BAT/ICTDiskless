//! Process UAC elevation detection and self-elevation relaunch (`ShellExecuteW` `"runas"`).

use crate::disk_ioctl::OwnedHandle;
use crate::error::WinApiError;
use crate::virtdisk::to_wide_os;
use std::ffi::{c_void, OsStr, OsString};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{GetLastError, HANDLE, HWND};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

/// Returns `true` if the current process token has UAC elevation.
#[must_use]
pub fn is_elevated() -> bool {
    let mut token = HANDLE::default();
    // SAFETY: `GetCurrentProcess()` returns a pseudo-handle; `&mut token` receives the opened token.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }.is_err() {
        return false;
    }
    let _guard = OwnedHandle(token);

    let mut elevation = TOKEN_ELEVATION::default();
    let mut ret_len: u32 = 0;
    // SAFETY: `token` is open with `TOKEN_QUERY` and `elevation` is sized to `TOKEN_ELEVATION`.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            Some((&mut elevation as *mut TOKEN_ELEVATION).cast::<c_void>()),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        )
    };
    if ok.is_err() {
        return false;
    }

    elevation.TokenIsElevated != 0
}

/// Relaunches the current executable with UAC elevation (`ShellExecuteW` `"runas"`),
/// preserving all command-line arguments.
pub fn relaunch_elevated() -> Result<(), WinApiError> {
    let exe = std::env::current_exe().map_err(|e| WinApiError::InvalidInput {
        call: "current_exe",
        message: e.to_string(),
    })?;
    let exe_w = to_wide_os(exe.as_os_str(), "ShellExecuteW")?;
    let verb_w = to_wide_os(OsStr::new("runas"), "ShellExecuteW")?;

    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let params = join_windows_args(&args);
    let params_w = if params.is_empty() {
        None
    } else {
        Some(to_wide_os(OsStr::new(&params), "ShellExecuteW")?)
    };
    let params_pcwstr = params_w
        .as_ref()
        .map_or(PCWSTR::null(), |w| PCWSTR(w.as_ptr()));

    // SAFETY: `verb_w`, `exe_w`, and `params_pcwstr` are valid NUL-terminated UTF-16 pointers.
    let hinst = unsafe {
        ShellExecuteW(
            HWND::default(),
            PCWSTR(verb_w.as_ptr()),
            PCWSTR(exe_w.as_ptr()),
            params_pcwstr,
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };

    if (hinst.0 as isize) <= 32 {
        // SAFETY: `GetLastError` reads thread-local Win32 error code immediately after failure.
        let code = unsafe { GetLastError() }.0;
        let effective_code = if code != 0 { code } else { hinst.0 as u32 };
        return Err(WinApiError::from_code("ShellExecuteW", effective_code));
    }

    Ok(())
}

fn join_windows_args(args: &[OsString]) -> String {
    args.iter()
        .map(|arg| quote_windows_arg(&arg.to_string_lossy()))
        .collect::<Vec<_>>()
        .join(" ")
}

fn quote_windows_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return arg.to_string();
    }
    let mut out = String::from('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.extend(std::iter::repeat_n('\\', backslashes));
                out.push(ch);
                backslashes = 0;
            }
        }
    }
    out.extend(std::iter::repeat_n('\\', backslashes * 2));
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_windows_arguments_correctly() {
        assert_eq!(quote_windows_arg("run"), "run");
        assert_eq!(
            quote_windows_arg(r"C:\Program Files\ICTD\"),
            r#""C:\Program Files\ICTD\\""#
        );
        assert_eq!(quote_windows_arg(r#"a"b"#), r#""a\"b""#);
    }

    #[test]
    fn is_elevated_returns_without_panic() {
        let _ = is_elevated();
    }
}
