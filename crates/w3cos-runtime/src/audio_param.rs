//! AudioParam automation timelines sampled against the audio clock.
//!
//! Events follow the Web Audio spec: `setValueAtTime`, linear and exponential
//! ramps, `setTargetAtTime`, `setValueCurveAtTime`, `cancelScheduledValues`
//! and `cancelAndHoldAtTime`. The renderer adds any AudioParam-input audio
//! after the intrinsic value is computed.

use std::sync::Arc;

/// One graph connection: source node `node`'s `output` into dest `input`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wire {
    pub node: u64,
    pub output: u32,
    pub input: u32,
}

impl Wire {
    pub fn from_node(node: u64) -> Self {
        Self {
            node,
            output: 0,
            input: 0,
        }
    }
}

/// One scheduled change on an AudioParam timeline.
#[derive(Clone, Debug, PartialEq)]
pub struct AutomationEvent {
    pub time: f64,
    pub value: f64,
    pub kind: EventKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum EventKind {
    SetValue,
    LinearRamp,
    ExponentialRamp,
    SetTarget {
        time_constant: f64,
    },
    SetValueCurve {
        duration: f64,
        values: Arc<Vec<f32>>,
    },
}

/// Snapshot of an AudioParam used while rendering a quantum.
#[derive(Clone, Debug)]
pub struct ParamTimeline {
    /// Value used before the first event, and after `.value` is assigned with
    /// no future events.
    pub explicit: f64,
    pub min: f64,
    pub max: f64,
    pub k_rate: bool,
    pub events: Vec<AutomationEvent>,
    /// Nodes whose output is summed with the intrinsic value.
    pub inputs: Vec<Wire>,
}

impl ParamTimeline {
    pub fn constant(value: f64) -> Self {
        Self {
            explicit: value,
            min: f64::NEG_INFINITY,
            max: f64::INFINITY,
            k_rate: false,
            events: Vec::new(),
            inputs: Vec::new(),
        }
    }

    pub fn clamped(value: f64, min: f64, max: f64) -> Self {
        Self {
            explicit: value.clamp(min, max),
            min,
            max,
            k_rate: false,
            events: Vec::new(),
            inputs: Vec::new(),
        }
    }

    pub fn clamp(&self, value: f64) -> f64 {
        value.clamp(self.min, self.max)
    }

    /// Intrinsic (automation-only) value at audio-clock time `time`.
    pub fn intrinsic_at(&self, time: f64) -> f64 {
        self.clamp(sample_events(&self.events, self.explicit, time))
    }

    /// Fills `frames` samples starting at `t0`. `extra[i]` is the AudioParam
    /// input mix for that frame (already downmixed to mono).
    pub fn fill(&self, t0: f64, sample_rate: f64, frames: usize, extra: &[f32]) -> Vec<f32> {
        if frames == 0 {
            return Vec::new();
        }
        let rate = sample_rate.max(1.0);
        if self.k_rate {
            let extra0 = extra.first().copied().unwrap_or(0.0) as f64;
            let value = self.clamp(self.intrinsic_at(t0) + extra0) as f32;
            return vec![value; frames];
        }
        (0..frames)
            .map(|index| {
                let time = t0 + index as f64 / rate;
                let extra = extra.get(index).copied().unwrap_or(0.0) as f64;
                self.clamp(self.intrinsic_at(time) + extra) as f32
            })
            .collect()
    }
}

fn sample_events(events: &[AutomationEvent], explicit: f64, time: f64) -> f64 {
    if events.is_empty() {
        return explicit;
    }
    let mut prev = None;
    let mut next = None;
    for (index, event) in events.iter().enumerate() {
        if event.time <= time {
            prev = Some(index);
        } else {
            next = Some(index);
            break;
        }
    }
    match prev {
        None => match next {
            Some(index) => ramp_from(explicit, 0.0, &events[index], time).unwrap_or(explicit),
            None => explicit,
        },
        Some(index) => {
            let event = &events[index];
            if let EventKind::SetValueCurve { duration, values } = &event.kind {
                if time < event.time + duration {
                    return curve_value(values, event.time, *duration, time);
                }
            }
            let held = held_value(events, index, explicit, time);
            match next {
                Some(next_index) => {
                    ramp_from(held, event.time.max(0.0), &events[next_index], time).unwrap_or(held)
                }
                None => held,
            }
        }
    }
}

fn held_value(events: &[AutomationEvent], index: usize, explicit: f64, time: f64) -> f64 {
    let event = &events[index];
    match &event.kind {
        EventKind::SetTarget { time_constant } => {
            let start = value_at_event(events, index, explicit);
            set_target(start, event.value, *time_constant, time - event.time)
        }
        EventKind::SetValueCurve { duration, values } => {
            if time < event.time + duration {
                curve_value(values, event.time, *duration, time)
            } else {
                values.last().copied().unwrap_or(0.0) as f64
            }
        }
        _ => event.value,
    }
}

/// Value of the timeline at `event.time` just as that event begins, used as
/// the starting value of a SetTarget.
fn value_at_event(events: &[AutomationEvent], index: usize, explicit: f64) -> f64 {
    if index == 0 {
        return match &events[0].kind {
            EventKind::SetValue | EventKind::LinearRamp | EventKind::ExponentialRamp => {
                events[0].value
            }
            EventKind::SetTarget { .. } => explicit,
            EventKind::SetValueCurve { values, .. } => {
                values.first().copied().unwrap_or(0.0) as f64
            }
        };
    }
    let previous = &events[index - 1];
    match &previous.kind {
        EventKind::SetValueCurve { duration, values } => {
            if events[index].time < previous.time + duration {
                curve_value(values, previous.time, *duration, events[index].time)
            } else {
                values.last().copied().unwrap_or(0.0) as f64
            }
        }
        EventKind::SetTarget { time_constant } => {
            let start = value_at_event(events, index - 1, explicit);
            set_target(
                start,
                previous.value,
                *time_constant,
                events[index].time - previous.time,
            )
        }
        _ => previous.value,
    }
}

fn ramp_from(start_value: f64, start_time: f64, next: &AutomationEvent, time: f64) -> Option<f64> {
    match next.kind {
        EventKind::LinearRamp => Some(linear(start_value, start_time, next.value, next.time, time)),
        EventKind::ExponentialRamp => Some(exponential(
            start_value,
            start_time,
            next.value,
            next.time,
            time,
        )),
        _ => None,
    }
}

fn linear(v1: f64, t1: f64, v2: f64, t2: f64, t: f64) -> f64 {
    if (t2 - t1).abs() < f64::EPSILON {
        return v2;
    }
    v1 + (v2 - v1) * ((t - t1) / (t2 - t1)).clamp(0.0, 1.0)
}

fn exponential(v1: f64, t1: f64, v2: f64, t2: f64, t: f64) -> f64 {
    if v1 == 0.0 || v2 == 0.0 || v1.is_sign_positive() != v2.is_sign_positive() {
        return linear(v1, t1, v2, t2, t);
    }
    if (t2 - t1).abs() < f64::EPSILON {
        return v2;
    }
    let ratio = ((t - t1) / (t2 - t1)).clamp(0.0, 1.0);
    v1 * (v2 / v1).powf(ratio)
}

fn set_target(start: f64, target: f64, time_constant: f64, dt: f64) -> f64 {
    if dt <= 0.0 {
        return start;
    }
    if time_constant <= 0.0 {
        return target;
    }
    target + (start - target) * (-dt / time_constant).exp()
}

fn curve_value(values: &[f32], start: f64, duration: f64, time: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    if values.len() == 1 || duration <= 0.0 {
        return values[0] as f64;
    }
    let position = ((time - start) / duration).clamp(0.0, 1.0) * (values.len() - 1) as f64;
    let index = position.floor() as usize;
    let next = (index + 1).min(values.len() - 1);
    let fraction = position - index as f64;
    values[index] as f64 + (values[next] as f64 - values[index] as f64) * fraction
}

/// Inserts `event` in time order. A `SetValueCurve` that overlaps any other
/// event returns `Err("overlap")`.
pub fn insert_event(
    events: &mut Vec<AutomationEvent>,
    event: AutomationEvent,
) -> Result<(), &'static str> {
    if let EventKind::SetValueCurve { duration, .. } = event.kind {
        let end = event.time + duration;
        for existing in events.iter() {
            if times_overlap(existing, event.time, end) {
                return Err("overlap");
            }
        }
    } else {
        for existing in events.iter() {
            if let EventKind::SetValueCurve { duration, .. } = existing.kind {
                if event.time > existing.time && event.time < existing.time + duration {
                    return Err("overlap");
                }
            }
        }
    }
    if let Some(index) = events
        .iter()
        .position(|existing| existing.time == event.time)
    {
        if same_replaceable(&events[index].kind, &event.kind) {
            events[index] = event;
            return Ok(());
        }
    }
    let index = events.partition_point(|existing| existing.time <= event.time);
    events.insert(index, event);
    Ok(())
}

fn same_replaceable(left: &EventKind, right: &EventKind) -> bool {
    matches!(
        (left, right),
        (EventKind::SetValue, EventKind::SetValue)
            | (EventKind::LinearRamp, EventKind::LinearRamp)
            | (EventKind::ExponentialRamp, EventKind::ExponentialRamp)
            | (EventKind::SetTarget { .. }, EventKind::SetTarget { .. })
            | (
                EventKind::SetValueCurve { .. },
                EventKind::SetValueCurve { .. }
            )
    )
}

fn times_overlap(existing: &AutomationEvent, start: f64, end: f64) -> bool {
    if existing.time >= start && existing.time < end {
        return true;
    }
    if let EventKind::SetValueCurve { duration, .. } = existing.kind {
        let existing_end = existing.time + duration;
        start < existing_end && end > existing.time
    } else {
        false
    }
}

/// Removes events whose insertion time is >= `cancel_time`.
pub fn cancel_scheduled(events: &mut Vec<AutomationEvent>, cancel_time: f64) {
    events.retain(|event| event.time < cancel_time);
}

/// Cancels events at or after `cancel_time` and holds the value that was
/// current then by inserting a `SetValue`.
pub fn cancel_and_hold(events: &mut Vec<AutomationEvent>, explicit: f64, cancel_time: f64) -> f64 {
    let held = sample_events(events, explicit, cancel_time);
    let mut clipped = Vec::new();
    for event in events.iter() {
        if event.time >= cancel_time {
            continue;
        }
        if let EventKind::SetValueCurve { duration, values } = &event.kind {
            if event.time + duration > cancel_time {
                let value = curve_value(values, event.time, *duration, cancel_time);
                clipped.push(AutomationEvent {
                    time: event.time,
                    value,
                    kind: EventKind::SetValueCurve {
                        duration: (cancel_time - event.time).max(0.0),
                        values: Arc::clone(values),
                    },
                });
                continue;
            }
        }
        clipped.push(event.clone());
    }
    let _ = insert_event(
        &mut clipped,
        AutomationEvent {
            time: cancel_time,
            value: held,
            kind: EventKind::SetValue,
        },
    );
    *events = clipped;
    held
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timeline(explicit: f64, events: Vec<AutomationEvent>) -> ParamTimeline {
        ParamTimeline {
            explicit,
            min: f64::NEG_INFINITY,
            max: f64::INFINITY,
            k_rate: false,
            events,
            inputs: Vec::new(),
        }
    }

    #[test]
    fn set_value_holds_until_the_next_event() {
        let mut events = Vec::new();
        insert_event(
            &mut events,
            AutomationEvent {
                time: 1.0,
                value: 0.5,
                kind: EventKind::SetValue,
            },
        )
        .unwrap();
        let param = timeline(0.0, events);
        assert!((param.intrinsic_at(0.0) - 0.0).abs() < 1e-12);
        assert!((param.intrinsic_at(1.0) - 0.5).abs() < 1e-12);
        assert!((param.intrinsic_at(2.0) - 0.5).abs() < 1e-12);
    }

    #[test]
    fn linear_ramp_interpolates_against_the_audio_clock() {
        let mut events = Vec::new();
        insert_event(
            &mut events,
            AutomationEvent {
                time: 0.0,
                value: 0.0,
                kind: EventKind::SetValue,
            },
        )
        .unwrap();
        insert_event(
            &mut events,
            AutomationEvent {
                time: 1.0,
                value: 1.0,
                kind: EventKind::LinearRamp,
            },
        )
        .unwrap();
        let param = timeline(0.0, events);
        assert!((param.intrinsic_at(0.0) - 0.0).abs() < 1e-12);
        assert!((param.intrinsic_at(0.5) - 0.5).abs() < 1e-12);
        assert!((param.intrinsic_at(1.0) - 1.0).abs() < 1e-12);
    }

    #[test]
    fn exponential_ramp_follows_the_spec_formula() {
        let mut events = Vec::new();
        insert_event(
            &mut events,
            AutomationEvent {
                time: 0.0,
                value: 1.0,
                kind: EventKind::SetValue,
            },
        )
        .unwrap();
        insert_event(
            &mut events,
            AutomationEvent {
                time: 1.0,
                value: 8.0,
                kind: EventKind::ExponentialRamp,
            },
        )
        .unwrap();
        let param = timeline(1.0, events);
        assert!((param.intrinsic_at(0.5) - 8f64.sqrt()).abs() < 1e-9);
        assert!((param.intrinsic_at(1.0) - 8.0).abs() < 1e-12);
    }

    #[test]
    fn set_target_approaches_the_target_exponentially() {
        let mut events = Vec::new();
        insert_event(
            &mut events,
            AutomationEvent {
                time: 0.0,
                value: 1.0,
                kind: EventKind::SetValue,
            },
        )
        .unwrap();
        insert_event(
            &mut events,
            AutomationEvent {
                time: 0.0,
                value: 0.0,
                kind: EventKind::SetTarget { time_constant: 1.0 },
            },
        )
        .unwrap();
        let param = timeline(1.0, events);
        let expected = (-1.0f64).exp();
        assert!((param.intrinsic_at(1.0) - expected).abs() < 1e-9);
    }

    #[test]
    fn value_curve_interpolates_and_holds_the_last_sample() {
        let mut events = Vec::new();
        insert_event(
            &mut events,
            AutomationEvent {
                time: 0.0,
                value: 0.0,
                kind: EventKind::SetValueCurve {
                    duration: 1.0,
                    values: Arc::new(vec![0.0, 1.0, 0.0]),
                },
            },
        )
        .unwrap();
        let param = timeline(0.0, events);
        assert!((param.intrinsic_at(0.0) - 0.0).abs() < 1e-12);
        assert!((param.intrinsic_at(0.25) - 0.5).abs() < 1e-12);
        assert!((param.intrinsic_at(0.5) - 1.0).abs() < 1e-12);
        assert!((param.intrinsic_at(2.0) - 0.0).abs() < 1e-12);
    }

    #[test]
    fn overlapping_curves_are_rejected() {
        let mut events = Vec::new();
        insert_event(
            &mut events,
            AutomationEvent {
                time: 0.0,
                value: 0.0,
                kind: EventKind::SetValueCurve {
                    duration: 1.0,
                    values: Arc::new(vec![0.0, 1.0]),
                },
            },
        )
        .unwrap();
        let overlap = insert_event(
            &mut events,
            AutomationEvent {
                time: 0.5,
                value: 1.0,
                kind: EventKind::SetValue,
            },
        );
        assert_eq!(overlap, Err("overlap"));
    }

    #[test]
    fn cancel_scheduled_drops_future_events() {
        let mut events = Vec::new();
        insert_event(
            &mut events,
            AutomationEvent {
                time: 0.0,
                value: 1.0,
                kind: EventKind::SetValue,
            },
        )
        .unwrap();
        insert_event(
            &mut events,
            AutomationEvent {
                time: 2.0,
                value: 0.0,
                kind: EventKind::SetValue,
            },
        )
        .unwrap();
        cancel_scheduled(&mut events, 1.0);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].value, 1.0);
    }

    #[test]
    fn cancel_and_hold_freezes_a_running_ramp() {
        let mut events = Vec::new();
        insert_event(
            &mut events,
            AutomationEvent {
                time: 0.0,
                value: 0.0,
                kind: EventKind::SetValue,
            },
        )
        .unwrap();
        insert_event(
            &mut events,
            AutomationEvent {
                time: 1.0,
                value: 1.0,
                kind: EventKind::LinearRamp,
            },
        )
        .unwrap();
        let held = cancel_and_hold(&mut events, 0.0, 0.5);
        assert!((held - 0.5).abs() < 1e-12);
        let param = timeline(0.0, events);
        assert!((param.intrinsic_at(0.75) - 0.5).abs() < 1e-12);
    }

    #[test]
    fn k_rate_uses_the_first_frame_of_the_quantum() {
        let mut events = Vec::new();
        insert_event(
            &mut events,
            AutomationEvent {
                time: 0.0,
                value: 0.0,
                kind: EventKind::SetValue,
            },
        )
        .unwrap();
        insert_event(
            &mut events,
            AutomationEvent {
                time: 1.0,
                value: 1.0,
                kind: EventKind::LinearRamp,
            },
        )
        .unwrap();
        let mut param = timeline(0.0, events);
        param.k_rate = true;
        let filled = param.fill(0.0, 8.0, 8, &[]);
        assert!(
            filled
                .iter()
                .all(|sample| (*sample - filled[0]).abs() < 1e-9)
        );
    }

    #[test]
    fn param_inputs_are_added_then_clamped() {
        let param = ParamTimeline {
            explicit: 0.5,
            min: 0.0,
            max: 1.0,
            k_rate: false,
            events: Vec::new(),
            inputs: Vec::new(),
        };
        let filled = param.fill(0.0, 8.0, 2, &[0.75, 0.1]);
        assert_eq!(filled, vec![1.0, 0.6]);
    }
}
