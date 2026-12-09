#![forbid(unsafe_code)]
//! Async priority notification dispatcher and all native channels (Windows Toast, Webhooks, SMTP TLS, etc.).

pub mod channels;
pub mod dispatcher;
pub mod toast;

pub use channels::{
    classify_http_status, sanitize_url_scheme, send_test_notify, send_test_notify_with_backend,
    validate_receipt, BoxFuture, ChannelResult, ChannelSender, DeliveryBackend, DeliveryOutcome,
    HttpChannelSender,
};
pub use dispatcher::{AuditHook, DispatcherConfig, NotificationDispatcher};
pub use toast::show_windows_toast;
