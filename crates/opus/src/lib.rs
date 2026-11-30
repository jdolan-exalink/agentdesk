//! Opus para el audio de sesión (voz y audio del equipo).
//!
//! libopus se compila desde `vendor/libopus` (ver `build.rs`). Acá hay solo lo necesario:
//! un codificador que acepta PCM de cualquier largo y arma tramas de 20 ms, y un
//! decodificador que tolera paquetes perdidos.
//!
//! Formato del `payload` de un `AudioPacket` Opus: una o más tramas seguidas, cada una con
//! su largo en 2 bytes little-endian delante (`[len_lo, len_hi, bytes...]...`).

use std::os::raw::{c_int, c_uchar};

#[allow(non_camel_case_types)]
type opus_int32 = i32;
#[allow(non_camel_case_types)]
type opus_int16 = i16;

#[repr(C)]
struct OpusEncoderRaw {
    _p: [u8; 0],
}
#[repr(C)]
struct OpusDecoderRaw {
    _p: [u8; 0],
}

extern "C" {
    fn opus_encoder_create(fs: opus_int32, channels: c_int, application: c_int, error: *mut c_int) -> *mut OpusEncoderRaw;
    fn opus_encode(
        st: *mut OpusEncoderRaw,
        pcm: *const opus_int16,
        frame_size: c_int,
        data: *mut c_uchar,
        max_data_bytes: opus_int32,
    ) -> opus_int32;
    fn opus_encoder_ctl(st: *mut OpusEncoderRaw, request: c_int, ...) -> c_int;
    fn opus_encoder_destroy(st: *mut OpusEncoderRaw);
    fn opus_decoder_create(fs: opus_int32, channels: c_int, error: *mut c_int) -> *mut OpusDecoderRaw;
    fn opus_decode(
        st: *mut OpusDecoderRaw,
        data: *const c_uchar,
        len: opus_int32,
        pcm: *mut opus_int16,
        frame_size: c_int,
        decode_fec: c_int,
    ) -> c_int;
    fn opus_decoder_destroy(st: *mut OpusDecoderRaw);
}

const OPUS_APPLICATION_VOIP: c_int = 2048;
const OPUS_APPLICATION_AUDIO: c_int = 2049;
const OPUS_SET_BITRATE_REQUEST: c_int = 4002;
const OPUS_SET_COMPLEXITY_REQUEST: c_int = 4010;
const OPUS_SET_INBAND_FEC_REQUEST: c_int = 4012;
const OPUS_SET_PACKET_LOSS_PERC_REQUEST: c_int = 4014;
const OPUS_SET_DTX_REQUEST: c_int = 4016;

/// Frecuencias que acepta Opus.
pub fn supported_rate(rate: u32) -> bool {
    matches!(rate, 8_000 | 12_000 | 16_000 | 24_000 | 48_000)
}

/// Tramas de 20 ms: buen equilibrio entre latencia y eficiencia.
pub fn frame_samples(rate: u32) -> usize {
    rate as usize / 50
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    /// Micrófono: VOIP, DTX (casi nada en silencio).
    Voice,
    /// Audio del equipo (música, avisos, video).
    System,
}

pub struct Encoder {
    st: *mut OpusEncoderRaw,
    rate: u32,
    channels: usize,
    pending: Vec<i16>,
    out: Vec<u8>,
}

// libopus no comparte estado entre instancias; cada una se usa desde un solo hilo a la vez.
unsafe impl Send for Encoder {}

impl Encoder {
    pub fn new(rate: u32, channels: usize, profile: Profile) -> Result<Self, String> {
        if !supported_rate(rate) || !(1..=2).contains(&channels) {
            return Err(format!("Opus no admite {rate} Hz / {channels} canales"));
        }
        let app = match profile {
            Profile::Voice => OPUS_APPLICATION_VOIP,
            Profile::System => OPUS_APPLICATION_AUDIO,
        };
        let mut err: c_int = 0;
        let st = unsafe { opus_encoder_create(rate as i32, channels as c_int, app, &mut err) };
        if st.is_null() || err != 0 {
            return Err(format!("opus_encoder_create: error {err}"));
        }
        let bitrate: c_int = match profile {
            Profile::Voice => 24_000,
            Profile::System => if channels == 2 { 64_000 } else { 40_000 },
        };
        unsafe {
            opus_encoder_ctl(st, OPUS_SET_BITRATE_REQUEST, bitrate);
            opus_encoder_ctl(st, OPUS_SET_COMPLEXITY_REQUEST, 6 as c_int);
            // Por P2P UDP se pierden paquetes: FEC en banda recupera la trama anterior.
            opus_encoder_ctl(st, OPUS_SET_INBAND_FEC_REQUEST, 1 as c_int);
            opus_encoder_ctl(st, OPUS_SET_PACKET_LOSS_PERC_REQUEST, 5 as c_int);
            if profile == Profile::Voice {
                opus_encoder_ctl(st, OPUS_SET_DTX_REQUEST, 1 as c_int);
            }
        }
        Ok(Self { st, rate, channels, pending: Vec::new(), out: vec![0u8; 4000] })
    }

    pub fn rate(&self) -> u32 {
        self.rate
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Agrega PCM entrelazado y devuelve las tramas completas en formato de `payload`
    /// (vacío si todavía no se juntaron 20 ms).
    pub fn push(&mut self, pcm: &[i16]) -> Vec<u8> {
        self.pending.extend_from_slice(pcm);
        let frame = frame_samples(self.rate) * self.channels;
        let mut payload = Vec::new();
        let mut used = 0;
        while self.pending.len() - used >= frame {
            let chunk = &self.pending[used..used + frame];
            let n = unsafe {
                opus_encode(
                    self.st,
                    chunk.as_ptr(),
                    frame_samples(self.rate) as c_int,
                    self.out.as_mut_ptr(),
                    self.out.len() as i32,
                )
            };
            used += frame;
            if n > 0 {
                let n = n as usize;
                payload.extend_from_slice(&(n as u16).to_le_bytes());
                payload.extend_from_slice(&self.out[..n]);
            }
        }
        self.pending.drain(..used);
        payload
    }

    /// Descarta lo acumulado (al cambiar de frecuencia o al pausar).
    pub fn reset(&mut self) {
        self.pending.clear();
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe { opus_encoder_destroy(self.st) };
    }
}

pub struct Decoder {
    st: *mut OpusDecoderRaw,
    rate: u32,
    channels: usize,
    buf: Vec<i16>,
}

unsafe impl Send for Decoder {}

impl Decoder {
    pub fn new(rate: u32, channels: usize) -> Result<Self, String> {
        if !supported_rate(rate) || !(1..=2).contains(&channels) {
            return Err(format!("Opus no admite {rate} Hz / {channels} canales"));
        }
        let mut err: c_int = 0;
        let st = unsafe { opus_decoder_create(rate as i32, channels as c_int, &mut err) };
        if st.is_null() || err != 0 {
            return Err(format!("opus_decoder_create: error {err}"));
        }
        // Hasta 120 ms por trama (lo máximo de Opus).
        Ok(Self { st, rate, channels, buf: vec![0; rate as usize * 120 / 1000 * channels] })
    }

    pub fn matches(&self, rate: u32, channels: usize) -> bool {
        self.rate == rate && self.channels == channels
    }

    /// Decodifica un `payload` (una o más tramas) a PCM entrelazado.
    pub fn decode_payload(&mut self, payload: &[u8]) -> Vec<i16> {
        let mut out = Vec::new();
        let mut i = 0;
        while i + 2 <= payload.len() {
            let len = u16::from_le_bytes([payload[i], payload[i + 1]]) as usize;
            i += 2;
            if len == 0 || i + len > payload.len() {
                break;
            }
            self.decode_frame(Some(&payload[i..i + len]), &mut out);
            i += len;
        }
        out
    }

    /// Relleno para `frames` tramas perdidas (ocultamiento de pérdida de Opus).
    pub fn conceal(&mut self, frames: usize) -> Vec<i16> {
        let mut out = Vec::new();
        for _ in 0..frames.min(5) {
            self.decode_frame(None, &mut out);
        }
        out
    }

    fn decode_frame(&mut self, data: Option<&[u8]>, out: &mut Vec<i16>) {
        let max = (self.buf.len() / self.channels) as c_int;
        let (ptr, len) = match data {
            Some(d) => (d.as_ptr(), d.len() as i32),
            None => (std::ptr::null(), 0),
        };
        let frame = if data.is_none() { frame_samples(self.rate) as c_int } else { max };
        let n = unsafe { opus_decode(self.st, ptr, len, self.buf.as_mut_ptr(), frame, 0) };
        if n > 0 {
            out.extend_from_slice(&self.buf[..n as usize * self.channels]);
        }
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe { opus_decoder_destroy(self.st) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(rate: u32, ms: usize, channels: usize) -> Vec<i16> {
        let n = rate as usize * ms / 1000;
        let mut v = Vec::with_capacity(n * channels);
        for i in 0..n {
            let s = ((i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin() * 12000.0) as i16;
            for _ in 0..channels {
                v.push(s);
            }
        }
        v
    }

    #[test]
    fn roundtrip_stereo_system_audio() {
        let rate = 24_000;
        let pcm = tone(rate, 1000, 2);
        let mut enc = Encoder::new(rate, 2, Profile::System).unwrap();
        let mut dec = Decoder::new(rate, 2).unwrap();
        let mut decoded = Vec::new();
        let mut bytes = 0;
        // Bloques de 10 ms (como llegan de la captura): el codificador junta de a 20 ms.
        for block in pcm.chunks(rate as usize / 100 * 2) {
            let payload = enc.push(block);
            bytes += payload.len();
            decoded.extend(dec.decode_payload(&payload));
        }
        assert_eq!(decoded.len(), pcm.len());
        // 1 s a 64 kbps ≈ 8 KB; ADPCM serían ~48 KB.
        assert!(bytes < 12_000, "{bytes} bytes");
        // Energía parecida (Opus tiene retardo, se compara el RMS).
        let rms = |v: &[i16]| (v.iter().map(|&s| (s as f64).powi(2)).sum::<f64>() / v.len() as f64).sqrt();
        let (a, b) = (rms(&pcm[4800..]), rms(&decoded[4800..]));
        assert!((a - b).abs() / a < 0.2, "rms {a} vs {b}");
    }

    #[test]
    fn voice_and_loss_concealment() {
        let rate = 16_000;
        let pcm = tone(rate, 200, 2);
        let mut enc = Encoder::new(rate, 2, Profile::Voice).unwrap();
        let mut dec = Decoder::new(rate, 2).unwrap();
        let payload = enc.push(&pcm);
        assert!(!payload.is_empty());
        assert_eq!(dec.decode_payload(&payload).len(), pcm.len());
        assert_eq!(dec.conceal(1).len(), frame_samples(rate) * 2);
        // Basura: no rompe.
        let _ = dec.decode_payload(&[5, 0, 1, 2, 3]);
        assert!(Encoder::new(44_100, 2, Profile::Voice).is_err());
    }
}
