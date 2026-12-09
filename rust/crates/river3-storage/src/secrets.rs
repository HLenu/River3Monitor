//! Windows DPAPI secret protection compatible with V2 (`ecoflow/storage/secrets.py`).

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;

pub const DPAPI_PREFIX: &str = "dpapi:";

/// Exact 16 dot-separated secret paths from V2 `ecoflow/storage/secrets.py:13-30`.
pub const SECRET_PATHS: &[&str] = &[
    "ecoflow.app_password",
    "ecoflow.access_key",
    "ecoflow.secret_key",
    "push.smtp.password",
    "push.wecom.webhook",
    "push.dingtalk.webhook",
    "push.feishu.webhook",
    "push.serverchan.sendkey",
    "push.pushplus.token",
    "push.bark.key",
    "push.ntfy.token",
    "push.telegram.bot_token",
    "push.webhook.url",
    "web.token",
    "heartbeat.token",
    "push.apprise.urls",
];

#[derive(Debug, thiserror::Error)]
pub enum SecretError {
    #[error("Windows DPAPI is unavailable on this platform")]
    Unavailable,

    #[error("invalid base64 in dpapi secret: {0}")]
    Base64(#[from] base64::DecodeError),

    #[error("Windows DPAPI {op} failed with Win32 error {code}")]
    WinApi { op: &'static str, code: u32 },

    #[error("decrypted secret is not valid UTF-8: {0}")]
    InvalidUtf8(#[from] std::string::FromUtf8Error),
}

/// Returns `true` when Windows DPAPI is supported on the current platform.
pub fn available() -> bool {
    cfg!(windows)
}

/// Encrypts a plaintext string using Windows DPAPI (`dpapi:<base64>`).
///
/// Empty strings or values already starting with `dpapi:` are returned unchanged.
/// On non-Windows platforms, returns the input string unchanged (matching V2).
pub fn protect(plaintext: &str) -> Result<String, SecretError> {
    if plaintext.is_empty() || plaintext.starts_with(DPAPI_PREFIX) {
        return Ok(plaintext.to_string());
    }
    protect_platform(plaintext)
}

/// Decrypts a `dpapi:<base64>` string using Windows DPAPI.
///
/// Strings without the `dpapi:` prefix are returned unchanged.
/// Unlike V2, decryption failures (and `dpapi:` values on non-Windows) return `Err(SecretError)`
/// instead of silently returning an empty string.
pub fn unprotect(value: &str) -> Result<String, SecretError> {
    let Some(encoded) = value.strip_prefix(DPAPI_PREFIX) else {
        return Ok(value.to_string());
    };
    unprotect_platform(encoded)
}

#[cfg(windows)]
fn protect_platform(plaintext: &str) -> Result<String, SecretError> {
    use windows_sys::Win32::Foundation::{GetLastError, LocalFree, HLOCAL};
    use windows_sys::Win32::Security::Cryptography::{CryptProtectData, CRYPT_INTEGER_BLOB};

    let bytes = plaintext.as_bytes();
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(bytes.len()).map_err(|_| SecretError::WinApi {
            op: "CryptProtectData",
            code: 87, // ERROR_INVALID_PARAMETER
        })?,
        pbData: bytes.as_ptr().cast_mut(),
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };

    // SAFETY: `in_blob` points to valid `bytes` for the duration of the call; `out_blob` is
    // populated by CryptProtectData and freed with LocalFree below.
    let ok = unsafe {
        CryptProtectData(
            &in_blob,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            &mut out_blob,
        )
    };
    if ok == 0 {
        let code = unsafe { GetLastError() };
        return Err(SecretError::WinApi {
            op: "CryptProtectData",
            code,
        });
    }

    let encrypted = if out_blob.pbData.is_null() {
        Vec::new()
    } else {
        // SAFETY: `out_blob.pbData` is non-null and valid for `out_blob.cbData` bytes until LocalFree.
        let slice =
            unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize) };
        let copy = slice.to_vec();
        unsafe { LocalFree(out_blob.pbData as HLOCAL) };
        copy
    };

    Ok(format!("{DPAPI_PREFIX}{}", BASE64.encode(&encrypted)))
}

#[cfg(not(windows))]
fn protect_platform(plaintext: &str) -> Result<String, SecretError> {
    Ok(plaintext.to_string())
}

#[cfg(windows)]
fn unprotect_platform(encoded: &str) -> Result<String, SecretError> {
    use windows_sys::Win32::Foundation::{GetLastError, LocalFree, HLOCAL};
    use windows_sys::Win32::Security::Cryptography::{CryptUnprotectData, CRYPT_INTEGER_BLOB};

    let raw = BASE64.decode(encoded.trim())?;
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(raw.len()).map_err(|_| SecretError::WinApi {
            op: "CryptUnprotectData",
            code: 87,
        })?,
        pbData: if raw.is_empty() {
            std::ptr::null_mut()
        } else {
            raw.as_ptr().cast_mut()
        },
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };

    // SAFETY: `in_blob` points to `raw` (or null with len 0); `out_blob` is populated by
    // CryptUnprotectData and freed via LocalFree.
    let ok = unsafe {
        CryptUnprotectData(
            &in_blob,
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            &mut out_blob,
        )
    };
    if ok == 0 {
        let code = unsafe { GetLastError() };
        return Err(SecretError::WinApi {
            op: "CryptUnprotectData",
            code,
        });
    }

    let plain_bytes = if out_blob.pbData.is_null() {
        Vec::new()
    } else {
        // SAFETY: `out_blob.pbData` is non-null and valid for `out_blob.cbData` bytes until LocalFree.
        let slice =
            unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize) };
        let copy = slice.to_vec();
        unsafe { LocalFree(out_blob.pbData as HLOCAL) };
        copy
    };

    Ok(String::from_utf8(plain_bytes)?)
}

#[cfg(not(windows))]
fn unprotect_platform(_encoded: &str) -> Result<String, SecretError> {
    Err(SecretError::Unavailable)
}

fn get_toml_value<'a>(root: &'a toml::Value, dotted_path: &str) -> Option<&'a toml::Value> {
    let mut cur = root;
    for part in dotted_path.split('.') {
        cur = cur.as_table()?.get(part)?;
    }
    Some(cur)
}

fn get_toml_value_mut<'a>(
    root: &'a mut toml::Value,
    dotted_path: &str,
) -> Option<&'a mut toml::Value> {
    let mut cur = root;
    for part in dotted_path.split('.') {
        cur = cur.as_table_mut()?.get_mut(part)?;
    }
    Some(cur)
}

fn get_doc_item_mut<'a>(
    doc: &'a mut toml_edit::DocumentMut,
    dotted_path: &str,
) -> Option<&'a mut toml_edit::Item> {
    let mut parts = dotted_path.split('.');
    let first = parts.next()?;
    let mut cur = doc.get_mut(first)?;
    for part in parts {
        cur = cur.as_table_like_mut()?.get_mut(part)?;
    }
    Some(cur)
}

/// Returns `true` if any secret field in `SECRET_PATHS` holds a non-empty plaintext value.
pub fn has_plaintext_secrets(root: &toml::Value) -> bool {
    for path in SECRET_PATHS {
        let Some(val) = get_toml_value(root, path) else {
            continue;
        };
        match val {
            toml::Value::String(s) if !s.is_empty() && !s.starts_with(DPAPI_PREFIX) => {
                return true;
            }
            toml::Value::Array(arr) => {
                for item in arr {
                    if let Some(s) = item.as_str() {
                        if !s.is_empty() && !s.starts_with(DPAPI_PREFIX) {
                            return true;
                        }
                    }
                }
            }
            _ => {}
        }
    }
    false
}

/// Encrypts all non-empty plaintext secrets in a `toml::Value` tree in-place.
/// Returns the count of values encrypted (changed from plaintext to `dpapi:`).
pub fn encrypt_toml_value(root: &mut toml::Value) -> Result<usize, SecretError> {
    let mut changed = 0usize;
    for path in SECRET_PATHS {
        let Some(val) = get_toml_value_mut(root, path) else {
            continue;
        };
        match val {
            toml::Value::String(s) => {
                if !s.is_empty() && !s.starts_with(DPAPI_PREFIX) {
                    let enc = protect(s)?;
                    if enc != *s {
                        *s = enc;
                        changed += 1;
                    }
                }
            }
            toml::Value::Array(arr) => {
                for item in arr {
                    if let toml::Value::String(s) = item {
                        if !s.is_empty() && !s.starts_with(DPAPI_PREFIX) {
                            let enc = protect(s)?;
                            if enc != *s {
                                *s = enc;
                                changed += 1;
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Ok(changed)
}

/// Decrypts all `dpapi:` secrets in a `toml::Value` tree in-place.
///
/// If a field fails decryption, its original ciphertext is preserved and an entry
/// `(dotted_path, SecretError)` is pushed into the returned warnings vector.
pub fn decrypt_toml_value(root: &mut toml::Value) -> (usize, Vec<(String, SecretError)>) {
    let mut decrypted = 0usize;
    let mut warnings = Vec::new();
    for path in SECRET_PATHS {
        let Some(val) = get_toml_value_mut(root, path) else {
            continue;
        };
        match val {
            toml::Value::String(s) => {
                if s.starts_with(DPAPI_PREFIX) {
                    match unprotect(s) {
                        Ok(plain) => {
                            *s = plain;
                            decrypted += 1;
                        }
                        Err(err) => warnings.push(((*path).to_string(), err)),
                    }
                }
            }
            toml::Value::Array(arr) => {
                for (idx, item) in arr.iter_mut().enumerate() {
                    if let toml::Value::String(s) = item {
                        if s.starts_with(DPAPI_PREFIX) {
                            match unprotect(s) {
                                Ok(plain) => {
                                    *s = plain;
                                    decrypted += 1;
                                }
                                Err(err) => warnings.push((format!("{path}[{idx}]"), err)),
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    (decrypted, warnings)
}

/// Encrypts all non-empty plaintext secrets in a `toml_edit::DocumentMut` in-place,
/// preserving surrounding TOML comments and formatting.
pub fn encrypt_document(doc: &mut toml_edit::DocumentMut) -> Result<usize, SecretError> {
    let mut changed = 0usize;
    for path in SECRET_PATHS {
        let Some(item) = get_doc_item_mut(doc, path) else {
            continue;
        };
        if let Some(arr) = item.as_array_mut() {
            for elem in arr.iter_mut() {
                if let Some(s) = elem.as_str().map(str::to_owned) {
                    if !s.is_empty() && !s.starts_with(DPAPI_PREFIX) {
                        let enc = protect(&s)?;
                        if enc != s {
                            let decor = elem.decor().clone();
                            let mut new_val = toml_edit::Value::from(enc);
                            *new_val.decor_mut() = decor;
                            *elem = new_val;
                            changed += 1;
                        }
                    }
                }
            }
        } else if let Some(old_val) = item.as_value() {
            let s = old_val.as_str().map(str::to_owned);
            if let Some(s) = s {
                if !s.is_empty() && !s.starts_with(DPAPI_PREFIX) {
                    let enc = protect(&s)?;
                    if enc != s {
                        let decor = old_val.decor().clone();
                        let mut new_val = toml_edit::Value::from(enc);
                        *new_val.decor_mut() = decor;
                        *item = toml_edit::Item::Value(new_val);
                        changed += 1;
                    }
                }
            }
        }
    }
    Ok(changed)
}

/// Decrypts all `dpapi:` secrets in a `toml_edit::DocumentMut` in-place,
/// preserving surrounding TOML comments and ciphertext on failure.
pub fn decrypt_document(doc: &mut toml_edit::DocumentMut) -> (usize, Vec<(String, SecretError)>) {
    let mut decrypted = 0usize;
    let mut warnings = Vec::new();
    for path in SECRET_PATHS {
        let Some(item) = get_doc_item_mut(doc, path) else {
            continue;
        };
        if let Some(arr) = item.as_array_mut() {
            for (idx, elem) in arr.iter_mut().enumerate() {
                if let Some(s) = elem.as_str().map(str::to_owned) {
                    if s.starts_with(DPAPI_PREFIX) {
                        match unprotect(&s) {
                            Ok(plain) => {
                                let decor = elem.decor().clone();
                                let mut new_val = toml_edit::Value::from(plain);
                                *new_val.decor_mut() = decor;
                                *elem = new_val;
                                decrypted += 1;
                            }
                            Err(err) => warnings.push((format!("{path}[{idx}]"), err)),
                        }
                    }
                }
            }
        } else if let Some(old_val) = item.as_value() {
            let s = old_val.as_str().map(str::to_owned);
            if let Some(s) = s {
                if s.starts_with(DPAPI_PREFIX) {
                    match unprotect(&s) {
                        Ok(plain) => {
                            let decor = old_val.decor().clone();
                            let mut new_val = toml_edit::Value::from(plain);
                            *new_val.decor_mut() = decor;
                            *item = toml_edit::Item::Value(new_val);
                            decrypted += 1;
                        }
                        Err(err) => warnings.push(((*path).to_string(), err)),
                    }
                }
            }
        }
    }
    (decrypted, warnings)
}
