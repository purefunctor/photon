//! Repeats a short duration of samples while active.
//!
//! # Overview
//!
//! This audio effect transforms the track from:
//! ```text
//! A B C D E F G H I J K L
//! ```
//! into:
//! ```text
//!  start            end
//!    v               v
//! A B C D C D C D C D K L
//!    |   |   |   |   |
//!    +---+---+---+---+
//!        retrigger
//! ```
use std::sync::Arc;

/// The parameters consumed by [`Retrigger`].
#[derive(Debug, Clone, Copy)]
pub struct RetriggerParameters {
    /// The starting index of the repetition.
    pub repeat_start: usize,
    /// The ending index of the repetition.
    pub repeat_end: usize,
    /// The threshold for fading between repetitions.
    ///
    /// By default, this is set to 441 or about 10ms in 441000 Hz. If
    /// the total duration of the samples being repeated is smaller,
    /// then the 1/4th and 3/4th points are used.
    pub fade_threshold: usize,
    /// Determines how much of the repeated samples is mixed with the
    /// original audio.
    ///
    /// A value of `1.0` will fully mute the original track while the
    /// "default" value of `0.8` will let some pass through.
    pub mix_factor: f32,
}

impl RetriggerParameters {
    /// Creates a new [`RetriggerParameters`].
    ///
    /// # Example
    ///
    /// If you want to repeat the 16th notes of 256 BPM track with
    /// some of the original track playing through:
    ///
    /// ```rust
    /// # use photon::core::effect::retrigger::*;
    /// let repeat_duration = 60.0 / 256.0 * 4.0 / 16.0;
    /// let _ = RetriggerParameters::new(0, repeat_duration, 0.8);
    /// ```
    pub fn new(repeat_start: usize, repeat_duration: f64, mix_factor: f32) -> Self {
        let repeat_samples = (repeat_duration * 44100.0) as usize;
        let repeat_end = repeat_start + repeat_samples as usize;
        let fade_threshold = (repeat_samples as usize / 4).min(441);
        let mix_factor = mix_factor.clamp(0.0, 1.0);
        Self {
            repeat_start,
            repeat_end,
            fade_threshold,
            mix_factor,
        }
    }

    /// Compute the fade factor given the current index of the
    /// retrigger. This value is used for fading in and out of
    /// repetitions to allow for smoother transitions.
    pub fn fade_factor(&self, index: usize) -> f32 {
        let fade = self.fade_threshold;
        let after = self.repeat_end - fade;
        let until = self.repeat_start + fade;
        if index < until {
            (fade - (until - index) + 1) as f32 / fade as f32
        } else if index > after {
            (fade - (index - after) + 1) as f32 / fade as f32
        } else {
            1.0
        }
    }
}

/// The retrigger DSP and its internal state.
#[derive(Debug)]
pub struct Retrigger {
    /// The stream of audio samples.
    pub samples: Arc<Vec<f32>>,
    /// The parameters for the effect.
    pub parameters: Option<RetriggerParameters>,
    /// The current index of the effect.
    pub index: Option<usize>,
}

impl Retrigger {
    pub fn new(samples: Arc<Vec<f32>>) -> Self {
        Self {
            samples,
            parameters: None,
            index: None,
        }
    }
}

impl Retrigger {
    /// Initializes the [`Retrigger`] i.e. turning it on
    pub fn initialize(&mut self, parameters: RetriggerParameters) {
        self.parameters = Some(parameters);
        self.index = Some(parameters.repeat_start);
    }

    /// Deinitializes the [`Retrigger`] i.e. turning it off
    pub fn deinitialize(&mut self) {
        self.parameters = None;
        self.index = None;
    }

    /// Applies the effect to the `buffer`, with the `track_index`
    /// used for mixing the original track.
    ///
    /// This is a no-op if the [`Retrigger`] is deinitialized.
    pub fn process(&mut self, track_index: usize, buffer: &mut [f32]) {
        let parameters = match self.parameters {
            Some(parameters) => parameters,
            None => return,
        };
        let mut current_index = match self.index {
            Some(current_index) => current_index,
            None => return,
        };
        let frames = buffer.len() / 2;
        if frames == 0 {
            return;
        }

        let mix = parameters.mix_factor;
        let dry = 1.0 - mix;
        let samples = self.samples.as_slice();
        let repeat_start = parameters.repeat_start;
        let repeat_end = parameters.repeat_end;
        let fade = parameters.fade_threshold;

        if samples.len() % 2 == 0
            && repeat_start < repeat_end
            && fade <= repeat_end - repeat_start
            && current_index >= repeat_start
            && track_index.checked_add(frames).is_some()
        {
            let sample_frames = samples.len() / 2;
            let until = repeat_start + fade;
            let after = repeat_end - fade;
            let plateau_end = if until <= after {
                after.saturating_add(1).min(repeat_end)
            } else {
                until
            };
            let fade_f32 = fade as f32;
            let stereo = &mut buffer[..frames * 2];

            let mut frame_pos = 0usize;
            while frame_pos < frames {
                if current_index >= repeat_end {
                    current_index = repeat_start;
                }
                let remaining = frames - frame_pos;
                let orig_frame = track_index + frame_pos;

                let (seg_kind, seg_limit) = if current_index < until {
                    (0u8, until - current_index)
                } else if current_index < plateau_end {
                    (1u8, plateau_end - current_index)
                } else {
                    (2u8, repeat_end - current_index)
                };

                if current_index < sample_frames && orig_frame < sample_frames {
                    let in_bounds = (sample_frames - current_index).min(sample_frames - orig_frame);
                    let run = remaining.min(seg_limit).min(in_bounds);
                    let dst = &mut stereo[frame_pos * 2..(frame_pos + run) * 2];
                    let wet = &samples[current_index * 2..(current_index + run) * 2];
                    let orig = &samples[orig_frame * 2..(orig_frame + run) * 2];

                    match seg_kind {
                        1 => {
                            // Plateau: fade_factor == 1.0 (exact IEEE-754 identity 1.0 * x == x).
                            for ((d, &w), &o) in dst.iter_mut().zip(wet).zip(orig) {
                                *d = w * mix + o * dry;
                            }
                        }
                        0 => {
                            let mut k = current_index - repeat_start + 1;
                            for ((d, w), o) in dst
                                .chunks_exact_mut(2)
                                .zip(wet.chunks_exact(2))
                                .zip(orig.chunks_exact(2))
                            {
                                let f = k as f32 / fade_f32;
                                d[0] = f * w[0] * mix + o[0] * dry;
                                d[1] = f * w[1] * mix + o[1] * dry;
                                k += 1;
                            }
                        }
                        _ => {
                            let mut k = repeat_end - current_index + 1;
                            for ((d, w), o) in dst
                                .chunks_exact_mut(2)
                                .zip(wet.chunks_exact(2))
                                .zip(orig.chunks_exact(2))
                            {
                                let f = k as f32 / fade_f32;
                                d[0] = f * w[0] * mix + o[0] * dry;
                                d[1] = f * w[1] * mix + o[1] * dry;
                                k -= 1;
                            }
                        }
                    }

                    current_index += run;
                    frame_pos += run;
                } else {
                    let fade_factor = parameters.fade_factor(current_index);
                    let (retrigger_0, retrigger_1) = if current_index >= sample_frames {
                        (0.0, 0.0)
                    } else {
                        (
                            fade_factor * samples[current_index * 2] * mix,
                            fade_factor * samples[current_index * 2 + 1] * mix,
                        )
                    };
                    let (original_0, original_1) = if orig_frame >= sample_frames {
                        (0.0, 0.0)
                    } else {
                        (
                            samples[orig_frame * 2] * dry,
                            samples[orig_frame * 2 + 1] * dry,
                        )
                    };
                    stereo[frame_pos * 2] = retrigger_0 + original_0;
                    stereo[frame_pos * 2 + 1] = retrigger_1 + original_1;
                    current_index += 1;
                    frame_pos += 1;
                }
            }
            self.index = Some(current_index);
            return;
        }

        for index in 0..frames {
            if current_index >= parameters.repeat_end {
                current_index = parameters.repeat_start;
            }

            let fade_factor = parameters.fade_factor(current_index);

            let (retrigger_0, retrigger_1) = if current_index * 2 >= self.samples.len() {
                (0.0, 0.0)
            } else {
                (
                    fade_factor * self.samples[current_index * 2] * mix,
                    fade_factor * self.samples[current_index * 2 + 1] * mix,
                )
            };

            let (original_0, original_1) = if (track_index + index) * 2 >= self.samples.len() {
                (0.0, 0.0)
            } else {
                (
                    self.samples[(track_index + index) * 2] * dry,
                    self.samples[(track_index + index) * 2 + 1] * dry,
                )
            };

            buffer[index * 2] = retrigger_0 + original_0;
            buffer[index * 2 + 1] = retrigger_1 + original_1;

            current_index += 1;
        }
        self.index = Some(current_index);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{Retrigger, RetriggerParameters};

    fn reference_process(
        samples: &[f32],
        parameters: RetriggerParameters,
        current_index: &mut usize,
        track_index: usize,
        buffer: &mut [f32],
    ) {
        for index in 0..buffer.len() / 2 {
            if *current_index >= parameters.repeat_end {
                *current_index = parameters.repeat_start;
            }
            let fade_factor = parameters.fade_factor(*current_index);
            let (retrigger_0, retrigger_1) = if *current_index * 2 >= samples.len() {
                (0.0, 0.0)
            } else {
                (
                    fade_factor * samples[*current_index * 2] * parameters.mix_factor,
                    fade_factor * samples[*current_index * 2 + 1] * parameters.mix_factor,
                )
            };
            let (original_0, original_1) = if (track_index + index) * 2 >= samples.len() {
                (0.0, 0.0)
            } else {
                (
                    samples[(track_index + index) * 2] * (1.0 - parameters.mix_factor),
                    samples[(track_index + index) * 2 + 1] * (1.0 - parameters.mix_factor),
                )
            };
            buffer[index * 2] = retrigger_0 + original_0;
            buffer[index * 2 + 1] = retrigger_1 + original_1;
            *current_index += 1;
        }
    }

    fn assert_matches_reference(
        samples: Arc<Vec<f32>>,
        params: RetriggerParameters,
        start_index: Option<usize>,
        calls: &[(usize, usize)],
    ) {
        let mut ret = Retrigger::new(samples.clone());
        ret.initialize(params);
        if let Some(idx) = start_index {
            ret.index = Some(idx);
        }
        let mut ref_idx = ret.index.unwrap();

        for &(track_idx, len) in calls {
            let mut got = vec![0.42_f32; len];
            let mut expected = got.clone();
            ret.process(track_idx, &mut got);
            reference_process(&samples, params, &mut ref_idx, track_idx, &mut expected);
            assert_eq!(ret.index, Some(ref_idx));
            for i in 0..len {
                assert_eq!(
                    got[i].to_bits(),
                    expected[i].to_bits(),
                    "mismatch at track_idx={track_idx} len={len} i={i} params={params:?}"
                );
            }
        }
    }

    #[test]
    fn matches_reference_across_shipped_durations_and_wraps() {
        let samples = Arc::new(
            (0..40_000)
                .map(|i| ((i as f32) * 0.019).sin() * 0.8 + ((i as f32) * 0.007).cos() * 0.2)
                .collect::<Vec<_>>(),
        );
        for factor in [4.0_f64, 8.0, 16.0, 32.0] {
            let dur = 60.0 / 196.0 * 4.0 / factor;
            for mix in [0.0_f32, 0.5, 0.9, 1.0] {
                let params = RetriggerParameters::new(500, dur, mix);
                assert_matches_reference(
                    samples.clone(),
                    params,
                    None,
                    &[(500, 0), (500, 1), (500, 129), (564, 1024), (1076, 4096)],
                );
            }
        }
    }

    #[test]
    fn matches_reference_on_edge_out_of_bounds_and_degenerate_cases() {
        let samples = Arc::new(
            (0..400)
                .map(|i| ((i as f32) * 0.11).sin())
                .collect::<Vec<_>>(),
        );

        let cases = [
            // Zero fade threshold (pure plateau over [repeat_start, repeat_end))
            RetriggerParameters {
                repeat_start: 10,
                repeat_end: 25,
                fade_threshold: 0,
                mix_factor: 0.8,
            },
            // Single-frame plateau (until == after)
            RetriggerParameters {
                repeat_start: 50,
                repeat_end: 58,
                fade_threshold: 4,
                mix_factor: 0.9,
            },
            // Overlapping fade-in/fade-out (until > after, no plateau)
            RetriggerParameters {
                repeat_start: 50,
                repeat_end: 57,
                fade_threshold: 4,
                mix_factor: 0.9,
            },
            // Degenerate empty repeat window (fallback path)
            RetriggerParameters {
                repeat_start: 10,
                repeat_end: 10,
                fade_threshold: 0,
                mix_factor: 0.6,
            },
            // Repeat window crossing end of track (wet out-of-bounds + dry out-of-bounds)
            RetriggerParameters {
                repeat_start: 192,
                repeat_end: 210,
                fade_threshold: 4,
                mix_factor: 0.85,
            },
        ];

        for params in cases {
            assert_matches_reference(
                samples.clone(),
                params,
                None,
                &[(185, 61), (198, 41), (10, 35)],
            );
        }

        // Fallback path when fade_threshold > repeat_end - repeat_start (while repeat_end >= fade).
        let p = RetriggerParameters {
            repeat_start: 20,
            repeat_end: 25,
            fade_threshold: 10,
            mix_factor: 0.75,
        };
        assert_matches_reference(samples.clone(), p, None, &[(15, 32)]);

        // Fallback path when samples.len() is odd (non-stereo-aligned slice).
        let odd_samples = Arc::new(
            (0..401)
                .map(|i| ((i as f32) * 0.11).sin())
                .collect::<Vec<_>>(),
        );
        let p_odd = RetriggerParameters {
            repeat_start: 10,
            repeat_end: 22,
            fade_threshold: 3,
            mix_factor: 0.8,
        };
        assert_matches_reference(odd_samples, p_odd, None, &[(10, 40)]);

        // Uninitialized retrigger is a no-op.
        let mut r = Retrigger::new(samples);
        let mut buf = vec![0.5, -0.5, 0.25];
        r.process(0, &mut buf);
        assert_eq!(buf, vec![0.5, -0.5, 0.25]);
    }
}
