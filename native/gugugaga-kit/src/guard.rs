//! Keeps what AppKit throws from ending the whole app.

#[cfg(target_os = "macos")]
use objc2_foundation::NSException;
#[cfg(target_os = "macos")]
use std::panic::AssertUnwindSafe;

/// How far back it is told where something was thrown.
#[cfg(target_os = "macos")]
const FRAMES: usize = 16;

/// Runs something that talks to AppKit. When that throws, its words come back as an error.
pub fn guarded<T>(work: impl FnOnce() -> T) -> Result<T, String> {
    #[cfg(target_os = "macos")]
    {
        objc2::exception::catch(AssertUnwindSafe(work)).map_err(|thrown| match thrown {
            Some(thrown) => {
                if let Ok(thrown) = NSException::from_exception(thrown.clone()) {
                    for frame in thrown.callStackSymbols().iter().take(FRAMES) {
                        eprintln!("[exception] {frame}");
                    }
                }
                thrown.to_string()
            }
            None => "AppKit threw nothing at all".into(),
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        Ok(work())
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use objc2_foundation::{NSArray, NSObject};

    #[test]
    fn turns_exceptions_into_errors() {
        assert_eq!(guarded(|| 7), Ok(7));
        let none = NSArray::<NSObject>::new();
        let thrown = guarded(|| none.objectAtIndex(3)).unwrap_err();
        assert!(thrown.contains("beyond bounds"), "{thrown}");
    }
}
