//! Windows Hello consent gate. Face, fingerprint, or PIN fallback.
//!
//! An unpackaged Win32 app must use `IUserConsentVerifierInterop` with its own
//! window so the prompt is parented to the panel. This is a *consent* gate,
//! not a decryption key; `vault::bound` adds TPM binding.

use crate::error::{AppError, AppResult};

#[cfg(windows)]
pub fn verify(hwnd: isize, message: &str) -> AppResult<()> {
    use windows::Security::Credentials::UI::{UserConsentVerificationResult as R, UserConsentVerifier};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::WinRT::IUserConsentVerifierInterop;
    use windows::core::{HSTRING, factory};
    use windows_future::IAsyncOperation;

    let fail = |e: windows::core::Error| AppError::Invalid(format!("Windows Hello failed to start ({}).", e.code()));
    let interop = factory::<UserConsentVerifier, IUserConsentVerifierInterop>().map_err(fail)?;
    let op: IAsyncOperation<R> = unsafe {
        interop
            .RequestVerificationForWindowAsync(HWND(hwnd as *mut _), &HSTRING::from(message))
            .map_err(fail)?
    };
    let result = op.join().map_err(fail)?;
    match result {
        R::Verified => Ok(()),
        R::Canceled => Err(AppError::Invalid("Verification cancelled.".into())),
        R::DeviceNotPresent | R::NotConfiguredForUser => Err(AppError::Invalid(
            "Windows Hello isn't set up for this account. Add a PIN, face or fingerprint in Settings › Accounts › Sign-in options.".into(),
        )),
        R::DisabledByPolicy => Err(AppError::Invalid("Windows Hello is turned off by policy on this PC.".into())),
        R::DeviceBusy => Err(AppError::Invalid("The Hello device is busy. Try again.".into())),
        R::RetriesExhausted => Err(AppError::Invalid("Too many failed attempts. Try again later.".into())),
        other => Err(AppError::Invalid(format!("Windows Hello returned an unexpected result ({}).", other.0))),
    }
}

#[cfg(not(windows))]
pub fn verify(_: isize, _: &str) -> AppResult<()> {
    Err(AppError::Invalid("Windows Hello is only available on Windows.".into()))
}
