use crate::{CaptureBackend, CaptureError, RawFrame, ScreenCapturer};
use agentdesk_protocol::{CursorShape, InputEvent, MonitorInfo, MouseBtn};
use std::ffi::CStr;
use std::io::Write;
use std::os::raw::{c_char, c_int, c_uint, c_ulong, c_ushort, c_void};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

type Display = c_void;
type Window = c_ulong;
type KeySym = c_ulong;
type KeyCode = u8;

const ZPIXMAP: c_int = 2;
const RTLD_LAZY: c_int = 1;
const RTLD_LOCAL: c_int = 0;

extern "C" {
    fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

#[repr(C)]
struct XImageFuncs {
    create_image: *const c_void,
    destroy_image: Option<unsafe extern "C" fn(*mut XImage) -> c_int>,
    get_pixel: *const c_void,
    put_pixel: *const c_void,
    sub_image: *const c_void,
    add_pixel: *const c_void,
}

#[repr(C)]
struct XImage {
    width: c_int,
    height: c_int,
    xoffset: c_int,
    format: c_int,
    data: *mut u8,
    byte_order: c_int,
    bitmap_unit: c_int,
    bitmap_bit_order: c_int,
    bitmap_pad: c_int,
    depth: c_int,
    bytes_per_line: c_int,
    bits_per_pixel: c_int,
    red_mask: c_ulong,
    green_mask: c_ulong,
    blue_mask: c_ulong,
    obdata: *mut c_void,
    f: XImageFuncs,
}

#[repr(C)]
struct XRRScreenResources {
    timestamp: c_ulong,
    config_timestamp: c_ulong,
    ncrtc: c_int,
    crtcs: *mut c_ulong,
    noutput: c_int,
    outputs: *mut c_ulong,
    nmode: c_int,
    modes: *mut c_void,
}

#[repr(C)]
struct XRRCrtcInfo {
    timestamp: c_ulong,
    x: c_int,
    y: c_int,
    width: c_uint,
    height: c_uint,
    mode: c_ulong,
    rotation: c_ushort,
    noutput: c_int,
    outputs: *mut c_ulong,
    rotations: c_ushort,
    npossible: c_int,
    possible: *mut c_ulong,
}

#[repr(C)]
struct XRROutputInfo {
    timestamp: c_ulong,
    crtc: c_ulong,
    name: *mut c_char,
    name_len: c_int,
    mm_width: c_ulong,
    mm_height: c_ulong,
    connection: c_ushort,
    subpixel_order: c_ushort,
    ncrtc: c_int,
    crtcs: *mut c_ulong,
    nclone: c_int,
    clones: *mut c_ulong,
    nmode: c_int,
    npreferred: c_int,
}

struct X11Api {
    open_display: unsafe extern "C" fn(*const c_char) -> *mut Display,
    close_display: unsafe extern "C" fn(*mut Display) -> c_int,
    default_screen: unsafe extern "C" fn(*mut Display) -> c_int,
    root_window: unsafe extern "C" fn(*mut Display, c_int) -> Window,
    display_width: unsafe extern "C" fn(*mut Display, c_int) -> c_int,
    display_height: unsafe extern "C" fn(*mut Display, c_int) -> c_int,
    get_image: unsafe extern "C" fn(
        *mut Display,
        Window,
        c_int,
        c_int,
        c_uint,
        c_uint,
        c_ulong,
        c_int,
    ) -> *mut XImage,
    query_pointer: unsafe extern "C" fn(
        *mut Display,
        Window,
        *mut Window,
        *mut Window,
        *mut c_int,
        *mut c_int,
        *mut c_int,
        *mut c_int,
        *mut c_uint,
    ) -> c_int,
    keysym_to_keycode: unsafe extern "C" fn(*mut Display, KeySym) -> KeyCode,
    keycode_to_keysym: unsafe extern "C" fn(*mut Display, KeyCode, c_int) -> KeySym,
    flush: unsafe extern "C" fn(*mut Display) -> c_int,
    set_error_handler:
        Option<unsafe extern "C" fn(Option<unsafe extern "C" fn(*mut Display, *mut c_void) -> c_int>)>,
    // XTest (optional)
    xtst_motion: Option<unsafe extern "C" fn(*mut Display, c_int, c_int, c_int, c_ulong) -> c_int>,
    xtst_button: Option<unsafe extern "C" fn(*mut Display, c_uint, c_int, c_ulong) -> c_int>,
    xtst_key: Option<unsafe extern "C" fn(*mut Display, c_uint, c_int, c_ulong) -> c_int>,
    // Xrandr (optional)
    xrr_get_res: Option<unsafe extern "C" fn(*mut Display, Window) -> *mut XRRScreenResources>,
    xrr_free_res: Option<unsafe extern "C" fn(*mut XRRScreenResources)>,
    xrr_get_crtc:
        Option<unsafe extern "C" fn(*mut Display, *mut XRRScreenResources, c_ulong) -> *mut XRRCrtcInfo>,
    xrr_free_crtc: Option<unsafe extern "C" fn(*mut XRRCrtcInfo)>,
    xrr_get_output: Option<
        unsafe extern "C" fn(*mut Display, *mut XRRScreenResources, c_ulong) -> *mut XRROutputInfo,
    >,
    xrr_free_output: Option<unsafe extern "C" fn(*mut XRROutputInfo)>,
}

unsafe impl Send for X11Api {}
unsafe impl Sync for X11Api {}

unsafe extern "C" fn silent_x_error(_dpy: *mut Display, _ev: *mut c_void) -> c_int {
    0
}

unsafe fn load_sym<T>(handle: *mut c_void, name: &[u8]) -> Option<T> {
    if handle.is_null() {
        return None;
    }
    let ptr = dlsym(handle, name.as_ptr() as *const c_char);
    if ptr.is_null() {
        None
    } else {
        Some(std::mem::transmute_copy(&ptr))
    }
}

fn x11_api() -> Option<&'static X11Api> {
    static API: OnceLock<Option<X11Api>> = OnceLock::new();
    API.get_or_init(|| unsafe {
        let mut xlib = dlopen(b"libX11.so.6\0".as_ptr() as *const c_char, RTLD_LAZY | RTLD_LOCAL);
        if xlib.is_null() {
            xlib = dlopen(b"libX11.so\0".as_ptr() as *const c_char, RTLD_LAZY | RTLD_LOCAL);
        }
        if xlib.is_null() {
            return None;
        }
        let mut xtst = dlopen(b"libXtst.so.6\0".as_ptr() as *const c_char, RTLD_LAZY | RTLD_LOCAL);
        if xtst.is_null() {
            xtst = dlopen(b"libXtst.so\0".as_ptr() as *const c_char, RTLD_LAZY | RTLD_LOCAL);
        }
        let mut xrr = dlopen(
            b"libXrandr.so.2\0".as_ptr() as *const c_char,
            RTLD_LAZY | RTLD_LOCAL,
        );
        if xrr.is_null() {
            xrr = dlopen(b"libXrandr.so\0".as_ptr() as *const c_char, RTLD_LAZY | RTLD_LOCAL);
        }

        let set_err: Option<
            unsafe extern "C" fn(Option<unsafe extern "C" fn(*mut Display, *mut c_void) -> c_int>),
        > = load_sym(xlib, b"XSetErrorHandler\0");
        if let Some(f) = set_err {
            f(Some(silent_x_error));
        }

        Some(X11Api {
            open_display: load_sym(xlib, b"XOpenDisplay\0")?,
            close_display: load_sym(xlib, b"XCloseDisplay\0")?,
            default_screen: load_sym(xlib, b"XDefaultScreen\0")?,
            root_window: load_sym(xlib, b"XRootWindow\0")?,
            display_width: load_sym(xlib, b"XDisplayWidth\0")?,
            display_height: load_sym(xlib, b"XDisplayHeight\0")?,
            get_image: load_sym(xlib, b"XGetImage\0")?,
            query_pointer: load_sym(xlib, b"XQueryPointer\0")?,
            keysym_to_keycode: load_sym(xlib, b"XKeysymToKeycode\0")?,
            keycode_to_keysym: load_sym(xlib, b"XKeycodeToKeysym\0")?,
            flush: load_sym(xlib, b"XFlush\0")?,
            set_error_handler: set_err,
            xtst_motion: load_sym(xtst, b"XTestFakeMotionEvent\0"),
            xtst_button: load_sym(xtst, b"XTestFakeButtonEvent\0"),
            xtst_key: load_sym(xtst, b"XTestFakeKeyEvent\0"),
            xrr_get_res: load_sym(xrr, b"XRRGetScreenResourcesCurrent\0")
                .or_else(|| load_sym(xrr, b"XRRGetScreenResources\0")),
            xrr_free_res: load_sym(xrr, b"XRRFreeScreenResources\0"),
            xrr_get_crtc: load_sym(xrr, b"XRRGetCrtcInfo\0"),
            xrr_free_crtc: load_sym(xrr, b"XRRFreeCrtcInfo\0"),
            xrr_get_output: load_sym(xrr, b"XRRGetOutputInfo\0"),
            xrr_free_output: load_sym(xrr, b"XRRFreeOutputInfo\0"),
        })
    })
    .as_ref()
}

struct DisplayHandle(*mut Display);
unsafe impl Send for DisplayHandle {}

impl Drop for DisplayHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            if let Some(api) = x11_api() {
                unsafe {
                    (api.close_display)(self.0);
                }
            }
        }
    }
}

fn open_display() -> Option<*mut Display> {
    let api = x11_api()?;
    let dpy = unsafe { (api.open_display)(std::ptr::null()) };
    if dpy.is_null() {
        None
    } else {
        Some(dpy)
    }
}

#[derive(Clone, Debug)]
struct LinuxMonitorRect {
    index: usize,
    name: String,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    is_primary: bool,
}

fn query_monitors_x11() -> Vec<LinuxMonitorRect> {
    let Some(api) = x11_api() else {
        return Vec::new();
    };
    let Some(dpy) = open_display() else {
        return Vec::new();
    };
    let _guard = DisplayHandle(dpy);
    let mut out = Vec::new();

    unsafe {
        let scr = (api.default_screen)(dpy);
        let root = (api.root_window)(dpy, scr);

        if let (
            Some(get_res),
            Some(free_res),
            Some(get_crtc),
            Some(free_crtc),
            Some(get_output),
            Some(free_output),
        ) = (
            api.xrr_get_res,
            api.xrr_free_res,
            api.xrr_get_crtc,
            api.xrr_free_crtc,
            api.xrr_get_output,
            api.xrr_free_output,
        ) {
            let res = get_res(dpy, root);
            if !res.is_null() {
                let r = &*res;
                if r.noutput > 0 && !r.outputs.is_null() {
                    let outputs = std::slice::from_raw_parts(r.outputs, r.noutput as usize);
                    for &oid in outputs {
                        let oinfo = get_output(dpy, res, oid);
                        if oinfo.is_null() {
                            continue;
                        }
                        let oi = &*oinfo;
                        // connection == 0 means RR_Connected
                        if oi.connection == 0 && oi.crtc != 0 {
                            let cinfo = get_crtc(dpy, res, oi.crtc);
                            if !cinfo.is_null() {
                                let ci = &*cinfo;
                                if ci.width > 0 && ci.height > 0 {
                                    let name = if !oi.name.is_null() && oi.name_len > 0 {
                                        let bytes = std::slice::from_raw_parts(
                                            oi.name as *const u8,
                                            oi.name_len as usize,
                                        );
                                        String::from_utf8_lossy(bytes).into_owned()
                                    } else {
                                        format!("Display {}", out.len() + 1)
                                    };
                                    let idx = out.len();
                                    out.push(LinuxMonitorRect {
                                        index: idx,
                                        name,
                                        x: ci.x,
                                        y: ci.y,
                                        w: ci.width as i32,
                                        h: ci.height as i32,
                                        is_primary: ci.x == 0 && ci.y == 0,
                                    });
                                }
                                free_crtc(cinfo);
                            }
                        }
                        free_output(oinfo);
                    }
                }
                free_res(res);
            }
        }

        if out.is_empty() {
            let w = (api.display_width)(dpy, scr).max(640);
            let h = (api.display_height)(dpy, scr).max(480);
            out.push(LinuxMonitorRect {
                index: 0,
                name: "X11 Display".into(),
                x: 0,
                y: 0,
                w,
                h,
                is_primary: true,
            });
        } else if !out.iter().any(|m| m.is_primary) {
            out[0].is_primary = true;
        }
    }
    out
}

pub fn enumerate_monitors() -> Vec<MonitorInfo> {
    let mons = query_monitors_x11();
    if mons.is_empty() {
        return vec![MonitorInfo {
            index: 0,
            name: "Linux Display".into(),
            width: 1280,
            height: 720,
            is_primary: true,
        }];
    }
    mons.into_iter()
        .map(|m| MonitorInfo {
            index: m.index,
            name: m.name,
            width: m.w as u32,
            height: m.h as u32,
            is_primary: m.is_primary,
        })
        .collect()
}

pub fn monitor_desktop_rect(index: usize) -> Option<(i32, i32, i32, i32)> {
    let mons = query_monitors_x11();
    let m = mons.get(index).or_else(|| mons.first())?;
    Some((m.x, m.y, m.w, m.h))
}

static INPUT_TARGET_MONITOR: AtomicUsize = AtomicUsize::new(0);

pub fn set_input_target_monitor(index: usize) {
    INPUT_TARGET_MONITOR.store(index, Ordering::Relaxed);
}

pub struct WindowsCapturer {
    dpy: Option<DisplayHandle>,
    root: Window,
    monitor_idx: usize,
    rect: (i32, i32, i32, i32),
    prev_bgra: Vec<u8>,
}

impl Default for WindowsCapturer {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowsCapturer {
    pub fn new() -> Self {
        Self::new_for_monitor(0)
    }

    pub fn new_for_monitor(monitor_idx: usize) -> Self {
        let mut rect = monitor_desktop_rect(monitor_idx).unwrap_or((0, 0, 1280, 720));
        let mut dpy = None;
        let mut root = 0;
        if let Some(api) = x11_api() {
            if let Some(ptr) = open_display() {
                unsafe {
                    if let Some(f) = api.set_error_handler {
                        f(Some(silent_x_error));
                    }
                    let scr = (api.default_screen)(ptr);
                    root = (api.root_window)(ptr, scr);
                    if rect.2 <= 0 || rect.3 <= 0 {
                        rect = (
                            0,
                            0,
                            (api.display_width)(ptr, scr).max(640),
                            (api.display_height)(ptr, scr).max(480),
                        );
                    }
                }
                dpy = Some(DisplayHandle(ptr));
            }
        }
        Self {
            dpy,
            root,
            monitor_idx,
            rect,
            prev_bgra: Vec::new(),
        }
    }

    pub fn switch_monitor(&mut self, index: usize) -> bool {
        let Some(rect) = monitor_desktop_rect(index) else {
            return false;
        };
        self.monitor_idx = index;
        self.rect = rect;
        self.prev_bgra.clear();
        true
    }

    fn capture_raw_bgra(&mut self, out_bgra: &mut Vec<u8>) -> Result<(u32, u32), CaptureError> {
        let api = x11_api().ok_or_else(|| CaptureError::Backend("libX11 no disponible".into()))?;
        if self.dpy.is_none() {
            let ptr =
                open_display().ok_or_else(|| CaptureError::Backend("No hay servidor X11 activo".into()))?;
            let scr = unsafe { (api.default_screen)(ptr) };
            self.root = unsafe { (api.root_window)(ptr, scr) };
            self.dpy = Some(DisplayHandle(ptr));
            self.rect = monitor_desktop_rect(self.monitor_idx).unwrap_or((
                0,
                0,
                unsafe { (api.display_width)(ptr, scr) }.max(640),
                unsafe { (api.display_height)(ptr, scr) }.max(480),
            ));
        }
        let dpy = self.dpy.as_ref().unwrap().0;
        let (rx, ry, rw, rh) = self.rect;
        if rw <= 0 || rh <= 0 {
            return Err(CaptureError::Backend("dimensiones de pantalla inválidas".into()));
        }

        let img_ptr = unsafe {
            (api.get_image)(
                dpy,
                self.root,
                rx,
                ry,
                rw as c_uint,
                rh as c_uint,
                c_ulong::MAX,
                ZPIXMAP,
            )
        };
        if img_ptr.is_null() {
            return Err(CaptureError::Backend("XGetImage devolvió NULL".into()));
        }

        let result = unsafe {
            let img = &*img_ptr;
            let w = img.width.max(1) as usize;
            let h = img.height.max(1) as usize;
            let bpp = img.bits_per_pixel;
            let stride = img.bytes_per_line.max(0) as usize;
            if img.data.is_null() || (bpp != 32 && bpp != 24) {
                Err(CaptureError::Backend(format!(
                    "formato XImage no soportado: {bpp} bpp"
                )))
            } else {
                let dst_len = w * h * 4;
                out_bgra.resize(dst_len, 255);
                let px_step = (bpp / 8) as usize;
                let data = std::slice::from_raw_parts(img.data, stride * h);
                let row_bytes = w * 4;
                if bpp == 32 && stride >= row_bytes {
                    for y in 0..h {
                        let srow = &data[y * stride..y * stride + row_bytes];
                        let drow = &mut out_bgra[y * row_bytes..(y + 1) * row_bytes];
                        drow.copy_from_slice(srow);
                        for px in drow.chunks_exact_mut(4) {
                            px[3] = 255;
                        }
                    }
                } else {
                    for y in 0..h {
                        let srow = &data[y * stride..];
                        let drow = &mut out_bgra[y * row_bytes..(y + 1) * row_bytes];
                        for x in 0..w {
                            let s = x * px_step;
                            let d = x * 4;
                            drow[d] = srow[s];
                            drow[d + 1] = srow[s + 1];
                            drow[d + 2] = srow[s + 2];
                            drow[d + 3] = 255;
                        }
                    }
                }
                Ok((w as u32, h as u32))
            }
        };

        unsafe {
            if let Some(destroy) = (*img_ptr).f.destroy_image {
                destroy(img_ptr);
            }
        }
        result
    }

    pub fn capture_bgra_if_changed(
        &mut self,
        _timeout_ms: u32,
        out_bgra: &mut Vec<u8>,
    ) -> Result<Option<(u32, u32)>, CaptureError> {
        let (w, h) = self.capture_raw_bgra(out_bgra)?;
        if self.prev_bgra.len() == out_bgra.len() && &self.prev_bgra == out_bgra {
            return Ok(None);
        }
        self.prev_bgra.resize(out_bgra.len(), 0);
        self.prev_bgra.copy_from_slice(out_bgra);
        Ok(Some((w, h)))
    }

    pub fn capture_cursor_state(&self) -> Option<(f32, f32, bool, CursorShape)> {
        let api = x11_api()?;
        let dpy = self.dpy.as_ref()?.0;
        let mut root_ret = 0;
        let mut child_ret = 0;
        let mut rx = 0;
        let mut ry = 0;
        let mut wx = 0;
        let mut wy = 0;
        let mut mask = 0;
        let ok = unsafe {
            (api.query_pointer)(
                dpy,
                self.root,
                &mut root_ret,
                &mut child_ret,
                &mut rx,
                &mut ry,
                &mut wx,
                &mut wy,
                &mut mask,
            )
        };
        if ok == 0 {
            return None;
        }
        let (mx, my, mw, mh) = self.rect;
        if mw <= 1 || mh <= 1 {
            return None;
        }
        let xn = ((rx - mx) as f32 / (mw - 1) as f32).clamp(0.0, 1.0);
        let yn = ((ry - my) as f32 / (mh - 1) as f32).clamp(0.0, 1.0);
        Some((xn, yn, true, CursorShape::Arrow))
    }
}

impl ScreenCapturer for WindowsCapturer {
    fn capture_rgba(&mut self) -> Result<RawFrame, CaptureError> {
        let mut buf = Vec::new();
        let (w, h) = self.capture_raw_bgra(&mut buf)?;
        for px in buf.chunks_exact_mut(4) {
            px.swap(0, 2);
        }
        Ok(RawFrame {
            width: w,
            height: h,
            rgba: buf,
            backend: CaptureBackend::X11,
        })
    }

    fn dimensions(&self) -> (u32, u32) {
        (self.rect.2.max(1) as u32, self.rect.3.max(1) as u32)
    }

    fn backend(&self) -> CaptureBackend {
        CaptureBackend::X11
    }
}

// ---------------------------------------------------------------------------
// XTest Input Injection
// ---------------------------------------------------------------------------

struct InputDisplay {
    dpy: *mut Display,
}
unsafe impl Send for InputDisplay {}

fn input_display_lock() -> &'static Mutex<Option<InputDisplay>> {
    static LOCK: OnceLock<Mutex<Option<InputDisplay>>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(None))
}

fn with_input_dpy<F, R>(f: F) -> Option<R>
where
    F: FnOnce(&X11Api, *mut Display) -> R,
{
    let api = x11_api()?;
    let mut guard = input_display_lock().lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_none() {
        let ptr = open_display()?;
        *guard = Some(InputDisplay { dpy: ptr });
    }
    let dpy = guard.as_ref()?.dpy;
    Some(f(api, dpy))
}

fn vk_to_keysym(vk: u16) -> Option<KeySym> {
    let ks = match vk {
        0x08 => 0xFF08, // BackSpace
        0x09 => 0xFF09, // Tab
        0x0D => 0xFF0D, // Return
        0x10 | 0xA0 => 0xFFE1, // Shift_L
        0xA1 => 0xFFE2, // Shift_R
        0x11 | 0xA2 => 0xFFE3, // Control_L
        0xA3 => 0xFFE4, // Control_R
        0x12 | 0xA4 => 0xFFE9, // Alt_L
        0xA5 => 0xFFEA, // Alt_R
        0x13 => 0xFF13, // Pause
        0x14 => 0xFFE5, // Caps_Lock
        0x1B => 0xFF1B, // Escape
        0x20 => 0x0020, // space
        0x21 => 0xFF55, // Prior / Page_Up
        0x22 => 0xFF56, // Next / Page_Down
        0x23 => 0xFF57, // End
        0x24 => 0xFF50, // Home
        0x25 => 0xFF51, // Left
        0x26 => 0xFF52, // Up
        0x27 => 0xFF53, // Right
        0x28 => 0xFF54, // Down
        0x2C => 0xFF61, // Print
        0x2D => 0xFF63, // Insert
        0x2E => 0xFFFF, // Delete
        0x30..=0x39 => vk as KeySym, // '0'..'9'
        0x41..=0x5A => (vk as u8 + 32) as KeySym, // 'a'..'z'
        0x5B => 0xFFEB, // Super_L
        0x5C => 0xFFEC, // Super_R
        0x70..=0x7B => 0xFFBE + (vk as KeySym - 0x70), // F1..F12
        0xBA => b';' as KeySym,
        0xBB => b'=' as KeySym,
        0xBC => b',' as KeySym,
        0xBD => b'-' as KeySym,
        0xBE => b'.' as KeySym,
        0xBF => b'/' as KeySym,
        0xC0 => b'`' as KeySym,
        0xDB => b'[' as KeySym,
        0xDC => b'\\' as KeySym,
        0xDD => b']' as KeySym,
        0xDE => b'\'' as KeySym,
        _ => return None,
    };
    Some(ks)
}

fn char_to_keysym(ch: char) -> KeySym {
    match ch {
        '\n' | '\r' => 0xFF0D,
        '\t' => 0xFF09,
        c if (c as u32) >= 0x20 && (c as u32) <= 0xFF => c as KeySym,
        c => 0x0100_0000 | (c as KeySym),
    }
}

pub fn inject_input_event_checked(ev: &InputEvent) -> Option<(i32, i32)> {
    let idx = INPUT_TARGET_MONITOR.load(Ordering::Relaxed);
    let rect = monitor_desktop_rect(idx).unwrap_or((0, 0, 1280, 720));

    with_input_dpy(|api, dpy| unsafe {
        match ev {
            InputEvent::MouseMoveNorm { x, y } => {
                let tx = rect.0 + (x.clamp(0.0, 1.0) * (rect.2 - 1).max(1) as f32).round() as i32;
                let ty = rect.1 + (y.clamp(0.0, 1.0) * (rect.3 - 1).max(1) as f32).round() as i32;
                if let Some(motion) = api.xtst_motion {
                    motion(dpy, -1, tx, ty, 0);
                    (api.flush)(dpy);
                }
                Some((tx, ty))
            }
            InputEvent::MouseButton { button, pressed } => {
                let btn = match button {
                    MouseBtn::Left => 1,
                    MouseBtn::Middle => 2,
                    MouseBtn::Right => 3,
                };
                if let Some(b) = api.xtst_button {
                    b(dpy, btn, if *pressed { 1 } else { 0 }, 0);
                    (api.flush)(dpy);
                }
                None
            }
            InputEvent::MouseWheel { delta_y } => {
                if let Some(b) = api.xtst_button {
                    let btn = if *delta_y > 0 { 4 } else { 5 };
                    let clicks = ((*delta_y).abs() / 120).clamp(1, 5);
                    for _ in 0..clicks {
                        b(dpy, btn, 1, 0);
                        b(dpy, btn, 0, 0);
                    }
                    (api.flush)(dpy);
                }
                None
            }
            InputEvent::Key { vk, pressed } => {
                if let (Some(kfn), Some(ks)) = (api.xtst_key, vk_to_keysym(*vk)) {
                    let kc = (api.keysym_to_keycode)(dpy, ks);
                    if kc != 0 {
                        kfn(dpy, kc as c_uint, if *pressed { 1 } else { 0 }, 0);
                        (api.flush)(dpy);
                    }
                }
                None
            }
            InputEvent::UnicodeChar { ch } => {
                if let Some(kfn) = api.xtst_key {
                    let ks = char_to_keysym(*ch);
                    let kc = (api.keysym_to_keycode)(dpy, ks);
                    if kc != 0 {
                        let base_ks = (api.keycode_to_keysym)(dpy, kc, 0);
                        let shift_ks = (api.keycode_to_keysym)(dpy, kc, 1);
                        let need_shift = ks != base_ks && ks == shift_ks;
                        let shift_kc = if need_shift {
                            (api.keysym_to_keycode)(dpy, 0xFFE1)
                        } else {
                            0
                        };
                        if shift_kc != 0 {
                            kfn(dpy, shift_kc as c_uint, 1, 0);
                        }
                        kfn(dpy, kc as c_uint, 1, 0);
                        kfn(dpy, kc as c_uint, 0, 0);
                        if shift_kc != 0 {
                            kfn(dpy, shift_kc as c_uint, 0, 0);
                        }
                        (api.flush)(dpy);
                    }
                }
                None
            }
        }
    })
    .flatten()
}

pub fn inject_input_event(ev: &InputEvent) {
    let _ = inject_input_event_checked(ev);
}

pub fn cursor_is_at(target: (i32, i32)) -> bool {
    with_input_dpy(|api, dpy| unsafe {
        let scr = (api.default_screen)(dpy);
        let root = (api.root_window)(dpy, scr);
        let (mut r, mut c, mut rx, mut ry, mut wx, mut wy, mut m) = (0, 0, 0, 0, 0, 0, 0);
        if (api.query_pointer)(dpy, root, &mut r, &mut c, &mut rx, &mut ry, &mut wx, &mut wy, &mut m) == 0 {
            return true;
        }
        (rx - target.0).abs() <= 4 && (ry - target.1).abs() <= 4
    })
    .unwrap_or(true)
}

pub fn inject_special_combo(combo: &str) {
    with_input_dpy(|api, dpy| unsafe {
        let Some(kfn) = api.xtst_key else { return };
        let seq: &[KeySym] = match combo {
            "Win" => &[0xFFEB],
            "Alt+Tab" => &[0xFFE9, 0xFF09],
            "Ctrl+Shift+Esc" => &[0xFFE3, 0xFFE1, 0xFF1B],
            _ => return,
        };
        let mut codes = Vec::new();
        for &ks in seq {
            let kc = (api.keysym_to_keycode)(dpy, ks);
            if kc != 0 {
                kfn(dpy, kc as c_uint, 1, 0);
                codes.push(kc);
            }
        }
        for kc in codes.into_iter().rev() {
            kfn(dpy, kc as c_uint, 0, 0);
        }
        (api.flush)(dpy);
    });
}

// ---------------------------------------------------------------------------
// Clipboard (xclip / xsel / wl-clipboard)
// ---------------------------------------------------------------------------

fn is_wayland_clipboard() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
        && cmd_exists("wl-paste")
        && cmd_exists("wl-copy")
}

fn cmd_exists(name: &str) -> bool {
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            if dir.join(name).is_file() {
                return true;
            }
        }
    }
    false
}

pub fn read_clipboard_text() -> Option<String> {
    if is_wayland_clipboard() {
        if let Ok(o) = Command::new("wl-paste").args(["--no-newline"]).output() {
            if o.status.success() {
                return Some(String::from_utf8_lossy(&o.stdout).into_owned());
            }
        }
    }
    if let Ok(o) = Command::new("xclip").args(["-selection", "clipboard", "-o"]).output() {
        if o.status.success() {
            return Some(String::from_utf8_lossy(&o.stdout).into_owned());
        }
    }
    if let Ok(o) = Command::new("xsel").args(["-ob"]).output() {
        if o.status.success() {
            return Some(String::from_utf8_lossy(&o.stdout).into_owned());
        }
    }
    None
}

pub fn write_clipboard_text(text: &str) -> bool {
    let try_pipe = |prog: &str, args: &[&str]| -> bool {
        let Ok(mut child) = Command::new(prog)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            return false;
        };
        if let Some(mut st) = child.stdin.take() {
            let _ = st.write_all(text.as_bytes());
        }
        if prog == "xclip" {
            // xclip forks to background to serve the X11 selection; wait briefly or wait() on parent
            let _ = child.wait();
            return true;
        }
        child.wait().is_ok_and(|s| s.success())
    };

    if is_wayland_clipboard() && try_pipe("wl-copy", &[]) {
        return true;
    }
    if try_pipe("xclip", &["-selection", "clipboard", "-i"]) {
        return true;
    }
    try_pipe("xsel", &["-ib"])
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(v) = u8::from_str_radix(hex_str, 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn read_clipboard_files() -> Vec<PathBuf> {
    let raw = if is_wayland_clipboard() {
        Command::new("wl-paste")
            .args(["--type", "text/uri-list"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
    } else {
        Command::new("xclip")
            .args(["-selection", "clipboard", "-t", "text/uri-list", "-o"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
    };
    let Some(uri_list) = raw else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut total_bytes = 0u64;
    for line in uri_list.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("file://") {
            let decoded = percent_decode(rest);
            let p = PathBuf::from(decoded);
            if let Ok(meta) = std::fs::metadata(&p) {
                if meta.is_file() && total_bytes.saturating_add(meta.len()) <= 64 * 1024 * 1024 {
                    total_bytes += meta.len();
                    out.push(p);
                    if out.len() >= 32 {
                        break;
                    }
                }
            }
        }
    }
    out
}

pub fn write_clipboard_files(paths: &[PathBuf]) -> bool {
    if paths.is_empty() {
        return false;
    }
    let mut body = String::new();
    for p in paths {
        body.push_str("file://");
        body.push_str(&p.to_string_lossy().replace(' ', "%20"));
        body.push_str("\r\n");
    }
    let try_pipe = |prog: &str, args: &[&str]| -> bool {
        let Ok(mut child) = Command::new(prog)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            return false;
        };
        if let Some(mut st) = child.stdin.take() {
            let _ = st.write_all(body.as_bytes());
        }
        let _ = child.wait();
        true
    };
    if is_wayland_clipboard() && try_pipe("wl-copy", &["--type", "text/uri-list"]) {
        return true;
    }
    try_pipe("xclip", &["-selection", "clipboard", "-t", "text/uri-list", "-i"])
}

pub fn clipboard_sequence_number() -> u32 {
    static STATE: OnceLock<Mutex<(Instant, u32)>> = OnceLock::new();
    let lock = STATE.get_or_init(|| {
        Mutex::new((Instant::now() - Duration::from_secs(10), 0))
    });
    let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
    if g.0.elapsed() < Duration::from_millis(450) {
        return g.1;
    }
    g.0 = Instant::now();
    let mut h: u32 = 0x811c_9dc5;
    if let Some(txt) = read_clipboard_text() {
        for b in txt.as_bytes() {
            h ^= *b as u32;
            h = h.wrapping_mul(0x0100_0193);
        }
    }
    for p in read_clipboard_files() {
        for b in p.to_string_lossy().as_bytes() {
            h ^= *b as u32;
            h = h.wrapping_mul(0x0100_0193);
        }
    }
    g.1 = h;
    h
}

pub struct WallpaperBlackoutGuard;

impl WallpaperBlackoutGuard {
    pub fn activate() -> Self {
        Self
    }

    pub fn activate_in_background() -> crate::BackgroundWallpaperGuard {
        crate::BackgroundWallpaperGuard::start()
    }

    pub fn restore_leftover() {}
}

pub fn current_process_private_mb() -> f64 {
    if let Ok(statm) = std::fs::read_to_string("/proc/self/statm") {
        let mut it = statm.split_whitespace();
        let _total = it.next();
        if let Some(rss_pages_str) = it.next() {
            if let Ok(rss_pages) = rss_pages_str.parse::<u64>() {
                return (rss_pages * 4096) as f64 / (1024.0 * 1024.0);
            }
        }
    }
    0.0
}

// Keep unused CStr referenced only if needed cleanly.
#[allow(dead_code)]
fn _cstr_check(s: &CStr) -> usize {
    s.to_bytes().len()
}
