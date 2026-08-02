//! Starting ShotVault when the Mac starts.
//!
//! `SMAppService` is the modern replacement for a login-item plist: the app
//! registers *itself*, macOS shows it in Settings › General › Login Items, and
//! the user can turn it off there — which is where people look for it.
//! It needs the app to be in `/Applications` and properly signed, so it reports
//! failure rather than pretending in a development build.

use objc2_service_management::{SMAppService, SMAppServiceStatus};

/// Whether ShotVault is registered to start at login.
pub fn enabled() -> bool {
    unsafe { SMAppService::mainAppService().status() }.0 == SMAppServiceStatus::Enabled.0
}

/// Registers or unregisters, reporting whether it took.
///
/// The usual reason this fails is running from `target/release` rather than an
/// installed app — macOS will not register a login item it cannot find again.
pub fn set(enable: bool) -> Result<(), String> {
    let service = unsafe { SMAppService::mainAppService() };

    let outcome = if enable {
        unsafe { service.registerAndReturnError() }
    } else {
        unsafe { service.unregisterAndReturnError() }
    };

    outcome.map_err(|error| error.localizedDescription().to_string())
}
