//! Web Audio rendering engine shared by `OfflineAudioContext` and the
//! real-time `AudioContext` device output.
//!
//! The JavaScript thread turns the live node graph into a [`GraphSnapshot`]
//! (plain, `Send` data). A [`Renderer`] owns per-source playback state
//! (oscillator phase, buffer playhead, filter memory) and pulls render quanta
//! from the destination. The same renderer runs inside the offline
//! `startRendering()` loop and inside the audio-device callback, so offline
//! tests exercise the exact code that produces audible output.
//!
//! Rendered node types: `OscillatorNode` (sine/square/sawtooth/triangle and
//! `PeriodicWave`), `AudioBufferSourceNode` (playback rate, detune, offset,
//! duration, looping, linear resampling), `ConstantSourceNode`, `GainNode`,
//! `StereoPannerNode`, `PannerNode` (equal-power / HRTF azimuth spatialization
//! with distance and cone gain), `MediaStreamAudioSourceNode` (live PCM from a
//! microphone queue, with linear resampling when the capture rate differs),
//! `MediaElementAudioSourceNode` (decoded element PCM as a buffer source),
//! `ScriptProcessorNode` (captured input / callback output),
//! `MediaStreamAudioDestinationNode` (writes mixed PCM to a track queue),
//! `BiquadFilterNode`, `IIRFilterNode`, `DelayNode` (including one-quantum
//! delay in feedback cycles), `DynamicsCompressorNode`, `WaveShaperNode`,
//! `ConvolverNode`, `ChannelSplitterNode`, `ChannelMergerNode`,
//! `AnalyserNode` and `AudioDestinationNode`. AudioParams follow their
//! automation timelines against the audio clock; AudioParam inputs are mixed
//! with the intrinsic value. Every other node renders silence and is listed
//! in [`GraphSnapshot::unsupported`] so the caller can warn.

use std::collections::HashMap;
use std::f64::consts::PI;
use std::sync::atomic::AtomicU32;
use std::sync::{Arc, Mutex};

use crate::audio_dsp::{
    AnalyserBuffer, BiquadType, Oversample, biquad_coeffs, biquad_process, compress,
    convolve_block, convolver_scale, delay_tick, iir_process, waveshape,
};
use crate::audio_param::ParamTimeline;

pub use crate::audio_param::Wire;

/// Size of a Web Audio render quantum.
pub const RENDER_QUANTUM: usize = 128;
const WAVETABLE_SIZE: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Waveform {
    Sine,
    Square,
    Sawtooth,
    Triangle,
}

#[derive(Clone, Debug)]
pub enum NodeKind {
    Destination,
    Gain {
        gain: ParamTimeline,
    },
    StereoPanner {
        pan: ParamTimeline,
    },
    Panner {
        settings: Box<PannerSettings>,
    },
    /// Mixes input into `buffer` and plays frames from `output` (zeros when
    /// the JavaScript callback has not filled it yet).
    Capture {
        buffer: Arc<Mutex<Vec<Vec<f32>>>>,
        output: Arc<Mutex<Vec<Vec<f32>>>>,
        input_channels: usize,
        output_channels: usize,
    },
    /// Mixes input and appends interleaved PCM to a MediaStream track queue.
    StreamDestination {
        queue: Arc<crate::audio_input::PcmQueue>,
        channels: u16,
    },
    Oscillator {
        waveform: Option<Waveform>,
        /// Normalised single-cycle table for `type = "custom"`.
        table: Option<Arc<Vec<f32>>>,
        frequency: ParamTimeline,
        detune: ParamTimeline,
        schedule: Schedule,
    },
    ConstantSource {
        offset: ParamTimeline,
        schedule: Schedule,
    },
    BufferSource {
        channels: Arc<Vec<Vec<f32>>>,
        buffer_rate: f64,
        playback_rate: ParamTimeline,
        detune: ParamTimeline,
        looping: bool,
        loop_start: f64,
        loop_end: f64,
        offset: f64,
        duration: Option<f64>,
        schedule: Schedule,
    },
    /// Live microphone (or other captured) PCM. `audibility` is loaded while
    /// rendering so mute, disable, and `stop()` take effect immediately.
    MediaStream {
        queue: Arc<crate::audio_input::PcmQueue>,
        audibility: Arc<crate::audio_input::Audibility>,
        channels: u16,
        sample_rate: u32,
    },
    Biquad {
        filter_type: BiquadType,
        frequency: ParamTimeline,
        detune: ParamTimeline,
        q: ParamTimeline,
        gain: ParamTimeline,
    },
    Iir {
        feedforward: Arc<Vec<f64>>,
        feedback: Arc<Vec<f64>>,
    },
    Delay {
        delay_time: ParamTimeline,
        max_delay: f64,
    },
    Compressor {
        threshold: ParamTimeline,
        knee: ParamTimeline,
        ratio: ParamTimeline,
        attack: ParamTimeline,
        release: ParamTimeline,
        reduction: Arc<AtomicU32>,
    },
    WaveShaper {
        curve: Option<Arc<Vec<f32>>>,
        oversample: Oversample,
    },
    Convolver {
        ir: Option<Arc<Vec<Vec<f32>>>>,
        ir_rate: f64,
        normalize: bool,
    },
    Analyser {
        buffer: AnalyserBuffer,
    },
    ChannelSplitter {
        outputs: usize,
    },
    ChannelMerger {
        inputs: usize,
    },
    /// A node type this renderer does not process yet; renders silence.
    Silent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanningModel {
    EqualPower,
    Hrtf,
}

impl PanningModel {
    pub fn parse(value: &str) -> Self {
        if value.eq_ignore_ascii_case("HRTF") {
            Self::Hrtf
        } else {
            Self::EqualPower
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DistanceModel {
    Linear,
    Inverse,
    Exponential,
}

impl DistanceModel {
    pub fn parse(value: &str) -> Self {
        match value {
            "linear" => Self::Linear,
            "exponential" => Self::Exponential,
            _ => Self::Inverse,
        }
    }
}

#[derive(Clone, Debug)]
pub struct PannerPose {
    pub x: ParamTimeline,
    pub y: ParamTimeline,
    pub z: ParamTimeline,
}

#[derive(Clone, Debug)]
pub struct PannerSettings {
    pub position: PannerPose,
    pub orientation: PannerPose,
    pub listener_position: PannerPose,
    pub listener_forward: PannerPose,
    pub listener_up: PannerPose,
    pub panning_model: PanningModel,
    pub distance_model: DistanceModel,
    pub ref_distance: f64,
    pub max_distance: f64,
    pub rolloff_factor: f64,
    pub cone_inner_angle: f64,
    pub cone_outer_angle: f64,
    pub cone_outer_gain: f64,
}

impl NodeKind {
    fn is_delay(&self) -> bool {
        matches!(self, NodeKind::Delay { .. })
    }

    fn is_splitter(&self) -> bool {
        matches!(self, NodeKind::ChannelSplitter { .. })
    }
}

/// Context-time start/stop of a scheduled source. `start == None` means the
/// source was never started.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Schedule {
    pub start: Option<f64>,
    pub stop: Option<f64>,
}

impl Schedule {
    fn active_at(&self, time: f64) -> bool {
        match self.start {
            Some(start) => time >= start && self.stop.is_none_or(|stop| time < stop),
            None => false,
        }
    }
}

#[derive(Clone, Debug)]
pub struct NodeSnapshot {
    pub kind: NodeKind,
    /// Upstream wires connected to this node's audio inputs.
    pub inputs: Vec<Wire>,
}

#[derive(Clone, Debug, Default)]
pub struct GraphSnapshot {
    pub nodes: HashMap<u64, NodeSnapshot>,
    pub destination: u64,
    /// `MediaStreamAudioDestinationNode` ids that must be pulled even when
    /// they are not connected to the context destination.
    pub extra_sinks: Vec<u64>,
    /// When true, stream destinations mix their inputs but do not append PCM
    /// (used for the ScriptProcessor capture pass).
    pub skip_stream_output: bool,
    /// Class names of connected nodes that rendered as silence.
    pub unsupported: Vec<String>,
}

impl GraphSnapshot {
    pub fn empty() -> Self {
        Self::default()
    }
}

#[derive(Default)]
struct SourceState {
    phase: f64,
    position: Option<f64>,
    finished: bool,
    /// Absolute capture-frame position of a media-stream source.
    mic_pos: Option<f64>,
}

enum DspState {
    Biquad(Vec<[f32; 4]>),
    Iir {
        x: Vec<Vec<f32>>,
        y: Vec<Vec<f32>>,
    },
    Delay {
        lines: Vec<Vec<f32>>,
        write: usize,
        last: Bus,
    },
    Compressor {
        detector: f32,
    },
    Convolver {
        overlap: Vec<Vec<f32>>,
    },
}

/// Pull-model renderer with persistent per-source state.
pub struct Renderer {
    sample_rate: f64,
    channels: usize,
    /// Context time of the next rendered frame.
    time: f64,
    frames: u64,
    state: HashMap<u64, SourceState>,
    dsp: HashMap<u64, DspState>,
}

type Bus = Vec<Vec<f32>>;

impl Renderer {
    pub fn new(sample_rate: f64, channels: usize, start_time: f64) -> Self {
        Self {
            sample_rate,
            channels: channels.max(1),
            time: start_time,
            frames: 0,
            state: HashMap::new(),
            dsp: HashMap::new(),
        }
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn current_time(&self) -> f64 {
        self.time
    }

    pub fn frames_rendered(&self) -> u64 {
        self.frames
    }

    /// Ids of buffer sources that played to their natural end.
    pub fn finished_sources(&self) -> Vec<u64> {
        self.state
            .iter()
            .filter(|(_, state)| state.finished)
            .map(|(id, _)| *id)
            .collect()
    }

    /// Renders `frames` frames into planar channel buffers.
    pub fn render_planar(&mut self, graph: &GraphSnapshot, frames: usize) -> Bus {
        let mut out = vec![vec![0.0f32; frames]; self.channels];
        let mut done = 0;
        while done < frames {
            let block = (frames - done).min(RENDER_QUANTUM);
            let rendered = self.render_quantum(graph, block);
            for (channel, samples) in out.iter_mut().zip(rendered) {
                channel[done..done + block].copy_from_slice(&samples);
            }
            done += block;
        }
        out
    }

    /// Renders interleaved, clamped samples for an audio device with
    /// `device_channels` channels.
    pub fn render_interleaved(
        &mut self,
        graph: &GraphSnapshot,
        out: &mut [f32],
        device_channels: usize,
    ) {
        let device_channels = device_channels.max(1);
        let frames = out.len() / device_channels;
        let planar = self.render_planar(graph, frames);
        let mixed = mix_to(planar, device_channels, frames);
        for frame in 0..frames {
            for channel in 0..device_channels {
                out[frame * device_channels + channel] = mixed[channel][frame].clamp(-1.0, 1.0);
            }
        }
    }

    fn render_quantum(&mut self, graph: &GraphSnapshot, frames: usize) -> Bus {
        let mut memo: HashMap<u64, Bus> = HashMap::new();
        let mut visiting = Vec::new();
        for sink in &graph.extra_sinks {
            if graph.nodes.contains_key(sink) {
                let _ = self.pull(graph, *sink, 0, frames, &mut memo, &mut visiting);
            }
        }
        let bus = if graph.nodes.contains_key(&graph.destination) {
            self.pull(
                graph,
                graph.destination,
                0,
                frames,
                &mut memo,
                &mut visiting,
            )
        } else {
            vec![vec![0.0; frames]]
        };
        self.time += frames as f64 / self.sample_rate;
        self.frames += frames as u64;
        mix_to(bus, self.channels, frames)
    }

    fn pull(
        &mut self,
        graph: &GraphSnapshot,
        id: u64,
        output: u32,
        frames: usize,
        memo: &mut HashMap<u64, Bus>,
        visiting: &mut Vec<u64>,
    ) -> Bus {
        if let Some(bus) = memo.get(&id) {
            return select_output(bus, output, graph.nodes.get(&id).map(|node| &node.kind));
        }
        let Some(node) = graph.nodes.get(&id) else {
            return vec![vec![0.0; frames]];
        };
        // Cycles are only legal through a DelayNode. Feedback reads the
        // previous quantum (zeros on the first visit) instead of recursing.
        if visiting.contains(&id) {
            if node.kind.is_delay() {
                return self.delay_feedback(id, frames);
            }
            return vec![vec![0.0; frames]];
        }
        visiting.push(id);
        let inputs: Vec<(u32, Bus)> = node
            .inputs
            .iter()
            .map(|wire| {
                (
                    wire.input,
                    self.pull(graph, wire.node, wire.output, frames, memo, visiting),
                )
            })
            .collect();
        visiting.pop();
        let bus = self.process(id, graph, &node.kind, inputs, frames, memo, visiting);
        memo.insert(id, bus.clone());
        select_output(&bus, output, Some(&node.kind))
    }

    fn delay_feedback(&self, id: u64, frames: usize) -> Bus {
        match self.dsp.get(&id) {
            Some(DspState::Delay { last, .. }) if !last.is_empty() => last.clone(),
            _ => vec![vec![0.0; frames]],
        }
    }

    fn param_samples(
        &mut self,
        graph: &GraphSnapshot,
        timeline: &ParamTimeline,
        frames: usize,
        memo: &mut HashMap<u64, Bus>,
        visiting: &mut Vec<u64>,
    ) -> Vec<f32> {
        let extra = mix_param_inputs(
            self.collect_param_inputs(graph, timeline, frames, memo, visiting),
            frames,
        );
        timeline.fill(self.time, self.sample_rate, frames, &extra)
    }

    fn collect_param_inputs(
        &mut self,
        graph: &GraphSnapshot,
        timeline: &ParamTimeline,
        frames: usize,
        memo: &mut HashMap<u64, Bus>,
        visiting: &mut Vec<u64>,
    ) -> Vec<Bus> {
        timeline
            .inputs
            .iter()
            .map(|wire| self.pull(graph, wire.node, wire.output, frames, memo, visiting))
            .collect()
    }

    fn process(
        &mut self,
        id: u64,
        graph: &GraphSnapshot,
        kind: &NodeKind,
        inputs: Vec<(u32, Bus)>,
        frames: usize,
        memo: &mut HashMap<u64, Bus>,
        visiting: &mut Vec<u64>,
    ) -> Bus {
        let rate = self.sample_rate;
        let t0 = self.time;
        let audio = inputs
            .iter()
            .map(|(_, bus)| bus.clone())
            .collect::<Vec<_>>();
        match kind {
            NodeKind::Destination => sum_inputs(audio, frames),
            NodeKind::Silent => vec![vec![0.0; frames]],
            NodeKind::Gain { gain } => {
                let gains = self.param_samples(graph, gain, frames, memo, visiting);
                let mut bus = sum_inputs(audio, frames);
                for channel in &mut bus {
                    for (sample, gain) in channel.iter_mut().zip(&gains) {
                        *sample *= *gain;
                    }
                }
                bus
            }
            NodeKind::StereoPanner { pan } => {
                let pans = self.param_samples(graph, pan, frames, memo, visiting);
                let bus = sum_inputs(audio, frames);
                stereo_pan(bus, pans.first().copied().unwrap_or(0.0), frames)
            }
            NodeKind::Panner { settings } => {
                self.process_panner(graph, settings, audio, frames, memo, visiting)
            }
            NodeKind::Capture {
                buffer,
                output,
                input_channels,
                output_channels,
            } => {
                let mixed = mix_to(sum_inputs(audio, frames), (*input_channels).max(1), frames);
                if let Ok(mut captured) = buffer.lock() {
                    if captured.len() < mixed.len() {
                        captured.resize(mixed.len(), Vec::new());
                    }
                    for (channel, samples) in captured.iter_mut().zip(&mixed) {
                        channel.extend_from_slice(samples);
                    }
                }
                let width = (*output_channels).max(1);
                let mut out = vec![vec![0.0f32; frames]; width];
                if let Ok(mut produced) = output.lock() {
                    if produced.len() < width {
                        produced.resize(width, Vec::new());
                    }
                    for (channel, dest) in out.iter_mut().enumerate() {
                        let source = &mut produced[channel];
                        let take = frames.min(source.len());
                        dest[..take].copy_from_slice(&source[..take]);
                        source.drain(..take);
                    }
                }
                out
            }
            NodeKind::StreamDestination { queue, channels } => {
                let width = (*channels).max(1) as usize;
                let mixed = mix_to(sum_inputs(audio, frames), width, frames);
                if !graph.skip_stream_output {
                    let mut interleaved = vec![0.0f32; frames * width];
                    for frame in 0..frames {
                        for channel in 0..width {
                            interleaved[frame * width + channel] = mixed[channel][frame];
                        }
                    }
                    queue.push_interleaved(&interleaved);
                }
                mixed
            }
            NodeKind::ConstantSource { offset, schedule } => {
                let offsets = self.param_samples(graph, offset, frames, memo, visiting);
                let mut out = vec![0.0; frames];
                for (index, sample) in out.iter_mut().enumerate() {
                    if schedule.active_at(t0 + index as f64 / rate) {
                        *sample = offsets.get(index).copied().unwrap_or(0.0);
                    }
                }
                vec![out]
            }
            NodeKind::Oscillator {
                waveform,
                table,
                frequency,
                detune,
                schedule,
            } => {
                let freqs = self.param_samples(graph, frequency, frames, memo, visiting);
                let detunes = self.param_samples(graph, detune, frames, memo, visiting);
                let state = self.state.entry(id).or_default();
                let mut out = vec![0.0; frames];
                for (index, sample) in out.iter_mut().enumerate() {
                    if !schedule.active_at(t0 + index as f64 / rate) {
                        continue;
                    }
                    let hz = freqs.get(index).copied().unwrap_or(0.0) as f64
                        * 2f64.powf(detunes.get(index).copied().unwrap_or(0.0) as f64 / 1200.0);
                    if !hz.is_finite() || hz.abs() >= rate / 2.0 {
                        continue;
                    }
                    *sample = match (waveform, table) {
                        (Some(waveform), _) => wave_sample(*waveform, state.phase),
                        (None, Some(table)) => table_sample(table, state.phase),
                        (None, None) => 0.0,
                    };
                    state.phase = (state.phase + hz / rate).rem_euclid(1.0);
                }
                vec![out]
            }
            NodeKind::BufferSource {
                channels,
                buffer_rate,
                playback_rate,
                detune,
                looping,
                loop_start,
                loop_end,
                offset,
                duration,
                schedule,
            } => {
                let rates = self.param_samples(graph, playback_rate, frames, memo, visiting);
                let detunes = self.param_samples(graph, detune, frames, memo, visiting);
                let width = channels.len().max(1);
                let mut out = vec![vec![0.0f32; frames]; width];
                let length = channels.first().map_or(0, Vec::len);
                let state = self.state.entry(id).or_default();
                if length == 0 || state.finished {
                    return out;
                }
                let len = length as f64;
                let (ls, le) = {
                    let ls = (loop_start * buffer_rate).clamp(0.0, len);
                    let le = loop_end * buffer_rate;
                    if *loop_end > 0.0 && le > ls && le <= len {
                        (ls, le)
                    } else {
                        (0.0, len)
                    }
                };
                for index in 0..frames {
                    let time = t0 + index as f64 / rate;
                    let mut schedule = *schedule;
                    if let (Some(start), Some(duration)) = (schedule.start, duration) {
                        let end = start + duration;
                        schedule.stop = Some(schedule.stop.map_or(end, |stop| stop.min(end)));
                    }
                    if !schedule.active_at(time) {
                        if state.position.is_some()
                            && schedule.stop.is_some_and(|stop| time >= stop)
                        {
                            state.finished = true;
                            break;
                        }
                        continue;
                    }
                    let position = *state
                        .position
                        .get_or_insert_with(|| (offset * buffer_rate).clamp(0.0, len));
                    let position = if *looping && position >= le && le > ls {
                        ls + (position - le).rem_euclid(le - ls)
                    } else {
                        position
                    };
                    if !*looping && (position >= len || position < 0.0) {
                        state.finished = true;
                        break;
                    }
                    let base = position.floor() as usize;
                    let fraction = (position - base as f64) as f32;
                    let next = if base + 1 < length {
                        Some(base + 1)
                    } else if *looping {
                        Some(ls as usize)
                    } else {
                        None
                    };
                    for (channel, data) in channels.iter().enumerate() {
                        let current = data[base.min(length - 1)];
                        let following = next.map_or(0.0, |next| data[next.min(length - 1)]);
                        out[channel][index] = current + (following - current) * fraction;
                    }
                    let speed = rates.get(index).copied().unwrap_or(1.0) as f64
                        * 2f64.powf(detunes.get(index).copied().unwrap_or(0.0) as f64 / 1200.0)
                        * buffer_rate
                        / rate;
                    state.position = Some(position + speed);
                }
                out
            }
            NodeKind::MediaStream {
                queue,
                audibility,
                channels,
                sample_rate,
            } => self.render_media(id, queue, audibility, *channels, *sample_rate, frames),
            NodeKind::Biquad {
                filter_type,
                frequency,
                detune,
                q,
                gain,
            } => {
                let freqs = self.param_samples(graph, frequency, frames, memo, visiting);
                let detunes = self.param_samples(graph, detune, frames, memo, visiting);
                let qs = self.param_samples(graph, q, frames, memo, visiting);
                let gains = self.param_samples(graph, gain, frames, memo, visiting);
                let bus = sum_inputs(audio, frames);
                self.process_biquad(
                    id,
                    *filter_type,
                    &bus,
                    &freqs,
                    &detunes,
                    &qs,
                    &gains,
                    frames,
                )
            }
            NodeKind::Iir {
                feedforward,
                feedback,
            } => {
                let bus = sum_inputs(audio, frames);
                self.process_iir(id, &bus, feedforward, feedback, frames)
            }
            NodeKind::Delay {
                delay_time,
                max_delay,
            } => {
                let times = self.param_samples(graph, delay_time, frames, memo, visiting);
                let bus = sum_inputs(audio, frames);
                self.process_delay(id, &bus, &times, *max_delay, frames)
            }
            NodeKind::Compressor {
                threshold,
                knee,
                ratio,
                attack,
                release,
                reduction,
            } => {
                let thr = self.param_samples(graph, threshold, frames, memo, visiting);
                let kn = self.param_samples(graph, knee, frames, memo, visiting);
                let rat = self.param_samples(graph, ratio, frames, memo, visiting);
                let atk = self.param_samples(graph, attack, frames, memo, visiting);
                let rel = self.param_samples(graph, release, frames, memo, visiting);
                let bus = sum_inputs(audio, frames);
                let detector = match self.dsp.get(&id) {
                    Some(DspState::Compressor { detector }) => *detector,
                    _ => 0.0,
                };
                let mut detector = detector;
                let (out, reduced) = compress(
                    &bus,
                    rate,
                    thr.first().copied().unwrap_or(-24.0),
                    kn.first().copied().unwrap_or(30.0),
                    rat.first().copied().unwrap_or(12.0),
                    atk.first().copied().unwrap_or(0.003),
                    rel.first().copied().unwrap_or(0.25),
                    &mut detector,
                );
                reduction.store(reduced.to_bits(), std::sync::atomic::Ordering::Relaxed);
                self.dsp.insert(id, DspState::Compressor { detector });
                out
            }
            NodeKind::WaveShaper { curve, oversample } => {
                let bus = sum_inputs(audio, frames);
                match curve {
                    Some(curve) if curve.len() >= 2 => bus
                        .into_iter()
                        .map(|channel| waveshape(&channel, curve, *oversample))
                        .collect(),
                    _ => bus,
                }
            }
            NodeKind::Convolver {
                ir,
                ir_rate: _,
                normalize,
            } => {
                let bus = sum_inputs(audio, frames);
                let Some(ir) = ir else {
                    return vec![vec![0.0; frames]; bus.len().max(1)];
                };
                if ir.is_empty() || ir[0].is_empty() {
                    return vec![vec![0.0; frames]; bus.len().max(1)];
                }
                let scale = convolver_scale(ir, rate, *normalize);
                let overlap = match self.dsp.remove(&id) {
                    Some(DspState::Convolver { overlap }) => overlap,
                    _ => Vec::new(),
                };
                let mut overlap = overlap;
                let out = convolve_block(&bus, ir, scale, &mut overlap);
                self.dsp.insert(id, DspState::Convolver { overlap });
                out
            }
            NodeKind::Analyser { buffer } => {
                let bus = sum_inputs(audio, frames);
                let mono = mix_to(bus.clone(), 1, frames);
                if let Some(channel) = mono.first() {
                    buffer.write_mono(channel);
                }
                bus
            }
            NodeKind::ChannelSplitter { outputs } => {
                let bus = sum_inputs(audio, frames);
                let mut channels = mix_to(bus, (*outputs).max(1), frames);
                while channels.len() < *outputs {
                    channels.push(vec![0.0; frames]);
                }
                channels.truncate(*outputs);
                channels
            }
            NodeKind::ChannelMerger { inputs: count } => {
                let count = (*count).max(1);
                let mut out = vec![vec![0.0f32; frames]; count];
                for (input_index, bus) in inputs {
                    let channel = input_index as usize;
                    if channel >= count {
                        continue;
                    }
                    let mono = mix_to(bus, 1, frames);
                    if let Some(samples) = mono.first() {
                        for (dest, sample) in out[channel].iter_mut().zip(samples) {
                            *dest += *sample;
                        }
                    }
                }
                out
            }
        }
    }

    fn process_panner(
        &mut self,
        graph: &GraphSnapshot,
        settings: &PannerSettings,
        audio: Vec<Bus>,
        frames: usize,
        memo: &mut HashMap<u64, Bus>,
        visiting: &mut Vec<u64>,
    ) -> Bus {
        let mut sample = |timeline: &ParamTimeline| {
            self.param_samples(graph, timeline, frames, memo, visiting)
                .first()
                .copied()
                .unwrap_or(0.0) as f64
        };
        let position = [
            sample(&settings.position.x),
            sample(&settings.position.y),
            sample(&settings.position.z),
        ];
        let orientation = [
            sample(&settings.orientation.x),
            sample(&settings.orientation.y),
            sample(&settings.orientation.z),
        ];
        let listener = [
            sample(&settings.listener_position.x),
            sample(&settings.listener_position.y),
            sample(&settings.listener_position.z),
        ];
        let forward = [
            sample(&settings.listener_forward.x),
            sample(&settings.listener_forward.y),
            sample(&settings.listener_forward.z),
        ];
        let up = [
            sample(&settings.listener_up.x),
            sample(&settings.listener_up.y),
            sample(&settings.listener_up.z),
        ];
        let bus = sum_inputs(audio, frames);
        spatialize(
            bus,
            position,
            orientation,
            listener,
            forward,
            up,
            settings,
            frames,
        )
    }

    fn process_biquad(
        &mut self,
        id: u64,
        filter_type: BiquadType,
        bus: &[Vec<f32>],
        freqs: &[f32],
        detunes: &[f32],
        qs: &[f32],
        gains: &[f32],
        frames: usize,
    ) -> Bus {
        let channels = bus.len().max(1);
        let mut state = match self.dsp.remove(&id) {
            Some(DspState::Biquad(state)) => state,
            _ => vec![[0.0; 4]; channels],
        };
        if state.len() < channels {
            state.resize(channels, [0.0; 4]);
        }
        let mut out = vec![vec![0.0f32; frames]; channels];
        let mut last = None;
        let mut coeffs = biquad_coeffs(filter_type, self.sample_rate, 350.0, 1.0, 0.0);
        for channel in 0..channels {
            for frame in 0..frames {
                let freq = freqs.get(frame).copied().unwrap_or(350.0) as f64
                    * 2f64.powf(detunes.get(frame).copied().unwrap_or(0.0) as f64 / 1200.0);
                let q = qs.get(frame).copied().unwrap_or(1.0) as f64;
                let gain = gains.get(frame).copied().unwrap_or(0.0) as f64;
                let key = (freq.to_bits(), q.to_bits(), gain.to_bits());
                if last != Some(key) {
                    coeffs = biquad_coeffs(filter_type, self.sample_rate, freq, q, gain);
                    last = Some(key);
                }
                let input = bus.get(channel).map(|c| c[frame]).unwrap_or(0.0);
                let mut sample = [0.0];
                biquad_process(&[input], &mut sample, &coeffs, &mut state[channel]);
                out[channel][frame] = sample[0];
            }
        }
        self.dsp.insert(id, DspState::Biquad(state));
        out
    }

    fn process_iir(
        &mut self,
        id: u64,
        bus: &[Vec<f32>],
        feedforward: &[f64],
        feedback: &[f64],
        frames: usize,
    ) -> Bus {
        let channels = bus.len().max(1);
        let (mut x, mut y) = match self.dsp.remove(&id) {
            Some(DspState::Iir { x, y }) => (x, y),
            _ => (vec![Vec::new(); channels], vec![Vec::new(); channels]),
        };
        if x.len() < channels {
            x.resize(channels, Vec::new());
            y.resize(channels, Vec::new());
        }
        let mut out = vec![vec![0.0f32; frames]; channels];
        for channel in 0..channels {
            let input = bus
                .get(channel)
                .cloned()
                .unwrap_or_else(|| vec![0.0; frames]);
            iir_process(
                &input,
                &mut out[channel],
                feedforward,
                feedback,
                &mut x[channel],
                &mut y[channel],
            );
        }
        self.dsp.insert(id, DspState::Iir { x, y });
        out
    }

    fn process_delay(
        &mut self,
        id: u64,
        bus: &[Vec<f32>],
        times: &[f32],
        max_delay: f64,
        frames: usize,
    ) -> Bus {
        let channels = bus.len().max(1);
        let line_len =
            ((max_delay.max(0.0) * self.sample_rate).ceil() as usize).max(RENDER_QUANTUM) + 1;
        let (mut lines, mut write, _) = match self.dsp.remove(&id) {
            Some(DspState::Delay { lines, write, last }) => (lines, write, last),
            _ => (vec![vec![0.0; line_len]; channels], 0, Vec::new()),
        };
        if lines.len() < channels {
            lines.resize(channels, vec![0.0; line_len]);
        }
        for line in &mut lines {
            if line.len() < line_len {
                line.resize(line_len, 0.0);
            }
        }
        let mut out = vec![vec![0.0f32; frames]; channels];
        for frame in 0..frames {
            let delay_samples =
                (times.get(frame).copied().unwrap_or(0.0) as f64 * self.sample_rate).max(0.0);
            for channel in 0..channels {
                let input = bus.get(channel).map(|c| c[frame]).unwrap_or(0.0);
                out[channel][frame] = delay_tick(input, delay_samples, &mut lines[channel], write);
            }
            write = (write + 1) % lines.first().map(Vec::len).unwrap_or(1).max(1);
        }
        self.dsp.insert(
            id,
            DspState::Delay {
                lines,
                write,
                last: out.clone(),
            },
        );
        out
    }

    fn render_media(
        &mut self,
        id: u64,
        queue: &crate::audio_input::PcmQueue,
        audibility: &crate::audio_input::Audibility,
        channels: u16,
        sample_rate: u32,
        frames: usize,
    ) -> Bus {
        let channels = channels.max(1) as usize;
        let mut out = vec![vec![0.0f32; frames]; channels];
        if frames == 0 {
            return out;
        }
        let in_rate = f64::from(sample_rate.max(1));
        let step = in_rate / self.sample_rate.max(1.0);
        let mut pos = self
            .state
            .get(&id)
            .and_then(|state| state.mic_pos)
            .unwrap_or_else(|| queue.start_cursor() as f64);
        if (step - 1.0).abs() < 1e-9 && (pos - pos.round()).abs() < 1e-6 {
            let mut cursor = pos.round() as u64;
            let raw = queue.read_frames(&mut cursor, frames);
            let got = raw.len() / channels;
            for frame in 0..got {
                if !audibility.audible() {
                    continue;
                }
                for channel in 0..channels {
                    out[channel][frame] = raw[frame * channels + channel];
                }
            }
            pos = cursor as f64;
        } else {
            for frame in 0..frames {
                let left_index = pos.floor() as u64;
                let fraction = (pos - left_index as f64) as f32;
                let Some(left) = queue.copy_frame(left_index) else {
                    break;
                };
                let right = if fraction > 0.0 {
                    let Some(right) = queue.copy_frame(left_index + 1) else {
                        break;
                    };
                    right
                } else {
                    left.clone()
                };
                if audibility.audible() {
                    for channel in 0..channels {
                        let start = left.get(channel).copied().unwrap_or(0.0);
                        let end = right.get(channel).copied().unwrap_or(start);
                        out[channel][frame] = start + (end - start) * fraction;
                    }
                }
                pos += step;
            }
        }
        self.state.entry(id).or_default().mic_pos = Some(pos);
        out
    }
}

fn wave_sample(waveform: Waveform, phase: f64) -> f32 {
    (match waveform {
        Waveform::Sine => (2.0 * PI * phase).sin(),
        Waveform::Square => {
            if phase < 0.5 {
                1.0
            } else {
                -1.0
            }
        }
        Waveform::Sawtooth => {
            if phase < 0.5 {
                2.0 * phase
            } else {
                2.0 * phase - 2.0
            }
        }
        Waveform::Triangle => {
            if phase < 0.25 {
                4.0 * phase
            } else if phase < 0.75 {
                2.0 - 4.0 * phase
            } else {
                4.0 * phase - 4.0
            }
        }
    }) as f32
}

fn table_sample(table: &[f32], phase: f64) -> f32 {
    let position = phase * table.len() as f64;
    let base = position.floor() as usize % table.len();
    let next = (base + 1) % table.len();
    let fraction = (position - position.floor()) as f32;
    table[base] + (table[next] - table[base]) * fraction
}

/// Builds the `PeriodicWave` single-cycle table from Fourier coefficients.
pub fn periodic_wave_table(real: &[f64], imag: &[f64], normalize: bool) -> Vec<f32> {
    let harmonics = real.len().max(imag.len());
    let mut table = vec![0.0f64; WAVETABLE_SIZE];
    for (index, sample) in table.iter_mut().enumerate() {
        let t = index as f64 / WAVETABLE_SIZE as f64;
        let mut value = 0.0;
        for k in 1..harmonics {
            let a = real.get(k).copied().unwrap_or(0.0);
            let b = imag.get(k).copied().unwrap_or(0.0);
            let angle = 2.0 * PI * k as f64 * t;
            value += a * angle.cos() + b * angle.sin();
        }
        *sample = value;
    }
    if normalize {
        let peak = table
            .iter()
            .fold(0.0f64, |peak, value| peak.max(value.abs()));
        if peak > 0.0 {
            for sample in &mut table {
                *sample /= peak;
            }
        }
    }
    table.into_iter().map(|sample| sample as f32).collect()
}

fn select_output(bus: &Bus, output: u32, kind: Option<&NodeKind>) -> Bus {
    if kind.is_some_and(NodeKind::is_splitter) {
        let frames = bus.first().map(Vec::len).unwrap_or(0);
        vec![
            bus.get(output as usize)
                .cloned()
                .unwrap_or_else(|| vec![0.0; frames]),
        ]
    } else {
        bus.clone()
    }
}

fn mix_param_inputs(inputs: Vec<Bus>, frames: usize) -> Vec<f32> {
    mix_to(sum_inputs(inputs, frames), 1, frames)
        .into_iter()
        .next()
        .unwrap_or_else(|| vec![0.0; frames])
}

fn sum_inputs(inputs: Vec<Bus>, frames: usize) -> Bus {
    let width = inputs.iter().map(Vec::len).max().unwrap_or(1).max(1);
    let mut out = vec![vec![0.0f32; frames]; width];
    for input in inputs {
        let input = mix_to(input, width, frames);
        for (channel, samples) in out.iter_mut().zip(input) {
            for (sum, sample) in channel.iter_mut().zip(samples) {
                *sum += sample;
            }
        }
    }
    out
}

/// Web Audio "speakers" up/down-mixing for mono and stereo, discrete otherwise.
fn mix_to(bus: Bus, channels: usize, frames: usize) -> Bus {
    let have = bus.len();
    if have == channels {
        return bus;
    }
    match (have, channels) {
        (0, _) => vec![vec![0.0; frames]; channels],
        (1, 2) => vec![bus[0].clone(), bus[0].clone()],
        (2, 1) => vec![
            bus[0]
                .iter()
                .zip(&bus[1])
                .map(|(left, right)| 0.5 * (left + right))
                .collect(),
        ],
        _ => (0..channels)
            .map(|channel| {
                bus.get(channel)
                    .cloned()
                    .unwrap_or_else(|| vec![0.0; frames])
            })
            .collect(),
    }
}

/// Equal-power `StereoPannerNode` processing.
fn stereo_pan(bus: Bus, pan: f32, frames: usize) -> Bus {
    let pan = pan.clamp(-1.0, 1.0) as f64;
    let mut left = vec![0.0f32; frames];
    let mut right = vec![0.0f32; frames];
    if bus.len() == 1 {
        let x = (pan + 1.0) / 2.0;
        let (gain_l, gain_r) = ((x * PI / 2.0).cos() as f32, (x * PI / 2.0).sin() as f32);
        for index in 0..frames {
            left[index] = bus[0][index] * gain_l;
            right[index] = bus[0][index] * gain_r;
        }
    } else {
        let stereo = mix_to(bus, 2, frames);
        let x = if pan <= 0.0 { pan + 1.0 } else { pan };
        let (gain_l, gain_r) = ((x * PI / 2.0).cos() as f32, (x * PI / 2.0).sin() as f32);
        for index in 0..frames {
            let (l, r) = (stereo[0][index], stereo[1][index]);
            if pan <= 0.0 {
                left[index] = l + r * gain_l;
                right[index] = r * gain_r;
            } else {
                left[index] = l * gain_l;
                right[index] = r + l * gain_r;
            }
        }
    }
    vec![left, right]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn length(v: [f64; 3]) -> f64 {
    dot(v, v).sqrt()
}

fn normalize(v: [f64; 3]) -> [f64; 3] {
    let len = length(v);
    if len < 1e-12 {
        v
    } else {
        [v[0] / len, v[1] / len, v[2] / len]
    }
}

fn listener_basis(forward: [f64; 3], up: [f64; 3]) -> ([f64; 3], [f64; 3]) {
    let forward = normalize(forward);
    let right = normalize(cross(forward, up));
    if length(right) < 1e-12 {
        ([1.0, 0.0, 0.0], forward)
    } else {
        (right, forward)
    }
}

fn distance_gain(distance: f64, settings: &PannerSettings) -> f64 {
    let ref_distance = settings.ref_distance.max(0.0);
    let rolloff = settings.rolloff_factor.max(0.0);
    if !distance.is_finite() || distance <= 0.0 {
        return 1.0;
    }
    match settings.distance_model {
        DistanceModel::Linear => {
            let span = (settings.max_distance - ref_distance).max(1e-12);
            (1.0 - rolloff * (distance - ref_distance) / span).clamp(0.0, 1.0)
        }
        DistanceModel::Inverse => {
            ref_distance / (ref_distance + rolloff * (distance - ref_distance).max(0.0)).max(1e-12)
        }
        DistanceModel::Exponential => {
            let ratio = (distance.max(ref_distance) / ref_distance.max(1e-12)).max(0.0);
            ratio.powf(-rolloff)
        }
    }
}

fn cone_gain(
    position: [f64; 3],
    orientation: [f64; 3],
    listener: [f64; 3],
    settings: &PannerSettings,
) -> f64 {
    let inner = settings.cone_inner_angle.clamp(0.0, 360.0);
    if inner >= 360.0 {
        return 1.0;
    }
    let to_listener = [
        listener[0] - position[0],
        listener[1] - position[1],
        listener[2] - position[2],
    ];
    if length(to_listener) < 1e-12 || length(orientation) < 1e-12 {
        return 1.0;
    }
    let cos_angle = dot(normalize(orientation), normalize(to_listener)).clamp(-1.0, 1.0);
    let angle = cos_angle.acos().to_degrees().abs();
    let half_inner = inner / 2.0;
    let half_outer = settings.cone_outer_angle.clamp(0.0, 360.0) / 2.0;
    if angle <= half_inner {
        1.0
    } else if angle >= half_outer || half_outer <= half_inner {
        settings.cone_outer_gain.clamp(0.0, 1.0)
    } else {
        let t = (angle - half_inner) / (half_outer - half_inner);
        1.0 + t * (settings.cone_outer_gain.clamp(0.0, 1.0) - 1.0)
    }
}

/// Equal-power 3D panner. `HRTF` uses the same azimuth/distance/cone gains;
/// measured HRTF impulse responses are not bundled.
fn spatialize(
    bus: Bus,
    position: [f64; 3],
    orientation: [f64; 3],
    listener: [f64; 3],
    forward: [f64; 3],
    up: [f64; 3],
    settings: &PannerSettings,
    frames: usize,
) -> Bus {
    let delta = [
        position[0] - listener[0],
        position[1] - listener[1],
        position[2] - listener[2],
    ];
    let distance = length(delta);
    let gain = (distance_gain(distance, settings)
        * cone_gain(position, orientation, listener, settings)) as f32;
    let (right, front) = listener_basis(forward, up);
    let x = dot(delta, right);
    let z = dot(delta, front);
    let mut azimuth = if x == 0.0 && z == 0.0 {
        0.0
    } else {
        x.atan2(z).to_degrees()
    };
    if azimuth > 90.0 {
        azimuth = 180.0 - azimuth;
    } else if azimuth < -90.0 {
        azimuth = -180.0 - azimuth;
    }
    let pan = (azimuth / 90.0).clamp(-1.0, 1.0) as f32;
    let mut panned = stereo_pan(bus, pan, frames);
    for channel in &mut panned {
        for sample in channel.iter_mut() {
            *sample *= gain;
        }
    }
    let _ = settings.panning_model;
    panned
}

#[cfg(test)]
mod tests {
    use super::*;

    fn graph(nodes: Vec<(u64, NodeKind, Vec<u64>)>) -> GraphSnapshot {
        GraphSnapshot {
            nodes: nodes
                .into_iter()
                .map(|(id, kind, inputs)| {
                    (
                        id,
                        NodeSnapshot {
                            kind,
                            inputs: inputs.into_iter().map(Wire::from_node).collect(),
                        },
                    )
                })
                .collect(),
            destination: 1,
            extra_sinks: Vec::new(),
            skip_stream_output: false,
            unsupported: Vec::new(),
        }
    }

    fn p(value: f64) -> ParamTimeline {
        ParamTimeline::constant(value)
    }

    fn started(start: f64) -> Schedule {
        Schedule {
            start: Some(start),
            stop: None,
        }
    }

    fn oscillator(waveform: Waveform, frequency: f64, schedule: Schedule) -> NodeKind {
        NodeKind::Oscillator {
            waveform: Some(waveform),
            table: None,
            frequency: p(frequency),
            detune: p(0.0),
            schedule,
        }
    }

    #[test]
    fn sine_oscillator_through_gain_matches_closed_form() {
        let graph = graph(vec![
            (1, NodeKind::Destination, vec![3]),
            (2, oscillator(Waveform::Sine, 440.0, started(0.0)), vec![]),
            (3, NodeKind::Gain { gain: p(0.5) }, vec![2]),
        ]);
        let mut renderer = Renderer::new(48_000.0, 1, 0.0);
        let out = renderer.render_planar(&graph, 1000);
        for (index, sample) in out[0].iter().enumerate() {
            let expected = 0.5 * (2.0 * PI * 440.0 * index as f64 / 48_000.0).sin();
            assert!((*sample as f64 - expected).abs() < 1e-4, "frame {index}");
        }
        assert_eq!(renderer.frames_rendered(), 1000);
    }

    #[test]
    fn mono_source_upmixes_to_stereo_destination_and_detune_shifts_pitch() {
        let graph = graph(vec![
            (1, NodeKind::Destination, vec![2]),
            (
                2,
                NodeKind::Oscillator {
                    waveform: Some(Waveform::Square),
                    table: None,
                    frequency: p(1_000.0),
                    detune: p(1_200.0),
                    schedule: started(0.0),
                },
                vec![],
            ),
        ]);
        let mut renderer = Renderer::new(8_000.0, 2, 0.0);
        let out = renderer.render_planar(&graph, 8);
        // 2 kHz square at 8 kHz: + + - - repeating, identical on both channels.
        assert_eq!(out[0], vec![1.0, 1.0, -1.0, -1.0, 1.0, 1.0, -1.0, -1.0]);
        assert_eq!(out[0], out[1]);
    }

    #[test]
    fn scheduled_sources_start_and_stop_on_sample_boundaries() {
        let graph = graph(vec![
            (1, NodeKind::Destination, vec![2]),
            (
                2,
                NodeKind::ConstantSource {
                    offset: p(0.25),
                    schedule: Schedule {
                        start: Some(0.5),
                        stop: Some(0.75),
                    },
                },
                vec![],
            ),
        ]);
        let mut renderer = Renderer::new(8.0, 1, 0.0);
        let out = renderer.render_planar(&graph, 8);
        assert_eq!(out[0], vec![0.0, 0.0, 0.0, 0.0, 0.25, 0.25, 0.0, 0.0]);
    }

    #[test]
    fn buffer_source_resamples_loops_and_reports_natural_end() {
        let buffer = Arc::new(vec![vec![0.0, 1.0, 2.0, 3.0]]);
        let source = |looping, playback_rate| NodeKind::BufferSource {
            channels: Arc::clone(&buffer),
            buffer_rate: 4.0,
            playback_rate: p(playback_rate),
            detune: p(0.0),
            looping,
            loop_start: 0.0,
            loop_end: 0.0,
            offset: 0.0,
            duration: None,
            schedule: started(0.0),
        };
        let once = graph(vec![
            (1, NodeKind::Destination, vec![2]),
            (2, source(false, 1.0), vec![]),
        ]);
        let mut renderer = Renderer::new(4.0, 1, 0.0);
        assert_eq!(
            renderer.render_planar(&once, 6)[0],
            vec![0.0, 1.0, 2.0, 3.0, 0.0, 0.0]
        );
        assert_eq!(renderer.finished_sources(), vec![2]);

        let half_speed = graph(vec![
            (1, NodeKind::Destination, vec![2]),
            (2, source(false, 0.5), vec![]),
        ]);
        let mut renderer = Renderer::new(4.0, 1, 0.0);
        assert_eq!(
            renderer.render_planar(&half_speed, 4)[0],
            vec![0.0, 0.5, 1.0, 1.5]
        );

        let looped = graph(vec![
            (1, NodeKind::Destination, vec![2]),
            (2, source(true, 1.0), vec![]),
        ]);
        let mut renderer = Renderer::new(4.0, 1, 0.0);
        assert_eq!(
            renderer.render_planar(&looped, 6)[0],
            vec![0.0, 1.0, 2.0, 3.0, 0.0, 1.0]
        );
        assert!(renderer.finished_sources().is_empty());
    }

    #[test]
    fn fan_in_sums_and_device_output_is_interleaved_and_clamped() {
        let graph = graph(vec![
            (1, NodeKind::Destination, vec![2, 3]),
            (
                2,
                NodeKind::ConstantSource {
                    offset: p(0.75),
                    schedule: started(0.0),
                },
                vec![],
            ),
            (
                3,
                NodeKind::ConstantSource {
                    offset: p(0.5),
                    schedule: started(0.0),
                },
                vec![],
            ),
        ]);
        let mut renderer = Renderer::new(48_000.0, 2, 0.0);
        assert_eq!(renderer.render_planar(&graph, 1)[0][0], 1.25);
        let mut device = vec![0.0f32; 6];
        renderer.render_interleaved(&graph, &mut device, 2);
        assert_eq!(device, vec![1.0; 6]);
    }

    #[test]
    fn periodic_wave_table_and_stereo_panner_follow_spec_formulas() {
        let table = periodic_wave_table(&[0.0, 0.0], &[0.0, 2.0], true);
        assert!((table[WAVETABLE_SIZE / 4] - 1.0).abs() < 1e-6);
        assert!(table[0].abs() < 1e-6);
        let panned = stereo_pan(vec![vec![1.0]], 1.0, 1);
        assert!(panned[0][0].abs() < 1e-6);
        assert!((panned[1][0] - 1.0).abs() < 1e-6);
        let centred = stereo_pan(vec![vec![1.0]], 0.0, 1);
        assert!((centred[0][0] - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6);
    }

    fn pose(x: f64, y: f64, z: f64) -> PannerPose {
        PannerPose {
            x: p(x),
            y: p(y),
            z: p(z),
        }
    }

    fn panner_at(x: f64, y: f64, z: f64, distance_model: DistanceModel) -> NodeKind {
        NodeKind::Panner {
            settings: Box::new(PannerSettings {
                position: pose(x, y, z),
                orientation: pose(1.0, 0.0, 0.0),
                listener_position: pose(0.0, 0.0, 0.0),
                listener_forward: pose(0.0, 0.0, -1.0),
                listener_up: pose(0.0, 1.0, 0.0),
                panning_model: PanningModel::EqualPower,
                distance_model,
                ref_distance: 1.0,
                max_distance: 10_000.0,
                rolloff_factor: 1.0,
                cone_inner_angle: 360.0,
                cone_outer_angle: 360.0,
                cone_outer_gain: 0.0,
            }),
        }
    }

    #[test]
    fn panner_sends_a_right_hand_source_to_the_right_and_attenuates_distance() {
        let hard_right = graph(vec![
            (1, NodeKind::Destination, vec![3]),
            (
                2,
                NodeKind::ConstantSource {
                    offset: p(1.0),
                    schedule: started(0.0),
                },
                vec![],
            ),
            (3, panner_at(1.0, 0.0, 0.0, DistanceModel::Inverse), vec![2]),
        ]);
        let mut renderer = Renderer::new(8.0, 2, 0.0);
        let out = renderer.render_planar(&hard_right, 1);
        assert!(out[0][0].abs() < 1e-5, "left {}", out[0][0]);
        assert!((out[1][0] - 1.0).abs() < 1e-5, "right {}", out[1][0]);

        let far = graph(vec![
            (1, NodeKind::Destination, vec![3]),
            (
                2,
                NodeKind::ConstantSource {
                    offset: p(1.0),
                    schedule: started(0.0),
                },
                vec![],
            ),
            (
                3,
                panner_at(10.0, 0.0, 0.0, DistanceModel::Inverse),
                vec![2],
            ),
        ]);
        let mut renderer = Renderer::new(8.0, 2, 0.0);
        let out = renderer.render_planar(&far, 1);
        assert!(out[0][0].abs() < 1e-5, "far left {}", out[0][0]);
        assert!((out[1][0] - 0.1).abs() < 1e-4, "far right {}", out[1][0]);
    }

    #[test]
    fn stream_destination_appends_mixed_pcm_and_can_be_read_back() {
        let queue = crate::audio_input::PcmQueue::new(1, 8);
        let graph = GraphSnapshot {
            nodes: [
                (
                    1,
                    NodeSnapshot {
                        kind: NodeKind::Destination,
                        inputs: vec![],
                    },
                ),
                (
                    2,
                    NodeSnapshot {
                        kind: NodeKind::ConstantSource {
                            offset: p(0.25),
                            schedule: started(0.0),
                        },
                        inputs: vec![],
                    },
                ),
                (
                    3,
                    NodeSnapshot {
                        kind: NodeKind::StreamDestination {
                            queue: Arc::clone(&queue),
                            channels: 1,
                        },
                        inputs: vec![Wire::from_node(2)],
                    },
                ),
            ]
            .into_iter()
            .collect(),
            destination: 1,
            extra_sinks: vec![3],
            skip_stream_output: false,
            unsupported: Vec::new(),
        };
        let mut renderer = Renderer::new(8.0, 1, 0.0);
        assert_eq!(renderer.render_planar(&graph, 2)[0], vec![0.0, 0.0]);
        let mut cursor = queue.start_cursor();
        assert_eq!(queue.read_frames(&mut cursor, 2), vec![0.25, 0.25]);
    }

    #[test]
    fn unsupported_nodes_and_cycles_render_silence() {
        let graph = graph(vec![
            (1, NodeKind::Destination, vec![3]),
            (
                2,
                NodeKind::ConstantSource {
                    offset: p(1.0),
                    schedule: started(0.0),
                },
                vec![],
            ),
            (3, NodeKind::Silent, vec![2, 4]),
            (4, NodeKind::Gain { gain: p(1.0) }, vec![3]),
        ]);
        let mut renderer = Renderer::new(8.0, 1, 0.0);
        assert_eq!(renderer.render_planar(&graph, 2)[0], vec![0.0, 0.0]);
    }

    fn media_stream(samples: &[f32], capture_rate: u32, audible: bool) -> NodeKind {
        let queue = crate::audio_input::PcmQueue::new(1, capture_rate);
        queue.push_interleaved(samples);
        let audibility = Arc::new(crate::audio_input::Audibility::new());
        audibility.set_enabled(audible);
        NodeKind::MediaStream {
            queue,
            audibility,
            channels: 1,
            sample_rate: capture_rate,
        }
    }

    #[test]
    fn media_stream_copies_matching_rate_and_silence_when_muted() {
        let connected = graph(vec![
            (1, NodeKind::Destination, vec![3]),
            (
                2,
                media_stream(&[0.25, -0.5, 0.125, -0.125], 8_000, true),
                vec![],
            ),
            (3, NodeKind::Gain { gain: p(0.5) }, vec![2]),
        ]);
        let mut renderer = Renderer::new(8_000.0, 2, 0.0);
        let out = renderer.render_planar(&connected, 4);
        assert_eq!(out[0], vec![0.125, -0.25, 0.0625, -0.0625]);
        assert_eq!(out[0], out[1]);

        let muted = graph(vec![
            (1, NodeKind::Destination, vec![2]),
            (2, media_stream(&[1.0, 1.0, 1.0, 1.0], 8_000, false), vec![]),
        ]);
        let mut renderer = Renderer::new(8_000.0, 1, 0.0);
        assert_eq!(renderer.render_planar(&muted, 4)[0], vec![0.0; 4]);
        assert_eq!(renderer.render_planar(&muted, 4)[0], vec![0.0; 4]);
    }

    #[test]
    fn media_stream_resamples_linearly_between_capture_and_context_rates() {
        let up = graph(vec![
            (1, NodeKind::Destination, vec![2]),
            (2, media_stream(&[0.0, 1.0, 0.0, -1.0], 8_000, true), vec![]),
        ]);
        let mut renderer = Renderer::new(16_000.0, 1, 0.0);
        let out = renderer.render_planar(&up, 8);
        let expected = [0.0, 0.5, 1.0, 0.5, 0.0, -0.5, -1.0, 0.0];
        for (index, (sample, expected)) in out[0].iter().zip(expected).enumerate() {
            assert!(
                (sample - expected).abs() < 1e-5,
                "upsample frame {index}: {sample} != {expected}"
            );
        }

        let down = graph(vec![
            (1, NodeKind::Destination, vec![2]),
            (2, media_stream(&[1.0, 2.0, 3.0, 4.0], 8_000, true), vec![]),
        ]);
        let mut renderer = Renderer::new(4_000.0, 1, 0.0);
        let out = renderer.render_planar(&down, 2);
        assert!((out[0][0] - 1.0).abs() < 1e-5);
        assert!((out[0][1] - 3.0).abs() < 1e-5);
    }

    #[test]
    fn gain_linear_ramp_follows_the_audio_clock() {
        use crate::audio_param::{AutomationEvent, EventKind, insert_event};
        let mut gain = p(0.0);
        insert_event(
            &mut gain.events,
            AutomationEvent {
                time: 0.0,
                value: 0.0,
                kind: EventKind::SetValue,
            },
        )
        .unwrap();
        insert_event(
            &mut gain.events,
            AutomationEvent {
                time: 1.0,
                value: 1.0,
                kind: EventKind::LinearRamp,
            },
        )
        .unwrap();
        let graph = graph(vec![
            (1, NodeKind::Destination, vec![3]),
            (
                2,
                NodeKind::ConstantSource {
                    offset: p(1.0),
                    schedule: started(0.0),
                },
                vec![],
            ),
            (3, NodeKind::Gain { gain }, vec![2]),
        ]);
        let mut renderer = Renderer::new(8.0, 1, 0.0);
        let out = renderer.render_planar(&graph, 8);
        for (index, sample) in out[0].iter().enumerate() {
            let expected = index as f32 / 8.0;
            assert!(
                (sample - expected).abs() < 1e-5,
                "frame {index}: {sample} != {expected}"
            );
        }
    }

    #[test]
    fn delay_shifts_a_constant_by_whole_samples() {
        let graph = graph(vec![
            (1, NodeKind::Destination, vec![3]),
            (
                2,
                NodeKind::ConstantSource {
                    offset: p(0.5),
                    schedule: started(0.0),
                },
                vec![],
            ),
            (
                3,
                NodeKind::Delay {
                    delay_time: p(0.25),
                    max_delay: 1.0,
                },
                vec![2],
            ),
        ]);
        let mut renderer = Renderer::new(8.0, 1, 0.0);
        let out = renderer.render_planar(&graph, 6);
        assert_eq!(out[0][0], 0.0);
        assert_eq!(out[0][1], 0.0);
        assert!((out[0][2] - 0.5).abs() < 1e-6);
        assert!((out[0][3] - 0.5).abs() < 1e-6);
    }

    #[test]
    fn identity_wave_shaper_and_impulse_convolver_pass_through() {
        let graph = graph(vec![
            (1, NodeKind::Destination, vec![4]),
            (
                2,
                NodeKind::ConstantSource {
                    offset: p(0.25),
                    schedule: started(0.0),
                },
                vec![],
            ),
            (
                3,
                NodeKind::WaveShaper {
                    curve: Some(Arc::new(vec![-1.0, 0.0, 1.0])),
                    oversample: crate::audio_dsp::Oversample::None,
                },
                vec![2],
            ),
            (
                4,
                NodeKind::Convolver {
                    ir: Some(Arc::new(vec![vec![1.0]])),
                    ir_rate: 8.0,
                    normalize: false,
                },
                vec![3],
            ),
        ]);
        let mut renderer = Renderer::new(8.0, 1, 0.0);
        let out = renderer.render_planar(&graph, 2);
        assert!((out[0][0] - 0.25).abs() < 1e-5);
        assert!((out[0][1] - 0.25).abs() < 1e-5);
    }

    #[test]
    fn channel_splitter_and_merger_route_individual_channels() {
        let graph = GraphSnapshot {
            nodes: [
                (
                    1,
                    NodeSnapshot {
                        kind: NodeKind::Destination,
                        inputs: vec![Wire {
                            node: 4,
                            output: 0,
                            input: 0,
                        }],
                    },
                ),
                (
                    2,
                    NodeSnapshot {
                        kind: NodeKind::ConstantSource {
                            offset: p(0.25),
                            schedule: started(0.0),
                        },
                        inputs: vec![],
                    },
                ),
                (
                    3,
                    NodeSnapshot {
                        kind: NodeKind::ConstantSource {
                            offset: p(-0.5),
                            schedule: started(0.0),
                        },
                        inputs: vec![],
                    },
                ),
                (
                    4,
                    NodeSnapshot {
                        kind: NodeKind::ChannelMerger { inputs: 2 },
                        inputs: vec![
                            Wire {
                                node: 2,
                                output: 0,
                                input: 0,
                            },
                            Wire {
                                node: 3,
                                output: 0,
                                input: 1,
                            },
                        ],
                    },
                ),
            ]
            .into_iter()
            .collect(),
            destination: 1,
            extra_sinks: Vec::new(),
            skip_stream_output: false,
            unsupported: Vec::new(),
        };
        let mut renderer = Renderer::new(8.0, 2, 0.0);
        let out = renderer.render_planar(&graph, 1);
        assert!((out[0][0] - 0.25).abs() < 1e-6);
        assert!((out[1][0] + 0.5).abs() < 1e-6);

        let split = GraphSnapshot {
            nodes: [
                (
                    1,
                    NodeSnapshot {
                        kind: NodeKind::Destination,
                        inputs: vec![Wire {
                            node: 3,
                            output: 1,
                            input: 0,
                        }],
                    },
                ),
                (
                    2,
                    NodeSnapshot {
                        kind: NodeKind::ChannelMerger { inputs: 2 },
                        inputs: vec![
                            Wire {
                                node: 4,
                                output: 0,
                                input: 0,
                            },
                            Wire {
                                node: 5,
                                output: 0,
                                input: 1,
                            },
                        ],
                    },
                ),
                (
                    3,
                    NodeSnapshot {
                        kind: NodeKind::ChannelSplitter { outputs: 2 },
                        inputs: vec![Wire::from_node(2)],
                    },
                ),
                (
                    4,
                    NodeSnapshot {
                        kind: NodeKind::ConstantSource {
                            offset: p(0.25),
                            schedule: started(0.0),
                        },
                        inputs: vec![],
                    },
                ),
                (
                    5,
                    NodeSnapshot {
                        kind: NodeKind::ConstantSource {
                            offset: p(-0.5),
                            schedule: started(0.0),
                        },
                        inputs: vec![],
                    },
                ),
            ]
            .into_iter()
            .collect(),
            destination: 1,
            extra_sinks: Vec::new(),
            skip_stream_output: false,
            unsupported: Vec::new(),
        };
        let mut renderer = Renderer::new(8.0, 1, 0.0);
        let out = renderer.render_planar(&split, 1);
        assert!((out[0][0] + 0.5).abs() < 1e-6);
    }

    #[test]
    fn param_input_adds_to_intrinsic_gain() {
        let mut gain = p(0.5);
        gain.inputs.push(Wire::from_node(3));
        let graph = graph(vec![
            (1, NodeKind::Destination, vec![4]),
            (
                2,
                NodeKind::ConstantSource {
                    offset: p(1.0),
                    schedule: started(0.0),
                },
                vec![],
            ),
            (
                3,
                NodeKind::ConstantSource {
                    offset: p(0.25),
                    schedule: started(0.0),
                },
                vec![],
            ),
            (4, NodeKind::Gain { gain }, vec![2]),
        ]);
        let mut renderer = Renderer::new(8.0, 1, 0.0);
        let out = renderer.render_planar(&graph, 1);
        assert!((out[0][0] - 0.75).abs() < 1e-6);
    }

    #[test]
    fn delay_feedback_cycle_does_not_recurse_forever() {
        let graph = GraphSnapshot {
            nodes: [
                (
                    1,
                    NodeSnapshot {
                        kind: NodeKind::Destination,
                        inputs: vec![Wire::from_node(3)],
                    },
                ),
                (
                    2,
                    NodeSnapshot {
                        kind: NodeKind::ConstantSource {
                            offset: p(1.0),
                            schedule: started(0.0),
                        },
                        inputs: vec![],
                    },
                ),
                (
                    3,
                    NodeSnapshot {
                        kind: NodeKind::Delay {
                            delay_time: p(0.0),
                            max_delay: 1.0,
                        },
                        inputs: vec![Wire::from_node(4)],
                    },
                ),
                (
                    4,
                    NodeSnapshot {
                        kind: NodeKind::Gain { gain: p(0.5) },
                        inputs: vec![Wire::from_node(2), Wire::from_node(3)],
                    },
                ),
            ]
            .into_iter()
            .collect(),
            destination: 1,
            extra_sinks: Vec::new(),
            skip_stream_output: false,
            unsupported: Vec::new(),
        };
        let mut renderer = Renderer::new(8.0, 1, 0.0);
        let out = renderer.render_planar(&graph, 4);
        assert!(out[0].iter().all(|sample| sample.is_finite()));
        assert!(out[0][0].abs() > 0.0);
    }
}
