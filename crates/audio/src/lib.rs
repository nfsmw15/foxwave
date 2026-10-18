//! Audio engine: capture -> noise suppression -> voice activation -> Opus,
//! and Opus -> per-speaker jitter buffer -> mixer -> playback.
//!
//! Internally everything runs mono at 48 kHz with 20 ms frames; device
//! streams are converted at the edges.

mod dsp;

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};

use dsp::{rms_db, Resampler};

pub const SAMPLE_RATE: u32 = 48_000;
pub const FRAME_SAMPLES: usize = 960; // 20 ms
/// Mark set on the last packet of a transmission.
pub const FLAG_END: u8 = 1;
/// Speaker slot used to play back one's own voice in loopback mode.
const LOOPBACK_ID: u32 = u32::MAX;

/// Start playback once this many frames are buffered (absorbs network jitter).
const JITTER_PRIME_FRAMES: usize = 2;
/// Drop audio beyond this to keep latency bounded.
const JITTER_MAX_FRAMES: usize = 8;
/// Keep transmitting this long after voice activity drops below the threshold.
const VAD_HANGOVER: Duration = Duration::from_millis(400);
const MAX_OPUS_PACKET: usize = 1275;
/// Speakers decoded at once; packets from further ones are dropped, so a
/// misbehaving server can't make us allocate decoders without end.
const MAX_SPEAKERS: usize = 64;
const DEFAULT_BITRATE: u32 = 32_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransmitMode {
    VoiceActivation,
    PushToTalk,
    Continuous,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AudioSettings {
    /// Device ids as returned by [`list_devices`]; `None` uses the system default.
    pub input_device: Option<String>,
    pub output_device: Option<String>,
    pub mode: TransmitMode,
    pub vad_threshold_db: f32,
    pub noise_suppression: bool,
    /// Removes our own playback from the microphone signal (speakers instead of a headset).
    pub echo_cancellation: bool,
    /// Evens out microphone loudness automatically.
    pub auto_gain: bool,
    pub input_gain: f32,
    pub output_volume: f32,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            input_device: None,
            output_device: None,
            mode: TransmitMode::VoiceActivation,
            vad_threshold_db: -45.0,
            noise_suppression: true,
            echo_cancellation: true,
            auto_gain: false,
            input_gain: 1.0,
            output_volume: 1.0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Default)]
pub struct DeviceList {
    pub inputs: Vec<DeviceInfo>,
    pub outputs: Vec<DeviceInfo>,
}

pub fn list_devices() -> DeviceList {
    let host = cpal::default_host();
    let describe = |d: cpal::Device| {
        let id = d.id().ok()?.to_string();
        let name = d.description().map(|x| x.name().to_string()).unwrap_or_else(|_| id.clone());
        Some(DeviceInfo { id, name })
    };
    DeviceList {
        inputs: host
            .input_devices()
            .map(|it| it.filter_map(describe).collect())
            .unwrap_or_default(),
        outputs: host
            .output_devices()
            .map(|it| it.filter_map(describe).collect())
            .unwrap_or_default(),
    }
}

/// An encoded 20 ms frame ready to send.
pub struct EncodedFrame<'a> {
    pub seq: u16,
    pub flags: u8,
    pub opus: &'a [u8],
}

/// Settings the audio threads read on every frame.
struct Controls {
    mode: Mutex<TransmitMode>,
    vad_threshold_db: AtomicF32,
    noise_suppression: AtomicBool,
    input_gain: AtomicF32,
    output_volume: AtomicF32,
    ptt: AtomicBool,
    muted: AtomicBool,
    deafened: AtomicBool,
    /// Loudness of the last captured frame, for level meters.
    input_level_db: AtomicF32,
    transmitting: AtomicBool,
    /// Play encoded frames locally instead of sending them (microphone test).
    loopback: AtomicBool,
    /// Server echo test: send even while muted.
    echo_test: AtomicBool,
    echo_cancellation: AtomicBool,
    auto_gain: AtomicBool,
    /// Channel codec: music mode and Opus bitrate.
    codec_music: AtomicBool,
    codec_bitrate: AtomicU32,
    running: AtomicBool,
}

struct Speaker {
    decoder: opus::Decoder,
    queue: VecDeque<f32>,
    primed: bool,
    next_seq: Option<u16>,
    volume: f32,
}

impl Speaker {
    fn new(volume: f32) -> anyhow::Result<Self> {
        Ok(Self {
            decoder: opus::Decoder::new(SAMPLE_RATE, opus::Channels::Mono)?,
            queue: VecDeque::new(),
            primed: false,
            next_seq: None,
            volume,
        })
    }

    fn push(&mut self, seq: u16, flags: u8, payload: &[u8]) {
        let mut pcm = [0f32; FRAME_SAMPLES * 6];
        if let Some(expected) = self.next_seq {
            let gap = seq.wrapping_sub(expected);
            if gap >= 0x8000 {
                return; // late or duplicate packet
            }
            // Conceal a few lost frames; longer gaps are a new talk spurt.
            if gap > 0 && gap <= 3 {
                for i in 0..gap {
                    let last = i + 1 == gap;
                    // The packet after the gap carries FEC for the frame right before it.
                    let input: &[u8] = if last { payload } else { &[] };
                    if let Ok(n) = self.decoder.decode_float(input, &mut pcm[..FRAME_SAMPLES], last) {
                        self.queue.extend(&pcm[..n]);
                    }
                }
            }
        }
        self.next_seq = Some(seq.wrapping_add(1));
        if let Ok(n) = self.decoder.decode_float(payload, &mut pcm, false) {
            self.queue.extend(&pcm[..n]);
        }
        let max = JITTER_MAX_FRAMES * FRAME_SAMPLES;
        if self.queue.len() > max {
            let excess = self.queue.len() - JITTER_PRIME_FRAMES * FRAME_SAMPLES;
            self.queue.drain(..excess);
        }
        if flags & FLAG_END != 0 {
            // Flush what's buffered even if we never reached the priming level.
            self.primed = true;
            self.next_seq = None;
        } else if self.queue.len() >= JITTER_PRIME_FRAMES * FRAME_SAMPLES {
            self.primed = true;
        }
    }
}

#[derive(Default)]
struct Playback {
    speakers: HashMap<u32, Speaker>,
    volumes: HashMap<u32, f32>,
}

impl Playback {
    fn push(&mut self, from: u32, seq: u16, flags: u8, opus: &[u8]) {
        if !self.speakers.contains_key(&from) {
            if self.speakers.len() >= MAX_SPEAKERS {
                // Make room only by dropping speakers that went quiet.
                self.speakers.retain(|_, s| s.primed || !s.queue.is_empty());
                if self.speakers.len() >= MAX_SPEAKERS {
                    return;
                }
            }
            let volume = self.volumes.get(&from).copied().unwrap_or(1.0);
            match Speaker::new(volume) {
                Ok(s) => {
                    self.speakers.insert(from, s);
                }
                Err(e) => {
                    tracing::warn!("opus decoder: {e}");
                    return;
                }
            }
        }
        self.speakers.get_mut(&from).expect("inserted above").push(seq, flags, opus);
    }

    /// Mixes `out.len()` samples at 48 kHz.
    fn mix(&mut self, out: &mut [f32], master: f32) {
        out.fill(0.0);
        for sp in self.speakers.values_mut() {
            if !sp.primed {
                continue;
            }
            for o in out.iter_mut() {
                match sp.queue.pop_front() {
                    Some(s) => *o += s * sp.volume,
                    None => {
                        sp.primed = false; // underrun: rebuffer before resuming
                        break;
                    }
                }
            }
        }
        for o in out.iter_mut() {
            *o = (*o * master).clamp(-1.0, 1.0);
        }
    }
}

pub struct AudioEngine {
    controls: Arc<Controls>,
    playback: Arc<Mutex<Playback>>,
    threads: Vec<thread::JoinHandle<()>>,
}

impl AudioEngine {
    /// Opens the devices and starts processing. `on_frame` is called from the
    /// encoder thread for every frame that should be sent.
    pub fn start<F>(settings: &AudioSettings, on_frame: F) -> anyhow::Result<Self>
    where
        F: FnMut(EncodedFrame<'_>) + Send + 'static,
    {
        let controls = Arc::new(Controls {
            mode: Mutex::new(settings.mode),
            vad_threshold_db: AtomicF32::new(settings.vad_threshold_db),
            noise_suppression: AtomicBool::new(settings.noise_suppression),
            input_gain: AtomicF32::new(settings.input_gain),
            output_volume: AtomicF32::new(settings.output_volume),
            ptt: AtomicBool::new(false),
            muted: AtomicBool::new(false),
            deafened: AtomicBool::new(false),
            input_level_db: AtomicF32::new(-100.0),
            transmitting: AtomicBool::new(false),
            loopback: AtomicBool::new(false),
            echo_test: AtomicBool::new(false),
            echo_cancellation: AtomicBool::new(settings.echo_cancellation),
            auto_gain: AtomicBool::new(settings.auto_gain),
            codec_music: AtomicBool::new(false),
            codec_bitrate: AtomicU32::new(DEFAULT_BITRATE),
            running: AtomicBool::new(true),
        });
        let playback = Arc::new(Mutex::new(Playback::default()));
        let captured = Arc::new(Mutex::new(VecDeque::<f32>::new()));
        // What we play, as the echo canceller's reference (48 kHz mono).
        let rendered = Arc::new(Mutex::new(VecDeque::<f32>::new()));

        // cpal streams are not Send on every platform, so one thread owns them.
        let (ready_tx, ready_rx) = mpsc::channel();
        let device_thread = {
            let controls = controls.clone();
            let playback = playback.clone();
            let captured = captured.clone();
            let rendered = rendered.clone();
            let settings = settings.clone();
            thread::Builder::new().name("audio-devices".into()).spawn(move || {
                let streams = open_streams(&settings, &controls, &playback, &captured, &rendered);
                let ok = streams.is_ok();
                let _ = ready_tx.send(streams.as_ref().map(|_| ()).map_err(|e| format!("{e:#}")));
                if ok {
                    while controls.running.load(Ordering::Relaxed) {
                        thread::park_timeout(Duration::from_millis(200));
                    }
                }
                drop(streams);
            })?
        };
        match ready_rx.recv() {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return Err(anyhow!(e)),
            Err(_) => return Err(anyhow!("audio thread crashed")),
        }

        let encoder_thread = {
            let controls = controls.clone();
            let playback = playback.clone();
            thread::Builder::new()
                .name("audio-encoder".into())
                .spawn(move || encoder_loop(controls, captured, rendered, playback, on_frame))?
        };

        Ok(Self {
            controls,
            playback,
            threads: vec![device_thread, encoder_thread],
        })
    }

    /// Feeds a received voice packet into the speaker's jitter buffer.
    pub fn push_packet(&self, from: u32, seq: u16, flags: u8, opus: &[u8]) {
        if self.controls.deafened.load(Ordering::Relaxed) {
            return;
        }
        self.playback.lock().unwrap().push(from, seq, flags, opus);
    }

    /// Microphone test: hear yourself exactly as others would, nothing is sent.
    pub fn set_loopback(&self, on: bool) {
        self.controls.loopback.store(on, Ordering::Relaxed);
        if !on {
            self.playback.lock().unwrap().speakers.remove(&LOOPBACK_ID);
        }
    }

    pub fn remove_speaker(&self, id: u32) {
        self.playback.lock().unwrap().speakers.remove(&id);
    }

    pub fn set_user_volume(&self, id: u32, volume: f32) {
        let mut pb = self.playback.lock().unwrap();
        pb.volumes.insert(id, volume);
        if let Some(s) = pb.speakers.get_mut(&id) {
            s.volume = volume;
        }
    }

    /// Encoder settings of the current channel. Music mode uses Opus' full-band
    /// "audio" application and skips noise suppression, which would treat
    /// music as noise.
    pub fn set_codec(&self, music: bool, bitrate: u32) {
        self.controls.codec_music.store(music, Ordering::Relaxed);
        self.controls.codec_bitrate.store(bitrate, Ordering::Relaxed);
    }

    /// Server echo test: frames are sent even while muted; the server returns them to us only.
    pub fn set_echo_test(&self, on: bool) {
        self.controls.echo_test.store(on, Ordering::Relaxed);
    }

    pub fn set_ptt(&self, pressed: bool) {
        self.controls.ptt.store(pressed, Ordering::Relaxed);
    }

    pub fn set_muted(&self, muted: bool) {
        self.controls.muted.store(muted, Ordering::Relaxed);
    }

    pub fn set_deafened(&self, deafened: bool) {
        self.controls.deafened.store(deafened, Ordering::Relaxed);
        if deafened {
            self.playback.lock().unwrap().speakers.clear();
        }
    }

    /// Applies everything except device changes, which need a restart.
    pub fn apply(&self, s: &AudioSettings) {
        *self.controls.mode.lock().unwrap() = s.mode;
        self.controls.vad_threshold_db.store(s.vad_threshold_db);
        self.controls.noise_suppression.store(s.noise_suppression, Ordering::Relaxed);
        self.controls.echo_cancellation.store(s.echo_cancellation, Ordering::Relaxed);
        self.controls.auto_gain.store(s.auto_gain, Ordering::Relaxed);
        self.controls.input_gain.store(s.input_gain);
        self.controls.output_volume.store(s.output_volume);
    }

    pub fn input_level_db(&self) -> f32 {
        self.controls.input_level_db.load()
    }

    pub fn is_transmitting(&self) -> bool {
        self.controls.transmitting.load(Ordering::Relaxed)
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.controls.running.store(false, Ordering::Relaxed);
        for t in self.threads.drain(..) {
            t.thread().unpark();
            let _ = t.join();
        }
    }
}

fn find_device(host: &cpal::Host, id: Option<&str>, input: bool) -> anyhow::Result<cpal::Device> {
    if let Some(id) = id {
        if let Ok(parsed) = id.parse() {
            if let Some(d) = host.device_by_id(&parsed) {
                return Ok(d);
            }
        }
        tracing::warn!("audio device {id} not found, using default");
    }
    let d = if input {
        host.default_input_device()
    } else {
        host.default_output_device()
    };
    d.ok_or_else(|| anyhow!("kein {}gerät gefunden", if input { "Eingabe" } else { "Ausgabe" }))
}

fn open_streams(
    settings: &AudioSettings,
    controls: &Arc<Controls>,
    playback: &Arc<Mutex<Playback>>,
    captured: &Arc<Mutex<VecDeque<f32>>>,
    rendered: &Arc<Mutex<VecDeque<f32>>>,
) -> anyhow::Result<(cpal::Stream, cpal::Stream)> {
    let host = cpal::default_host();
    let input = find_device(&host, settings.input_device.as_deref(), true)?;
    let output = find_device(&host, settings.output_device.as_deref(), false)?;

    let in_cfg = input.default_input_config().context("Mikrofon-Konfiguration")?;
    let out_cfg = output.default_output_config().context("Lautsprecher-Konfiguration")?;
    let (in_stream_cfg, out_stream_cfg) = (stream_config(&in_cfg), stream_config(&out_cfg));

    let in_stream = match in_cfg.sample_format() {
        SampleFormat::F32 => build_input::<f32>(&input, in_stream_cfg, captured.clone()),
        SampleFormat::I16 => build_input::<i16>(&input, in_stream_cfg, captured.clone()),
        SampleFormat::I32 => build_input::<i32>(&input, in_stream_cfg, captured.clone()),
        SampleFormat::U16 => build_input::<u16>(&input, in_stream_cfg, captured.clone()),
        SampleFormat::F64 => build_input::<f64>(&input, in_stream_cfg, captured.clone()),
        f => Err(anyhow!("Mikrofon-Format {f:?} wird nicht unterstützt")),
    }?;
    let out_stream = match out_cfg.sample_format() {
        SampleFormat::F32 => build_output::<f32>(&output, out_stream_cfg, controls.clone(), playback.clone(), rendered.clone()),
        SampleFormat::I16 => build_output::<i16>(&output, out_stream_cfg, controls.clone(), playback.clone(), rendered.clone()),
        SampleFormat::I32 => build_output::<i32>(&output, out_stream_cfg, controls.clone(), playback.clone(), rendered.clone()),
        SampleFormat::U16 => build_output::<u16>(&output, out_stream_cfg, controls.clone(), playback.clone(), rendered.clone()),
        SampleFormat::F64 => build_output::<f64>(&output, out_stream_cfg, controls.clone(), playback.clone(), rendered.clone()),
        f => Err(anyhow!("Lautsprecher-Format {f:?} wird nicht unterstützt")),
    }?;
    in_stream.play().context("Mikrofon starten")?;
    out_stream.play().context("Lautsprecher starten")?;
    Ok((in_stream, out_stream))
}

/// Device default config with a fixed ~20 ms buffer where the device allows it.
/// Some backends (e.g. PipeWire via ALSA in remote sessions) default to buffers
/// so small that playback underruns constantly.
fn stream_config(supported: &cpal::SupportedStreamConfig) -> cpal::StreamConfig {
    let mut cfg = supported.config();
    if let cpal::SupportedBufferSize::Range { min, max } = *supported.buffer_size() {
        let want = cfg.sample_rate / 50;
        cfg.buffer_size = cpal::BufferSize::Fixed(want.clamp(min, max.max(min)));
    }
    cfg
}

/// Error callback that logs the first error and then at most one summary per 10 s.
fn throttled_error(what: &'static str) -> impl FnMut(cpal::Error) + Send + 'static {
    let mut last: Option<Instant> = None;
    let mut suppressed = 0u64;
    move |e| match last {
        Some(t) if t.elapsed() < Duration::from_secs(10) => suppressed += 1,
        _ => {
            if suppressed > 0 {
                tracing::warn!("{what}: {e} (+{suppressed} weitere in den letzten 10 s)");
            } else {
                tracing::warn!("{what}: {e}");
            }
            suppressed = 0;
            last = Some(Instant::now());
        }
    }
}

fn build_input<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    captured: Arc<Mutex<VecDeque<f32>>>,
) -> anyhow::Result<cpal::Stream>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let channels = config.channels.max(1) as usize;
    let mut resampler = Resampler::new(config.sample_rate, SAMPLE_RATE);
    let mut mono = Vec::new();
    let mut resampled = Vec::new();
    let stream = device.build_input_stream::<T, _, _>(
        config,
        move |data: &[T], _| {
            mono.clear();
            mono.extend(data.chunks(channels).map(|frame| {
                frame.iter().map(|s| f32::from_sample_(*s)).sum::<f32>() / channels as f32
            }));
            resampled.clear();
            resampler.process(&mono, &mut resampled);
            let mut buf = captured.lock().unwrap();
            buf.extend(&resampled);
            // Never let capture back up by more than half a second.
            let cap = SAMPLE_RATE as usize / 2;
            if buf.len() > cap {
                let excess = buf.len() - cap;
                buf.drain(..excess);
            }
        },
        throttled_error("Mikrofon"),
        None,
    )?;
    Ok(stream)
}

fn build_output<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    controls: Arc<Controls>,
    playback: Arc<Mutex<Playback>>,
    rendered: Arc<Mutex<VecDeque<f32>>>,
) -> anyhow::Result<cpal::Stream>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = config.channels.max(1) as usize;
    let mut resampler = Resampler::new(SAMPLE_RATE, config.sample_rate);
    let mut pending: VecDeque<f32> = VecDeque::new();
    let mut mixed = vec![0f32; 240];
    let mut resampled = Vec::new();
    let stream = device.build_output_stream::<T, _, _>(
        config,
        move |out: &mut [T], _| {
            let frames = out.len() / channels;
            while pending.len() < frames {
                let master = controls.output_volume.load();
                playback.lock().unwrap().mix(&mut mixed, master);
                feed_echo_reference(&controls, &rendered, &mixed);
                resampled.clear();
                resampler.process(&mixed, &mut resampled);
                pending.extend(&resampled);
            }
            for frame in out.chunks_mut(channels) {
                let s = pending.pop_front().unwrap_or(0.0);
                for o in frame {
                    *o = T::from_sample_(s);
                }
            }
        },
        throttled_error("Lautsprecher"),
        None,
    )?;
    Ok(stream)
}

/// Hands what we play to the echo canceller. Skipped during microphone tests:
/// there the "echo" is our own voice, which must not be cancelled.
fn feed_echo_reference(controls: &Controls, rendered: &Mutex<VecDeque<f32>>, mixed: &[f32]) {
    let testing = controls.loopback.load(Ordering::Relaxed) || controls.echo_test.load(Ordering::Relaxed);
    if !controls.echo_cancellation.load(Ordering::Relaxed) || testing {
        return;
    }
    let mut r = rendered.lock().unwrap();
    r.extend(mixed);
    let cap = SAMPLE_RATE as usize / 2;
    if r.len() > cap {
        let excess = r.len() - cap;
        r.drain(..excess);
    }
}

/// 10 ms at 48 kHz, the block size of the WebRTC audio processing.
const APM_FRAME: usize = 480;

/// WebRTC audio processing (echo cancellation, automatic gain) for the
/// microphone signal, rebuilt when the settings change.
struct CaptureProcessing {
    apm: Option<sonora::AudioProcessing>,
    state: (bool, bool),
    render_frame: Vec<f32>,
    out: Vec<f32>,
}

impl CaptureProcessing {
    fn new() -> Self {
        Self {
            apm: None,
            state: (false, false),
            render_frame: vec![0.0; APM_FRAME],
            out: vec![0.0; APM_FRAME],
        }
    }

    fn configure(&mut self, echo_cancellation: bool, auto_gain: bool) {
        if self.apm.is_some() && self.state == (echo_cancellation, auto_gain) {
            return;
        }
        self.state = (echo_cancellation, auto_gain);
        if !echo_cancellation && !auto_gain {
            self.apm = None;
            return;
        }
        use sonora::config::{AdaptiveDigital, EchoCanceller, GainController2, HighPassFilter};
        let config = sonora::Config {
            high_pass_filter: Some(HighPassFilter::default()),
            echo_canceller: echo_cancellation.then(EchoCanceller::default),
            gain_controller2: auto_gain.then(|| GainController2 {
                adaptive_digital: Some(AdaptiveDigital::default()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let stream = sonora::StreamConfig::new(SAMPLE_RATE, 1);
        self.apm = Some(
            sonora::AudioProcessing::builder()
                .config(config)
                .capture_config(stream)
                .render_config(stream)
                .build(),
        );
    }

    /// Processes 20 ms of microphone audio in place.
    fn process(&mut self, frame: &mut [f32], rendered: &Mutex<VecDeque<f32>>) {
        let Some(apm) = self.apm.as_mut() else {
            rendered.lock().unwrap().clear();
            return;
        };
        for chunk in frame.chunks_mut(APM_FRAME) {
            // One far-end block per near-end block, as WebRTC expects. If
            // playback ran ahead (bursty callbacks), catch up but keep one
            // block in reserve; if nothing is playing, feed silence so the
            // two streams stay aligned.
            {
                let mut r = rendered.lock().unwrap();
                while r.len() >= 3 * APM_FRAME {
                    for (d, s) in self.render_frame.iter_mut().zip(r.drain(..APM_FRAME)) {
                        *d = s;
                    }
                    let mut sink = [0f32; APM_FRAME];
                    let _ = apm.process_render_f32(&[&self.render_frame], &mut [&mut sink]);
                }
                if r.len() >= APM_FRAME {
                    for (d, s) in self.render_frame.iter_mut().zip(r.drain(..APM_FRAME)) {
                        *d = s;
                    }
                } else {
                    self.render_frame.fill(0.0);
                }
            }
            let mut sink = [0f32; APM_FRAME];
            let _ = apm.process_render_f32(&[&self.render_frame], &mut [&mut sink]);
            if apm.process_capture_f32(&[&*chunk], &mut [&mut self.out]).is_ok() {
                chunk.copy_from_slice(&self.out);
            }
        }
    }
}

fn encoder_loop<F>(
    controls: Arc<Controls>,
    captured: Arc<Mutex<VecDeque<f32>>>,
    rendered: Arc<Mutex<VecDeque<f32>>>,
    playback: Arc<Mutex<Playback>>,
    mut on_frame: F,
) where
    F: FnMut(EncodedFrame<'_>),
{
    let mut music = controls.codec_music.load(Ordering::Relaxed);
    let mut bitrate = controls.codec_bitrate.load(Ordering::Relaxed);
    let Some(mut encoder) = make_encoder(music, bitrate) else {
        return;
    };

    let mut denoiser = nnnoiseless::DenoiseState::new();
    let mut processing = CaptureProcessing::new();
    let mut frame = vec![0f32; FRAME_SAMPLES];
    let mut scratch = [0f32; nnnoiseless::DenoiseState::FRAME_SIZE];
    let mut packet = [0u8; MAX_OPUS_PACKET];
    let mut seq: u16 = 0;
    let mut last_voice: Option<Instant> = None;
    let mut was_sending = false;

    while controls.running.load(Ordering::Relaxed) {
        {
            let mut buf = captured.lock().unwrap();
            if buf.len() < FRAME_SAMPLES {
                drop(buf);
                thread::sleep(Duration::from_millis(5));
                continue;
            }
            for (dst, src) in frame.iter_mut().zip(buf.drain(..FRAME_SAMPLES)) {
                *dst = src;
            }
        }

        // Follow channel codec changes.
        let (want_music, want_bitrate) = (
            controls.codec_music.load(Ordering::Relaxed),
            controls.codec_bitrate.load(Ordering::Relaxed),
        );
        if want_music != music {
            if let Some(e) = make_encoder(want_music, want_bitrate) {
                encoder = e;
                (music, bitrate) = (want_music, want_bitrate);
            }
        } else if want_bitrate != bitrate {
            let _ = encoder.set_bitrate(opus::Bitrate::Bits(want_bitrate as i32));
            bitrate = want_bitrate;
        }

        let gain = controls.input_gain.load();
        frame.iter_mut().for_each(|s| *s *= gain);
        processing.configure(
            controls.echo_cancellation.load(Ordering::Relaxed),
            controls.auto_gain.load(Ordering::Relaxed),
        );
        processing.process(&mut frame, &rendered);
        if controls.noise_suppression.load(Ordering::Relaxed) && !music {
            // RNNoise works on 10 ms frames in 16-bit sample scale.
            for chunk in frame.chunks_mut(nnnoiseless::DenoiseState::FRAME_SIZE) {
                chunk.iter_mut().for_each(|s| *s *= 32768.0);
                denoiser.process_frame(&mut scratch, chunk);
                for (d, s) in chunk.iter_mut().zip(scratch.iter()) {
                    *d = s / 32768.0;
                }
            }
        }
        let level = rms_db(&frame);
        controls.input_level_db.store(level);

        let mode = *controls.mode.lock().unwrap();
        let wants = match mode {
            TransmitMode::Continuous => true,
            TransmitMode::PushToTalk => controls.ptt.load(Ordering::Relaxed),
            TransmitMode::VoiceActivation => {
                if level >= controls.vad_threshold_db.load() {
                    last_voice = Some(Instant::now());
                }
                last_voice.is_some_and(|t| t.elapsed() < VAD_HANGOVER)
            }
        };
        let loopback = controls.loopback.load(Ordering::Relaxed);
        // Muting must not silence the microphone tests.
        let testing = loopback || controls.echo_test.load(Ordering::Relaxed);
        let sending = wants && (testing || !controls.muted.load(Ordering::Relaxed));
        controls.transmitting.store(sending, Ordering::Relaxed);

        if sending || was_sending {
            let flags = if sending { 0 } else { FLAG_END };
            if !sending {
                frame.fill(0.0);
            }
            match encoder.encode_float(&frame, &mut packet) {
                Ok(n) if loopback => {
                    playback.lock().unwrap().push(LOOPBACK_ID, seq, flags, &packet[..n]);
                    seq = seq.wrapping_add(1);
                }
                Ok(n) => {
                    on_frame(EncodedFrame {
                        seq,
                        flags,
                        opus: &packet[..n],
                    });
                    seq = seq.wrapping_add(1);
                }
                Err(e) => tracing::warn!("opus encode: {e}"),
            }
            if !sending {
                let _ = encoder.reset_state();
            }
        }
        was_sending = sending;
    }
}

fn make_encoder(music: bool, bitrate: u32) -> Option<opus::Encoder> {
    let application = if music {
        opus::Application::Audio
    } else {
        opus::Application::Voip
    };
    let mut encoder = match opus::Encoder::new(SAMPLE_RATE, opus::Channels::Mono, application) {
        Ok(e) => e,
        Err(e) => {
            tracing::error!("opus encoder: {e}");
            return None;
        }
    };
    let _ = encoder.set_bitrate(opus::Bitrate::Bits(bitrate as i32));
    let _ = encoder.set_inband_fec(true);
    let _ = encoder.set_packet_loss_perc(10);
    Some(encoder)
}

/// f32 stored in an AtomicU32.
struct AtomicF32(AtomicU32);

impl AtomicF32 {
    fn new(v: f32) -> Self {
        Self(AtomicU32::new(v.to_bits()))
    }
    fn load(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }
    fn store(&self, v: f32) {
        self.0.store(v.to_bits(), Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_tone(enc: &mut opus::Encoder, i: usize) -> Vec<u8> {
        let frame: Vec<f32> = (0..FRAME_SAMPLES)
            .map(|n| ((i * FRAME_SAMPLES + n) as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.3)
            .collect();
        let mut out = [0u8; MAX_OPUS_PACKET];
        let n = enc.encode_float(&frame, &mut out).unwrap();
        out[..n].to_vec()
    }

    #[test]
    fn music_encoder_produces_larger_frames_at_high_bitrate() {
        let mut low = make_encoder(false, 8_000).unwrap();
        let mut high = make_encoder(true, 192_000).unwrap();
        let mut n_low = 0;
        let mut n_high = 0;
        for i in 0..10 {
            n_low += encode_tone(&mut low, i).len();
            n_high += encode_tone(&mut high, i).len();
        }
        assert!(n_high > n_low * 4, "low {n_low}, high {n_high}");
        assert!(n_high / 10 <= MAX_OPUS_PACKET);
    }

    /// Speech-like test signal: broadband noise with a syllable-rate envelope
    /// (pure tones are periodic and make echo path estimation ambiguous).
    fn voice_like(n: usize, _seed: f32) -> f32 {
        let mut x = (n as u64).wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        x ^= x >> 33;
        x = x.wrapping_mul(0xff51afd7ed558ccd);
        x ^= x >> 33;
        let noise = (x as u32 as f32 / u32::MAX as f32) * 2.0 - 1.0;
        let t = n as f32 / SAMPLE_RATE as f32;
        let env = 0.5 + 0.5 * (t * 4.0 * std::f32::consts::TAU).sin().abs();
        0.3 * env * noise
    }

    #[test]
    fn echo_canceller_removes_delayed_playback_from_microphone() {
        let rendered = Mutex::new(VecDeque::new());
        let mut p = CaptureProcessing::new();
        p.configure(true, false);
        let delay = 480; // 10 ms acoustic path
        let mut played = vec![0f32; delay];
        let (mut before, mut after) = (0f64, 0f64);
        for f in 0..300 {
            // 6 s of far-end audio; the microphone hears it attenuated and delayed.
            let block: Vec<f32> = (0..FRAME_SAMPLES).map(|i| voice_like(f * FRAME_SAMPLES + i, 0.0)).collect();
            rendered.lock().unwrap().extend(&block);
            played.extend(&block);
            let mut mic: Vec<f32> = played[f * FRAME_SAMPLES..f * FRAME_SAMPLES + FRAME_SAMPLES]
                .iter()
                .map(|s| s * 0.5)
                .collect();
            let echo: f64 = mic.iter().map(|s| (*s as f64).powi(2)).sum();
            p.process(&mut mic, &rendered);
            if f >= 200 {
                // Measure after the canceller has converged.
                before += echo;
                after += mic.iter().map(|s| (*s as f64).powi(2)).sum::<f64>();
            }
        }
        let reduction_db = 10.0 * (before / after.max(1e-12)).log10();
        eprintln!("echo reduction: {reduction_db:.1} dB");
        assert!(reduction_db > 30.0, "echo only reduced by {reduction_db:.1} dB");
    }

    #[test]
    fn jitter_buffer_primes_and_conceals_loss() {
        let mut enc = opus::Encoder::new(SAMPLE_RATE, opus::Channels::Mono, opus::Application::Voip).unwrap();
        let mut sp = Speaker::new(1.0).unwrap();
        sp.push(0, 0, &encode_tone(&mut enc, 0));
        assert!(!sp.primed, "one frame is not enough to start");
        // seq 1 lost; seq 2 arrives -> one concealed frame plus the real one
        sp.push(2, 0, &encode_tone(&mut enc, 2));
        assert!(sp.primed);
        assert_eq!(sp.queue.len(), 3 * FRAME_SAMPLES);
        // late packet is ignored
        sp.push(1, 0, &encode_tone(&mut enc, 1));
        assert_eq!(sp.queue.len(), 3 * FRAME_SAMPLES);
    }

    #[test]
    fn mixer_plays_and_rebuffers_on_underrun() {
        let mut enc = opus::Encoder::new(SAMPLE_RATE, opus::Channels::Mono, opus::Application::Voip).unwrap();
        let mut pb = Playback::default();
        let mut sp = Speaker::new(1.0).unwrap();
        for i in 0..2 {
            sp.push(i, 0, &encode_tone(&mut enc, i as usize));
        }
        pb.speakers.insert(1, sp);
        let mut out = vec![0f32; 2 * FRAME_SAMPLES];
        pb.mix(&mut out, 1.0);
        assert!(rms_db(&out) > -40.0, "tone should be audible");
        pb.mix(&mut out, 1.0);
        assert!(!pb.speakers[&1].primed);
        assert!(rms_db(&out) < -90.0);
    }
}
