//! Sound for the large view's playback (M6): a video's first audio stream,
//! or an audio file, from a time, at 1x forward only (faster and reverse
//! play silent pictures).
//!
//! ffmpeg decodes from the time asked to 32-bit float PCM at the output
//! device's rate and channel count; a reader thread feeds a lock-free ring
//! the device's callback drains. The callback counts what it plays, so
//! `clock` says how far the sound has got, and the large view times its
//! pictures by it: the sound never skips to keep up with the pictures,
//! the pictures follow the sound.
//!
//! Native rather than the webview's `<audio>`: ffmpeg reads anything, while
//! WebKitGTK's codecs depend on the GStreamer plugins installed. Here, not
//! in wtf-core: thumbd builds static for the server, with no sound library.

use std::io::Read;
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use wtf_core::tools::Tools;

/// Decoded sound held ahead of the device: enough to ride out a slow read,
/// little enough that a stop is a stop.
const AHEAD_SECS: f32 = 0.5;

/// Where the sound has got, for `Audio::clock`. Shared with the device's
/// callback, so only atomics.
#[derive(Default)]
struct Shared {
    /// Volume, 0..1, as f32 bits (0 when muted).
    gain: AtomicU32,
    /// Playing now: which `play` (0: none).
    playing: AtomicU64,
    /// Where it started, in milliseconds (f64 bits), and the frames played
    /// since, at `rate`.
    from: AtomicU64,
    played: AtomicU64,
    rate: AtomicU32,
}

enum Cmd {
    Play { path: PathBuf, from: f64, id: u64, done: mpsc::Sender<Result<(), String>> },
    Stop,
}

pub struct Audio {
    tx: Mutex<mpsc::Sender<Cmd>>,
    shared: Arc<Shared>,
    next: AtomicU64,
}

impl Audio {
    /// The sound thread; nothing touches the device until `play`.
    pub fn start(tools: Tools) -> Audio {
        let (tx, rx) = mpsc::channel();
        let shared = Arc::new(Shared::default());
        shared.gain.store(1f32.to_bits(), Ordering::Relaxed);
        let s = shared.clone();
        std::thread::Builder::new()
            .name("wtf-audio".into())
            .spawn(move || run(rx, &s, &tools))
            .expect("audio thread");
        Audio { tx: Mutex::new(tx), shared, next: AtomicU64::new(1) }
    }

    /// Play `path`'s sound from `from` seconds, instead of whatever was
    /// playing. Returns once it's started (or couldn't be).
    pub fn play(&self, path: PathBuf, from: f64) -> Result<(), String> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (done, answer) = mpsc::channel();
        self.send(Cmd::Play { path, from: from.max(0.0), id, done });
        answer.recv_timeout(Duration::from_secs(10)).map_err(|_| "the sound didn't start".to_owned())?
    }

    pub fn stop(&self) {
        self.send(Cmd::Stop);
    }

    /// Seconds into the file the sound has reached, while it plays (before
    /// its first samples reach the device: where it starts).
    pub fn clock(&self) -> Option<f64> {
        let s = &self.shared;
        if s.playing.load(Ordering::Acquire) == 0 {
            return None;
        }
        let rate = f64::from(s.rate.load(Ordering::Relaxed).max(1));
        let from = f64::from_bits(s.from.load(Ordering::Relaxed)) / 1000.0;
        Some(from + s.played.load(Ordering::Relaxed) as f64 / rate)
    }

    pub fn set_volume(&self, volume: f32, muted: bool) {
        let g = if muted { 0.0 } else { volume.clamp(0.0, 1.0) };
        // Perceived loudness is roughly logarithmic: a squared slider
        // spreads its travel more evenly.
        self.shared.gain.store((g * g).to_bits(), Ordering::Relaxed);
    }

    fn send(&self, cmd: Cmd) {
        let _ = self.tx.lock().unwrap_or_else(|e| e.into_inner()).send(cmd);
    }
}

fn run(rx: mpsc::Receiver<Cmd>, shared: &Arc<Shared>, tools: &Tools) {
    let mut current: Option<Playing> = None;
    for cmd in rx {
        // The old sound stops before the next starts.
        current = None;
        shared.playing.store(0, Ordering::Release);
        if let Cmd::Play { path, from, id, done } = cmd {
            let started = Playing::start(tools, &path, from, id, shared);
            let _ = done.send(started.as_ref().map(|_| ()).map_err(Clone::clone));
            current = started.ok();
        }
    }
    drop(current);
}

/// One sound playing: the device's stream, and the ffmpeg feeding it.
struct Playing {
    stream: cpal::Stream,
    child: Child,
    stop: Arc<AtomicBool>,
}

impl Drop for Playing {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.stream.pause();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Playing {
    fn start(
        tools: &Tools,
        path: &PathBuf,
        from: f64,
        id: u64,
        shared: &Arc<Shared>,
    ) -> Result<Playing, String> {
        let device = cpal::default_host().default_output_device().ok_or("no sound output")?;
        let config = device.default_output_config().map_err(|e| format!("sound output: {e}"))?;
        let (rate, channels) = (config.sample_rate(), config.channels());
        let mut child = decoder(tools, path, from, rate, channels)?;
        let out = child.stdout.take().ok_or("no ffmpeg output")?;
        let (producer, consumer) =
            rtrb::RingBuffer::<f32>::new((rate as f32 * f32::from(channels) * AHEAD_SECS) as usize);
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        std::thread::Builder::new()
            .name("wtf-audio-read".into())
            .spawn(move || feed(out, producer, &s))
            .map_err(|e| e.to_string())?;

        shared.from.store((from * 1000.0).to_bits(), Ordering::Relaxed);
        shared.played.store(0, Ordering::Relaxed);
        shared.rate.store(rate, Ordering::Relaxed);
        let stream_config: cpal::StreamConfig = config.into();
        let stream = match config.sample_format() {
            SampleFormat::F32 => build::<f32>(&device, &stream_config, consumer, shared),
            SampleFormat::I16 => build::<i16>(&device, &stream_config, consumer, shared),
            SampleFormat::U16 => build::<u16>(&device, &stream_config, consumer, shared),
            SampleFormat::I32 => build::<i32>(&device, &stream_config, consumer, shared),
            SampleFormat::F64 => build::<f64>(&device, &stream_config, consumer, shared),
            other => Err(format!("sound output format {other} isn't supported")),
        };
        let stream = match stream {
            Ok(s) => s,
            Err(e) => {
                stop.store(true, Ordering::Relaxed);
                let _ = child.kill();
                let _ = child.wait();
                return Err(e);
            }
        };
        stream.play().map_err(|e| format!("sound output: {e}"))?;
        shared.playing.store(id, Ordering::Release);
        Ok(Playing { stream, child, stop })
    }
}

/// ffmpeg decoding `path`'s first audio stream from `from` seconds, as
/// interleaved little-endian f32 at `rate` and `channels` on stdout.
fn decoder(tools: &Tools, path: &PathBuf, from: f64, rate: u32, channels: u16) -> Result<Child, String> {
    let mut cmd = tools.ffmpeg()?;
    if from > 0.0 {
        cmd.arg("-ss").arg(format!("{from:.3}"));
    }
    cmd.arg("-i").arg(path);
    cmd.args(["-vn", "-sn", "-dn", "-map", "0:a:0", "-f", "f32le"]);
    cmd.arg("-ac").arg(channels.to_string()).arg("-ar").arg(rate.to_string()).arg("-");
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("can't run ffmpeg: {e}"))
}

/// Move ffmpeg's samples into the ring until it ends or the sound stops.
fn feed(mut out: impl Read, mut ring: rtrb::Producer<f32>, stop: &AtomicBool) {
    let mut buf = vec![0u8; 64 << 10];
    // Bytes of a sample split across two reads.
    let mut carry: Vec<u8> = Vec::with_capacity(4);
    while !stop.load(Ordering::Relaxed) {
        let n = match out.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        let mut bytes = &buf[..n];
        if !carry.is_empty() {
            let need = 4 - carry.len();
            let take = need.min(bytes.len());
            carry.extend_from_slice(&bytes[..take]);
            bytes = &bytes[take..];
            if carry.len() == 4 {
                let v = f32::from_le_bytes([carry[0], carry[1], carry[2], carry[3]]);
                carry.clear();
                if !push(&mut ring, v, stop) {
                    return;
                }
            }
        }
        let (whole, rest) = bytes.as_chunks::<4>();
        for b in whole {
            if !push(&mut ring, f32::from_le_bytes(*b), stop) {
                return;
            }
        }
        carry.extend_from_slice(rest);
    }
}

/// Into the ring, waiting while it's full; false once the sound stopped.
fn push(ring: &mut rtrb::Producer<f32>, v: f32, stop: &AtomicBool) -> bool {
    loop {
        if ring.push(v).is_ok() {
            return true;
        }
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn build<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    mut ring: rtrb::Consumer<f32>,
    shared: &Arc<Shared>,
) -> Result<cpal::Stream, String> {
    let channels = u64::from(config.channels.max(1));
    let s = shared.clone();
    device
        .build_output_stream(
            *config,
            move |data: &mut [T], _| {
                let gain = f32::from_bits(s.gain.load(Ordering::Relaxed));
                let mut got = 0u64;
                for out in data.iter_mut() {
                    let v = match ring.pop() {
                        Ok(v) => {
                            got += 1;
                            v
                        }
                        // Not decoded yet, or the end: silence, and the
                        // clock waits.
                        Err(_) => 0.0,
                    };
                    *out = T::from_sample(v * gain);
                }
                s.played.fetch_add(got / channels, Ordering::Relaxed);
            },
            |e| eprintln!("wtf: sound: {e}"),
            None,
        )
        .map_err(|e| format!("sound output: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_split_across_reads_come_out_whole() {
        let values: Vec<f32> = (0..1000).map(|i| i as f32 * 0.001 - 0.5).collect();
        let bytes: Vec<u8> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
        // Reads of 7 bytes: every sample straddles a boundary sometimes.
        struct Dribble(Vec<u8>, usize);
        impl Read for Dribble {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let n = (self.0.len() - self.1).min(7).min(buf.len());
                buf[..n].copy_from_slice(&self.0[self.1..self.1 + n]);
                self.1 += n;
                Ok(n)
            }
        }
        let (producer, mut consumer) = rtrb::RingBuffer::new(4096);
        feed(Dribble(bytes, 0), producer, &AtomicBool::new(false));
        let got: Vec<f32> = std::iter::from_fn(|| consumer.pop().ok()).collect();
        assert_eq!(got, values);
    }

    #[test]
    fn ffmpeg_decodes_from_a_time() {
        let tools = Tools::find();
        let dir = std::env::temp_dir().join(format!("wtf-audio-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("ramp.wav");
        // Silent for 1 s, then a full-scale tone.
        let Ok(mut make) = tools.ffmpeg() else {
            eprintln!("skipping: no ffmpeg");
            return;
        };
        make.args(["-y", "-f", "lavfi", "-i", "sine=f=440:d=2,volume='if(lt(t,1),0,8)':eval=frame"])
            .arg(&wav);
        wtf_core::tools::run(make, Duration::from_secs(30)).unwrap();
        let mut pcm = Vec::new();
        let mut child = decoder(&tools, &wav, 1.0, 48000, 2).unwrap();
        child.stdout.take().unwrap().read_to_end(&mut pcm).unwrap();
        child.wait().unwrap();
        let samples: Vec<f32> = pcm.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
        assert!((samples.len() as f64 / 96000.0 - 1.0).abs() < 0.05, "one second left: {}", samples.len());
        let loud = samples[..9600].iter().fold(0f32, |m, v| m.max(v.abs()));
        assert!(loud > 0.5, "from 1 s it's the tone, at once: peak {loud}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
