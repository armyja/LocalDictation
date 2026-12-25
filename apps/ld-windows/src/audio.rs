use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{
    channel, sync_channel, Receiver, RecvTimeoutError, Sender, SyncSender, TryRecvError,
    TrySendError,
};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, SampleFormat, SampleRate, Stream, StreamConfig};

pub struct CapturePacket(pub Vec<f32>, Instant);

impl CapturePacket {
    #[cfg(test)]
    pub fn new(samples: Vec<f32>) -> Self {
        Self(samples, Instant::now())
    }

    fn discard_before(&mut self, cutoff: Instant, sample_rate: u32, channels: usize) {
        let nanos = cutoff.saturating_duration_since(self.1).as_nanos();
        let frames = (nanos * u128::from(sample_rate)).div_ceil(1_000_000_000);
        let samples = (frames * channels as u128).min(self.0.len() as u128) as usize;
        self.0.drain(..samples);
    }
}

pub struct Capture {
    packets: Option<Receiver<CapturePacket>>,
    pub sample_rate: u32,
    pub channels: usize,
    pub sample_format: SampleFormat,
    pub native_16k_mono: bool,
    pub overflowed: Arc<AtomicBool>,
    pub consumer_gone: Arc<AtomicBool>,
    pub error: Arc<Mutex<Option<String>>>,
    stream: Option<Stream>,
}

impl Capture {
    pub fn take_packets(&mut self) -> Receiver<CapturePacket> {
        self.packets
            .take()
            .expect("capture packet receiver can only be moved once")
    }

    pub fn stop(self) {
        drop(self.stream);
    }
}

trait ToF32: Copy + Send + 'static {
    fn to_f32(self) -> f32;
}

impl ToF32 for f32 {
    fn to_f32(self) -> f32 {
        self
    }
}
impl ToF32 for f64 {
    fn to_f32(self) -> f32 {
        self as f32
    }
}
impl ToF32 for i16 {
    fn to_f32(self) -> f32 {
        self as f32 / 32768.0
    }
}
impl ToF32 for u16 {
    fn to_f32(self) -> f32 {
        (self as f32 - 32768.0) / 32768.0
    }
}
impl ToF32 for i8 {
    fn to_f32(self) -> f32 {
        self as f32 / 128.0
    }
}
impl ToF32 for u8 {
    fn to_f32(self) -> f32 {
        (self as f32 - 128.0) / 128.0
    }
}
impl ToF32 for i32 {
    fn to_f32(self) -> f32 {
        self as f32 / 2147483648.0
    }
}
impl ToF32 for i64 {
    fn to_f32(self) -> f32 {
        (self as f64 / 9223372036854775808.0) as f32
    }
}
impl ToF32 for u32 {
    fn to_f32(self) -> f32 {
        (self as f64 / 2147483648.0 - 1.0) as f32
    }
}

fn build_stream<T: ToF32 + cpal::SizedSample>(
    device: &Device,
    config: &StreamConfig,
    sender: SyncSender<CapturePacket>,
    overflowed: Arc<AtomicBool>,
    consumer_gone: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
) -> Result<Stream, String> {
    device
        .build_input_stream(
            config,
            {
                let sample_rate = config.sample_rate.0;
                let channels = usize::from(config.channels);
                move |data: &[T], info| {
                    let timestamp = info.timestamp();
                    let now = Instant::now();
                    let elapsed = timestamp
                        .callback
                        .duration_since(&timestamp.capture)
                        .unwrap_or_else(|| {
                            Duration::from_secs_f64(
                                (data.len() / channels) as f64 / f64::from(sample_rate),
                            )
                        });
                    let captured = now.checked_sub(elapsed).unwrap_or(now);
                    let packet = CapturePacket(
                        data.iter().map(|sample| sample.to_f32()).collect(),
                        captured,
                    );
                    enqueue_packet(&sender, packet, &overflowed, &consumer_gone);
                }
            },
            move |stream_error| {
                if let Ok(mut slot) = error.lock() {
                    *slot = Some(stream_error.to_string());
                }
            },
            None,
        )
        .map_err(|e| format!("cannot create WASAPI microphone stream: {e}"))
}

fn build_typed_stream(
    device: &Device,
    config: &StreamConfig,
    sample_format: SampleFormat,
    sender: SyncSender<CapturePacket>,
    overflowed: Arc<AtomicBool>,
    consumer_gone: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
) -> Result<Stream, String> {
    macro_rules! build {
        ($sample:ty) => {
            build_stream::<$sample>(device, config, sender, overflowed, consumer_gone, error)
        };
    }
    match sample_format {
        SampleFormat::F32 => build!(f32),
        SampleFormat::F64 => build!(f64),
        SampleFormat::I16 => build!(i16),
        SampleFormat::U16 => build!(u16),
        SampleFormat::I8 => build!(i8),
        SampleFormat::U8 => build!(u8),
        SampleFormat::I32 => build!(i32),
        SampleFormat::I64 => build!(i64),
        SampleFormat::U32 => build!(u32),
        other => Err(format!("unsupported microphone sample format: {other:?}")),
    }
}

#[derive(Clone, Copy)]
struct InputFormatCandidate {
    channels: u16,
    min_sample_rate: u32,
    max_sample_rate: u32,
    sample_format: SampleFormat,
}

impl InputFormatCandidate {
    fn from_range(range: &cpal::SupportedStreamConfigRange) -> Self {
        Self {
            channels: range.channels(),
            min_sample_rate: range.min_sample_rate().0,
            max_sample_rate: range.max_sample_rate().0,
            sample_format: range.sample_format(),
        }
    }

    fn supports_native_16k_mono(self) -> bool {
        self.channels == 1
            && self.min_sample_rate <= 16_000
            && self.max_sample_rate >= 16_000
            && is_supported_sample_format(self.sample_format)
    }
}

fn is_supported_sample_format(sample_format: SampleFormat) -> bool {
    matches!(
        sample_format,
        SampleFormat::F32
            | SampleFormat::F64
            | SampleFormat::I8
            | SampleFormat::I16
            | SampleFormat::I32
            | SampleFormat::I64
            | SampleFormat::U8
            | SampleFormat::U16
            | SampleFormat::U32
    )
}

fn select_native_16k_mono(candidates: &[InputFormatCandidate]) -> Option<usize> {
    candidates
        .iter()
        .position(|candidate| candidate.supports_native_16k_mono())
}

pub fn start() -> Result<Capture, String> {
    let host = cpal::default_host();
    // gate55: process-scoped capture device override. The global default may
    // point at a different endpoint than the virtual cable the test player
    // renders to; selecting by name inside this process avoids touching the
    // system routing. An explicit override that matches nothing fails loudly.
    let (device, device_note) = match std::env::var("LD_CAPTURE_DEVICE") {
        Ok(requested) if !requested.trim().is_empty() => {
            let requested = requested.trim().to_string();
            let matches: Vec<_> = host
                .devices()
                .map_err(|e| format!("cannot enumerate input devices: {e}"))?
                .filter(|candidate| {
                    candidate
                        .name()
                        .map(|name| name.eq_ignore_ascii_case(&requested))
                        .unwrap_or(false)
                })
                .collect();
            match matches.into_iter().next() {
                Some(device) => (device, format!("explicit=true found=true name={requested}")),
                None => {
                    return Err(format!(
                        "LD_CAPTURE_DEVICE={requested} matched no input device"
                    ))
                }
            }
        }
        _ => {
            let device = host
                .default_input_device()
                .ok_or_else(|| "Windows has no default microphone device".to_string())?;
            let name = device.name().unwrap_or_else(|_| "unknown".to_string());
            (device, format!("explicit=false found=true name={name}"))
        }
    };
    let device_note_message = format!("diag capture device: {device_note}");
    #[cfg(windows)]
    crate::app::note(&device_note_message);
    #[cfg(not(windows))]
    let _ = device_note_message;
    // Prefer a native 16 kHz mono endpoint so the common path needs no
    // resampling. Otherwise use the device default and the filtered converter.
    let supported_configs: Vec<_> = device
        .supported_input_configs()
        .map_err(|e| format!("cannot enumerate microphone formats: {e}"))?
        .collect();
    let candidates: Vec<_> = supported_configs
        .iter()
        .map(InputFormatCandidate::from_range)
        .collect();
    let exact = select_native_16k_mono(&candidates)
        .map(|index| supported_configs[index].with_sample_rate(SampleRate(16_000)));
    let native_16k_mono = exact.is_some();
    let supported = match exact {
        Some(config) => config,
        None => device
            .default_input_config()
            .map_err(|e| format!("cannot open the default microphone configuration: {e}"))?,
    };
    let sample_rate = supported.sample_rate().0;
    let channels = supported.channels() as usize;
    let sample_format = supported.sample_format();
    if channels == 0 || sample_rate == 0 {
        return Err("microphone reported an invalid channel count or sample rate".into());
    }
    let stream_config: StreamConfig = supported.clone().into();
    let (sender, receiver) = sync_channel(AUDIO_QUEUE_CAPACITY);
    let overflowed = Arc::new(AtomicBool::new(false));
    let consumer_gone = Arc::new(AtomicBool::new(false));
    let error = Arc::new(Mutex::new(None));
    let stream = build_typed_stream(
        &device,
        &stream_config,
        supported.sample_format(),
        sender,
        overflowed.clone(),
        consumer_gone.clone(),
        error.clone(),
    )?;
    stream
        .play()
        .map_err(|e| format!("cannot start WASAPI microphone capture: {e}"))?;
    Ok(Capture {
        packets: Some(receiver),
        sample_rate,
        channels,
        sample_format,
        native_16k_mono,
        overflowed,
        consumer_gone,
        error,
        stream: Some(stream),
    })
}

/// Bounded capacity of the capture → decoder audio queue, in packets.
/// 96 packets filled in ~1.65 s on gate12 while the decoder lagged; 240
/// keeps the loud overflow cancel as the failure mode but gives slow-decode
/// machines several seconds of headroom. Overflow still cancels the session
/// with a bubble — audio is never dropped silently.
pub const AUDIO_QUEUE_CAPACITY: usize = 240;

pub const PRE_ROLL_MS: usize = 400;

pub struct CaptureInfo {
    pub sample_rate: u32,
    pub channels: usize,
}

enum RouterCommand {
    Arm(SyncSender<CapturePacket>, Sender<usize>),
    Disarm(Instant, Sender<()>),
    Shutdown,
}

/// Owns the WASAPI stream on its originating thread. The forwarder receives
/// packets and commands, and keeps only the recent audio in memory while idle.
pub struct Router {
    capture: Capture,
    commands: Sender<RouterCommand>,
    forwarder: Option<JoinHandle<()>>,
    overflowed: Arc<AtomicBool>,
    consumer_gone: Arc<AtomicBool>,
}

impl Router {
    pub fn start() -> Result<Self, String> {
        Self::from_capture(start()?)
    }

    #[cfg(test)]
    pub(super) fn synthetic() -> (Self, SyncSender<CapturePacket>) {
        let (source, packets) = sync_channel(AUDIO_QUEUE_CAPACITY);
        let capture = Capture {
            packets: Some(packets),
            sample_rate: 16_000,
            channels: 1,
            sample_format: SampleFormat::F32,
            native_16k_mono: true,
            overflowed: Arc::new(AtomicBool::new(false)),
            consumer_gone: Arc::new(AtomicBool::new(false)),
            error: Arc::new(Mutex::new(None)),
            stream: None,
        };
        (Self::from_capture(capture).unwrap(), source)
    }

    fn from_capture(mut capture: Capture) -> Result<Self, String> {
        let packets = capture.take_packets();
        let (commands, command_rx) = channel();
        let overflowed = Arc::new(AtomicBool::new(false));
        let consumer_gone = Arc::new(AtomicBool::new(false));
        let router_overflowed = overflowed.clone();
        let router_consumer_gone = consumer_gone.clone();
        let pre_roll = PreRoll::new(capture.sample_rate, capture.channels);
        let forwarder = thread::Builder::new()
            .name("audio-router".into())
            .spawn(move || {
                route_packets(
                    packets,
                    command_rx,
                    pre_roll,
                    &router_overflowed,
                    &router_consumer_gone,
                )
            })
            .map_err(|error| format!("cannot start microphone packet router: {error}"))?;
        Ok(Self {
            capture,
            commands,
            forwarder: Some(forwarder),
            overflowed,
            consumer_gone,
        })
    }

    pub fn info(&self) -> CaptureInfo {
        CaptureInfo {
            sample_rate: self.capture.sample_rate,
            channels: self.capture.channels,
        }
    }

    pub fn arm(&self) -> Result<(Receiver<CapturePacket>, usize), String> {
        if let Some(error) = self.stream_fault() {
            return Err(error);
        }
        let (sender, receiver) = sync_channel(AUDIO_QUEUE_CAPACITY);
        let (reply, acknowledged) = channel();
        self.commands
            .send(RouterCommand::Arm(sender, reply))
            .map_err(|_| "microphone packet router stopped".to_string())?;
        let pre_roll_samples = acknowledged
            .recv()
            .map_err(|_| "microphone packet router stopped".to_string())?;
        Ok((receiver, pre_roll_samples / self.capture.channels))
    }

    pub fn disarm(&self) {
        let (reply, acknowledged) = channel();
        if self
            .commands
            .send(RouterCommand::Disarm(Instant::now(), reply))
            .is_ok()
        {
            let _ = acknowledged.recv();
        }
    }

    pub fn stream_fault(&self) -> Option<String> {
        let error = self
            .capture
            .error
            .lock()
            .ok()
            .and_then(|guard| guard.clone());
        fault_message(
            self.capture.overflowed.load(Ordering::Acquire),
            self.capture.consumer_gone.load(Ordering::Acquire),
            error.as_deref(),
        )
    }

    pub fn fault(&self) -> Option<String> {
        self.stream_fault().or_else(|| {
            fault_message(
                self.overflowed.load(Ordering::Acquire),
                self.consumer_gone.load(Ordering::Acquire),
                None,
            )
        })
    }
}

impl Drop for Router {
    fn drop(&mut self) {
        let _ = self.commands.send(RouterCommand::Shutdown);
        if let Some(forwarder) = self.forwarder.take() {
            let _ = forwarder.join();
        }
    }
}

struct PreRoll {
    packets: VecDeque<CapturePacket>,
    samples: usize,
    limit: usize,
    sample_rate: u32,
    channels: usize,
}

impl PreRoll {
    fn new(sample_rate: u32, channels: usize) -> Self {
        Self {
            packets: VecDeque::new(),
            samples: 0,
            limit: (sample_rate as usize * PRE_ROLL_MS / 1000) * channels,
            sample_rate,
            channels,
        }
    }

    fn push(&mut self, packet: CapturePacket) {
        if packet.0.is_empty() {
            return;
        }
        self.samples += packet.0.len();
        self.packets.push_back(packet);
        while self.samples > self.limit {
            let excess = self.samples - self.limit;
            let oldest = self
                .packets
                .front_mut()
                .expect("buffer contains excess samples");
            if oldest.0.len() <= excess {
                self.samples -= oldest.0.len();
                self.packets.pop_front();
            } else {
                oldest.0.drain(..excess);
                self.samples -= excess;
            }
        }
    }

    fn clear(&mut self) {
        self.packets.clear();
        self.samples = 0;
    }

    fn replay(&self) -> CapturePacket {
        let mut samples = Vec::with_capacity(self.samples);
        for packet in &self.packets {
            samples.extend_from_slice(&packet.0);
        }
        CapturePacket(samples, Instant::now())
    }
}

fn route_packets(
    packets: Receiver<CapturePacket>,
    commands: Receiver<RouterCommand>,
    mut pre_roll: PreRoll,
    overflowed: &AtomicBool,
    consumer_gone: &AtomicBool,
) {
    let mut armed = None;
    let mut cutoff = None;
    let forward = |mut packet: CapturePacket,
                   armed: &Option<SyncSender<CapturePacket>>,
                   pre_roll: &mut PreRoll,
                   cutoff: Option<Instant>| {
        if let Some(cutoff) = cutoff {
            packet.discard_before(cutoff, pre_roll.sample_rate, pre_roll.channels);
        }
        if packet.0.is_empty() {
            return;
        }
        if let Some(sender) = armed {
            enqueue_packet(sender, packet, overflowed, consumer_gone);
        } else {
            pre_roll.push(packet);
        }
    };
    loop {
        match commands.try_recv() {
            Ok(RouterCommand::Arm(sender, reply)) => {
                for packet in packets.try_iter().take(AUDIO_QUEUE_CAPACITY) {
                    forward(packet, &armed, &mut pre_roll, cutoff);
                }
                overflowed.store(false, Ordering::Release);
                consumer_gone.store(false, Ordering::Release);
                let replay = pre_roll.replay();
                pre_roll.clear();
                let pre_roll_samples = replay.0.len();
                if !replay.0.is_empty() {
                    enqueue_packet(&sender, replay, overflowed, consumer_gone);
                }
                armed = Some(sender);
                let _ = reply.send(pre_roll_samples);
            }
            Ok(RouterCommand::Disarm(released_at, reply)) => {
                if armed.is_some() {
                    for packet in packets.try_iter().take(AUDIO_QUEUE_CAPACITY) {
                        forward(packet, &armed, &mut pre_roll, cutoff);
                    }
                    // Anything captured before release belongs to the old
                    // turn, even when WASAPI delivers it after this command.
                    cutoff = Some(released_at);
                    pre_roll.clear();
                    armed = None;
                }
                let _ = reply.send(());
            }
            Ok(RouterCommand::Shutdown) | Err(TryRecvError::Disconnected) => return,
            Err(TryRecvError::Empty) => {}
        }
        match packets.recv_timeout(Duration::from_millis(5)) {
            Ok(packet) => forward(packet, &armed, &mut pre_roll, cutoff),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

fn enqueue_packet(
    sender: &SyncSender<CapturePacket>,
    packet: CapturePacket,
    overflowed: &AtomicBool,
    consumer_gone: &AtomicBool,
) {
    match sender.try_send(packet) {
        Ok(()) => {}
        Err(TrySendError::Full(_)) => {
            // The UI consumes the fault; never write to a pipe from CPAL.
            overflowed.store(true, Ordering::Release);
        }
        Err(TrySendError::Disconnected(_)) => consumer_gone.store(true, Ordering::Release),
    }
}

/// Streaming Blackman-windowed sinc low-pass plus linear rate conversion.
/// Channel averaging occurs before filtering; the source is normalized CPAL f32 PCM.
const FILTER_TAPS: usize = 63;

#[derive(Debug)]
pub struct MonoResampler {
    input_rate: f64,
    output_rate: f64,
    next_sample: f64,
    previous: Option<f32>,
    taps: Vec<f32>,
    history: Vec<f32>,
    history_cursor: usize,
}

impl MonoResampler {
    pub fn new(input_rate: u32) -> Result<Self, String> {
        if input_rate == 0 {
            return Err("invalid microphone sample rate".into());
        }
        let taps = if input_rate == 16_000 {
            vec![1.0]
        } else {
            lowpass_taps(input_rate, 16_000)
        };
        let history_len = taps.len();
        Ok(Self {
            input_rate: input_rate as f64,
            output_rate: 16_000.0,
            next_sample: 0.0,
            previous: None,
            taps,
            history: vec![0.0; history_len],
            history_cursor: 0,
        })
    }

    pub fn push(&mut self, interleaved: &[f32], channels: usize) -> Vec<i16> {
        if channels == 0 {
            return Vec::new();
        }
        let step = self.input_rate / self.output_rate;
        let mut output = Vec::new();
        for frame in interleaved.chunks_exact(channels) {
            let mixed = frame.iter().copied().sum::<f32>() / channels as f32;
            self.history[self.history_cursor] = mixed;
            let current = self.filter_sample();
            self.history_cursor = (self.history_cursor + 1) % self.history.len();
            match self.previous {
                None => {
                    output.push(to_i16(current));
                    self.next_sample = step;
                }
                Some(previous) => {
                    while self.next_sample <= 1.0 {
                        let fraction = self.next_sample.clamp(0.0, 1.0) as f32;
                        output.push(to_i16(previous + (current - previous) * fraction));
                        self.next_sample += step;
                    }
                    self.next_sample -= 1.0;
                }
            }
            self.previous = Some(current);
        }
        output
    }

    fn filter_sample(&self) -> f32 {
        if self.taps.len() == 1 {
            return self.history[self.history_cursor];
        }
        let mut sum = 0.0;
        let mut index = self.history_cursor;
        for tap in &self.taps {
            sum += *tap * self.history[index];
            index = if index == 0 {
                self.history.len() - 1
            } else {
                index - 1
            };
        }
        sum
    }
}

fn lowpass_taps(input_rate: u32, output_rate: u32) -> Vec<f32> {
    let cutoff = 0.45 * output_rate.min(input_rate) as f64 / input_rate as f64;
    let middle = (FILTER_TAPS - 1) as f64 / 2.0;
    let mut taps = Vec::with_capacity(FILTER_TAPS);
    for n in 0..FILTER_TAPS {
        let x = n as f64 - middle;
        let ideal = if x == 0.0 {
            2.0 * cutoff
        } else {
            (2.0 * cutoff * (std::f64::consts::PI * 2.0 * cutoff * x).sin())
                / (std::f64::consts::PI * 2.0 * cutoff * x)
        };
        let phase = n as f64 / (FILTER_TAPS - 1) as f64;
        let window = 0.42 - 0.5 * (2.0 * std::f64::consts::PI * phase).cos()
            + 0.08 * (4.0 * std::f64::consts::PI * phase).cos();
        taps.push((ideal * window) as f32);
    }
    let sum: f32 = taps.iter().sum();
    for tap in &mut taps {
        *tap /= sum;
    }
    taps
}

fn to_i16(sample: f32) -> i16 {
    (sample.clamp(-1.0, 1.0) * 32768.0).round() as i16
}

/// Pure fault-message selection for a capture failure. Order matters and is
/// pinned by tests: buffer overflow first, then a gone consumer, then the
/// raw WASAPI error text. `main::capture_fault` feeds this from the capture's
/// shared atomics; keeping it pure makes the priority Mac-testable.
pub fn fault_message(overflowed: bool, consumer_gone: bool, error: Option<&str>) -> Option<String> {
    if overflowed {
        return Some("麦克风缓冲已满；已取消以避免静默丢音".to_string());
    }
    if consumer_gone {
        return Some("音频处理线程已断开；已取消听写".to_string());
    }
    error.map(|error| format!("WASAPI 麦克风错误：{error}"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn pre_roll_keeps_the_last_400_ms_of_complete_stereo_frames() {
        let mut pre_roll = PreRoll::new(10, 2);
        pre_roll.push(CapturePacket::new(vec![0.0, 1.0, 2.0, 3.0]));
        pre_roll.push(CapturePacket::new(vec![4.0, 5.0, 6.0, 7.0, 8.0, 9.0]));

        assert_eq!(
            pre_roll.replay().0,
            vec![2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0]
        );
    }

    #[test]
    fn disarm_closes_only_the_current_session_and_idle_audio_replays_on_rearm() {
        let (input, packets) = channel();
        let (commands, command_rx) = channel();
        let router = thread::spawn(move || {
            route_packets(
                packets,
                command_rx,
                PreRoll::new(10, 1),
                &AtomicBool::new(false),
                &AtomicBool::new(false),
            );
        });
        let arm = || {
            let (sender, receiver) = sync_channel(AUDIO_QUEUE_CAPACITY);
            let (reply, acknowledged) = channel();
            commands.send(RouterCommand::Arm(sender, reply)).unwrap();
            let replayed = acknowledged.recv_timeout(Duration::from_secs(1)).unwrap();
            (receiver, replayed)
        };
        let disarm = || {
            let (reply, acknowledged) = channel();
            commands
                .send(RouterCommand::Disarm(Instant::now(), reply))
                .unwrap();
            acknowledged.recv_timeout(Duration::from_secs(1)).unwrap();
        };

        input.send(CapturePacket::new(vec![1.0, 2.0])).unwrap();
        let (first, replayed) = arm();
        assert_eq!(replayed, 2);
        assert_eq!(
            first.recv_timeout(Duration::from_secs(1)).unwrap().0,
            vec![1.0, 2.0]
        );
        input.send(CapturePacket::new(vec![3.0, 4.0])).unwrap();
        disarm();
        assert_eq!(first.try_recv().unwrap().0, vec![3.0, 4.0]);
        assert!(matches!(first.try_recv(), Err(TryRecvError::Disconnected)));

        let (second, replayed) = arm();
        assert_eq!(replayed, 0);
        assert!(matches!(second.try_recv(), Err(TryRecvError::Empty)));
        input
            .send(CapturePacket(
                vec![3.0, 4.0],
                Instant::now() - Duration::from_secs(1),
            ))
            .unwrap();
        input.send(CapturePacket::new(vec![5.0, 6.0])).unwrap();
        assert_eq!(
            second.recv_timeout(Duration::from_secs(1)).unwrap().0,
            vec![5.0, 6.0]
        );

        disarm();
        input.send(CapturePacket::new(vec![7.0, 8.0])).unwrap();
        let (third, replayed) = arm();
        assert_eq!(replayed, 2);
        assert_eq!(
            third.recv_timeout(Duration::from_secs(1)).unwrap().0,
            vec![7.0, 8.0]
        );

        commands.send(RouterCommand::Shutdown).unwrap();
        router.join().unwrap();
    }

    #[test]
    fn a_late_packet_keeps_only_frames_at_or_after_release() {
        let start = Instant::now();
        let mut packet = CapturePacket(vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0], start);
        packet.discard_before(start + Duration::from_millis(100), 10, 2);
        assert_eq!(packet.0, vec![3.0, 4.0, 5.0, 6.0]);
    }

    #[test]
    fn slow_consumer_overflows_loudly_and_fast_consumer_drops_nothing() {
        let (sender, receiver) = sync_channel(AUDIO_QUEUE_CAPACITY);
        let overflowed = AtomicBool::new(false);
        let consumer_gone = AtomicBool::new(false);
        // Producer outruns the consumer by 3x the capacity.
        for index in 0..(AUDIO_QUEUE_CAPACITY * 3) {
            enqueue_packet(
                &sender,
                CapturePacket::new(vec![index as f32; 16]),
                &overflowed,
                &consumer_gone,
            );
        }
        assert!(overflowed.load(Ordering::Acquire));
        assert_eq!(
            fault_message(true, false, None),
            Some("麦克风缓冲已满；已取消以避免静默丢音".to_string())
        );
        // Exactly the capacity survived; the rest were dropped loudly.
        let mut received = 0;
        while receiver.try_recv().is_ok() {
            received += 1;
        }
        assert_eq!(received, AUDIO_QUEUE_CAPACITY);

        // A consumer that keeps up loses nothing and never overflows.
        let (sender, receiver) = sync_channel(AUDIO_QUEUE_CAPACITY);
        let overflowed = AtomicBool::new(false);
        let consumer_gone = AtomicBool::new(false);
        let mut received = 0;
        for index in 0..400 {
            enqueue_packet(
                &sender,
                CapturePacket::new(vec![index as f32; 16]),
                &overflowed,
                &consumer_gone,
            );
            while receiver.try_recv().is_ok() {
                received += 1;
            }
        }
        assert!(!overflowed.load(Ordering::Acquire));
        assert_eq!(received, 400);
    }

    /// gate16 narrow comparison: replay 0.wav through the product Windows
    /// audio path (44.1 kHz capture → `MonoResampler` → 16 kHz mono) against
    /// the native 16 kHz baseline, attributing the 礼拜二/礼八二 divergence.
    #[test]
    fn resampled_44k_path_replay_of_zero_wav_matches_native() {
        let Ok(model_dir) = std::env::var("LD_MODEL_DIR") else {
            return;
        };
        let model_dir = std::path::PathBuf::from(&model_dir);
        let wav_path = model_dir.join("test_wavs").join("0.wav");
        if !wav_path.is_file() {
            return;
        }
        let audio = ld_core::load_wav(&wav_path).expect("0.wav is valid");
        let engine = ld_asr_sherpa::XasrEngine::new(&ld_asr_sherpa::EngineConfig {
            model_dir,
            threads: 2,
            hotwords_score: 1.5,
            bpe_vocab: None,
        })
        .expect("engine loads");
        let native = {
            let mut session = engine.open(&[]);
            ld_core::replay::replay_session_default(&mut session, &audio.samples, &mut |_| {})
                .expect("native replay")
                .final_text
        };
        // Emulate the Windows capture: 16 kHz → 44.1 kHz (linear
        // interpolation), then the product resampler back to 16 kHz mono.
        let ratio = 44_100.0_f64 / 16_000.0_f64;
        let out_len = ((audio.samples.len() as f64) * ratio).ceil() as usize;
        let mut upsampled = Vec::with_capacity(out_len);
        for index in 0..out_len {
            let position = index as f64 / ratio;
            let left = position.floor() as usize;
            let right = (left + 1).min(audio.samples.len() - 1);
            let fraction = (position - left as f64) as f32;
            let a = audio.samples[left] as f32 / 32768.0;
            let b = audio.samples[right] as f32 / 32768.0;
            upsampled.push(a + (b - a) * fraction);
        }
        let mut replay_via = |channels: usize| -> String {
            let mut resampler = MonoResampler::new(44_100).expect("resampler");
            let mut resampled: Vec<i16> = Vec::new();
            for chunk in upsampled.chunks(4_410 / channels) {
                if channels == 1 {
                    resampled.extend(resampler.push(chunk, 1));
                } else {
                    // The Windows capture arrives as interleaved stereo;
                    // duplicate each sample to both channels so the product's
                    // channel averaging runs exactly as in production.
                    let interleaved: Vec<f32> =
                        chunk.iter().flat_map(|sample| [*sample, *sample]).collect();
                    resampled.extend(resampler.push(&interleaved, channels));
                }
            }
            let mut session = engine.open(&[]);
            ld_core::replay::replay_session_default(&mut session, &resampled, &mut |_| {})
                .expect("resampled replay")
                .final_text
        };
        let mono_text = replay_via(1);
        let stereo_text = replay_via(2);
        eprintln!("gate16 native={native:?} mono={mono_text:?} stereo={stereo_text:?}");
        assert_eq!(
            mono_text, native,
            "the product mono resampler path must not change the 0.wav transcript"
        );
        assert_eq!(
            stereo_text, native,
            "the product stereo-averaging resampler path must not change the 0.wav transcript"
        );
    }

    /// gate16 follow-up: does the real CABLE capture flip 礼拜二 → 礼八二 when
    /// the streaming chunk boundaries misalign (as the live product path can
    /// via resampler-sized packets), or is alignment irrelevant here?
    #[test]
    fn cable_capture_chunk_alignment_sensitivity() {
        let Ok(model_dir) = std::env::var("LD_MODEL_DIR") else {
            return;
        };
        let model_dir = std::path::PathBuf::from(&model_dir);
        let capture_path = std::env::var("LD_GATE16_CAPTURE").unwrap_or_else(|_| {
            "build/windows-captures/gate16-20261209/0-cable-output.wav".to_string()
        });
        let capture = std::path::Path::new(&capture_path);
        if !capture.is_file() {
            eprintln!("skipped: gate16 capture absent");
            return;
        }
        let audio = ld_core::load_wav(capture).expect("capture is valid");
        let engine = ld_asr_sherpa::XasrEngine::new(&ld_asr_sherpa::EngineConfig {
            model_dir,
            threads: 2,
            hotwords_score: 1.5,
            bpe_vocab: None,
        })
        .expect("engine loads");
        let mut results: Vec<String> = Vec::new();
        let mut probe = |label: &str, pcm: &[i16], chunk_bytes: usize| {
            let mut session = engine.open(&[]);
            let outcome =
                ld_core::replay::replay_session(&mut session, pcm, chunk_bytes, &mut |_| {})
                    .expect("replay");
            results.push(format!("{label}: {}", outcome.final_text));
        };
        probe("default-1280", &audio.samples, ld_core::CHUNK_BYTES);
        probe("default-1280", &audio.samples, ld_core::CHUNK_BYTES);
        for delta in [64usize, 128, 256] {
            probe(
                &format!("chunk+{delta}"),
                &audio.samples,
                ld_core::CHUNK_BYTES + delta,
            );
            probe(
                &format!("chunk-{delta}"),
                &audio.samples,
                ld_core::CHUNK_BYTES - delta,
            );
        }
        // Misaligned start: a few samples of lead silence shift every block
        // boundary relative to the speech, like real-time packet arrival.
        for offset in [80usize, 160, 320] {
            let mut shifted = vec![0i16; offset];
            shifted.extend_from_slice(&audio.samples);
            probe(&format!("lead+{offset}"), &shifted, ld_core::CHUNK_BYTES);
        }
        for line in &results {
            eprintln!("gate16-capture {line}");
        }
        assert_eq!(
            results[0],
            "default-1280: 昨天是 Monday， today is 礼拜二， the day after tomorrow 是星期三",
            "default replay must match the earlier capture replay"
        );
        assert_eq!(
            results[1], results[0],
            "repeated default replay must be deterministic"
        );
    }

    #[test]
    fn fault_message_prefers_overflow_then_consumer_then_wasapi_error() {
        assert_eq!(
            fault_message(true, true, Some("e")),
            Some("麦克风缓冲已满；已取消以避免静默丢音".to_string())
        );
        assert_eq!(
            fault_message(false, true, Some("e")),
            Some("音频处理线程已断开；已取消听写".to_string())
        );
        assert_eq!(
            fault_message(false, false, Some("device lost")),
            Some("WASAPI 麦克风错误：device lost".to_string())
        );
        assert_eq!(fault_message(false, false, None), None);
    }

    use super::*;

    fn candidate(
        channels: u16,
        min_rate: u32,
        max_rate: u32,
        format: SampleFormat,
    ) -> InputFormatCandidate {
        InputFormatCandidate {
            channels,
            min_sample_rate: min_rate,
            max_sample_rate: max_rate,
            sample_format: format,
        }
    }

    #[test]
    fn native_config_selection_skips_an_unsupported_first_format() {
        let configs = [
            candidate(1, 16_000, 16_000, SampleFormat::U64),
            candidate(1, 16_000, 48_000, SampleFormat::I16),
            candidate(1, 16_000, 48_000, SampleFormat::F32),
        ];
        assert_eq!(select_native_16k_mono(&configs), Some(1));
    }

    #[test]
    fn native_config_selection_falls_back_when_no_compatible_16k_mono_exists() {
        let configs = [
            candidate(1, 16_000, 16_000, SampleFormat::U64),
            candidate(2, 16_000, 48_000, SampleFormat::F32),
            candidate(1, 44_100, 48_000, SampleFormat::F32),
        ];
        assert_eq!(select_native_16k_mono(&configs), None);
    }

    #[test]
    fn downmixes_stereo_and_converts_48khz_to_16khz() {
        let mut resampler = MonoResampler::new(48_000).unwrap();
        let input: Vec<f32> = (0..12)
            .flat_map(|n| {
                let sample = n as f32 / 12.0;
                [sample, sample]
            })
            .collect();
        let output = resampler.push(&input, 2);
        assert_eq!(output.len(), 4);
        assert!(output.iter().any(|sample| *sample > 0));
    }

    #[test]
    fn downsampling_suppresses_tones_above_output_nyquist() {
        fn rms(samples: &[i16]) -> f64 {
            (samples.iter().map(|x| (*x as f64).powi(2)).sum::<f64>() / samples.len() as f64).sqrt()
        }
        let input_rate = 48_000.0;
        let tone = |hz: f64| {
            (0..48_000)
                .map(|n| {
                    (0.7 * (2.0 * std::f64::consts::PI * hz * n as f64 / input_rate).sin()) as f32
                })
                .collect::<Vec<_>>()
        };
        let mut passband = MonoResampler::new(48_000).unwrap();
        let low = passband.push(&tone(1_000.0), 1);
        let mut stopband = MonoResampler::new(48_000).unwrap();
        let high = stopband.push(&tone(12_000.0), 1);
        assert_eq!(low.len(), 16_000);
        assert_eq!(high.len(), 16_000);
        assert!(rms(&low[256..]) > 13_000.0);
        assert!(rms(&high[256..]) < 500.0);
    }

    #[test]
    fn converts_44_1_khz_independently_of_packet_boundaries() {
        let input: Vec<f32> = (0..44_100)
            .map(|n| 0.4 * (2.0 * std::f32::consts::PI * 220.0 * n as f32 / 44_100.0).sin())
            .collect();
        let mut one_packet = MonoResampler::new(44_100).unwrap();
        let expected = one_packet.push(&input, 1);
        let mut split_packets = MonoResampler::new(44_100).unwrap();
        let mut actual = Vec::new();
        for packet in input.chunks(137) {
            actual.extend(split_packets.push(packet, 1));
        }
        assert_eq!(expected.len(), 16_000);
        assert_eq!(actual, expected);
        assert!(actual.iter().any(|sample| *sample > 10_000));
    }

    #[test]
    fn disconnected_capture_consumer_is_reported_to_the_owner() {
        let (sender, receiver) = sync_channel(1);
        drop(receiver);
        let overflowed = AtomicBool::new(false);
        let consumer_gone = AtomicBool::new(false);
        enqueue_packet(
            &sender,
            CapturePacket::new(vec![0.0]),
            &overflowed,
            &consumer_gone,
        );
        assert!(consumer_gone.load(Ordering::Acquire));
        assert!(!overflowed.load(Ordering::Acquire));
    }

    #[test]
    fn bounded_capture_queue_overflow_is_reported_to_the_owner() {
        let (sender, _receiver) = sync_channel(1);
        assert!(sender.send(CapturePacket::new(vec![0.0])).is_ok());
        let overflowed = AtomicBool::new(false);
        let consumer_gone = AtomicBool::new(false);
        enqueue_packet(
            &sender,
            CapturePacket::new(vec![1.0]),
            &overflowed,
            &consumer_gone,
        );
        assert!(overflowed.load(Ordering::Acquire));
        assert!(!consumer_gone.load(Ordering::Acquire));
    }

    #[test]
    fn preserves_16khz_mono_samples_across_packet_boundaries() {
        let mut resampler = MonoResampler::new(16_000).unwrap();
        assert_eq!(resampler.push(&[0.25, 0.5], 1), vec![8192, 16384]);
        assert_eq!(resampler.push(&[-0.5], 1), vec![-16384]);
    }
}
