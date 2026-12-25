pub mod capture;
pub mod decode;
pub mod dsp;
mod edit;
mod encode;
pub mod mixer;
pub mod playback;
pub mod render;
pub(crate) mod wave;

#[cfg(test)]
mod tests;

pub use capture::{CaptureClock, Device, devices, monitor, record, record_controlled};
pub use edit::{Excerpt, export_range, waveform};
pub(crate) use encode::encode_pending;
pub use encode::{LiveOpus, encode, encode_with_bitrate};
pub use playback::{PlaybackCommand, Progress, duration, play, play_range, play_with_options};

use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};

const RATE: u32 = 48_000;

#[derive(Debug)]
pub struct ExportCancelled;

impl std::fmt::Display for ExportCancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("导出已取消。")
    }
}

impl std::error::Error for ExportCancelled {}

struct Apartment;

impl Apartment {
    fn enter() -> windows::core::Result<Self> {
        unsafe { RoInitialize(RO_INIT_MULTITHREADED)? };
        Ok(Self)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { RoUninitialize() };
    }
}
