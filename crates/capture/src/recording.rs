//! Grabación de sesión en el visor: guarda el H.264 que ya llega del host, sin volver a
//! codificar, en MP4 fragmentado.
//!
//! MP4 fragmentado (`moov` vacío + un `moof`/`mdat` por segundo, aprox.) porque queda
//! reproducible aunque la app se cierre de golpe: lo escrito hasta el último fragmento se
//! ve en VLC, navegadores y el reproductor de Windows.
//!
//! Si el host cambia la resolución (otro monitor, ventana más chica) cambia el SPS y no se
//! puede seguir en el mismo archivo: se cierra y se abre `nombre-2.mp4`, `nombre-3.mp4`…
//!
//! Solo video. La grabación la pide el visor y la acepta la persona frente al equipo
//! (`RECORD_REQUEST_ACTION`); este módulo no sabe de consentimientos.

use agentdesk_protocol::{FrameEncoding, VideoFrame};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

/// Escala de tiempo del video (la habitual para H.264).
const TIMESCALE: u32 = 90_000;
/// Se cierra un fragmento al llegar a esto o en el próximo cuadro clave después de 1 s.
const FRAGMENT_MAX_MS: u64 = 2_000;
const FRAGMENT_MIN_MS: u64 = 1_000;
/// Pantalla quieta: el host no manda cuadros. Un cuadro dura como mucho esto en el archivo.
const MAX_FRAME_MS: u64 = 10_000;

/// NAL unidades de un cuadro Annex B (sin los códigos de inicio).
pub fn split_annexb(data: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut i = 0;
    let mut start: Option<usize> = None;
    while i + 3 <= data.len() {
        let sc3 = data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1;
        let sc4 = i + 4 <= data.len() && data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 0 && data[i + 3] == 1;
        if sc3 || sc4 {
            if let Some(s) = start {
                let mut end = i;
                // Ceros de relleno antes del próximo código de inicio.
                while end > s && data[end - 1] == 0 {
                    end -= 1;
                }
                if end > s {
                    out.push(&data[s..end]);
                }
            }
            i += if sc4 { 4 } else { 3 };
            start = Some(i);
        } else {
            i += 1;
        }
    }
    if let Some(s) = start {
        if s < data.len() {
            out.push(&data[s..]);
        }
    }
    out
}

fn nal_type(nal: &[u8]) -> u8 {
    nal.first().map(|b| b & 0x1F).unwrap_or(0)
}

struct Sample {
    ts_ms: u64,
    data: Vec<u8>,
    sync: bool,
}

struct Segment {
    out: BufWriter<File>,
    path: PathBuf,
    sps: Vec<u8>,
    seq: u32,
    /// Tiempo de inicio del fragmento en curso (en `TIMESCALE`).
    decode_time: u64,
    frag: Vec<(Sample, u32)>,
    frag_start_ms: u64,
    pending: Option<Sample>,
    frames: u64,
    first_ms: u64,
    last_ms: u64,
}

#[derive(Debug, Clone, Default)]
pub struct RecordingSummary {
    pub files: Vec<PathBuf>,
    pub frames: u64,
    pub duration_ms: u64,
    pub bytes: u64,
}

pub struct Mp4Recorder {
    base: PathBuf,
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
    seg: Option<Segment>,
    summary: RecordingSummary,
    /// Cuadros descartados esperando el primer cuadro clave (o porque no son H.264).
    pub skipped: u64,
}

impl Mp4Recorder {
    /// `path`: archivo de la primera parte (`.mp4`). No crea nada hasta el primer cuadro clave.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { base: path.into(), sps: None, pps: None, seg: None, summary: RecordingSummary::default(), skipped: 0 }
    }

    /// Ya se está escribiendo (llegó el primer cuadro clave).
    pub fn started(&self) -> bool {
        self.seg.is_some()
    }

    pub fn current_file(&self) -> Option<&Path> {
        self.seg.as_ref().map(|s| s.path.as_path())
    }

    pub fn push(&mut self, vf: &VideoFrame) -> std::io::Result<()> {
        if vf.encoding != FrameEncoding::H264AnnexB {
            self.skipped += 1;
            return Ok(());
        }
        let nals = split_annexb(&vf.payload);
        let mut idr = false;
        let mut avcc = Vec::with_capacity(vf.payload.len() + 16);
        let mut new_sps = None;
        for nal in &nals {
            match nal_type(nal) {
                7 => new_sps = Some(nal.to_vec()),
                8 => self.pps = Some(nal.to_vec()),
                9 => {} // delimitador de unidad de acceso: no va en MP4
                t => {
                    if t == 5 {
                        idr = true;
                    }
                    avcc.extend_from_slice(&(nal.len() as u32).to_be_bytes());
                    avcc.extend_from_slice(nal);
                }
            }
        }
        if let Some(sps) = new_sps {
            self.sps = Some(sps);
        }
        if avcc.is_empty() {
            return Ok(());
        }
        // Cambió la resolución: archivo nuevo desde este cuadro clave.
        let sps_changed = self.seg.as_ref().is_some_and(|s| Some(&s.sps) != self.sps.as_ref());
        if self.seg.is_none() || (sps_changed && idr) {
            if !idr || self.sps.is_none() || self.pps.is_none() {
                self.skipped += 1;
                return Ok(());
            }
            if let Some(seg) = self.seg.take() {
                self.close(seg)?;
            }
            let n = self.summary.files.len() + 1;
            let path = if n == 1 { self.base.clone() } else { numbered(&self.base, n) };
            self.seg = Some(open_segment(path, self.sps.clone().unwrap(), self.pps.as_ref().unwrap(), vf)?);
        }
        let seg = self.seg.as_mut().unwrap();
        let sample = Sample { ts_ms: vf.timestamp_ms, data: avcc, sync: idr };
        seg.frames += 1;
        seg.last_ms = vf.timestamp_ms;
        if let Some(prev) = seg.pending.take() {
            let ms = sample.ts_ms.saturating_sub(prev.ts_ms).clamp(1, MAX_FRAME_MS);
            let dur = (ms * TIMESCALE as u64 / 1000) as u32;
            let flush = !seg.frag.is_empty()
                && (prev.ts_ms.saturating_sub(seg.frag_start_ms) >= FRAGMENT_MAX_MS
                    || (prev.sync && prev.ts_ms.saturating_sub(seg.frag_start_ms) >= FRAGMENT_MIN_MS));
            if flush {
                write_fragment(seg)?;
            }
            if seg.frag.is_empty() {
                seg.frag_start_ms = prev.ts_ms;
            }
            seg.frag.push((prev, dur));
        }
        seg.pending = Some(sample);
        Ok(())
    }

    /// Cierra el archivo (escribe lo que quedaba) y devuelve el resumen.
    pub fn finish(mut self) -> std::io::Result<RecordingSummary> {
        if let Some(seg) = self.seg.take() {
            self.close(seg)?;
        }
        Ok(self.summary)
    }

    fn close(&mut self, mut seg: Segment) -> std::io::Result<()> {
        if let Some(last) = seg.pending.take() {
            // Último cuadro: dura lo que el anterior, o 1/30 s.
            let dur = seg.frag.last().map(|(_, d)| *d).unwrap_or(TIMESCALE / 30);
            seg.frag.push((last, dur));
        }
        if !seg.frag.is_empty() {
            write_fragment(&mut seg)?;
        }
        seg.out.flush()?;
        let bytes = seg.out.get_ref().metadata().map(|m| m.len()).unwrap_or(0);
        self.summary.files.push(seg.path.clone());
        self.summary.frames += seg.frames;
        self.summary.duration_ms += seg.last_ms.saturating_sub(seg.first_ms);
        self.summary.bytes += bytes;
        Ok(())
    }
}

fn numbered(base: &Path, n: usize) -> PathBuf {
    let stem = base.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "grabacion".into());
    let ext = base.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_else(|| "mp4".into());
    base.with_file_name(format!("{stem}-{n}.{ext}"))
}

// ---------------------------------------------------------------------- cajas MP4

fn bx(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(body.len() + 8);
    v.extend_from_slice(&((body.len() + 8) as u32).to_be_bytes());
    v.extend_from_slice(kind);
    v.extend_from_slice(body);
    v
}

fn full(kind: &[u8; 4], version: u8, flags: u32, body: &[u8]) -> Vec<u8> {
    let mut b = Vec::with_capacity(body.len() + 4);
    b.push(version);
    b.extend_from_slice(&flags.to_be_bytes()[1..]);
    b.extend_from_slice(body);
    bx(kind, &b)
}

const MATRIX: [u32; 9] = [0x0001_0000, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000];

fn be32(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&x.to_be_bytes());
}
fn be16(v: &mut Vec<u8>, x: u16) {
    v.extend_from_slice(&x.to_be_bytes());
}

fn init_segment(width: u16, height: u16, sps: &[u8], pps: &[u8]) -> Vec<u8> {
    let mut ftyp = Vec::new();
    ftyp.extend_from_slice(b"isom");
    be32(&mut ftyp, 0x200);
    for b in [b"isom", b"iso6", b"avc1", b"mp41"] {
        ftyp.extend_from_slice(b);
    }

    let mut mvhd = Vec::new();
    be32(&mut mvhd, 0); // creación
    be32(&mut mvhd, 0); // modificación
    be32(&mut mvhd, 1000);
    be32(&mut mvhd, 0); // duración: la dan los fragmentos
    be32(&mut mvhd, 0x0001_0000);
    be16(&mut mvhd, 0x0100);
    mvhd.extend_from_slice(&[0u8; 10]);
    for m in MATRIX {
        be32(&mut mvhd, m);
    }
    mvhd.extend_from_slice(&[0u8; 24]);
    be32(&mut mvhd, 2);

    let mut tkhd = Vec::new();
    be32(&mut tkhd, 0);
    be32(&mut tkhd, 0);
    be32(&mut tkhd, 1); // track 1
    be32(&mut tkhd, 0);
    be32(&mut tkhd, 0); // duración
    tkhd.extend_from_slice(&[0u8; 8]);
    be16(&mut tkhd, 0); // capa
    be16(&mut tkhd, 0); // grupo alternativo
    be16(&mut tkhd, 0); // volumen (video)
    be16(&mut tkhd, 0);
    for m in MATRIX {
        be32(&mut tkhd, m);
    }
    be32(&mut tkhd, (width as u32) << 16);
    be32(&mut tkhd, (height as u32) << 16);

    let mut mdhd = Vec::new();
    be32(&mut mdhd, 0);
    be32(&mut mdhd, 0);
    be32(&mut mdhd, TIMESCALE);
    be32(&mut mdhd, 0);
    be16(&mut mdhd, 0x55C4); // "und"
    be16(&mut mdhd, 0);

    let mut hdlr = Vec::new();
    be32(&mut hdlr, 0);
    hdlr.extend_from_slice(b"vide");
    hdlr.extend_from_slice(&[0u8; 12]);
    hdlr.extend_from_slice(b"AgentDesk video\0");

    let vmhd = full(b"vmhd", 0, 1, &[0u8; 8]);
    let mut dref = Vec::new();
    be32(&mut dref, 1);
    dref.extend(full(b"url ", 0, 1, &[]));
    let dinf = bx(b"dinf", &full(b"dref", 0, 0, &dref));

    let mut avcc = vec![1, sps.get(1).copied().unwrap_or(66), sps.get(2).copied().unwrap_or(0), sps.get(3).copied().unwrap_or(31), 0xFF, 0xE1];
    be16(&mut avcc, sps.len() as u16);
    avcc.extend_from_slice(sps);
    avcc.push(1);
    be16(&mut avcc, pps.len() as u16);
    avcc.extend_from_slice(pps);

    let mut avc1 = vec![0u8; 6];
    be16(&mut avc1, 1); // índice de referencia de datos
    avc1.extend_from_slice(&[0u8; 16]);
    be16(&mut avc1, width);
    be16(&mut avc1, height);
    be32(&mut avc1, 0x0048_0000);
    be32(&mut avc1, 0x0048_0000);
    be32(&mut avc1, 0);
    be16(&mut avc1, 1);
    let mut name = [0u8; 32];
    let label = b"AgentDesk H.264";
    name[0] = label.len() as u8;
    name[1..=label.len()].copy_from_slice(label);
    avc1.extend_from_slice(&name);
    be16(&mut avc1, 0x0018);
    be16(&mut avc1, 0xFFFF);
    avc1.extend(bx(b"avcC", &avcc));

    let mut stsd = Vec::new();
    be32(&mut stsd, 1);
    stsd.extend(bx(b"avc1", &avc1));
    let empty_count = 0u32.to_be_bytes();
    let mut stsz = Vec::new();
    be32(&mut stsz, 0);
    be32(&mut stsz, 0);
    let stbl = bx(
        b"stbl",
        &[
            full(b"stsd", 0, 0, &stsd),
            full(b"stts", 0, 0, &empty_count),
            full(b"stsc", 0, 0, &empty_count),
            full(b"stsz", 0, 0, &stsz),
            full(b"stco", 0, 0, &empty_count),
        ]
        .concat(),
    );
    let minf = bx(b"minf", &[vmhd, dinf, stbl].concat());
    let mdia = bx(b"mdia", &[full(b"mdhd", 0, 0, &mdhd), full(b"hdlr", 0, 0, &hdlr), minf].concat());
    let trak = bx(b"trak", &[full(b"tkhd", 0, 3, &tkhd), mdia].concat());
    let mut trex = Vec::new();
    for x in [1u32, 1, 0, 0, 0] {
        be32(&mut trex, x);
    }
    let mvex = bx(b"mvex", &full(b"trex", 0, 0, &trex));
    let moov = bx(b"moov", &[full(b"mvhd", 0, 0, &mvhd), trak, mvex].concat());
    [bx(b"ftyp", &ftyp), moov].concat()
}

fn open_segment(path: PathBuf, sps: Vec<u8>, pps: &[u8], vf: &VideoFrame) -> std::io::Result<Segment> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut out = BufWriter::with_capacity(1 << 20, File::create(&path)?);
    out.write_all(&init_segment(vf.width.min(u16::MAX as u32) as u16, vf.height.min(u16::MAX as u32) as u16, &sps, pps))?;
    out.flush()?;
    Ok(Segment {
        out,
        path,
        sps,
        seq: 0,
        decode_time: 0,
        frag: Vec::new(),
        frag_start_ms: vf.timestamp_ms,
        pending: None,
        frames: 0,
        first_ms: vf.timestamp_ms,
        last_ms: vf.timestamp_ms,
    })
}

fn write_fragment(seg: &mut Segment) -> std::io::Result<()> {
    let samples = std::mem::take(&mut seg.frag);
    seg.seq += 1;
    let mut mfhd = Vec::new();
    be32(&mut mfhd, seg.seq);
    let tfhd = full(b"tfhd", 0, 0x02_0000, &1u32.to_be_bytes());
    let tfdt = full(b"tfdt", 1, 0, &seg.decode_time.to_be_bytes());
    // trun: offset de datos + duración, tamaño y banderas por muestra.
    let trun_len = 8 + 4 + 4 + samples.len() * 12 + 4;
    let traf_len = 8 + tfhd.len() + tfdt.len() + trun_len;
    let moof_len = 8 + 16 + traf_len;
    let mut trun = Vec::new();
    be32(&mut trun, samples.len() as u32);
    be32(&mut trun, (moof_len + 8) as u32);
    let mut payload = 0usize;
    for (s, dur) in &samples {
        be32(&mut trun, *dur);
        be32(&mut trun, s.data.len() as u32);
        be32(&mut trun, if s.sync { 0x0200_0000 } else { 0x0101_0000 });
        payload += s.data.len();
        seg.decode_time += *dur as u64;
    }
    let trun = full(b"trun", 0, 0x0701, &trun);
    let traf = bx(b"traf", &[tfhd, tfdt, trun].concat());
    let moof = bx(b"moof", &[full(b"mfhd", 0, 0, &mfhd), traf].concat());
    debug_assert_eq!(moof.len(), moof_len);
    seg.out.write_all(&moof)?;
    seg.out.write_all(&((payload + 8) as u32).to_be_bytes())?;
    seg.out.write_all(b"mdat")?;
    for (s, _) in &samples {
        seg.out.write_all(&s.data)?;
    }
    // Cada fragmento queda en disco: si la app se cierra, el archivo sirve hasta acá.
    seg.out.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(ts: u64, idr: bool, w: u32) -> VideoFrame {
        let mut p = Vec::new();
        if idr {
            p.extend_from_slice(&[0, 0, 0, 1, 0x67, 0x42, 0x00, 0x1F, (w / 16) as u8, 0xAA]);
            p.extend_from_slice(&[0, 0, 0, 1, 0x68, 0xCE, 0x3C, 0x80]);
            p.extend_from_slice(&[0, 0, 1, 0x65, 1, 2, 3, 4, 5]);
        } else {
            p.extend_from_slice(&[0, 0, 0, 1, 0x09, 0xF0, 0, 0, 1, 0x41, 9, 9, 9]);
        }
        VideoFrame { seq: ts, timestamp_ms: ts, width: w, height: 720, encoding: FrameEncoding::H264AnnexB, payload: p }
    }

    /// Recorre las cajas de primer nivel y devuelve sus tipos.
    fn top_boxes(data: &[u8]) -> Vec<String> {
        let mut out = Vec::new();
        let mut i = 0;
        while i + 8 <= data.len() {
            let len = u32::from_be_bytes(data[i..i + 4].try_into().unwrap()) as usize;
            out.push(String::from_utf8_lossy(&data[i + 4..i + 8]).into_owned());
            assert!(len >= 8 && i + len <= data.len(), "caja mal cerrada en {i}");
            i += len;
        }
        assert_eq!(i, data.len());
        out
    }

    /// Verificación con un H.264 real (con delimitadores AUD):
    /// `ffmpeg -f lavfi -i testsrc=size=1280x720:rate=30 -t 5 -c:v libx264 -bsf:v h264_metadata=aud=insert -g 60 -f h264 in.h264`
    /// `AGENTDESK_H264_IN=in.h264 AGENTDESK_MP4_OUT=out.mp4 cargo test -p agentdesk-capture real_h264 -- --ignored`
    /// y después `ffprobe -count_frames out.mp4`.
    #[test]
    #[ignore]
    fn real_h264_to_mp4() {
        let input = std::fs::read(std::env::var("AGENTDESK_H264_IN").unwrap()).unwrap();
        let out = PathBuf::from(std::env::var("AGENTDESK_MP4_OUT").unwrap());
        // Corta el flujo en unidades de acceso en cada AUD (tipo 9).
        let mut cuts = Vec::new();
        let mut i = 0;
        while i + 4 < input.len() {
            if input[i..].starts_with(&[0, 0, 0, 1]) && input[i + 4] & 0x1F == 9 {
                cuts.push(i);
            }
            i += 1;
        }
        cuts.push(input.len());
        let mut rec = Mp4Recorder::new(&out);
        for (n, w) in cuts.windows(2).enumerate() {
            let vf = VideoFrame {
                seq: n as u64,
                timestamp_ms: 1000 + n as u64 * 33,
                width: 1280,
                height: 720,
                encoding: FrameEncoding::H264AnnexB,
                payload: input[w[0]..w[1]].to_vec(),
            };
            rec.push(&vf).unwrap();
        }
        let sum = rec.finish().unwrap();
        eprintln!("{sum:?}");
    }

    #[test]
    fn splits_annexb() {
        let nals = split_annexb(&[0, 0, 0, 1, 0x67, 1, 0, 0, 1, 0x68, 2, 0, 0, 0, 0, 1, 0x65, 3]);
        assert_eq!(nals, vec![&[0x67, 1][..], &[0x68, 2][..], &[0x65, 3][..]]);
    }

    #[test]
    fn writes_fragmented_mp4_and_rotates_on_resolution_change() {
        let dir = std::env::temp_dir().join(format!("agentdesk-rec-{}", std::process::id()));
        let path = dir.join("sesion.mp4");
        let mut rec = Mp4Recorder::new(&path);
        // Antes del primer cuadro clave no se escribe nada.
        rec.push(&frame(0, false, 1280)).unwrap();
        assert!(!rec.started());
        let mut ts = 100;
        for i in 0..90 {
            rec.push(&frame(ts, i % 30 == 0, 1280)).unwrap();
            ts += 33;
        }
        // Otro monitor: SPS nuevo.
        for i in 0..10 {
            rec.push(&frame(ts, i == 0, 1920)).unwrap();
            ts += 33;
        }
        let sum = rec.finish().unwrap();
        assert_eq!(sum.files.len(), 2);
        assert_eq!(sum.frames, 100);
        assert!(sum.duration_ms > 2900, "{}", sum.duration_ms);
        let a = std::fs::read(&sum.files[0]).unwrap();
        let boxes = top_boxes(&a);
        assert_eq!(&boxes[..2], &["ftyp", "moov"]);
        assert!(boxes.iter().filter(|b| *b == "moof").count() >= 2);
        assert_eq!(boxes.iter().filter(|b| *b == "moof").count(), boxes.iter().filter(|b| *b == "mdat").count());
        assert!(sum.files[1].to_string_lossy().ends_with("sesion-2.mp4"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
