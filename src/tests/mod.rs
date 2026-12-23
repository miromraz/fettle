//! The tests, one file per group.
use crate::Test;

pub mod audio;
pub mod camera;
mod cellular;
mod display;
mod gpu;
mod input;
mod power;
mod radio;
mod security;
mod sensors;
mod sleep;
pub mod soc;
mod storage;
mod system;
mod video;

/// In the order they run. Sleep comes last: it interrupts whatever else is going on.
pub const ALL: &[&[Test]] = &[
    system::TESTS, soc::TESTS, gpu::TESTS, display::TESTS, input::TESTS, camera::TESTS, video::TESTS, audio::TESTS,
    sensors::TESTS, radio::TESTS, cellular::TESTS, power::TESTS, storage::TESTS, security::TESTS, sleep::TESTS,
];
