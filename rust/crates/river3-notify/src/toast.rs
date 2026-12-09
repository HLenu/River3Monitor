//! Native Windows Toast notification wrapper (WinRT direct, zero PowerShell).

#[cfg(windows)]
const TOAST_APP_ID: &str = "睿3 供电监控";

#[cfg(windows)]
pub fn show_windows_toast(title: &str, body: &str) -> Result<(), String> {
    use tauri_winrt_notification::Toast;

    Toast::new(TOAST_APP_ID)
        .title(title)
        .text1(body)
        .show()
        .map_err(|err| format!("Windows Toast failed: {err}"))
}

#[cfg(not(windows))]
pub fn show_windows_toast(_title: &str, _body: &str) -> Result<(), String> {
    Err("Windows Toast is only supported on Windows".into())
}
