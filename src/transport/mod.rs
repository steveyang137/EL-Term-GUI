//! Byte transport boundary. Protocol packets never depend on a serial API.

#[cfg(target_os = "linux")]
pub mod hs;
mod serial;

pub use serial::SerialTransport;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Profile {
    #[default]
    Cdc,
    HsR3,
}

impl Profile {
    pub fn protocol(self) -> &'static str {
        match self {
            Self::Cdc => "ELI1",
            Self::HsR3 => "ELH3",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransportConfig {
    pub address: String,
    pub baud_rate: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    pub address: String,
    pub description: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransportEvent {
    Devices(Vec<DeviceInfo>),
    Connected(String),
    ConnectFailed(String),
    Disconnected(String),
    Received(Vec<u8>),
    Sent(usize),
    Error(String),
}

pub trait Transport: Send {
    fn refresh_devices(&self) -> Result<(), String>;
    fn connect(&self, config: TransportConfig) -> Result<(), String>;
    fn disconnect(&self) -> Result<(), String>;
    fn send(&self, bytes: Vec<u8>) -> Result<(), String>;
    fn poll(&mut self) -> Vec<TransportEvent>;
}
