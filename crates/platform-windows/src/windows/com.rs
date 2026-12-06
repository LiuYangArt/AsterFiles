//! Thread-affine RAII guards for Windows COM and OLE apartment lifecycle.
//!
//! All production `CoInitializeEx` / `CoUninitialize` / `OleInitialize` / `OleUninitialize`
//! calls live in this module so apartment balancing and thread affinity are enforced by the
//! type system and checked by `tools/check_workspace.py`.

use std::{io, marker::PhantomData};

use windows::Win32::{
    Foundation::RPC_E_CHANGED_MODE,
    System::{
        Com::{
            COINIT, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize,
        },
        Ole::{OleInitialize, OleUninitialize},
    },
};

/// Thread-affine RAII guard for a Windows COM apartment on the calling thread.
///
/// `!Send` and `!Sync` via `PhantomData<*const ()>` so `CoUninitialize` can only
/// execute on the thread that called `CoInitializeEx`.
#[must_use = "dropping ComApartment immediately uninitializes COM on this thread"]
pub(crate) struct ComApartment {
    should_uninitialize: bool,
    _not_send_sync: PhantomData<*const ()>,
}

impl ComApartment {
    /// Initialize an STA on this thread, failing if the thread already joined an
    /// incompatible apartment model (`RPC_E_CHANGED_MODE`) or if initialization fails.
    pub(crate) fn initialize_sta() -> io::Result<Self> {
        Self::initialize(COINIT_APARTMENTTHREADED, false)
    }

    /// Initialize an STA on this thread, or reuse an existing apartment when the
    /// thread already uses a different model (`RPC_E_CHANGED_MODE`) without calling
    /// `CoUninitialize` on drop.
    pub(crate) fn enter_or_reuse_sta() -> io::Result<Self> {
        Self::initialize(COINIT_APARTMENTTHREADED, true)
    }

    /// Initialize an MTA on this thread, or reuse an existing apartment when the
    /// thread already uses a different model (`RPC_E_CHANGED_MODE`) without calling
    /// `CoUninitialize` on drop.
    pub(crate) fn enter_or_reuse_mta() -> io::Result<Self> {
        Self::initialize(COINIT_MULTITHREADED, true)
    }

    fn initialize(mode: COINIT, allow_existing_apartment: bool) -> io::Result<Self> {
        // SAFETY: The reserved pointer is null and `CoInitializeEx` affects only the
        // calling thread. `should_uninitialize` is true strictly for `S_OK` / `S_FALSE`,
        // and `PhantomData<*const ()>` keeps `Drop` on this same thread.
        let result = unsafe { CoInitializeEx(None, mode) };
        if result.is_ok() {
            Ok(Self {
                should_uninitialize: true,
                _not_send_sync: PhantomData,
            })
        } else if allow_existing_apartment && result == RPC_E_CHANGED_MODE {
            Ok(Self {
                should_uninitialize: false,
                _not_send_sync: PhantomData,
            })
        } else if result == RPC_E_CHANGED_MODE {
            Err(io::Error::other(
                "COM initialization failed: thread already uses a different apartment model (RPC_E_CHANGED_MODE)",
            ))
        } else {
            Err(io::Error::other(format!(
                "CoInitializeEx failed: {result:?}"
            )))
        }
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.should_uninitialize {
            // SAFETY: Constructed only after a successful `CoInitializeEx` on this thread;
            // `!Send` guarantees drop runs on that same thread after later-declared locals.
            unsafe { CoUninitialize() };
        }
    }
}

/// Thread-affine RAII guard for a Windows OLE STA on the calling thread.
///
/// `!Send` and `!Sync` via `PhantomData<*const ()>` so `OleUninitialize` can only
/// execute on the thread that called `OleInitialize`.
#[must_use = "dropping OleApartment immediately uninitializes OLE on this thread"]
pub(crate) struct OleApartment {
    should_uninitialize: bool,
    _not_send_sync: PhantomData<*const ()>,
}

impl OleApartment {
    /// Initialize OLE on this thread, failing on `RPC_E_CHANGED_MODE` or any error.
    pub(crate) fn initialize() -> io::Result<Self> {
        Self::enter(false)
    }

    /// Initialize OLE on this thread, or reuse an existing apartment on
    /// `RPC_E_CHANGED_MODE` without calling `OleUninitialize` on drop.
    pub(crate) fn enter_or_reuse() -> io::Result<Self> {
        Self::enter(true)
    }

    fn enter(allow_existing_apartment: bool) -> io::Result<Self> {
        // SAFETY: The reserved pointer is null and `OleInitialize` affects only the
        // calling thread. `should_uninitialize` is true strictly on `Ok(())` (`S_OK` /
        // `S_FALSE`), and `PhantomData<*const ()>` keeps `Drop` on this same thread.
        match unsafe { OleInitialize(None) } {
            Ok(()) => Ok(Self {
                should_uninitialize: true,
                _not_send_sync: PhantomData,
            }),
            Err(error) if allow_existing_apartment && error.code() == RPC_E_CHANGED_MODE => {
                Ok(Self {
                    should_uninitialize: false,
                    _not_send_sync: PhantomData,
                })
            }
            Err(error) => Err(io::Error::other(format!("OleInitialize failed: {error}"))),
        }
    }
}

impl Drop for OleApartment {
    fn drop(&mut self) {
        if self.should_uninitialize {
            // SAFETY: Constructed only after a successful `OleInitialize` on this thread;
            // `!Send` guarantees drop runs on that same thread after later-declared locals.
            unsafe { OleUninitialize() };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Com::{
        APTTYPE, APTTYPE_MAINSTA, APTTYPE_MTA, APTTYPE_STA, APTTYPEQUALIFIER, CoGetApartmentType,
    };

    struct TraitProbe<T: ?Sized>(PhantomData<T>);

    trait NotSendFallback {
        fn is_send(&self) -> bool {
            false
        }
    }

    trait NotSyncFallback {
        fn is_sync(&self) -> bool {
            false
        }
    }

    impl<T: ?Sized> NotSendFallback for &TraitProbe<T> {}
    impl<T: ?Sized> NotSyncFallback for &TraitProbe<T> {}

    impl<T: Send + ?Sized> TraitProbe<T> {
        fn is_send(&self) -> bool {
            true
        }
    }

    impl<T: Sync + ?Sized> TraitProbe<T> {
        fn is_sync(&self) -> bool {
            true
        }
    }

    fn apartment_type() -> windows::core::Result<APTTYPE> {
        let mut apartment = APTTYPE::default();
        let mut qualifier = APTTYPEQUALIFIER::default();
        // SAFETY: Both output parameters are initialized writable storage for this thread's query.
        unsafe { CoGetApartmentType(&mut apartment, &mut qualifier) }?;
        Ok(apartment)
    }

    fn assert_sta_available_on_fresh_state() {
        let sta = ComApartment::initialize_sta().expect("thread should have no conflicting MTA");
        assert!(matches!(
            apartment_type().unwrap(),
            APTTYPE_STA | APTTYPE_MAINSTA
        ));
        drop(sta);
    }

    #[test]
    fn com_and_ole_guards_are_thread_affine_not_send_or_sync() {
        let com_probe = TraitProbe::<ComApartment>(PhantomData);
        let ole_probe = TraitProbe::<OleApartment>(PhantomData);
        let baseline = TraitProbe::<usize>(PhantomData);

        assert!(baseline.is_send());
        assert!(baseline.is_sync());
        assert!(!(&com_probe).is_send());
        assert!(!(&com_probe).is_sync());
        assert!(!(&ole_probe).is_send());
        assert!(!(&ole_probe).is_sync());
    }

    #[test]
    fn com_sta_and_mta_balance_nested_and_reused_apartments() {
        std::thread::spawn(|| {
            assert_sta_available_on_fresh_state();

            let outer_sta = ComApartment::initialize_sta().unwrap();
            let nested_sta = ComApartment::initialize_sta().unwrap();
            assert!(nested_sta.should_uninitialize);
            drop(nested_sta);
            assert!(matches!(
                apartment_type().unwrap(),
                APTTYPE_STA | APTTYPE_MAINSTA
            ));

            // Reusing an existing STA from an MTA caller must not uninitialize the STA (#183).
            let reused_mta = ComApartment::enter_or_reuse_mta().unwrap();
            assert!(!reused_mta.should_uninitialize);
            drop(reused_mta);
            assert!(matches!(
                apartment_type().unwrap(),
                APTTYPE_STA | APTTYPE_MAINSTA
            ));

            drop(outer_sta);
            assert_sta_available_on_fresh_state();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn com_sta_rejects_mta_and_ole_reuse_preserves_existing_mta() {
        std::thread::spawn(|| {
            let outer_mta = ComApartment::enter_or_reuse_mta().unwrap();
            assert!(outer_mta.should_uninitialize);
            assert_eq!(apartment_type().unwrap(), APTTYPE_MTA);

            assert!(ComApartment::initialize_sta().is_err());
            assert_eq!(apartment_type().unwrap(), APTTYPE_MTA);

            let reused_sta = ComApartment::enter_or_reuse_sta().unwrap();
            assert!(!reused_sta.should_uninitialize);
            drop(reused_sta);
            assert_eq!(apartment_type().unwrap(), APTTYPE_MTA);

            assert!(OleApartment::initialize().is_err());
            assert_eq!(apartment_type().unwrap(), APTTYPE_MTA);

            let reused_ole = OleApartment::enter_or_reuse().unwrap();
            assert!(!reused_ole.should_uninitialize);
            drop(reused_ole);
            assert_eq!(apartment_type().unwrap(), APTTYPE_MTA);

            drop(outer_mta);
            assert_sta_available_on_fresh_state();
        })
        .join()
        .unwrap();
    }
}
