//! Hyperslab selections: which part of a variable to read.

use crate::error::{Error, Result};
use serde::{Deserialize, Serialize};

/// Selection along one dimension: `count` elements starting at `start`, every
/// `stride`-th element.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DimSlice {
    pub start: usize,
    pub count: usize,
    pub stride: usize,
}

impl DimSlice {
    pub fn index(i: usize) -> Self {
        DimSlice {
            start: i,
            count: 1,
            stride: 1,
        }
    }

    pub fn full(len: usize) -> Self {
        DimSlice {
            start: 0,
            count: len,
            stride: 1,
        }
    }

    pub fn range(start: usize, end: usize) -> Self {
        DimSlice {
            start,
            count: end.saturating_sub(start),
            stride: 1,
        }
    }

    /// Every `stride`-th element of `[start, end)`.
    pub fn strided(start: usize, end: usize, stride: usize) -> Self {
        let stride = stride.max(1);
        let span = end.saturating_sub(start);
        DimSlice {
            start,
            count: span.div_ceil(stride),
            stride,
        }
    }

    /// Index (in the full dimension) of the `i`-th selected element.
    pub fn source_index(&self, i: usize) -> usize {
        self.start + i * self.stride
    }

    /// One past the last element read.
    pub fn end(&self) -> usize {
        if self.count == 0 {
            self.start
        } else {
            self.start + (self.count - 1) * self.stride + 1
        }
    }
}

/// A selection over every dimension of a variable.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Hyperslab(pub Vec<DimSlice>);

impl Hyperslab {
    pub fn full(shape: &[usize]) -> Self {
        Hyperslab(shape.iter().map(|&n| DimSlice::full(n)).collect())
    }

    /// Shape of the result.
    pub fn shape(&self) -> Vec<usize> {
        self.0.iter().map(|d| d.count).collect()
    }

    pub fn num_elements(&self) -> Option<usize> {
        self.0
            .iter()
            .try_fold(1usize, |acc, d| acc.checked_mul(d.count))
    }

    /// Check the selection against a variable shape.
    pub fn validate(&self, shape: &[usize]) -> Result<()> {
        if self.0.len() != shape.len() {
            return Err(Error::InvalidSelection(format!(
                "selection has {} dimensions, variable has {}",
                self.0.len(),
                shape.len()
            )));
        }
        for (i, (s, &n)) in self.0.iter().zip(shape).enumerate() {
            if s.stride == 0 {
                return Err(Error::InvalidSelection(format!("dimension {i}: stride 0")));
            }
            if s.count > 0 && s.end() > n {
                return Err(Error::InvalidSelection(format!(
                    "dimension {i}: elements up to {} requested, length is {n}",
                    s.end()
                )));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strided_counts() {
        let s = DimSlice::strided(0, 10, 3);
        assert_eq!(s.count, 4); // 0 3 6 9
        assert_eq!(s.end(), 10);
        assert_eq!(s.source_index(3), 9);
        let s = DimSlice::strided(2, 9, 2);
        assert_eq!(s.count, 4); // 2 4 6 8
    }

    #[test]
    fn validate() {
        let h = Hyperslab(vec![DimSlice::index(4), DimSlice::full(10)]);
        assert!(h.validate(&[5, 10]).is_ok());
        assert!(h.validate(&[4, 10]).is_err());
        assert!(h.validate(&[5]).is_err());
        assert_eq!(h.shape(), vec![1, 10]);
    }
}
