//! Handles raw sample processing and playback.
//!
//! The [`Engine`] type operates over the raw stream of samples and is generally
//! concerned about applying DSPs and writing samples to the audio
//! sink. Likewise, effects such as
//! [crossfading](https://en.wikipedia.org/wiki/Fade_(audio_engineering)#Crossfading)
//! may be implemented in the future as a higher-level abstraction.
//!
//! [`Engine`]: Engine

use std::sync::Arc;

use rtrb::{Consumer, Producer};

use super::effect::{Retrigger, RetriggerParameters, TranceGate, TranceGateParameters};

/// Messages into the engine.
#[derive(Debug)]
pub enum MessageIntoEngine {
    Play,
    Pause,
    RetriggerOn {
        repeat_duration: f64,
        mix_factor: f32,
    },
    RetriggerOff,
    TranceGateOn {
        gate_duration: f64,
        mix_factor: f32,
    },
    TranceGateOff,
}

/// Messages from the engine.
#[derive(Debug)]
pub enum MessageFromEngine {}

/// The audio engine.
#[derive(Debug)]
pub struct Engine {
    /// The stream of samples.
    ///
    /// Implemented as an `Arc<Vec<f32>>` in the meantime for simplicity. For
    /// instance, DSPs such as the `retrigger` effect benefits from having
    /// pre-cached samples as all it needs to do is hijack the playhead.
    pub samples: Arc<Vec<f32>>,
    /// The sample index.
    ///
    /// This represents the current "canonical" index for the [`samples`]
    /// stream. DSPs such as `retrigger` may maintain their own indices,
    /// effectively overriding playback.
    ///
    /// [`samples`]: Self::samples
    pub index: usize,
    /// Determines if playback is active.
    pub playing: bool,
    /// Total number of samples processed.
    pub total: usize,
    /// A channel for incoming messages.
    pub into_engine: Consumer<MessageIntoEngine>,
    /// A channel for outgoing messages.
    pub from_engine: Producer<MessageFromEngine>,
    /// The retrigger audio effect.
    pub retrigger: Retrigger,
    /// The trance gate audio effect.
    pub trance_gate: TranceGate,
}

impl Engine {
    /// Creates a new [`Engine`].
    pub fn new(
        samples: Arc<Vec<f32>>,
        into_engine: Consumer<MessageIntoEngine>,
        from_engine: Producer<MessageFromEngine>,
    ) -> Self {
        let retrigger = Retrigger::new(samples.clone());
        let trance_gate = TranceGate::new();
        Self {
            samples,
            index: 0,
            playing: false,
            total: 0,
            into_engine,
            from_engine,
            retrigger,
            trance_gate,
        }
    }
}

impl Engine {
    /// The core callback consumed by the audio thread.
    ///
    /// # Notes
    ///
    /// See [Real-time audio programming 101: time waits for
    /// nothing](http://www.rossbencina.com/code/real-time-audio-programming-101-time-waits-for-nothing)
    /// for a crash course on what _not_ to do inside of this function.
    ///
    /// ## tl;dr
    ///
    /// Do not do anything that blocks this from executing, otherwise, the audio
    /// backend will rain vitriol and hellfire down upon the listener. The best
    /// way to alleviate this is to mute the `buffer` by filling it with zeroes
    /// if you expect to wait on some external event.
    pub fn process(&mut self, buffer: &mut [f32]) {
        while let Ok(message) = self.into_engine.pop() {
            match message {
                MessageIntoEngine::Play => self.playing = true,
                MessageIntoEngine::Pause => self.playing = false,
                MessageIntoEngine::RetriggerOn {
                    repeat_duration,
                    mix_factor,
                } => {
                    let parameters =
                        RetriggerParameters::new(self.index, repeat_duration, mix_factor);
                    self.retrigger.initialize(parameters);
                }
                MessageIntoEngine::RetriggerOff => {
                    self.retrigger.deinitialize();
                }
                MessageIntoEngine::TranceGateOn {
                    gate_duration,
                    mix_factor,
                } => {
                    let parameters = TranceGateParameters::new(gate_duration, mix_factor);
                    self.trance_gate.initialize(parameters);
                }
                MessageIntoEngine::TranceGateOff => {
                    self.trance_gate.deinitialize();
                }
            }
        }
        if !self.playing {
            quiet(buffer);
        } else {
            let track_index = self.index;
            let frames = buffer.len() / 2;
            self.index += frames;
            if self.retrigger.parameters.is_some() && self.retrigger.index.is_some() {
                self.retrigger.process(track_index, buffer);
            } else {
                let sample_frames = self.samples.len() / 2;
                let avail_frames = sample_frames.saturating_sub(track_index);
                let copy_samples = frames.min(avail_frames) * 2;
                let total_samples = frames * 2;
                if copy_samples > 0 {
                    let src_start = track_index * 2;
                    buffer[..copy_samples]
                        .copy_from_slice(&self.samples[src_start..src_start + copy_samples]);
                }
                if copy_samples < total_samples {
                    buffer[copy_samples..total_samples].fill(0.0);
                }
            }
            self.trance_gate.process(track_index, buffer);
        }
    }
}

/// Fill a buffer with silence.
pub fn quiet(buffer: &mut [f32]) {
    buffer.fill(0.0);
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rtrb::RingBuffer;

    use super::{quiet, Engine, MessageIntoEngine};
    use crate::core::effect::RetriggerParameters;

    #[test]
    fn sample_overflow() {
        let samples = Arc::new(vec![1.0; 4]);
        let (_, into_engine) = RingBuffer::new(8);
        let (from_engine, _) = RingBuffer::new(8);
        let mut engine = Engine::new(samples, into_engine, from_engine);
        let mut buffer = vec![0.0; 8];
        engine.playing = true;
        engine.process(&mut buffer);
        assert_eq!(buffer, vec![1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn playback_boundaries_and_odd_buffer() {
        let samples = Arc::new((0..12).map(|i| (i as f32) * 0.25 + 0.5).collect::<Vec<_>>());
        let (mut tx, into_engine) = RingBuffer::new(8);
        let (from_engine, _) = RingBuffer::new(8);
        let mut engine = Engine::new(samples.clone(), into_engine, from_engine);

        // Paused silence clears entire buffer including trailing odd sample.
        let mut paused = vec![0.75; 7];
        engine.process(&mut paused);
        assert_eq!(paused, vec![0.0; 7]);
        assert_eq!(engine.index, 0);

        // Active playback copies in-bounds frames, zeroes past-end frames,
        // and leaves trailing odd sample untouched.
        tx.push(MessageIntoEngine::Play).unwrap();
        let mut buf = vec![9.0; 9]; // 4 frames + 1 trailing sample
        engine.index = 4; // 2 frames left in 6-frame track
        engine.process(&mut buf);
        assert_eq!(
            buf,
            vec![
                samples[8],
                samples[9],
                samples[10],
                samples[11],
                0.0,
                0.0,
                0.0,
                0.0,
                9.0
            ]
        );
        assert_eq!(engine.index, 8);

        // Fully past end of track zeroes stereo samples without panicking.
        let mut past = vec![3.0; 5];
        engine.process(&mut past);
        assert_eq!(past, vec![0.0, 0.0, 0.0, 0.0, 3.0]);
        assert_eq!(engine.index, 10);

        // Direct quiet helper zeroes all samples.
        let mut q = vec![-1.0; 5];
        quiet(&mut q);
        assert_eq!(q, vec![0.0; 5]);
    }

    #[test]
    fn engine_retrigger_and_trance_gate_chain() {
        let samples = Arc::new(
            (0..2048)
                .map(|i| ((i as f32) * 0.031).sin())
                .collect::<Vec<_>>(),
        );
        let (mut tx, into_engine) = RingBuffer::new(16);
        let (from_engine, _) = RingBuffer::new(16);
        let mut engine = Engine::new(samples.clone(), into_engine, from_engine);

        let dur = 60.0 / 196.0 * 4.0 / 32.0;
        tx.push(MessageIntoEngine::Play).unwrap();
        tx.push(MessageIntoEngine::RetriggerOn {
            repeat_duration: dur,
            mix_factor: 0.9,
        })
        .unwrap();
        tx.push(MessageIntoEngine::TranceGateOn {
            gate_duration: dur,
            mix_factor: 0.9,
        })
        .unwrap();

        let mut buf = vec![99.0; 257]; // 128 frames + 1 odd sentinel
        engine.process(&mut buf);
        assert_eq!(engine.index, 128);
        assert_eq!(buf[256].to_bits(), 99.0_f32.to_bits());

        // Compare against running the track copy + effects separately.
        let (mut tx_ref, rx_ref) = RingBuffer::new(16);
        let (fp_ref, _) = RingBuffer::new(16);
        let mut ref_engine = Engine::new(samples, rx_ref, fp_ref);
        tx_ref.push(MessageIntoEngine::Play).unwrap();
        ref_engine
            .retrigger
            .initialize(RetriggerParameters::new(0, dur, 0.9));
        ref_engine
            .trance_gate
            .initialize(crate::core::effect::TranceGateParameters::new(dur, 0.9));
        let mut expected = vec![99.0; 257];
        ref_engine.retrigger.process(0, &mut expected);
        ref_engine.trance_gate.process(0, &mut expected);
        for i in 0..257 {
            assert_eq!(buf[i].to_bits(), expected[i].to_bits(), "mismatch at {i}");
        }

        // If parameters is Some but index is None, Retrigger::process is a no-op,
        // so Engine::process must still copy the underlying track samples.
        let (_, rx2) = RingBuffer::new(8);
        let (fp2, _) = RingBuffer::new(8);
        let mut partial = Engine::new(Arc::new(vec![0.25, -0.5, 0.75, -1.0]), rx2, fp2);
        partial.playing = true;
        partial.retrigger.parameters = Some(RetriggerParameters::new(0, dur, 0.9));
        partial.retrigger.index = None;
        let mut out = vec![0.0; 4];
        partial.process(&mut out);
        assert_eq!(out, vec![0.25, -0.5, 0.75, -1.0]);
    }
}
