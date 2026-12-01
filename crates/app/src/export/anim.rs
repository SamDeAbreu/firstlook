//! Animation encoders, fed frame by frame on their own thread: animated
//! GIF (looping), and H.264 in MP4 (OpenH264 built from source).

use egui::ColorImage;
use std::path::{Path, PathBuf};
use std::sync::mpsc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnimFormat {
    Gif,
    Mp4,
}

impl AnimFormat {
    pub const ALL: [AnimFormat; 2] = [AnimFormat::Mp4, AnimFormat::Gif];

    pub fn label(self) -> &'static str {
        match self {
            AnimFormat::Gif => "GIF (loops; 256 colors, large)",
            AnimFormat::Mp4 => "MP4 (H.264, best quality)",
        }
    }

    pub fn ext(self) -> &'static str {
        match self {
            AnimFormat::Gif => "gif",
            AnimFormat::Mp4 => "mp4",
        }
    }
}

/// A running encoder: send frames, then `finish`.
pub struct Encoder {
    tx: Option<mpsc::Sender<ColorImage>>,
    handle: Option<std::thread::JoinHandle<Result<(), String>>>,
}

impl Encoder {
    pub fn start(format: AnimFormat, path: PathBuf, fps: f32) -> Encoder {
        let (tx, rx) = mpsc::channel::<ColorImage>();
        let handle = std::thread::Builder::new()
            .name("animation-encoder".into())
            .spawn(move || match format {
                AnimFormat::Gif => encode_gif(&path, fps, rx),
                AnimFormat::Mp4 => encode_mp4(&path, fps, rx),
            })
            .ok();
        Encoder {
            tx: Some(tx),
            handle,
        }
    }

    pub fn push(&self, frame: ColorImage) -> bool {
        self.tx.as_ref().is_some_and(|t| t.send(frame).is_ok())
    }

    /// Close the stream and wait for the file to be written.
    pub fn finish(mut self) -> Result<(), String> {
        drop(self.tx.take());
        match self.handle.take() {
            Some(h) => h.join().map_err(|_| "the encoder crashed".to_string())?,
            None => Err("could not start the encoder".into()),
        }
    }
}

fn rgba(img: &ColorImage) -> Vec<u8> {
    img.pixels
        .iter()
        .flat_map(|c| c.to_srgba_unmultiplied())
        .collect()
}

fn encode_gif(path: &Path, fps: f32, rx: mpsc::Receiver<ColorImage>) -> Result<(), String> {
    use image::codecs::gif::{GifEncoder, Repeat};
    let file = std::fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut enc = GifEncoder::new_with_speed(std::io::BufWriter::new(file), 10);
    enc.set_repeat(Repeat::Infinite)
        .map_err(|e| e.to_string())?;
    let delay = image::Delay::from_numer_denom_ms(1000, fps.max(0.1).round() as u32);
    for img in rx {
        let [w, h] = img.size;
        let buf = image::RgbaImage::from_raw(w as u32, h as u32, rgba(&img)).ok_or("bad frame")?;
        enc.encode_frame(image::Frame::from_parts(buf, 0, 0, delay))
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Split an Annex B stream into NAL units (without start codes).
fn nal_units(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut out = Vec::new();
    for (k, &s) in starts.iter().enumerate() {
        let mut e = starts.get(k + 1).map(|n| n - 3).unwrap_or(data.len());
        // A four-byte start code leaves a zero before the next one.
        while e > s && data[e - 1] == 0 && starts.get(k + 1).is_some() {
            e -= 1;
        }
        if e > s {
            out.push(&data[s..e]);
        }
    }
    out
}

fn encode_mp4(path: &Path, fps: f32, rx: mpsc::Receiver<ColorImage>) -> Result<(), String> {
    use openh264::encoder::{
        BitRate, Complexity, Encoder as H264, EncoderConfig, FrameRate, IntraFramePeriod, QpRange,
        RateControlMode, VuiConfig,
    };
    use openh264::formats::{RgbSliceU8, YUVBuffer};
    let fps = fps.clamp(1.0, 60.0);
    let mut first: Option<(usize, usize)> = None;
    let mut enc: Option<H264> = None;
    let mut samples: Vec<(Vec<u8>, bool)> = Vec::new();
    let (mut sps, mut pps) = (None::<Vec<u8>>, None::<Vec<u8>>);
    for img in rx {
        // H.264 needs even sides; every frame keeps the first one's size.
        let (w, h) = *first.get_or_insert((img.size[0] & !1, img.size[1] & !1));
        if w < 16 || h < 16 {
            return Err("the pane is too small to encode".into());
        }
        let mut rgb = Vec::with_capacity(w * h * 3);
        for y in 0..h {
            for x in 0..w {
                let c = if x < img.size[0] && y < img.size[1] {
                    img.pixels[y * img.size[0] + x].to_srgba_unmultiplied()
                } else {
                    [0, 0, 0, 255]
                };
                rgb.extend_from_slice(&c[..3]);
            }
        }
        let yuv = YUVBuffer::from_rgb8_source(RgbSliceU8::new(&rgb, (w, h)));
        if enc.is_none() {
            // Colormapped fields are full of fine detail: allow about one
            // bit per pixel per frame, and cap the quantizer so the encoder
            // never trades sharpness away (QP 24 and finer is close to
            // visually lossless). The colors are BT.601 limited range, as
            // converted here, and signalled so players decode them so.
            let bps = ((w * h) as f32 * fps * 1.0).clamp(1_000_000.0, 80_000_000.0) as u32;
            let config = EncoderConfig::new()
                .bitrate(BitRate::from_bps(bps))
                .max_frame_rate(FrameRate::from_hz(fps))
                .rate_control_mode(RateControlMode::Quality)
                .qp(QpRange::new(8, 24))
                .complexity(Complexity::High)
                .vui(VuiConfig::bt601())
                .skip_frames(false)
                .intra_frame_period(IntraFramePeriod::from_num_frames((fps * 2.0) as u32));
            enc = Some(
                H264::with_api_config(openh264::OpenH264API::from_source(), config)
                    .map_err(|e| e.to_string())?,
            );
        }
        let stream = enc
            .as_mut()
            .unwrap()
            .encode(&yuv)
            .map_err(|e| e.to_string())?
            .to_vec();
        let mut sample = Vec::new();
        let mut sync = false;
        for nal in nal_units(&stream) {
            match nal[0] & 0x1f {
                7 => sps = Some(nal.to_vec()),
                8 => pps = Some(nal.to_vec()),
                t => {
                    sync |= t == 5;
                    sample.extend_from_slice(&(nal.len() as u32).to_be_bytes());
                    sample.extend_from_slice(nal);
                }
            }
        }
        if !sample.is_empty() {
            samples.push((sample, sync));
        }
    }
    let ((w, h), sps, pps) = match (first, sps, pps) {
        (Some(d), Some(s), Some(p)) => (d, s, p),
        _ => return Err("no frames were encoded".into()),
    };
    // Mux: 1/fps per frame on a millisecond-ish timescale.
    let timescale = (fps * 1000.0).round() as u32;
    let file = std::fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let config = mp4::Mp4Config {
        major_brand: str::parse("isom").unwrap(),
        minor_version: 512,
        compatible_brands: vec![
            str::parse("isom").unwrap(),
            str::parse("iso2").unwrap(),
            str::parse("avc1").unwrap(),
            str::parse("mp41").unwrap(),
        ],
        timescale,
    };
    let mut mw = mp4::Mp4Writer::write_start(std::io::BufWriter::new(file), &config)
        .map_err(|e| e.to_string())?;
    mw.add_track(&mp4::TrackConfig {
        track_type: mp4::TrackType::Video,
        timescale,
        language: "und".into(),
        media_conf: mp4::MediaConfig::AvcConfig(mp4::AvcConfig {
            width: w as u16,
            height: h as u16,
            seq_param_set: sps,
            pic_param_set: pps,
        }),
    })
    .map_err(|e| e.to_string())?;
    let dur = 1000u32;
    for (k, (bytes, sync)) in samples.into_iter().enumerate() {
        mw.write_sample(
            1,
            &mp4::Mp4Sample {
                start_time: k as u64 * dur as u64,
                duration: dur,
                rendering_offset: 0,
                is_sync: sync,
                bytes: mp4::Bytes::from(bytes),
            },
        )
        .map_err(|e| e.to_string())?;
    }
    mw.write_end().map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Color32;

    fn frames(n: usize) -> Vec<ColorImage> {
        (0..n)
            .map(|k| {
                let mut img = ColorImage::filled([64, 48], Color32::from_rgb(20, 30, 40));
                for y in 0..48 {
                    img.pixels[y * 64 + (k * 7) % 64] = Color32::YELLOW;
                }
                img
            })
            .collect()
    }

    #[test]
    fn nal_splitting() {
        let s = [
            0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x65, 9,
        ];
        let n = nal_units(&s);
        assert_eq!(n, vec![&[0x67, 1, 2][..], &[0x68, 3][..], &[0x65, 9][..]]);
    }

    #[test]
    fn gif_and_mp4_files() {
        let dir = std::env::temp_dir().join(format!("fl-anim-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for f in AnimFormat::ALL {
            let path = dir.join(format!("t.{}", f.ext()));
            let enc = Encoder::start(f, path.clone(), 6.0);
            for fr in frames(12) {
                assert!(enc.push(fr));
            }
            enc.finish().unwrap();
            let bytes = std::fs::read(&path).unwrap();
            match f {
                AnimFormat::Gif => assert!(bytes.starts_with(b"GIF89a")),
                AnimFormat::Mp4 => {
                    assert_eq!(&bytes[4..8], b"ftyp");
                    let r = mp4::Mp4Reader::read_header(
                        std::io::Cursor::new(&bytes),
                        bytes.len() as u64,
                    )
                    .unwrap();
                    let t = r.tracks().values().next().unwrap();
                    assert_eq!(t.sample_count(), 12);
                    assert_eq!((t.width(), t.height()), (64, 48));
                }
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod quality {
    /// Encode the PNG frames in `FIRSTLOOK_ANIM_FRAMES` to MP4 and GIF in
    /// `FIRSTLOOK_ANIM_OUT` (for checking quality by eye or with ffmpeg):
    /// `cargo test --release -p firstlook-app anim_quality -- --ignored`
    #[test]
    #[ignore]
    fn anim_quality() {
        let dir = std::env::var("FIRSTLOOK_ANIM_FRAMES").expect("frames dir");
        let out = std::path::PathBuf::from(std::env::var("FIRSTLOOK_ANIM_OUT").expect("out dir"));
        let mut files: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|e| e == "png"))
            .collect();
        files.sort();
        files.truncate(24);
        for (fmt, name) in [
            (super::AnimFormat::Mp4, "q.mp4"),
            (super::AnimFormat::Gif, "q.gif"),
        ] {
            let t = std::time::Instant::now();
            let enc = super::Encoder::start(fmt, out.join(name), 8.0);
            for f in &files {
                let img = image::open(f).unwrap().to_rgba8();
                let (w, h) = img.dimensions();
                enc.push(egui::ColorImage::from_rgba_unmultiplied(
                    [w as usize, h as usize],
                    &img,
                ));
            }
            enc.finish().unwrap();
            println!(
                "{name}: {:.1} s, {} bytes",
                t.elapsed().as_secs_f64(),
                std::fs::metadata(out.join(name)).unwrap().len()
            );
        }
    }
}
