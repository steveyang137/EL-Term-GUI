use super::FrameSource;
use crate::domain::frame::Frame;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TestPattern {
    Black,
    White,
    #[default]
    Checkerboard,
    HorizontalLines,
    VerticalLines,
    Border,
    MovingBars,
}

impl TestPattern {
    pub const ALL: [Self; 7] = [
        Self::Black,
        Self::White,
        Self::Checkerboard,
        Self::HorizontalLines,
        Self::VerticalLines,
        Self::Border,
        Self::MovingBars,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Black => "All black",
            Self::White => "All white",
            Self::Checkerboard => "Checkerboard",
            Self::HorizontalLines => "Horizontal lines",
            Self::VerticalLines => "Vertical lines",
            Self::Border => "Border",
            Self::MovingBars => "Moving bars",
        }
    }
}

#[derive(Clone, Debug)]
pub struct TestPatternSource {
    width: usize,
    height: usize,
    pattern: TestPattern,
    phase: usize,
}

impl TestPatternSource {
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            pattern: TestPattern::default(),
            phase: 0,
        }
    }

    pub fn pattern(&self) -> TestPattern {
        self.pattern
    }

    pub fn set_pattern(&mut self, pattern: TestPattern) {
        self.pattern = pattern;
    }

    pub fn advance(&mut self) -> bool {
        if self.pattern == TestPattern::MovingBars {
            self.phase = self.phase.wrapping_add(1);
            true
        } else {
            false
        }
    }
}

impl FrameSource for TestPatternSource {
    fn render_frame(&self) -> Frame {
        let mut frame = Frame::blank(self.width, self.height);
        let checker_size = 10;
        let line_spacing = 8;

        for y in 0..self.height {
            for x in 0..self.width {
                let is_on = match self.pattern {
                    TestPattern::Black => false,
                    TestPattern::White => true,
                    TestPattern::Checkerboard => (x / checker_size + y / checker_size) % 2 == 0,
                    TestPattern::HorizontalLines => y % line_spacing == 0,
                    TestPattern::VerticalLines => x % line_spacing == 0,
                    TestPattern::Border => {
                        x == 0 || y == 0 || x + 1 == self.width || y + 1 == self.height
                    }
                    TestPattern::MovingBars => (x + self.phase * 2) % 24 < 6,
                };
                frame.set_pixel(x, y, is_on);
            }
        }

        frame
    }
}

#[cfg(test)]
mod tests {
    use super::{FrameSource, TestPattern, TestPatternSource};

    #[test]
    fn all_white_pattern_lights_every_pixel() {
        let mut source = TestPatternSource::new(4, 3);
        source.set_pattern(TestPattern::White);

        assert!(source.render_frame().pixels.iter().all(|pixel| *pixel == 1));
    }

    #[test]
    fn border_pattern_only_lights_the_edge() {
        let mut source = TestPatternSource::new(4, 4);
        source.set_pattern(TestPattern::Border);
        let frame = source.render_frame();

        assert_eq!(frame.pixel(0, 2), Some(1));
        assert_eq!(frame.pixel(2, 2), Some(0));
    }

    #[test]
    fn moving_pattern_changes_after_advance() {
        let mut source = TestPatternSource::new(32, 8);
        source.set_pattern(TestPattern::MovingBars);
        let first = source.render_frame();
        assert!(source.advance());
        let second = source.render_frame();
        assert_ne!(first, second);
    }
}
