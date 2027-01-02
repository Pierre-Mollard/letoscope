//! A place in the three directions.

use std::ops::{Add, AddAssign, Mul, Sub};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place(pub [f32; 3]);

impl Place {
    pub const ZERO: Self = Self([0.0; 3]);

    /// The square of the distance from 0.
    pub fn square(self) -> f32 {
        self.0.iter().map(|one| one * one).sum()
    }
}

impl Add for Place {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        let ([x, y, z], [a, b, c]) = (self.0, other.0);
        Self([x + a, y + b, z + c])
    }
}

impl AddAssign for Place {
    fn add_assign(&mut self, other: Self) {
        *self = *self + other;
    }
}

impl Sub for Place {
    type Output = Self;

    fn sub(self, other: Self) -> Self {
        self + other * -1.0
    }
}

impl Mul<f32> for Place {
    type Output = Self;

    fn mul(self, by: f32) -> Self {
        Self(self.0.map(|one| one * by))
    }
}
