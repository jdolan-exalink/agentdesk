//! Menú de teclado (estilo QuickSupport) al correr `agentdesk-agent` en una
//! terminal: muestra el ID y el estado, y permite cambiar la contraseña,
//! actualizar, ver los logs o desinstalar. Sin dependencias: usa `stty` para
//! leer flechas en modo crudo.

use std::io::{Read, Write};
use std::path::Path;

const ITEMS: [&str; 6] = [
    "Cambiar contraseña de acceso",
    "Quitar la contraseña",
    "Actualizar ahora",
    "Ver los últimos mensajes del agente",
    "Desinstalar el agente",
    "Salir",
];

enum Key {
    Up,
    Down,
    Enter,
    Quit,
    Num(usize),
    Other,
}

fn stty(args: &[&str]) {
    if let Ok(tty) = std::fs::File::open("/dev/tty") {
        let _ = std::process::Command::new("stty").args(args).stdin(tty).status();
    }
}

fn read_key(tty: &mut std::fs::File) -> Key {
    let mut b = [0u8; 1];
    if tty.read(&mut b).unwrap_or(0) == 0 {
        return Key::Quit;
    }
    match b[0] {
        b'\r' | b'\n' => Key::Enter,
        b'q' | b'Q' | 3 => Key::Quit,
        b'k' => Key::Up,
        b'j' => Key::Down,
        c @ b'1'..=b'9' => Key::Num((c - b'1') as usize),
        27 => {
            let mut seq = [0u8; 2];
            if tty.read(&mut seq).unwrap_or(0) == 2 && seq[0] == b'[' {
                match seq[1] {
                    b'A' => Key::Up,
                    b'B' => Key::Down,
                    _ => Key::Other,
                }
            } else {
                Key::Quit
            }
        }
        _ => Key::Other,
    }
}

fn service_state() -> String {
    std::process::Command::new("systemctl")
        .args(["is-active", "agentdesk-agent"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|_| "desconocido".into())
}

fn draw(out: &mut impl Write, info: &[(&str, String)], sel: usize, note: &str) {
    let _ = write!(out, "\x1b[2J\x1b[H");
    let _ = writeln!(out, "\r\n  \x1b[1;34m╭────────────────────────────────────────────╮\x1b[0m\r");
    let _ = writeln!(out, "  \x1b[1;34m│\x1b[0m  \x1b[1mAgentDesk\x1b[0m · agente para servidores Linux  \x1b[1;34m│\x1b[0m\r");
    let _ = writeln!(out, "  \x1b[1;34m╰────────────────────────────────────────────╯\x1b[0m\r\n\r");
    for (k, v) in info {
        let _ = writeln!(out, "   \x1b[2m{k:<22}\x1b[0m {v}\r");
    }
    let _ = writeln!(out, "\r");
    for (i, it) in ITEMS.iter().enumerate() {
        if i == sel {
            let _ = writeln!(out, "  \x1b[1;7m ▸ {} {it:<38}\x1b[0m\r", i + 1);
        } else {
            let _ = writeln!(out, "     {} {it}\r", i + 1);
        }
    }
    let _ = writeln!(out, "\r\n  \x1b[2m↑/↓ moverse · Enter elegir · número directo · q salir\x1b[0m\r");
    if !note.is_empty() {
        let _ = writeln!(out, "\r\n  {note}\r");
    }
    let _ = out.flush();
}

/// Corre una acción en modo normal de terminal y espera Enter para volver.
fn with_cooked(f: impl FnOnce() -> anyhow::Result<()>) -> String {
    stty(&["sane"]);
    print!("\x1b[2J\x1b[H");
    let res = f();
    let note = match &res {
        Ok(()) => "\x1b[32m✓ Listo.\x1b[0m".to_string(),
        Err(e) => format!("\x1b[31m✗ {e}\x1b[0m"),
    };
    println!("\n{note}  (Enter para volver al menú)");
    let mut l = String::new();
    let _ = std::io::stdin().read_line(&mut l);
    stty(&["raw", "-echo"]);
    note
}

pub fn run_menu(dir: &Path, rt: &tokio::runtime::Handle) -> anyhow::Result<()> {
    let mut tty = std::fs::OpenOptions::new().read(true).write(true).open("/dev/tty")?;
    let mut sel = 0usize;
    let mut note = String::new();
    stty(&["raw", "-echo"]);
    print!("\x1b[?25l");
    loop {
        let cfg = crate::AgentConfig::load(dir);
        let info: Vec<(&str, String)> = match &cfg {
            Ok(c) => vec![
                ("ID de este servidor", format!("\x1b[1;36m{}\x1b[0m", c.public_code.clone().unwrap_or_else(|| "(sin alta)".into()))),
                ("Servidor AgentDesk", c.server_url.clone()),
                (
                    "Servicio",
                    match service_state().as_str() {
                        "active" => "\x1b[32m● conectado\x1b[0m".to_string(),
                        s => format!("\x1b[33m● {s}\x1b[0m"),
                    },
                ),
                (
                    "Contraseña de acceso",
                    if c.has_password { "puesta".into() } else { "sin contraseña".into() },
                ),
                ("SSH desde AgentDesk", if c.allow_ssh { format!("permitido (puerto {})", c.ssh_port) } else { "deshabilitado".into() }),
                ("Versión", format!("{}{}", env!("CARGO_PKG_VERSION"), if c.auto_update { " · se actualiza sola" } else { "" })),
            ],
            Err(e) => vec![("Estado", format!("\x1b[31m{e}\x1b[0m"))],
        };
        draw(&mut tty, &info, sel, &note);
        note.clear();
        let choice = match read_key(&mut tty) {
            Key::Up => {
                sel = (sel + ITEMS.len() - 1) % ITEMS.len();
                continue;
            }
            Key::Down => {
                sel = (sel + 1) % ITEMS.len();
                continue;
            }
            Key::Num(n) if n < ITEMS.len() => n,
            Key::Enter => sel,
            Key::Quit => ITEMS.len() - 1,
            _ => continue,
        };
        sel = choice;
        match choice {
            0 => {
                note = with_cooked(|| rt.block_on(crate::prompt_and_set_password(dir)));
            }
            1 => {
                note = with_cooked(|| rt.block_on(crate::set_password(dir, None)));
            }
            2 => {
                note = with_cooked(|| rt.block_on(crate::update_now(dir)));
            }
            3 => {
                note = with_cooked(|| {
                    let _ = std::process::Command::new("journalctl")
                        .args(["-u", "agentdesk-agent", "-n", "40", "--no-pager"])
                        .status();
                    Ok(())
                });
            }
            4 => {
                let mut done = false;
                note = with_cooked(|| {
                    print!("¿Desinstalar el agente de este servidor? Escribí SI para confirmar: ");
                    let _ = std::io::stdout().flush();
                    let mut l = String::new();
                    std::io::stdin().read_line(&mut l)?;
                    if l.trim().eq_ignore_ascii_case("si") || l.trim().eq_ignore_ascii_case("sí") {
                        crate::uninstall(dir)?;
                        done = true;
                        println!("Agente desinstalado. Si no lo vas a usar más, borrá el equipo en AgentDesk.");
                    } else {
                        println!("Cancelado.");
                    }
                    Ok(())
                });
                if done {
                    break;
                }
            }
            _ => break,
        }
    }
    stty(&["sane"]);
    print!("\x1b[?25h\x1b[2J\x1b[H");
    let _ = std::io::stdout().flush();
    Ok(())
}
