//! "Is it you?" on a Mac: Touch ID, Apple Watch or the login password.
//!
//! This is a *consent* gate, not a decryption key, like Windows Hello in
//! `hello.rs`.

use crate::error::{AppError, AppResult};
use block2::RcBlock;
use objc2::rc::autoreleasepool;
use objc2::runtime::Bool;
use objc2_foundation::{NSError, NSString, ns_string};
use objc2_local_authentication::{LAContext, LAError, LAErrorDomain, LAPolicy};
use std::sync::mpsc;

/// Blocks until the person answers, so call it from a worker thread. The
/// prompt belongs to the system, not to a window, and it starts its sentence
/// itself ("See Bar is trying to ..."), so the shared message wouldn't fit.
pub fn verify(_hwnd: isize, _message: &str) -> AppResult<()> {
    let reason: &NSString = ns_string!("unlock your API keys");
    autoreleasepool(|_| {
        let (tx, rx) = mpsc::channel();
        let reply = RcBlock::new(move |ok: Bool, error: *mut NSError| {
            // SAFETY: null, or an error that lives until this returns.
            let error = unsafe { error.as_ref() }.map(la_code);
            let _ = tx.send(outcome(ok.as_bool(), error));
        });
        // A new context each time: one that has succeeded says yes again
        // without asking. Dropping it early would cancel the prompt.
        let context = unsafe { LAContext::new() };
        unsafe {
            context.evaluatePolicy_localizedReason_reply(LAPolicy::DeviceOwnerAuthentication, reason, &reply);
        }
        // Only the system holds the reply now, so if it is dropped unanswered
        // the wait below ends instead of lasting forever.
        drop(reply);
        rx.recv().unwrap_or_else(|_| outcome(false, None))
    })
}

/// The LocalAuthentication error, or `None` for one from somewhere else.
fn la_code(e: &NSError) -> Option<LAError> {
    // SAFETY: a constant of the framework.
    let ours = *e.domain() == *unsafe { LAErrorDomain };
    ours.then(|| LAError(e.code()))
}

/// Only a clear yes with no error counts. `error` is what came with the
/// answer, if anything; see `la_code`.
fn outcome(ok: bool, error: Option<Option<LAError>>) -> AppResult<()> {
    let why = match error {
        None if ok => return Ok(()),
        Some(Some(LAError::UserCancel | LAError::SystemCancel | LAError::AppCancel | LAError::UserFallback)) => {
            "Verification cancelled.".into()
        }
        Some(Some(LAError::PasscodeNotSet)) => {
            "This Mac has no login password. Set one in System Settings › Users & Groups.".into()
        }
        // The prompt allows a few tries itself before it reports a failure.
        Some(Some(LAError::AuthenticationFailed | LAError::BiometryLockout)) => {
            "Too many failed attempts. Try again later.".into()
        }
        Some(Some(LAError(code))) => format!("The Mac couldn't check that it's you ({code})."),
        Some(None) | None => "The Mac couldn't check that it's you.".into(),
    };
    Err(AppError::Invalid(why))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(ok: bool, error: Option<Option<LAError>>) -> String {
        outcome(ok, error).expect_err("must not count as verified").to_string()
    }

    #[test]
    fn only_a_clean_yes_passes() {
        assert!(outcome(true, None).is_ok());
        text(false, None);
        text(false, Some(None));
        text(true, Some(None));
        for code in -1100..=100 {
            text(false, Some(Some(LAError(code))));
            text(true, Some(Some(LAError(code))));
        }
    }

    #[test]
    fn errors_read_plainly() {
        for e in [LAError::UserCancel, LAError::SystemCancel, LAError::AppCancel, LAError::UserFallback] {
            assert!(text(false, Some(Some(e))).ends_with("Verification cancelled."));
        }
        assert!(text(false, Some(Some(LAError::PasscodeNotSet))).contains("no login password"));
        assert!(text(false, Some(Some(LAError::BiometryLockout))).contains("Too many"));
        assert!(text(false, Some(Some(LAError::NotInteractive))).contains("(-1004)"));
    }
}
