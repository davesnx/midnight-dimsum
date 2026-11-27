//! Reusable working memory.
//!
//! A [`Scratch`] holds the decoded image and the per-image caches (OKLab
//! planes, page mask, analysis). Reuse one per thread or worker: the planes
//! keep their allocations from image to image. The mask and transform stages
//! still allocate temporaries; moving those here is an optimisation for later.

use crate::analyze::Analysis;
use crate::image::Planes;
use crate::mask::{Lab, Region};
use crate::transforms::Inverted;

#[derive(Debug, Clone, Default)]
pub struct Scratch {
    /// The decoded input.
    pub(crate) input: Planes,
    pub(crate) lab: Lab,
    pub(crate) lab_ready: bool,
    pub(crate) region: Option<Region>,
    pub(crate) inverted: Inverted,
    pub(crate) analysis: Option<Analysis>,
    /// The last transform's output, for `Job::metrics`.
    pub(crate) out: Planes,
}

impl Scratch {
    pub fn new() -> Self {
        Self::default()
    }
}

// Hosts keep one Scratch per thread or move it into a worker (uniffi objects
// must be Send); the per-image caches must not break that.
const _: fn() = || {
    fn send<T: Send>() {}
    send::<Scratch>();
};
