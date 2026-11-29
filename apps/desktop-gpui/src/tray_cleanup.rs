//! Windows guarda un ícono de la bandeja por cada ruta de exe que lo mostró alguna vez
//! (`HKCU\Control Panel\NotifyIconSettings`). Cada descarga versionada
//! (`agentdesk-desktop-v0.1.x-x64.exe`) dejaba una entrada nueva en Configuración › Barra de
//! tareas. Al arrancar se borran las de AgentDesk cuyo exe ya no existe y, en la versión
//! instalada, también las de copias portables del cliente (la instalada es la única).

#[cfg(windows)]
pub fn clean_stale_tray_entries() {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegDeleteTreeW, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW, HKEY,
        HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, RRF_RT_REG_SZ,
    };
    let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let Ok(current) = std::env::current_exe() else { return };
    let current = current.to_string_lossy().to_ascii_lowercase();
    let installed = crate::winsvc::running_installed();
    let pf = std::env::var("ProgramW6432").or_else(|_| std::env::var("ProgramFiles")).unwrap_or_default();
    let pf86 = std::env::var("ProgramFiles(x86)").unwrap_or_default();

    let root = wide(r"Control Panel\NotifyIconSettings");
    let mut hroot = HKEY::default();
    unsafe {
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(root.as_ptr()), 0, KEY_READ | KEY_WRITE, &mut hroot).is_err() {
            return;
        }
        let mut doomed: Vec<Vec<u16>> = Vec::new();
        let mut i = 0u32;
        loop {
            let mut name = [0u16; 256];
            let mut len = name.len() as u32;
            if RegEnumKeyExW(hroot, i, windows::core::PWSTR(name.as_mut_ptr()), &mut len, None, windows::core::PWSTR::null(), None, None).is_err() {
                break;
            }
            i += 1;
            let sub: Vec<u16> = name[..len as usize].iter().copied().chain(std::iter::once(0)).collect();
            let val = wide("ExecutablePath");
            let mut buf = [0u16; 1024];
            let mut cb = (buf.len() * 2) as u32;
            if RegGetValueW(hroot, PCWSTR(sub.as_ptr()), PCWSTR(val.as_ptr()), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as *mut _), Some(&mut cb)).is_err() {
                continue;
            }
            let n = (cb as usize / 2).saturating_sub(1).min(buf.len());
            let raw = String::from_utf16_lossy(&buf[..n]);
            // Rutas con carpeta conocida: {GUID}\resto.
            let path = if let Some(rest) = raw.strip_prefix("{6D809377-6AF0-444B-8957-A3773F02200E}") {
                format!("{pf}{rest}")
            } else if let Some(rest) = raw.strip_prefix("{7C5A40EF-A0FB-4BFC-874A-C0F2E0B9FA8E}") {
                format!("{pf86}{rest}")
            } else if raw.starts_with('{') {
                continue; // otra carpeta conocida: no tocar
            } else {
                raw.clone()
            };
            let lower = path.to_ascii_lowercase();
            let file = lower.rsplit('\\').next().unwrap_or("");
            if !file.starts_with("agentdesk") || lower == current {
                continue;
            }
            let gone = !std::path::Path::new(&path).exists();
            let portable_client = installed && file.starts_with("agentdesk-desktop");
            if gone || portable_client {
                doomed.push(sub);
            }
        }
        for sub in &doomed {
            let _ = RegDeleteTreeW(hroot, PCWSTR(sub.as_ptr()));
        }
        let _ = RegCloseKey(hroot);
        if !doomed.is_empty() {
            crate::startup_log(&format!("tray: removed {} stale notification-area entries", doomed.len()));
        }
    }
}

#[cfg(not(windows))]
pub fn clean_stale_tray_entries() {}
