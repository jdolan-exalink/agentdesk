//! Manual probe for macOS host capabilities: displays, TCC permissions, RSS, idle, CUPS printers,
//! and ScreenCaptureKit frame capture.
//! `cargo run -p agentdesk-capture --example macos_probe`

#[cfg(target_os = "macos")]
fn main() {
    use agentdesk_capture::win::{current_process_private_mb, enumerate_monitors, WindowsCapturer};
    use agentdesk_capture::{check_platform_permissions, enumerate_printers, hostdiag, ScreenCapturer};

    let mons = enumerate_monitors();
    println!("monitors ({}): {:?}", mons.len(), mons);
    let perms = check_platform_permissions();
    println!(
        "tcc: screen_recording={} accessibility={}",
        perms.screen_recording, perms.accessibility
    );
    println!("rss_mb={:.2}", current_process_private_mb());
    println!("user_idle_secs={:?}", hostdiag::user_idle_secs());
    println!("printers={:?}", enumerate_printers());

    let mut cap = WindowsCapturer::new();
    match cap.capture_rgba() {
        Ok(frame) => println!(
            "capture_ok: {}x{} ({} bytes, backend={})",
            frame.width,
            frame.height,
            frame.rgba.len(),
            frame.backend.as_str()
        ),
        Err(e) => println!("capture_err: {e}"),
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("macos_probe is macOS-only");
}
