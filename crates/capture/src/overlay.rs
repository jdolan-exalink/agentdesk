//! Ventana transparente por encima de todo (macOS y Linux/X11) donde se muestra un BGRA
//! premultiplicado: la usan la pizarra y el puntero del técnico. En Windows cada una tiene su
//! ventana "layered" propia.
//!
//! Coordenadas: las de `win::monitor_desktop_rect` (puntos en macOS, píxeles en X11).

/// Evento de mouse sobre la capa (solo en modo dibujo), en coordenadas normalizadas.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum OverlayMouse {
    Down(f32, f32),
    Drag(f32, f32),
    Up(f32, f32),
    /// Clic derecho: salida de emergencia del modo dibujo.
    Right,
}

#[cfg(target_os = "macos")]
mod imp {
    use super::OverlayMouse;
    use std::ffi::c_void;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct RawMouse {
        kind: i32,
        x: f32,
        y: f32,
    }

    extern "C" {
        fn ad_mac_overlay_create() -> *mut c_void;
        fn ad_mac_overlay_set_frame(o: *mut c_void, x: f64, y: f64, w: f64, h: f64);
        fn ad_mac_overlay_present(o: *mut c_void, bgra: *const u8, w: i32, h: i32);
        fn ad_mac_overlay_hide(o: *mut c_void);
        fn ad_mac_overlay_set_draw_mode(o: *mut c_void, on: bool);
        fn ad_mac_overlay_take_events(o: *mut c_void, out: *mut RawMouse, max: usize) -> usize;
        fn ad_mac_overlay_destroy(o: *mut c_void);
    }

    pub(crate) struct Surface {
        ptr: *mut c_void,
    }

    impl Surface {
        pub fn new() -> Option<Self> {
            let ptr = unsafe { ad_mac_overlay_create() };
            (!ptr.is_null()).then_some(Self { ptr })
        }
        pub fn set_frame(&mut self, x: i32, y: i32, w: i32, h: i32) {
            unsafe { ad_mac_overlay_set_frame(self.ptr, x as f64, y as f64, w as f64, h as f64) }
        }
        pub fn present(&mut self, bgra: &[u8], w: i32, h: i32) {
            if bgra.len() >= (w.max(0) * h.max(0) * 4) as usize {
                unsafe { ad_mac_overlay_present(self.ptr, bgra.as_ptr(), w, h) }
            }
        }
        pub fn hide(&mut self) {
            unsafe { ad_mac_overlay_hide(self.ptr) }
        }
        pub fn set_draw_mode(&mut self, on: bool) {
            unsafe { ad_mac_overlay_set_draw_mode(self.ptr, on) }
        }
        pub fn take_mouse(&mut self) -> Vec<OverlayMouse> {
            let mut buf = [RawMouse::default(); 256];
            let n = unsafe { ad_mac_overlay_take_events(self.ptr, buf.as_mut_ptr(), buf.len()) };
            buf[..n]
                .iter()
                .map(|e| match e.kind {
                    0 => OverlayMouse::Down(e.x, e.y),
                    1 => OverlayMouse::Drag(e.x, e.y),
                    2 => OverlayMouse::Up(e.x, e.y),
                    _ => OverlayMouse::Right,
                })
                .collect()
        }
    }

    impl Drop for Surface {
        fn drop(&mut self) {
            unsafe { ad_mac_overlay_destroy(self.ptr) }
        }
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::OverlayMouse;
    use x11rb::connection::{Connection, RequestConnection};
    use x11rb::protocol::shape::{self, ConnectionExt as _};
    use x11rb::protocol::xproto::{
        ColormapAlloc, ConfigureWindowAux, ConnectionExt as _, CreateGCAux, CreateWindowAux, EventMask,
        ImageFormat, StackMode, VisualClass, WindowClass,
    };
    use x11rb::protocol::Event;
    use x11rb::rust_connection::RustConnection;

    pub(crate) struct Surface {
        conn: RustConnection,
        win: u32,
        gc: u32,
        size: (i32, i32),
        mapped: bool,
        draw_mode: bool,
        drawing: bool,
    }

    impl Surface {
        /// `None` sin servidor X (Wayland puro): ahí no hay forma estándar de dibujar encima.
        pub fn new() -> Option<Self> {
            let (conn, screen_num) = RustConnection::connect(None).ok()?;
            let screen = conn.setup().roots.get(screen_num)?.clone();
            // Visual de 32 bits con alfa para que lo no dibujado sea transparente.
            let visual = screen
                .allowed_depths
                .iter()
                .filter(|d| d.depth == 32)
                .flat_map(|d| d.visuals.iter())
                .find(|v| v.class == VisualClass::TRUE_COLOR)?
                .visual_id;
            let colormap = conn.generate_id().ok()?;
            conn.create_colormap(ColormapAlloc::NONE, colormap, screen.root, visual).ok()?;
            let win = conn.generate_id().ok()?;
            conn.create_window(
                32,
                win,
                screen.root,
                0,
                0,
                16,
                16,
                0,
                WindowClass::INPUT_OUTPUT,
                visual,
                &CreateWindowAux::new()
                    .background_pixel(0)
                    .border_pixel(0)
                    .colormap(colormap)
                    .override_redirect(1)
                    .event_mask(EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE | EventMask::POINTER_MOTION),
            )
            .ok()?;
            let gc = conn.generate_id().ok()?;
            conn.create_gc(gc, win, &CreateGCAux::new()).ok()?;
            let mut s = Self { conn, win, gc, size: (16, 16), mapped: false, draw_mode: false, drawing: false };
            s.apply_input_shape();
            let _ = s.conn.flush();
            Some(s)
        }

        /// Sin modo dibujo la región de entrada queda vacía: los clics pasan a lo de abajo.
        fn apply_input_shape(&mut self) {
            if self.draw_mode {
                let _ = self.conn.shape_mask(shape::SO::SET, shape::SK::INPUT, self.win, 0, 0, x11rb::NONE);
            } else {
                let _ = self.conn.shape_rectangles(
                    shape::SO::SET,
                    shape::SK::INPUT,
                    x11rb::protocol::xproto::ClipOrdering::UNSORTED,
                    self.win,
                    0,
                    0,
                    &[],
                );
            }
        }

        pub fn set_frame(&mut self, x: i32, y: i32, w: i32, h: i32) {
            self.size = (w.max(1), h.max(1));
            let _ = self.conn.configure_window(
                self.win,
                &ConfigureWindowAux::new().x(x).y(y).width(w.max(1) as u32).height(h.max(1) as u32),
            );
            let _ = self.conn.flush();
        }

        pub fn present(&mut self, bgra: &[u8], w: i32, h: i32) {
            if w <= 0 || h <= 0 || bgra.len() < (w * h * 4) as usize {
                return;
            }
            if !self.mapped {
                let _ = self.conn.map_window(self.win);
                self.mapped = true;
            }
            let _ = self
                .conn
                .configure_window(self.win, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE));
            // En franjas que entren en un pedido de X.
            let max_bytes = self.conn.maximum_request_bytes().saturating_sub(64).max(4096);
            let rows_per = (max_bytes / (w as usize * 4)).max(1);
            let mut row = 0usize;
            while row < h as usize {
                let n = rows_per.min(h as usize - row);
                let start = row * w as usize * 4;
                let end = start + n * w as usize * 4;
                let _ = self.conn.put_image(
                    ImageFormat::Z_PIXMAP,
                    self.win,
                    self.gc,
                    w as u16,
                    n as u16,
                    0,
                    row as i16,
                    0,
                    32,
                    &bgra[start..end],
                );
                row += n;
            }
            let _ = self.conn.flush();
        }

        pub fn hide(&mut self) {
            if self.mapped {
                let _ = self.conn.unmap_window(self.win);
                self.mapped = false;
                let _ = self.conn.flush();
            }
        }

        pub fn set_draw_mode(&mut self, on: bool) {
            self.draw_mode = on;
            self.drawing = false;
            self.apply_input_shape();
            let _ = self.conn.flush();
        }

        pub fn take_mouse(&mut self) -> Vec<OverlayMouse> {
            let mut out = Vec::new();
            let (w, h) = (self.size.0 as f32, self.size.1 as f32);
            let norm = |x: i16, y: i16| ((x as f32 / w).clamp(0.0, 1.0), (y as f32 / h).clamp(0.0, 1.0));
            while let Ok(Some(ev)) = self.conn.poll_for_event() {
                match ev {
                    Event::ButtonPress(e) if e.detail == 1 => {
                        self.drawing = true;
                        let (x, y) = norm(e.event_x, e.event_y);
                        out.push(OverlayMouse::Down(x, y));
                    }
                    Event::ButtonPress(e) if e.detail == 3 => out.push(OverlayMouse::Right),
                    Event::MotionNotify(e) if self.drawing => {
                        let (x, y) = norm(e.event_x, e.event_y);
                        out.push(OverlayMouse::Drag(x, y));
                    }
                    Event::ButtonRelease(e) if e.detail == 1 && self.drawing => {
                        self.drawing = false;
                        let (x, y) = norm(e.event_x, e.event_y);
                        out.push(OverlayMouse::Up(x, y));
                    }
                    _ => {}
                }
            }
            out
        }
    }

    impl Drop for Surface {
        fn drop(&mut self) {
            let _ = self.conn.destroy_window(self.win);
            let _ = self.conn.flush();
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) use imp::Surface;
