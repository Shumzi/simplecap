//! One audio source as the toolbar sees it: the live stream, its level, or why it isn't working.

use crate::audio::{Live, Ring};
use std::sync::Arc;

#[derive(Default)]
pub(super) struct AudioSource {
    pub live: Option<Live>,
    pub error: Option<String>,
    /// Smoothed level, 0..1.
    pub level: f32,
    /// What it feeds while recording; kept so a reconnected device can be attached again.
    ring: Option<Arc<Ring>>,
}

impl AudioSource {
    /// Close the stream and, if `on`, open a new one.
    pub fn reopen(&mut self, on: bool, open: impl FnOnce() -> Result<Live, String>) {
        self.live = None; // release the device before opening it again
        self.error = None;
        if !on {
            return;
        }
        match open() {
            Ok(live) => {
                live.attach(self.ring.clone());
                self.live = Some(live);
            }
            Err(e) => self.error = Some(e),
        }
    }

    /// The error if there is one, else the device name; `None` when off.
    pub fn name(&self) -> Option<&str> {
        self.error.as_deref().or(self.live.as_ref().map(|l| l.name.as_str()))
    }

    pub fn failed(&self) -> bool {
        self.live.as_ref().is_some_and(|l| l.failed())
    }

    /// Returns true if the level moved visibly.
    pub fn update_level(&mut self) -> bool {
        let old = self.level;
        self.level = smooth(self.live.as_ref().map_or(0.0, |l| l.take_level()), old);
        (self.level - old).abs() > 0.02
    }

    /// Start feeding a recording (`None` if this source is off).
    pub fn start_feeding(&mut self) -> Option<Arc<Ring>> {
        let live = self.live.as_ref()?;
        let ring = Arc::new(Ring::default());
        live.attach(Some(ring.clone()));
        self.ring = Some(ring.clone());
        Some(ring)
    }

    pub fn stop_feeding(&mut self) {
        self.ring = None;
        if let Some(live) = &self.live {
            live.attach(None);
        }
    }
}

/// Peak -> bar position on a ~60 dB scale, with a gentle fall-off.
fn smooth(peak: f32, prev: f32) -> f32 {
    let target = if peak > 0.0 { (peak.max(1e-3).log10() / 3.0 + 1.0).clamp(0.0, 1.0) } else { 0.0 };
    target.max(prev * 0.85)
}
