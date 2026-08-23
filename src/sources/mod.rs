mod test_pattern;

pub use test_pattern::{TestPattern, TestPatternSource};

use crate::domain::frame::Frame;

/// A producer of complete EL display frames.
///
/// Terminal and Phira renderers will implement this boundary in later phases.
pub trait FrameSource {
    fn render_frame(&self) -> Frame;
}
