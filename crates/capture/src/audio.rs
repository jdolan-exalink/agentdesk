use agentdesk_protocol::{AudioCodec, AudioPacket, DataPacket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::Arc;
use tokio::sync::{mpsc, watch};

const TARGET_SAMPLE_RATE: u32 = 24_000;
/// Voz (micrófono): 16 kHz alcanza para hablar y ocupa ~130 kbps en ADPCM.
const VOICE_SAMPLE_RATE: u32 = 16_000;
/// Los paquetes de voz llevan este bit en `seq` para no mezclarse con el audio del equipo.
/// Un visor o host viejo los reproduce como audio común (no rompe nada).
pub const VOICE_SEQ_FLAG: u64 = 1 << 63;

pub fn is_voice_packet(pkt: &AudioPacket) -> bool {
    pkt.seq & VOICE_SEQ_FLAG != 0
}

/// Codec con que se manda el audio de una sesión. Arranca en IMA-ADPCM (lo entiende
/// cualquier versión) y pasa a Opus cuando el otro lado lo anuncia.
#[derive(Clone, Default)]
pub struct AudioCodecSel(Arc<AtomicBool>);

impl AudioCodecSel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_opus(&self, on: bool) {
        self.0.store(on, Ordering::Relaxed);
    }

    pub fn opus(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// Arma el `payload` de los paquetes de audio con el codec elegido.
struct Packer {
    sel: AudioCodecSel,
    profile: agentdesk_opus::Profile,
    enc: Option<agentdesk_opus::Encoder>,
}

impl Packer {
    fn new(sel: AudioCodecSel, voice: bool) -> Self {
        let profile = if voice { agentdesk_opus::Profile::Voice } else { agentdesk_opus::Profile::System };
        Self { sel, profile, enc: None }
    }

    /// PCM estéreo entrelazado → (codec, payload). `None` mientras Opus junta su trama.
    fn pack(&mut self, pcm: &[i16], rate: u32) -> Option<(AudioCodec, Vec<u8>)> {
        if self.sel.opus() && agentdesk_opus::supported_rate(rate) {
            if self.enc.as_ref().is_none_or(|e| e.rate() != rate) {
                self.enc = agentdesk_opus::Encoder::new(rate, 2, self.profile).ok();
            }
            if let Some(enc) = self.enc.as_mut() {
                let payload = enc.push(pcm);
                return (!payload.is_empty()).then_some((AudioCodec::Opus, payload));
            }
        }
        self.enc = None;
        let payload = encode_ima_adpcm_stereo_i16(pcm);
        (!payload.is_empty()).then_some((AudioCodec::ImaAdpcm, payload))
    }
}

/// PCM ya decodificado que va a los hilos de reproducción.
struct PcmChunk {
    sample_rate: u32,
    pcm: Vec<i16>,
}

/// Decodifica paquetes de un mismo flujo (Opus tiene estado entre tramas).
#[derive(Default)]
struct Unpacker {
    opus: Option<agentdesk_opus::Decoder>,
    last_seq: u64,
}

impl Unpacker {
    fn unpack(&mut self, pkt: &AudioPacket) -> Vec<i16> {
        let stereo = |v: Vec<i16>, ch: u8| -> Vec<i16> {
            if ch == 1 {
                v.into_iter().flat_map(|s| [s, s]).collect()
            } else {
                v
            }
        };
        let seq = pkt.seq & !VOICE_SEQ_FLAG;
        let gap = seq.saturating_sub(self.last_seq);
        self.last_seq = seq;
        match pkt.codec {
            AudioCodec::ImaAdpcm => decode_ima_adpcm_stereo_i16(&pkt.payload),
            AudioCodec::Opus => {
                let ch = pkt.channels.clamp(1, 2) as usize;
                if self.opus.as_ref().is_none_or(|d| !d.matches(pkt.sample_rate, ch)) {
                    self.opus = agentdesk_opus::Decoder::new(pkt.sample_rate, ch).ok();
                }
                let Some(dec) = self.opus.as_mut() else { return Vec::new() };
                // Hasta 3 paquetes perdidos (P2P UDP): Opus rellena en lugar de cortar.
                let mut out = if (2..=4).contains(&gap) { dec.conceal(gap as usize - 1) } else { Vec::new() };
                out.extend(dec.decode_payload(&pkt.payload));
                stereo(out, pkt.channels)
            }
        }
    }
}
const SILENCE_PEAK_THRESHOLD: i16 = 48;

const INDEX_TABLE: [i8; 16] = [-1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8];
const STEP_TABLE: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
    73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449,
    494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272,
    2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493,
    10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];

fn encode_ima_nibble(sample: i16, predictor: &mut i32, index: &mut usize) -> u8 {
    let step = STEP_TABLE[*index];
    let mut diff = sample as i32 - *predictor;
    let mut code: u8 = 0;
    if diff < 0 {
        code = 8;
        diff = -diff;
    }
    let mut delta = step >> 3;
    if diff >= step {
        code |= 4;
        diff -= step;
        delta += step;
    }
    if diff >= (step >> 1) {
        code |= 2;
        diff -= step >> 1;
        delta += step >> 1;
    }
    if diff >= (step >> 2) {
        code |= 1;
        delta += step >> 2;
    }
    if (code & 8) != 0 {
        *predictor -= delta;
    } else {
        *predictor += delta;
    }
    *predictor = (*predictor).clamp(-32768, 32767);
    *index = ((*index as i32 + INDEX_TABLE[code as usize] as i32).clamp(0, 88)) as usize;
    code & 0x0F
}

fn decode_ima_nibble(nibble: u8, predictor: &mut i32, index: &mut usize) -> i16 {
    let step = STEP_TABLE[*index];
    let mut delta = step >> 3;
    if (nibble & 4) != 0 {
        delta += step;
    }
    if (nibble & 2) != 0 {
        delta += step >> 1;
    }
    if (nibble & 1) != 0 {
        delta += step >> 2;
    }
    if (nibble & 8) != 0 {
        *predictor -= delta;
    } else {
        *predictor += delta;
    }
    *predictor = (*predictor).clamp(-32768, 32767);
    *index = ((*index as i32 + INDEX_TABLE[(nibble & 0x0F) as usize] as i32).clamp(0, 88)) as usize;
    *predictor as i16
}

/// Encodes interleaved stereo `i16` PCM `[L, R, L, R, ...]` using 4-bit IMA-ADPCM (~4:1 ratio).
pub fn encode_ima_adpcm_stereo_i16(samples: &[i16]) -> Vec<u8> {
    let frames = samples.len() / 2;
    if frames == 0 {
        return Vec::new();
    }
    let mut pred_l = samples[0] as i32;
    let mut idx_l = 0usize;
    let mut pred_r = samples[1] as i32;
    let mut idx_r = 0usize;

    let mut out = Vec::with_capacity(8 + frames);
    out.extend_from_slice(&(pred_l as i16).to_le_bytes());
    out.push(idx_l as u8);
    out.push(0);
    out.extend_from_slice(&(pred_r as i16).to_le_bytes());
    out.push(idx_r as u8);
    out.push(0);

    for pair in samples[2..frames * 2].chunks_exact(2) {
        let nl = encode_ima_nibble(pair[0], &mut pred_l, &mut idx_l);
        let nr = encode_ima_nibble(pair[1], &mut pred_r, &mut idx_r);
        out.push(nl | (nr << 4));
    }
    out
}

pub fn decode_ima_adpcm_stereo_i16(payload: &[u8]) -> Vec<i16> {
    if payload.len() < 8 {
        return Vec::new();
    }
    let mut pred_l = i16::from_le_bytes([payload[0], payload[1]]) as i32;
    let mut idx_l = (payload[2] as usize).min(88);
    let mut pred_r = i16::from_le_bytes([payload[4], payload[5]]) as i32;
    let mut idx_r = (payload[6] as usize).min(88);

    let body = &payload[8..];
    let mut out = Vec::with_capacity((1 + body.len()) * 2);
    out.push(pred_l as i16);
    out.push(pred_r as i16);
    for &b in body {
        let sl = decode_ima_nibble(b & 0x0F, &mut pred_l, &mut idx_l);
        let sr = decode_ima_nibble((b >> 4) & 0x0F, &mut pred_r, &mut idx_r);
        out.push(sl);
        out.push(sr);
    }
    out
}

pub fn is_silence(samples: &[i16]) -> bool {
    let mut peak = 0i16;
    for &s in samples {
        let a = s.saturating_abs();
        if a > peak {
            peak = a;
            if peak > SILENCE_PEAK_THRESHOLD {
                return false;
            }
        }
    }
    true
}

/// Linearly resamples interleaved stereo `f32` frames between sample rates into stereo `i16`.
pub fn resample_stereo_f32_to_i16(src: &[f32], src_rate: u32, dst_rate: u32) -> Vec<i16> {
    let src_frames = src.len() / 2;
    if src_frames == 0 || src_rate == 0 || dst_rate == 0 {
        return Vec::new();
    }
    if src_rate == dst_rate {
        return src[..src_frames * 2]
            .iter()
            .map(|&v| (v.clamp(-1.0, 1.0) * 32767.0) as i16)
            .collect();
    }
    let dst_frames = ((src_frames as u64 * dst_rate as u64) / src_rate as u64).max(1) as usize;
    let mut out = Vec::with_capacity(dst_frames * 2);
    let ratio = src_rate as f64 / dst_rate as f64;
    for i in 0..dst_frames {
        let pos = i as f64 * ratio;
        let idx = (pos as usize).min(src_frames - 1);
        let next = (idx + 1).min(src_frames - 1);
        let frac = (pos - idx as f64) as f32;
        let l = src[idx * 2] * (1.0 - frac) + src[next * 2] * frac;
        let r = src[idx * 2 + 1] * (1.0 - frac) + src[next * 2 + 1] * frac;
        out.push((l.clamp(-1.0, 1.0) * 32767.0) as i16);
        out.push((r.clamp(-1.0, 1.0) * 32767.0) as i16);
    }
    out
}

/// Resamples interleaved stereo `i16` to interleaved `f32` stereo.
pub fn resample_stereo_i16_to_f32(src: &[i16], src_rate: u32, dst_rate: u32) -> Vec<f32> {
    let src_frames = src.len() / 2;
    if src_frames == 0 || src_rate == 0 || dst_rate == 0 {
        return Vec::new();
    }
    let dst_frames = if src_rate == dst_rate {
        src_frames
    } else {
        ((src_frames as u64 * dst_rate as u64) / src_rate as u64).max(1) as usize
    };
    let mut out = Vec::with_capacity(dst_frames * 2);
    let ratio = src_rate as f64 / dst_rate as f64;
    for i in 0..dst_frames {
        let pos = i as f64 * ratio;
        let idx = (pos as usize).min(src_frames - 1);
        let next = (idx + 1).min(src_frames - 1);
        let frac = (pos - idx as f64) as f32;
        let l0 = src[idx * 2] as f32 / 32768.0;
        let l1 = src[next * 2] as f32 / 32768.0;
        let r0 = src[idx * 2 + 1] as f32 / 32768.0;
        let r1 = src[next * 2 + 1] as f32 / 32768.0;
        out.push(l0 * (1.0 - frac) + l1 * frac);
        out.push(r0 * (1.0 - frac) + r1 * frac);
    }
    out
}

#[cfg(windows)]
mod win_audio {
    use super::*;
    use std::collections::VecDeque;
    use std::time::Duration;
    use windows::Win32::Media::Audio::{
        eCapture, eCommunications, eConsole, eRender, IAudioCaptureClient, IAudioClient, IAudioRenderClient,
        IMMDeviceEnumerator, MMDeviceEnumerator, AUDCLNT_SHAREMODE_SHARED,
        AUDCLNT_STREAMFLAGS_LOOPBACK, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVE_FORMAT_PCM,
    };
    use windows::Win32::Media::KernelStreaming::WAVE_FORMAT_EXTENSIBLE;
    use windows::Win32::Media::Multimedia::WAVE_FORMAT_IEEE_FLOAT;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
        COINIT_MULTITHREADED,
    };

    // KSDATAFORMAT_SUBTYPE_IEEE_FLOAT = {00000003-0000-0010-8000-00AA00389B71}
    const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: windows::core::GUID =
        windows::core::GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

    unsafe fn format_info(fmt: *const WAVEFORMATEX) -> (u32, usize, bool, u16) {
        let rate = (*fmt).nSamplesPerSec;
        let ch = (*fmt).nChannels.max(1) as usize;
        let bits = (*fmt).wBitsPerSample;
        let tag = (*fmt).wFormatTag;
        let is_float = if tag == WAVE_FORMAT_IEEE_FLOAT as u16 {
            true
        } else if tag == WAVE_FORMAT_EXTENSIBLE as u16 && (*fmt).cbSize >= 22 {
            let ext = &*(fmt as *const WAVEFORMATEXTENSIBLE);
            let sub = ext.SubFormat;
            sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
        } else {
            tag != WAVE_FORMAT_PCM as u16 && bits == 32
        };
        (rate, ch, is_float, bits)
    }

    /// `voice = false`: audio del sistema (loopback). `voice = true`: micrófono, que solo se abre
    /// mientras `enabled` está activo (así Windows no muestra el micrófono en uso de más).
    pub fn spawn_capture(
        stop_rx: watch::Receiver<bool>,
        enabled: Arc<AtomicBool>,
        audio_tx: mpsc::Sender<DataPacket>,
        voice: bool,
        codec: AudioCodecSel,
    ) {
        std::thread::spawn(move || unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let mut seq = 0u64;
            let mut packer = Packer::new(codec, voice);
            let (rate, flags, seq_flag) = if voice {
                (VOICE_SAMPLE_RATE, 0, VOICE_SEQ_FLAG)
            } else {
                (TARGET_SAMPLE_RATE, AUDCLNT_STREAMFLAGS_LOOPBACK, 0)
            };

            while !*stop_rx.borrow() {
                if voice && !enabled.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(150));
                    continue;
                }
                let mut retry_sleep = Duration::from_millis(800);
                if let Ok(enumerator) =
                    CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
                {
                    let endpoint = if voice {
                        enumerator.GetDefaultAudioEndpoint(eCapture, eCommunications)
                    } else {
                        enumerator.GetDefaultAudioEndpoint(eRender, eConsole)
                    };
                    if let Ok(device) = endpoint {
                        if let Ok(client) = device.Activate::<IAudioClient>(CLSCTX_ALL, None) {
                            if let Ok(fmt_ptr) = client.GetMixFormat() {
                                let (src_rate, src_ch, is_float, bits) = format_info(fmt_ptr);
                                let init_ok = client
                                    .Initialize(
                                        AUDCLNT_SHAREMODE_SHARED,
                                        flags,
                                        400_000,
                                        0,
                                        fmt_ptr,
                                        None,
                                    )
                                    .is_ok();
                                CoTaskMemFree(Some(fmt_ptr as *const _));

                                if init_ok {
                                    if let Ok(cap) = client.GetService::<IAudioCaptureClient>() {
                                        if client.Start().is_ok() {
                                            let mut stereo_scratch = Vec::<f32>::with_capacity(2048);
                                            while !*stop_rx.borrow() {
                                                if voice && !enabled.load(Ordering::Relaxed) {
                                                    break;
                                                }
                                                std::thread::sleep(Duration::from_millis(16));
                                                let mut next_len = match cap.GetNextPacketSize() {
                                                    Ok(n) => n,
                                                    Err(_) => break,
                                                };
                                                while next_len > 0 {
                                                    let mut data_ptr = std::ptr::null_mut();
                                                    let mut num_frames = 0u32;
                                                    let mut flags = 0u32;
                                                    if cap
                                                        .GetBuffer(
                                                            &mut data_ptr,
                                                            &mut num_frames,
                                                            &mut flags,
                                                            None,
                                                            None,
                                                        )
                                                        .is_err()
                                                    {
                                                        break;
                                                    }
                                                    let silent_flag = (flags & 0x2) != 0;
                                                    if enabled.load(Ordering::Relaxed)
                                                        && !silent_flag
                                                        && !data_ptr.is_null()
                                                        && num_frames > 0
                                                    {
                                                        stereo_scratch.clear();
                                                        let nf = num_frames as usize;
                                                        if is_float && bits == 32 {
                                                            let sl = std::slice::from_raw_parts(
                                                                data_ptr as *const f32,
                                                                nf * src_ch,
                                                            );
                                                            for f in 0..nf {
                                                                let l = sl[f * src_ch];
                                                                let r = if src_ch > 1 {
                                                                    sl[f * src_ch + 1]
                                                                } else {
                                                                    l
                                                                };
                                                                stereo_scratch.push(l);
                                                                stereo_scratch.push(r);
                                                            }
                                                        } else if bits == 16 {
                                                            let sl = std::slice::from_raw_parts(
                                                                data_ptr as *const i16,
                                                                nf * src_ch,
                                                            );
                                                            for f in 0..nf {
                                                                let l = sl[f * src_ch] as f32 / 32768.0;
                                                                let r = if src_ch > 1 {
                                                                    sl[f * src_ch + 1] as f32 / 32768.0
                                                                } else {
                                                                    l
                                                                };
                                                                stereo_scratch.push(l);
                                                                stereo_scratch.push(r);
                                                            }
                                                        }
                                                    }
                                                    let _ = cap.ReleaseBuffer(num_frames);

                                                    if !stereo_scratch.is_empty()
                                                        && enabled.load(Ordering::Relaxed)
                                                    {
                                                        let pcm = resample_stereo_f32_to_i16(
                                                            &stereo_scratch,
                                                            src_rate,
                                                            rate,
                                                        );
                                                        if pcm.len() >= 16 && !is_silence(&pcm) {
                                                            if let Some((codec, payload)) = packer.pack(&pcm, rate) {
                                                                seq += 1;
                                                                let pkt = DataPacket::Audio(AudioPacket {
                                                                    seq: seq | seq_flag,
                                                                    sample_rate: rate,
                                                                    channels: 2,
                                                                    codec,
                                                                    payload,
                                                                });
                                                                let _ = audio_tx.try_send(pkt);
                                                            }
                                                        }
                                                        stereo_scratch.clear();
                                                    }

                                                    next_len = match cap.GetNextPacketSize() {
                                                        Ok(n) => n,
                                                        Err(_) => break,
                                                    };
                                                }
                                            }
                                            let _ = client.Stop();
                                            retry_sleep = Duration::from_millis(250);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                if !*stop_rx.borrow() {
                    std::thread::sleep(retry_sleep);
                }
            }
            CoUninitialize();
        });
    }

    pub fn spawn_player_thread(
        muted: Arc<AtomicBool>,
        stopped: Arc<AtomicBool>,
        rx: std::sync::mpsc::Receiver<PcmChunk>,
    ) {
        std::thread::spawn(move || unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            while !stopped.load(Ordering::Relaxed) {
                let enumerator = match CoCreateInstance::<_, IMMDeviceEnumerator>(
                    &MMDeviceEnumerator,
                    None,
                    CLSCTX_ALL,
                ) {
                    Ok(e) => e,
                    Err(_) => {
                        std::thread::sleep(Duration::from_millis(500));
                        continue;
                    }
                };
                let Ok(device) = enumerator.GetDefaultAudioEndpoint(eRender, eConsole) else {
                    std::thread::sleep(Duration::from_millis(500));
                    continue;
                };
                let Ok(client) = device.Activate::<IAudioClient>(CLSCTX_ALL, None) else {
                    std::thread::sleep(Duration::from_millis(500));
                    continue;
                };
                let Ok(fmt_ptr) = client.GetMixFormat() else {
                    std::thread::sleep(Duration::from_millis(500));
                    continue;
                };
                let (dst_rate, dst_ch, is_float, bits) = format_info(fmt_ptr);
                let init_ok = client
                    .Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 800_000, 0, fmt_ptr, None)
                    .is_ok();
                CoTaskMemFree(Some(fmt_ptr as *const _));
                if !init_ok {
                    std::thread::sleep(Duration::from_millis(500));
                    continue;
                }
                let Ok(buf_frames) = client.GetBufferSize() else {
                    continue;
                };
                let Ok(render) = client.GetService::<IAudioRenderClient>() else {
                    continue;
                };
                if client.Start().is_err() {
                    continue;
                }

                let mut queue = VecDeque::<f32>::with_capacity(48000);
                while !stopped.load(Ordering::Relaxed) {
                    match rx.recv_timeout(Duration::from_millis(10)) {
                        Ok(pkt) => {
                            if !muted.load(Ordering::Relaxed) {
                                let i16_pcm = pkt.pcm;
                                let f32_pcm =
                                    resample_stereo_i16_to_f32(&i16_pcm, pkt.sample_rate, dst_rate);
                                if queue.len() > (dst_rate as usize * 2 / 4) {
                                    queue.clear();
                                }
                                queue.extend(f32_pcm);
                            } else {
                                queue.clear();
                            }
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                    while let Ok(pkt) = rx.try_recv() {
                        if !muted.load(Ordering::Relaxed) {
                            let i16_pcm = pkt.pcm;
                            let f32_pcm =
                                resample_stereo_i16_to_f32(&i16_pcm, pkt.sample_rate, dst_rate);
                            if queue.len() > (dst_rate as usize * 2 / 4) {
                                queue.clear();
                            }
                            queue.extend(f32_pcm);
                        }
                    }

                    let queued_frames = queue.len() / 2;
                    if queued_frames == 0 {
                        continue;
                    }
                    let Ok(padding) = client.GetCurrentPadding() else {
                        break;
                    };
                    let avail = buf_frames.saturating_sub(padding) as usize;
                    let write_frames = queued_frames.min(avail);
                    if write_frames == 0 {
                        continue;
                    }
                    let Ok(out_ptr) = render.GetBuffer(write_frames as u32) else {
                        break;
                    };
                    if is_float && bits == 32 {
                        let out_sl = std::slice::from_raw_parts_mut(
                            out_ptr as *mut f32,
                            write_frames * dst_ch,
                        );
                        for f in 0..write_frames {
                            let l = queue.pop_front().unwrap_or(0.0);
                            let r = queue.pop_front().unwrap_or(l);
                            out_sl[f * dst_ch] = l;
                            if dst_ch > 1 {
                                out_sl[f * dst_ch + 1] = r;
                            }
                            for c in 2..dst_ch {
                                out_sl[f * dst_ch + c] = 0.0;
                            }
                        }
                    } else if bits == 16 {
                        let out_sl = std::slice::from_raw_parts_mut(
                            out_ptr as *mut i16,
                            write_frames * dst_ch,
                        );
                        for f in 0..write_frames {
                            let l = (queue.pop_front().unwrap_or(0.0).clamp(-1.0, 1.0) * 32767.0) as i16;
                            let r = (queue.pop_front().unwrap_or(0.0).clamp(-1.0, 1.0) * 32767.0) as i16;
                            out_sl[f * dst_ch] = l;
                            if dst_ch > 1 {
                                out_sl[f * dst_ch + 1] = r;
                            }
                            for c in 2..dst_ch {
                                out_sl[f * dst_ch + c] = 0;
                            }
                        }
                    }
                    let _ = render.ReleaseBuffer(write_frames as u32, 0);
                }
                let _ = client.Stop();
            }
            CoUninitialize();
        });
    }
}

#[cfg(target_os = "macos")]
mod mac_audio {
    use super::*;
    use std::ffi::c_void;
    use std::time::Duration;

    extern "C" {
        fn ad_mac_audio_player_create(sample_rate: u32, channels: u16) -> *mut c_void;
        fn ad_mac_audio_player_push(player: *mut c_void, samples: *const i16, sample_count: usize) -> bool;
        fn ad_mac_audio_player_destroy(player: *mut c_void);

        fn ad_mac_mic_create(sample_rate: u32, channels: u16) -> *mut c_void;
        fn ad_mac_mic_read(mic: *mut c_void, dst: *mut i16, max_samples: usize, timeout_ms: u32) -> usize;
        fn ad_mac_mic_destroy(mic: *mut c_void);

        fn ad_mac_sys_audio_create(sample_rate: u32, channels: u16) -> *mut c_void;
        fn ad_mac_sys_audio_read(cap: *mut c_void, dst: *mut i16, max_samples: usize, timeout_ms: u32) -> usize;
        fn ad_mac_sys_audio_destroy(cap: *mut c_void);
    }

    struct RawGuard {
        ptr: *mut c_void,
        destroy: unsafe extern "C" fn(*mut c_void),
    }

    impl Drop for RawGuard {
        fn drop(&mut self) {
            if !self.ptr.is_null() {
                unsafe { (self.destroy)(self.ptr) };
                self.ptr = std::ptr::null_mut();
            }
        }
    }

    pub fn spawn_capture(
        stop_rx: watch::Receiver<bool>,
        enabled: Arc<AtomicBool>,
        audio_tx: mpsc::Sender<DataPacket>,
        mic: bool,
        codec: AudioCodecSel,
    ) {
        let rate = if mic { VOICE_SAMPLE_RATE } else { TARGET_SAMPLE_RATE };
        let seq_flag = if mic { VOICE_SEQ_FLAG } else { 0 };
        let chunk_samples = (rate as usize / 50) * 2; // 20 ms stereo
        std::thread::spawn(move || {
            let mut seq = 0u64;
            let mut packer = Packer::new(codec, mic);
            let mut buf = vec![0i16; chunk_samples];
            while !*stop_rx.borrow() {
                if !enabled.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(80));
                    continue;
                }
                let raw = unsafe {
                    if mic {
                        ad_mac_mic_create(rate, 2)
                    } else {
                        ad_mac_sys_audio_create(rate, 2)
                    }
                };
                if raw.is_null() {
                    std::thread::sleep(Duration::from_millis(750));
                    continue;
                }
                let _guard = RawGuard {
                    ptr: raw,
                    destroy: if mic {
                        ad_mac_mic_destroy
                    } else {
                        ad_mac_sys_audio_destroy
                    },
                };
                while !*stop_rx.borrow() && enabled.load(Ordering::Relaxed) {
                    let n = unsafe {
                        if mic {
                            ad_mac_mic_read(raw, buf.as_mut_ptr(), buf.len(), 50)
                        } else {
                            ad_mac_sys_audio_read(raw, buf.as_mut_ptr(), buf.len(), 50)
                        }
                    };
                    if n >= 16 && !is_silence(&buf[..n]) {
                        if let Some((codec, payload)) = packer.pack(&buf[..n], rate) {
                            seq += 1;
                            let pkt = DataPacket::Audio(AudioPacket {
                                seq: seq | seq_flag,
                                sample_rate: rate,
                                channels: 2,
                                codec,
                                payload,
                            });
                            let _ = audio_tx.try_send(pkt);
                        }
                    }
                }
            }
        });
    }

    pub fn spawn_player_thread(
        muted: Arc<AtomicBool>,
        stopped: Arc<AtomicBool>,
        rx: std::sync::mpsc::Receiver<PcmChunk>,
    ) {
        std::thread::spawn(move || {
            let mut player: Option<RawGuard> = None;
            let mut cur_rate = 0u32;
            while !stopped.load(Ordering::Relaxed) {
                match rx.recv_timeout(Duration::from_millis(80)) {
                    Ok(pkt) => {
                        if muted.load(Ordering::Relaxed) || pkt.sample_rate == 0 {
                            continue;
                        }
                        if cur_rate != pkt.sample_rate || player.is_none() {
                            player = None;
                            let raw = unsafe { ad_mac_audio_player_create(pkt.sample_rate, 2) };
                            if raw.is_null() {
                                continue;
                            }
                            cur_rate = pkt.sample_rate;
                            player = Some(RawGuard {
                                ptr: raw,
                                destroy: ad_mac_audio_player_destroy,
                            });
                        }
                        let pcm = pkt.pcm;
                        if !pcm.is_empty() {
                            if let Some(ref g) = player {
                                unsafe {
                                    ad_mac_audio_player_push(g.ptr, pcm.as_ptr(), pcm.len());
                                }
                            }
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        });
    }
}

#[cfg(target_os = "linux")]
mod linux_audio {
    use super::*;
    use std::ffi::{c_char, c_int, c_void, CString};
    use std::sync::mpsc::Receiver;
    use std::time::Duration;

    const PA_STREAM_PLAYBACK: c_int = 1;
    const PA_STREAM_RECORD: c_int = 2;
    const PA_SAMPLE_S16LE: c_int = 3;

    #[repr(C)]
    struct PaSampleSpec {
        format: c_int,
        rate: u32,
        channels: u8,
    }

    #[repr(C)]
    struct PaBufferAttr {
        maxlength: u32,
        tlength: u32,
        prebuf: u32,
        minreq: u32,
        fragsize: u32,
    }

    #[repr(C)]
    struct PaSimple(c_void);

    extern "C" {
        fn pa_simple_new(
            server: *const c_char,
            name: *const c_char,
            dir: c_int,
            dev: *const c_char,
            stream_name: *const c_char,
            ss: *const PaSampleSpec,
            map: *const c_void,
            attr: *const PaBufferAttr,
            error: *mut c_int,
        ) -> *mut PaSimple;
        fn pa_simple_free(s: *mut PaSimple);
        fn pa_simple_read(
            s: *mut PaSimple,
            data: *mut c_void,
            bytes: usize,
            error: *mut c_int,
        ) -> c_int;
        fn pa_simple_write(
            s: *mut PaSimple,
            data: *const c_void,
            bytes: usize,
            error: *mut c_int,
        ) -> c_int;
        fn pa_simple_drain(s: *mut PaSimple, error: *mut c_int) -> c_int;
    }

    struct SimpleStream {
        raw: *mut PaSimple,
    }

    impl SimpleStream {
        fn open_record(dev: Option<&str>, rate: u32, stream_name: &str) -> Option<Self> {
            let app = CString::new("AgentDesk").ok()?;
            let sname = CString::new(stream_name).ok()?;
            let cdev = dev.and_then(|d| CString::new(d).ok());
            let dev_ptr = cdev.as_ref().map(|c| c.as_ptr()).unwrap_or(std::ptr::null());
            let ss = PaSampleSpec {
                format: PA_SAMPLE_S16LE,
                rate,
                channels: 2,
            };
            let chunk_bytes = ((rate / 50).max(128) * 4) as u32;
            let attr = PaBufferAttr {
                maxlength: chunk_bytes * 4,
                tlength: u32::MAX,
                prebuf: u32::MAX,
                minreq: u32::MAX,
                fragsize: chunk_bytes,
            };
            let mut err: c_int = 0;
            let raw = unsafe {
                pa_simple_new(
                    std::ptr::null(),
                    app.as_ptr(),
                    PA_STREAM_RECORD,
                    dev_ptr,
                    sname.as_ptr(),
                    &ss,
                    std::ptr::null(),
                    &attr,
                    &mut err,
                )
            };
            if raw.is_null() {
                None
            } else {
                Some(Self { raw })
            }
        }

        fn open_playback(rate: u32) -> Option<Self> {
            let app = CString::new("AgentDesk").ok()?;
            let sname = CString::new("Remote Audio").ok()?;
            let ss = PaSampleSpec {
                format: PA_SAMPLE_S16LE,
                rate,
                channels: 2,
            };
            // ~60 ms de buffer objetivo para baja latencia sin cortes.
            let target_bytes = ((rate * 60 / 1000).max(256) * 4) as u32;
            let attr = PaBufferAttr {
                maxlength: target_bytes * 3,
                tlength: target_bytes,
                prebuf: target_bytes / 2,
                minreq: target_bytes / 4,
                fragsize: u32::MAX,
            };
            let mut err: c_int = 0;
            let raw = unsafe {
                pa_simple_new(
                    std::ptr::null(),
                    app.as_ptr(),
                    PA_STREAM_PLAYBACK,
                    std::ptr::null(),
                    sname.as_ptr(),
                    &ss,
                    std::ptr::null(),
                    &attr,
                    &mut err,
                )
            };
            if raw.is_null() {
                None
            } else {
                Some(Self { raw })
            }
        }

        fn read_exact(&mut self, buf: &mut [i16]) -> bool {
            let mut err: c_int = 0;
            let bytes = std::mem::size_of_val(buf);
            unsafe { pa_simple_read(self.raw, buf.as_mut_ptr() as *mut c_void, bytes, &mut err) >= 0 }
        }

        fn write_all(&mut self, buf: &[i16]) -> bool {
            let mut err: c_int = 0;
            let bytes = std::mem::size_of_val(buf);
            unsafe { pa_simple_write(self.raw, buf.as_ptr() as *const c_void, bytes, &mut err) >= 0 }
        }
    }

    impl Drop for SimpleStream {
        fn drop(&mut self) {
            if !self.raw.is_null() {
                let mut err: c_int = 0;
                unsafe {
                    let _ = pa_simple_drain(self.raw, &mut err);
                    pa_simple_free(self.raw);
                }
                self.raw = std::ptr::null_mut();
            }
        }
    }

    pub fn spawn_capture(
        stop_rx: watch::Receiver<bool>,
        enabled: Arc<AtomicBool>,
        audio_tx: mpsc::Sender<DataPacket>,
        is_voice: bool,
        codec: AudioCodecSel,
    ) {
        std::thread::spawn(move || {
            let mut packer = Packer::new(codec, is_voice);
            let rate = if is_voice { VOICE_SAMPLE_RATE } else { TARGET_SAMPLE_RATE };
            let frames_per_chunk = (rate / 50) as usize; // 20 ms
            let mut pcm = vec![0i16; frames_per_chunk * 2];
            let mut seq: u64 = 1;
            let mut stream: Option<SimpleStream> = None;

            while !*stop_rx.borrow() {
                if !enabled.load(Ordering::Relaxed) {
                    if stream.is_some() {
                        stream = None;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                }

                if stream.is_none() {
                    let dev = if is_voice {
                        None
                    } else {
                        Some("@DEFAULT_MONITOR@")
                    };
                    let label = if is_voice { "AgentDesk Voice" } else { "AgentDesk System Audio" };
                    stream = SimpleStream::open_record(dev, rate, label);
                    if stream.is_none() {
                        std::thread::sleep(Duration::from_millis(400));
                        continue;
                    }
                }

                if let Some(s) = stream.as_mut() {
                    if !s.read_exact(&mut pcm) {
                        stream = None;
                        std::thread::sleep(Duration::from_millis(200));
                        continue;
                    }
                    if !is_silence(&pcm) {
                        if let Some((codec, encoded)) = packer.pack(&pcm, rate) {
                            let pkt_seq = if is_voice { seq | VOICE_SEQ_FLAG } else { seq };
                            let _ = audio_tx.try_send(DataPacket::Audio(AudioPacket {
                                seq: pkt_seq,
                                codec,
                                sample_rate: rate,
                                channels: 2,
                                payload: encoded,
                            }));
                            seq = seq.wrapping_add(1);
                        }
                    }
                }
            }
        });
    }

    pub fn spawn_player_thread(
        muted: Arc<AtomicBool>,
        stopped: Arc<AtomicBool>,
        rx: Receiver<PcmChunk>,
    ) {
        std::thread::spawn(move || {
            let mut stream: Option<SimpleStream> = None;
            let mut cur_rate = 0u32;

            while !stopped.load(Ordering::Relaxed) {
                match rx.recv_timeout(Duration::from_millis(100)) {
                    Ok(pkt) => {
                        if muted.load(Ordering::Relaxed) || pkt.sample_rate == 0 {
                            continue;
                        }
                        if stream.is_none() || cur_rate != pkt.sample_rate {
                            stream = SimpleStream::open_playback(pkt.sample_rate);
                            cur_rate = pkt.sample_rate;
                            if stream.is_none() {
                                continue;
                            }
                        }
                        let stereo = pkt.pcm;
                        if stereo.is_empty() {
                            continue;
                        }
                        if let Some(s) = stream.as_mut() {
                            if !s.write_all(&stereo) {
                                stream = None;
                            }
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        });
    }
}

pub fn spawn_audio_capture_worker(
    stop_rx: watch::Receiver<bool>,
    enabled: Arc<AtomicBool>,
    audio_tx: mpsc::Sender<DataPacket>,
) {
    spawn_audio_capture_worker_with(stop_rx, enabled, AudioCodecSel::new(), audio_tx);
}

/// Audio del equipo con el codec que diga `codec` (Opus cuando el visor lo anunció).
pub fn spawn_audio_capture_worker_with(
    stop_rx: watch::Receiver<bool>,
    enabled: Arc<AtomicBool>,
    codec: AudioCodecSel,
    audio_tx: mpsc::Sender<DataPacket>,
) {
    #[cfg(windows)]
    win_audio::spawn_capture(stop_rx, enabled, audio_tx, false, codec);

    #[cfg(target_os = "macos")]
    mac_audio::spawn_capture(stop_rx, enabled, audio_tx, false, codec);

    #[cfg(target_os = "linux")]
    linux_audio::spawn_capture(stop_rx, enabled, audio_tx, false, codec);

    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        let _ = (stop_rx, enabled, audio_tx, codec);
    }
}

/// Micrófono para la voz de la sesión: manda paquetes con `VOICE_SEQ_FLAG` mientras
/// `enabled` está activo. El dispositivo se abre y se cierra con `enabled`.
pub fn spawn_voice_capture_worker(
    stop_rx: watch::Receiver<bool>,
    enabled: Arc<AtomicBool>,
    audio_tx: mpsc::Sender<DataPacket>,
) {
    spawn_voice_capture_worker_with(stop_rx, enabled, AudioCodecSel::new(), audio_tx);
}

/// Micrófono con el codec que diga `codec` (Opus cuando el otro lado lo anunció).
pub fn spawn_voice_capture_worker_with(
    stop_rx: watch::Receiver<bool>,
    enabled: Arc<AtomicBool>,
    codec: AudioCodecSel,
    audio_tx: mpsc::Sender<DataPacket>,
) {
    #[cfg(windows)]
    win_audio::spawn_capture(stop_rx, enabled, audio_tx, true, codec);

    #[cfg(target_os = "macos")]
    mac_audio::spawn_capture(stop_rx, enabled, audio_tx, true, codec);

    #[cfg(target_os = "linux")]
    linux_audio::spawn_capture(stop_rx, enabled, audio_tx, true, codec);

    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        let _ = (stop_rx, enabled, audio_tx, codec);
    }
}

pub struct AudioPlayer {
    tx: SyncSender<PcmChunk>,
    muted: Arc<AtomicBool>,
    stopped: Arc<AtomicBool>,
    unpacker: std::sync::Mutex<Unpacker>,
}

impl AudioPlayer {
    pub fn new() -> Self {
        let (tx, rx) = sync_channel::<PcmChunk>(8);
        let muted = Arc::new(AtomicBool::new(false));
        let stopped = Arc::new(AtomicBool::new(false));

        #[cfg(windows)]
        win_audio::spawn_player_thread(muted.clone(), stopped.clone(), rx);
        #[cfg(target_os = "macos")]
        mac_audio::spawn_player_thread(muted.clone(), stopped.clone(), rx);
        #[cfg(target_os = "linux")]
        linux_audio::spawn_player_thread(muted.clone(), stopped.clone(), rx);
        #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
        let _ = rx;

        Self { tx, muted, stopped, unpacker: std::sync::Mutex::new(Unpacker::default()) }
    }

    pub fn set_muted(&self, mute: bool) {
        self.muted.store(mute, Ordering::Relaxed);
    }

    /// Reproduce un paquete (IMA-ADPCM u Opus). Opus se decodifica acá, en orden de
    /// llegada, porque cada trama depende de la anterior.
    pub fn push(&self, pkt: AudioPacket) {
        if self.muted.load(Ordering::Relaxed) || pkt.sample_rate == 0 {
            return;
        }
        let pcm = self.unpacker.lock().unwrap().unpack(&pkt);
        if !pcm.is_empty() {
            let _ = self.tx.try_send(PcmChunk { sample_rate: pkt.sample_rate, pcm });
        }
    }
}

impl Drop for AudioPlayer {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packer_switches_to_opus_and_unpacker_follows() {
        let sel = AudioCodecSel::new();
        let mut packer = Packer::new(sel.clone(), false);
        let mut unpacker = Unpacker::default();
        let rate = TARGET_SAMPLE_RATE;
        let block: Vec<i16> = (0..rate as usize / 50 * 2).map(|i| ((i as f32 * 0.05).sin() * 8000.0) as i16).collect();
        let (codec, payload) = packer.pack(&block, rate).unwrap();
        assert_eq!(codec, AudioCodec::ImaAdpcm);
        let adpcm_len = payload.len();
        sel.set_opus(true);
        let mut seq = 0;
        let mut total = 0;
        let mut opus_bytes = 0;
        for _ in 0..50 {
            if let Some((codec, payload)) = packer.pack(&block, rate) {
                assert_eq!(codec, AudioCodec::Opus);
                opus_bytes += payload.len();
                seq += 1;
                let pkt = AudioPacket { seq, sample_rate: rate, channels: 2, codec, payload };
                total += unpacker.unpack(&pkt).len();
            }
        }
        assert_eq!(total, block.len() * 50);
        assert!(opus_bytes / 50 < adpcm_len / 2, "opus {} vs adpcm {adpcm_len}", opus_bytes / 50);
        // Un paquete perdido: se rellena una trama de más.
        let (codec, payload) = packer.pack(&block, rate).unwrap();
        let pkt = AudioPacket { seq: seq + 2, sample_rate: rate, channels: 2, codec, payload };
        assert_eq!(unpacker.unpack(&pkt).len(), block.len() * 2);
    }

    /// Abre el micrófono real 3 s (necesita uno conectado):
    /// `cargo test -p agentdesk-capture voice_capture -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn voice_capture_produces_flagged_packets() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let (stop_tx, stop_rx) = watch::channel(false);
            let enabled = Arc::new(AtomicBool::new(true));
            let (tx, mut rx) = mpsc::channel(64);
            spawn_voice_capture_worker(stop_rx, enabled, tx);
            let mut n = 0;
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
            while let Ok(Some(DataPacket::Audio(p))) = tokio::time::timeout_at(deadline, rx.recv()).await {
                assert!(is_voice_packet(&p));
                assert_eq!(p.sample_rate, VOICE_SAMPLE_RATE);
                n += 1;
            }
            let _ = stop_tx.send(true);
            println!("voice packets in 3 s: {n}");
        });
    }

    #[test]
    fn ima_adpcm_stereo_roundtrip_preserves_waveform() {
        let mut pcm = Vec::with_capacity(960);
        for i in 0..480 {
            let t = i as f32 * 0.12;
            let l = (t.sin() * 14000.0) as i16;
            let r = ((t * 0.5).cos() * 10000.0) as i16;
            pcm.push(l);
            pcm.push(r);
        }
        assert!(!is_silence(&pcm));
        let enc = encode_ima_adpcm_stereo_i16(&pcm);
        assert!(enc.len() < pcm.len()); // ~4x smaller than i16 bytes
        let dec = decode_ima_adpcm_stereo_i16(&enc);
        assert_eq!(dec.len(), pcm.len());
        let max_steady_err = pcm[40..]
            .iter()
            .zip(dec[40..].iter())
            .map(|(a, b)| (*a as i32 - *b as i32).abs())
            .max()
            .unwrap();
        assert!(
            max_steady_err < 1600,
            "unexpected steady-state ADPCM distortion: {max_steady_err}"
        );
    }
}
