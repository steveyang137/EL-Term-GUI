use std::{error::Error, fmt};

/// The single framebuffer representation shared by every EL-Term subsystem.
///
/// Pixels are stored in row-major order. `0` is off and `1` is on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
}

impl Frame {
    pub fn new(width: usize, height: usize, pixels: Vec<u8>) -> Result<Self, FrameError> {
        let expected = width
            .checked_mul(height)
            .ok_or(FrameError::DimensionsOverflow { width, height })?;

        if pixels.len() != expected {
            return Err(FrameError::InvalidPixelCount {
                expected,
                actual: pixels.len(),
            });
        }

        if let Some((index, value)) = pixels
            .iter()
            .copied()
            .enumerate()
            .find(|(_, value)| *value > 1)
        {
            return Err(FrameError::NonBinaryPixel { index, value });
        }

        Ok(Self {
            width,
            height,
            pixels,
        })
    }

    pub fn blank(width: usize, height: usize) -> Self {
        let len = width
            .checked_mul(height)
            .expect("frame dimensions must fit in usize");
        Self::new(width, height, vec![0; len]).expect("a zero-filled frame is always valid")
    }

    pub fn pixel(&self, x: usize, y: usize) -> Option<u8> {
        if x >= self.width || y >= self.height {
            return None;
        }
        Some(self.pixels[y * self.width + x])
    }

    pub fn set_pixel(&mut self, x: usize, y: usize, value: bool) {
        if x < self.width && y < self.height {
            self.pixels[y * self.width + x] = u8::from(value);
        }
    }

    /// Packs row-major pixels most-significant-bit first for transport.
    pub fn packed_msb_first(&self) -> Vec<u8> {
        let mut packed = vec![0; self.pixels.len().div_ceil(8)];
        for (index, pixel) in self.pixels.iter().enumerate() {
            if *pixel != 0 {
                packed[index / 8] |= 1 << (7 - index % 8);
            }
        }
        packed
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FrameError {
    DimensionsOverflow { width: usize, height: usize },
    InvalidPixelCount { expected: usize, actual: usize },
    NonBinaryPixel { index: usize, value: u8 },
}

impl fmt::Display for FrameError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DimensionsOverflow { width, height } => {
                write!(formatter, "frame dimensions overflow: {width}x{height}")
            }
            Self::InvalidPixelCount { expected, actual } => {
                write!(
                    formatter,
                    "invalid pixel count: expected {expected}, got {actual}"
                )
            }
            Self::NonBinaryPixel { index, value } => {
                write!(formatter, "pixel at index {index} is not binary: {value}")
            }
        }
    }
}

impl Error for FrameError {}

#[cfg(test)]
mod tests {
    use super::{Frame, FrameError};

    #[test]
    fn validates_pixel_count() {
        assert_eq!(
            Frame::new(2, 2, vec![0, 1, 0]),
            Err(FrameError::InvalidPixelCount {
                expected: 4,
                actual: 3,
            })
        );
    }

    #[test]
    fn rejects_non_binary_pixels() {
        assert_eq!(
            Frame::new(2, 1, vec![0, 2]),
            Err(FrameError::NonBinaryPixel { index: 1, value: 2 })
        );
    }

    #[test]
    fn reads_and_writes_pixels() {
        let mut frame = Frame::blank(2, 2);
        frame.set_pixel(1, 0, true);

        assert_eq!(frame.pixel(1, 0), Some(1));
        assert_eq!(frame.pixel(2, 0), None);
    }

    #[test]
    fn packs_pixels_msb_first() {
        let frame = Frame::new(8, 1, vec![1, 0, 0, 0, 0, 0, 0, 1]).unwrap();
        assert_eq!(frame.packed_msb_first(), vec![0b1000_0001]);
    }
}
