//! Native Windows Toast notification wrapper.

#[cfg(windows)]
pub fn show_windows_toast(title: &str, body: &str) -> Result<(), String> {
    use tauri_winrt_notification::Toast;

    Toast::new(Toast::POWERSHELL_APP_ID)
        .title(title)
        .text1(body)
        .show()
        .map_err(|err| format!("Windows Toast failed: {err}"))
}

#[cfg(not(windows))]
pub fn show_windows_toast(_title: &str, _body: &str) -> Result<(), String> {
    Err("Windows Toast is only supported on Windows".into())
}
