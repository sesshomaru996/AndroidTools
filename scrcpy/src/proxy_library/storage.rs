use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

use super::{Proxy, StoredLibrary};
use serde::Serialize;

pub(super) fn load(path: &Path) -> io::Result<StoredLibrary> {
    let encrypted = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(StoredLibrary::default()),
        Err(err) => return Err(err),
    };
    let data = protect(&encrypted, false)?;
    serde_json::from_slice(&data)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Invalid proxy library contents"))
}

pub(super) fn save(path: &Path, proxies: &[Proxy], periodic_checks: bool) -> io::Result<()> {
    #[derive(Serialize)]
    struct LibraryRef<'a> {
        proxies: &'a [Proxy],
        periodic_checks: bool,
    }
    let data = serde_json::to_vec(&LibraryRef {
        proxies,
        periodic_checks,
    })
    .map_err(io::Error::other)?;
    let encrypted = protect(&data, true)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let suffix = new_id().map_err(io::Error::other)?;
    let temporary = path.with_extension(format!("{suffix}.tmp"));
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    let result = (|| {
        let mut file = file;
        file.write_all(&encrypted)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

pub(super) fn new_id() -> Result<String, String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| "Could not create a unique proxy ID.".to_owned())?;
    Ok(format!("{:032x}", u128::from_ne_bytes(bytes)))
}

#[cfg(windows)]
fn protect(data: &[u8], encrypt: bool) -> io::Result<Vec<u8>> {
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};

    #[repr(C)]
    struct Blob {
        size: u32,
        data: *mut u8,
    }
    #[link(name = "Crypt32")]
    extern "system" {
        fn CryptProtectData(
            input: *const Blob,
            description: *const u16,
            entropy: *const Blob,
            reserved: *const c_void,
            prompt: *const c_void,
            flags: u32,
            output: *mut Blob,
        ) -> i32;
        fn CryptUnprotectData(
            input: *const Blob,
            description: *mut *mut u16,
            entropy: *const Blob,
            reserved: *const c_void,
            prompt: *const c_void,
            flags: u32,
            output: *mut Blob,
        ) -> i32;
    }
    #[link(name = "Kernel32")]
    extern "system" {
        fn LocalFree(memory: *mut c_void) -> *mut c_void;
    }
    struct LocalBuffer(Blob);
    impl Drop for LocalBuffer {
        fn drop(&mut self) {
            if !self.0.data.is_null() {
                // DPAPI returns an allocation owned by the calling process.
                unsafe {
                    LocalFree(self.0.data.cast());
                }
            }
        }
    }
    let input = Blob {
        size: u32::try_from(data.len())
            .map_err(|_| io::Error::other("Proxy library is too large"))?,
        data: data.as_ptr().cast_mut(),
    };
    let mut output = LocalBuffer(Blob {
        size: 0,
        data: null_mut(),
    });
    const UI_FORBIDDEN: u32 = 1;
    // DPAPI reads input without modifying it. The output buffer is released by LocalBuffer.
    let success = unsafe {
        if encrypt {
            CryptProtectData(
                &input,
                null(),
                null(),
                null(),
                null(),
                UI_FORBIDDEN,
                &mut output.0,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null(),
                null(),
                UI_FORBIDDEN,
                &mut output.0,
            )
        }
    };
    if success == 0 {
        return Err(io::Error::last_os_error());
    }
    if output.0.size == 0 {
        return Ok(Vec::new());
    }
    if output.0.data.is_null() {
        return Err(io::Error::other("DPAPI returned no proxy library data"));
    }
    // DPAPI guarantees the returned buffer is valid for size bytes until it is freed.
    Ok(unsafe { std::slice::from_raw_parts(output.0.data, output.0.size as usize) }.to_vec())
}

#[cfg(not(windows))]
fn protect(_: &[u8], _: bool) -> io::Result<Vec<u8>> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Proxy library storage requires Windows DPAPI",
    ))
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn dpapi_round_trip_and_atomic_replacement() {
        let path = std::env::temp_dir().join(format!("proxy-test-{}.dpapi", new_id().unwrap()));
        let proxy = Proxy {
            username: "example-user".into(),
            password: "example-password-not-plain".into(),
            ..Proxy::default()
        };
        save(&path, &[proxy], true).unwrap();
        let encrypted = fs::read(&path).unwrap();
        assert!(!encrypted
            .windows(b"example-password-not-plain".len())
            .any(|w| w == b"example-password-not-plain"));
        let loaded = load(&path).unwrap();
        assert!(loaded.periodic_checks);
        assert_eq!(loaded.proxies[0].username, "example-user");
        assert_eq!(loaded.proxies[0].password, "example-password-not-plain");
        save(&path, &[], false).unwrap();
        let loaded = load(&path).unwrap();
        assert!(loaded.proxies.is_empty());
        assert!(!loaded.periodic_checks);
        fs::remove_file(path).unwrap();
    }
}
