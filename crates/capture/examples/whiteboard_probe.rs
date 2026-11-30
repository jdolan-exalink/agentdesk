//! Dibuja en la pantalla de este equipo lo mismo que manda el técnico (un rectángulo rojo, un
//! trazo y la flecha del puntero) y lo deja unos segundos, para mirarlo o sacarle captura:
//! `cargo run -p agentdesk-capture --example whiteboard_probe -- 8`.

use agentdesk_capture::{RemotePointer, WhiteboardOverlay};
use agentdesk_protocol::{WhiteboardStroke, WhiteboardTool};

fn main() {
    let secs: u64 = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(8);
    let wb = WhiteboardOverlay::new();
    wb.set_visible(true);
    wb.add_stroke(WhiteboardStroke {
        id: 1,
        tool: WhiteboardTool::Rect,
        color_rgba: 0xFF0000FF,
        thickness: 8.0,
        points: vec![(0.40, 0.40), (0.60, 0.60)],
    });
    wb.add_stroke(WhiteboardStroke {
        id: 2,
        tool: WhiteboardTool::Pen,
        color_rgba: 0x22C55EFF,
        thickness: 6.0,
        points: (0..50).map(|i| (0.2 + i as f32 * 0.01, 0.3 + (i as f32 * 0.2).sin() * 0.03)).collect(),
    });
    let ptr = RemotePointer::new();
    ptr.move_to(0.5, 0.5);
    println!("pizarra visible {secs} s");
    std::thread::sleep(std::time::Duration::from_secs(secs));
    ptr.hide();
    wb.clear();
    std::thread::sleep(std::time::Duration::from_millis(300));
}
