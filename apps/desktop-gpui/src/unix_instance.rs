//! Instancia única POSIX (macOS y Linux) mediante Unix Domain Socket.
//! Si ya hay un cliente corriendo, le envía `FOCUS` para traerlo al frente y sale.

use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

pub static FOCUS_REQUESTED: AtomicBool = AtomicBool::new(false);

pub struct UnixInstanceGuard {
    sock_path: PathBuf,
}

impl Drop for UnixInstanceGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.sock_path);
    }
}

pub fn acquire() -> Result<Option<UnixInstanceGuard>, String> {
    let dir = crate::config::app_data_dir();
    let _ = std::fs::create_dir_all(&dir);
    let sock_path = dir.join("desktop.sock");

    if let Ok(mut stream) = UnixStream::connect(&sock_path) {
        let _ = stream.write_all(b"FOCUS\n");
        return Ok(None);
    }

    let _ = std::fs::remove_file(&sock_path);
    let listener = UnixListener::bind(&sock_path)
        .map_err(|e| format!("No se pudo abrir socket de instancia única: {e}"))?;
    let _ = std::fs::set_permissions(&sock_path, std::fs::Permissions::from_mode(0o600));

    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { break };
            let mut buf = [0u8; 64];
            if let Ok(n) = s.read(&mut buf) {
                if buf[..n].starts_with(b"FOCUS") {
                    FOCUS_REQUESTED.store(true, Ordering::Release);
                }
            }
        }
    });

    Ok(Some(UnixInstanceGuard { sock_path }))
}
