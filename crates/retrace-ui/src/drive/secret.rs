//! Random values, and a file that only this Windows user can read.

#[cfg(windows)]
pub use win_impl::{protect, random, unprotect};

#[cfg(not(windows))]
pub use other_impl::{protect, random, unprotect};

#[cfg(not(windows))]
mod other_impl {
    use std::io;

    pub fn random() -> io::Result<[u8; 32]> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub fn protect(_: &[u8]) -> io::Result<Vec<u8>> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub fn unprotect(_: &[u8]) -> io::Result<Vec<u8>> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

#[cfg(windows)]
mod win_impl {
    use std::io;

    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Cryptography::{
        BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom, CRYPT_INTEGER_BLOB,
        CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };
    use windows::core::PCWSTR;

    pub fn random() -> io::Result<[u8; 32]> {
        let mut bytes = [0; 32];
        unsafe { BCryptGenRandom(None, &mut bytes, BCRYPT_USE_SYSTEM_PREFERRED_RNG) }.ok()?;
        Ok(bytes)
    }

    fn blob(data: &[u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB {
            cbData: data.len() as u32,
            pbData: data.as_ptr().cast_mut(),
        }
    }

    /// Takes over what Windows allocated.
    unsafe fn take(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
        unsafe {
            let data = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
            LocalFree(Some(HLOCAL(out.pbData.cast())));
            data
        }
    }

    /// Encrypts `data` with a key that Windows keeps for the signed-in user.
    pub fn protect(data: &[u8]) -> io::Result<Vec<u8>> {
        let mut out = CRYPT_INTEGER_BLOB::default();
        unsafe {
            CryptProtectData(
                &blob(data),
                PCWSTR::null(),
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )?;
            Ok(take(out))
        }
    }

    pub fn unprotect(data: &[u8]) -> io::Result<Vec<u8>> {
        let mut out = CRYPT_INTEGER_BLOB::default();
        unsafe {
            CryptUnprotectData(
                &blob(data),
                None,
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )?;
            Ok(take(out))
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn what_is_protected_comes_back() {
            let hidden = protect(b"token").unwrap();
            assert!(!hidden.windows(5).any(|part| part == b"token"));
            assert_eq!(unprotect(&hidden).unwrap(), b"token");
            assert!(unprotect(b"something else").is_err());
            assert_ne!(random().unwrap(), random().unwrap());
        }
    }
}
