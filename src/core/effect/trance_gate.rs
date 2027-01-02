//! Ramps the volume down and up given a duration.

/// The parameters consumed by [`TranceGate`].
#[derive(Debug, Clone, Copy)]
pub struct TranceGateParameters {
    /// The length of the gate effect.
    pub gate_length: usize,
    /// The midpoint of the gate effect.
    pub gate_midpoint: usize,
    /// Determines how much of the repeated samples is mixed with the
    /// original audio.
    ///
    /// A value of `1.0` will fully mute the original track while the
    /// "default" value of `0.8` will let some pass through.
    pub mix_factor: f32,
    /// The number of samples before fading out.
    pub fade_out: usize,
    /// The number of samples before fading in.
    pub fade_in: usize,
}

impl TranceGateParameters {
    /// Creates a new [`TranceGateParameters`].
    ///
    /// # Example
    ///
    /// If you want a trance gate that completes a full cycle in 8th
    /// notes (or a 16th note each to go down then up) in 256 BPM with
    /// some of the original track playing through:
    ///
    /// ```rust
    /// # use photon::core::effect::trance_gate::*;
    /// let gate_duration = 60.0 / 256.0 * 4.0 / 8.0;
    /// let _ = TranceGateParameters::new(gate_duration, 0.8);
    /// ```
    pub fn new(gate_duration: f64, mix_factor: f32) -> Self {
        let gate_length = gate_duration * 44100.0;
        let gate_midpoint = gate_length / 2.0;
        let fade_out = gate_midpoint * 0.05;
        let fade_in = gate_midpoint * 0.95;
        let mix_factor = mix_factor.clamp(0.0, 1.0);
        Self {
            gate_length: gate_length as usize,
            gate_midpoint: gate_midpoint as usize,
            mix_factor,
            fade_out: fade_out as usize,
            fade_in: fade_in as usize,
        }
    }
}

/// The trance gate DSP and its internal state.
#[derive(Debug)]
pub struct TranceGate {
    /// The parameters for the effect.
    parameters: Option<TranceGateParameters>,
    /// The number of samples processsed, used for bookkeeping.
    counter: usize,
}

impl TranceGate {
    pub fn new() -> Self {
        Self {
            parameters: None,
            counter: 0,
        }
    }
}

impl TranceGate {
    /// Initializes the [`TranceGate`] i.e. turning it on
    pub fn initialize(&mut self, parameters: TranceGateParameters) {
        self.parameters = Some(parameters);
        self.counter = 0;
    }

    /// Deinitializes the [`TranceGate`] i.e. turning it off
    pub fn deinitialize(&mut self) {
        self.parameters = None;
        self.counter = 0;
    }

    /// Applies the effect to the `buffer`.
    ///
    /// This is a no-op if the [`TranceGate`] is deinitialized.
    pub fn process(&mut self, _: usize, buffer: &mut [f32]) {
        let parameters = match self.parameters {
            Some(parameters) => parameters,
            None => return,
        };
        let frames = buffer.len() / 2;
        if frames == 0 {
            return;
        }

        let scale_base = 1.0_f32 - 0.1_f32;
        let mix = parameters.mix_factor;
        let dry = 1.0_f32 - mix;
        let stereo = &mut buffer[..frames * 2];

        let gate_len = parameters.gate_length;
        if gate_len == 0 {
            let base = if parameters.gate_midpoint > 0 {
                1.0_f32
            } else {
                0.0_f32
            };
            let gain = (base * scale_base + 0.1_f32) * mix + dry;
            for sample in stereo {
                *sample *= gain;
            }
            self.counter = 1;
            return;
        }

        let mid = parameters.gate_midpoint.min(gate_len);
        let hold_high_end = parameters.fade_out.saturating_add(1).min(mid);
        let hold_low_end = mid
            .saturating_add(parameters.fade_out)
            .saturating_add(1)
            .min(gate_len);
        let fade_in_f32 = parameters.fade_in as f32;

        let mut counter = self.counter;
        let mut frame_pos = 0usize;
        while frame_pos < frames {
            if counter >= gate_len {
                counter = 0;
            }
            let remaining = frames - frame_pos;
            if counter < hold_high_end {
                let run = (hold_high_end - counter).min(remaining);
                let gain_high = (1.0_f32 * scale_base + 0.1_f32) * mix + dry;
                for sample in &mut stereo[frame_pos * 2..(frame_pos + run) * 2] {
                    *sample *= gain_high;
                }
                counter += run;
                frame_pos += run;
            } else if counter < mid {
                let run = (mid - counter).min(remaining);
                let mut k = counter - parameters.fade_out;
                for frame in stereo[frame_pos * 2..(frame_pos + run) * 2].chunks_exact_mut(2) {
                    let mut g = 1.0 - k as f32 / fade_in_f32;
                    g = g * scale_base + 0.1;
                    g = g * mix + dry;
                    frame[0] *= g;
                    frame[1] *= g;
                    k += 1;
                }
                counter += run;
                frame_pos += run;
            } else if counter < hold_low_end {
                let run = (hold_low_end - counter).min(remaining);
                let gain_low = (0.0_f32 * scale_base + 0.1_f32) * mix + dry;
                for sample in &mut stereo[frame_pos * 2..(frame_pos + run) * 2] {
                    *sample *= gain_low;
                }
                counter += run;
                frame_pos += run;
            } else {
                let run = (gate_len - counter).min(remaining);
                let mut k = counter - mid - parameters.fade_out;
                for frame in stereo[frame_pos * 2..(frame_pos + run) * 2].chunks_exact_mut(2) {
                    let mut g = k as f32 / fade_in_f32;
                    g = g * scale_base + 0.1;
                    g = g * mix + dry;
                    frame[0] *= g;
                    frame[1] *= g;
                    k += 1;
                }
                counter += run;
                frame_pos += run;
            }
        }
        self.counter = counter;
    }
}

#[cfg(test)]
mod tests {
    use super::{TranceGate, TranceGateParameters};

    fn reference_process(
        parameters: TranceGateParameters,
        counter: &mut usize,
        buffer: &mut [f32],
    ) {
        for index in 0..buffer.len() / 2 {
            if *counter >= parameters.gate_length {
                *counter = 0;
            }
            let mut gate_factor = if *counter < parameters.gate_midpoint {
                if *counter > parameters.fade_out {
                    1.0 - (*counter - parameters.fade_out) as f32 / parameters.fade_in as f32
                } else {
                    1.0
                }
            } else {
                let after_midpoint = *counter - parameters.gate_midpoint;
                if after_midpoint > parameters.fade_out {
                    (after_midpoint - parameters.fade_out) as f32 / parameters.fade_in as f32
                } else {
                    0.0
                }
            };
            gate_factor = gate_factor * (1.0 - 0.1) + 0.1;
            gate_factor = gate_factor * parameters.mix_factor + (1.0 - parameters.mix_factor);
            buffer[index * 2] *= gate_factor;
            buffer[index * 2 + 1] *= gate_factor;
            *counter += 1;
        }
    }

    fn assert_matches_reference(params: TranceGateParameters, call_lens: &[usize]) {
        let mut gate = TranceGate::new();
        gate.initialize(params);
        let mut ref_counter = 0usize;

        for (call_idx, &len) in call_lens.iter().enumerate() {
            let input: Vec<f32> = (0..len)
                .map(|i| (((call_idx * 97 + i) as f32) * 0.173).sin())
                .collect();
            let mut got = input.clone();
            let mut expected = input;
            gate.process(0, &mut got);
            reference_process(params, &mut ref_counter, &mut expected);
            assert_eq!(
                gate.counter, ref_counter,
                "counter mismatch after call {call_idx} (len={len}) for {params:?}"
            );
            for i in 0..len {
                assert_eq!(
                    got[i].to_bits(),
                    expected[i].to_bits(),
                    "sample mismatch at call {call_idx}, idx {i} (len={len}) for {params:?}"
                );
            }
        }
    }

    #[test]
    fn matches_reference_across_shipped_durations_and_wraps() {
        for factor in [4.0_f64, 8.0, 16.0, 32.0] {
            let dur = 60.0 / 196.0 * 4.0 / factor;
            for mix in [0.0_f32, 0.5, 0.9, 1.0] {
                let params = TranceGateParameters::new(dur, mix);
                assert_matches_reference(params, &[0, 1, 2, 3, 7, 15, 128, 513, 2048, 4096]);
            }
        }
    }

    #[test]
    fn matches_reference_on_edge_and_degenerate_parameters() {
        let cases = [
            TranceGateParameters {
                gate_length: 0,
                gate_midpoint: 0,
                mix_factor: 0.9,
                fade_out: 0,
                fade_in: 1,
            },
            TranceGateParameters {
                gate_length: 0,
                gate_midpoint: 4,
                mix_factor: 0.7,
                fade_out: 0,
                fade_in: 1,
            },
            TranceGateParameters {
                gate_length: 1,
                gate_midpoint: 0,
                mix_factor: 0.8,
                fade_out: 0,
                fade_in: 1,
            },
            TranceGateParameters {
                gate_length: 1,
                gate_midpoint: 1,
                mix_factor: 0.8,
                fade_out: 0,
                fade_in: 1,
            },
            TranceGateParameters {
                gate_length: 10,
                gate_midpoint: 15,
                mix_factor: 0.75,
                fade_out: 3,
                fade_in: 7,
            },
            TranceGateParameters {
                gate_length: 17,
                gate_midpoint: 8,
                mix_factor: 0.5,
                fade_out: 10,
                fade_in: 6,
            },
            TranceGateParameters {
                gate_length: 20,
                gate_midpoint: 10,
                mix_factor: 0.9,
                fade_out: 1,
                fade_in: 9,
            },
            TranceGateParameters {
                gate_length: 21,
                gate_midpoint: 10,
                mix_factor: 0.9,
                fade_out: 0,
                fade_in: 10,
            },
            TranceGateParameters {
                gate_length: 12,
                gate_midpoint: 6,
                mix_factor: 0.9,
                fade_out: 2,
                fade_in: 0,
            },
        ];
        for params in cases {
            assert_matches_reference(params, &[0, 1, 2, 13, 41, 101]);
        }

        // Uninitialized gate is a no-op.
        let mut gate = TranceGate::new();
        let mut buf = vec![0.25, -0.5, 0.75];
        gate.process(0, &mut buf);
        assert_eq!(buf, vec![0.25, -0.5, 0.75]);
    }
}
