mod capture;
mod encode;
mod wave;

#[cfg(test)]
mod tests;

pub use capture::{Device, devices, record};
pub use encode::encode;
pub(crate) use encode::encode_pending;

use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};

const RATE: u32 = 48_000;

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
