use std::{
    io::{Read, Write},
    sync::mpsc::{self, Receiver, Sender, TryRecvError},
    thread,
    time::Duration,
};

use super::{DeviceInfo, Transport, TransportConfig, TransportEvent};

enum WorkerCommand {
    RefreshDevices,
    Connect(TransportConfig),
    Disconnect,
    Send(Vec<u8>),
    Shutdown,
}

pub struct SerialTransport {
    command_tx: Sender<WorkerCommand>,
    event_rx: Receiver<TransportEvent>,
}

impl Default for SerialTransport {
    fn default() -> Self {
        let (command_tx, command_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        thread::Builder::new()
            .name("elterm-serial".to_owned())
            .spawn(move || worker(command_rx, event_tx))
            .expect("failed to spawn serial worker");
        Self {
            command_tx,
            event_rx,
        }
    }
}

impl Drop for SerialTransport {
    fn drop(&mut self) {
        let _ = self.command_tx.send(WorkerCommand::Shutdown);
    }
}

impl Transport for SerialTransport {
    fn refresh_devices(&self) -> Result<(), String> {
        self.command_tx
            .send(WorkerCommand::RefreshDevices)
            .map_err(|error| error.to_string())
    }

    fn connect(&self, config: TransportConfig) -> Result<(), String> {
        self.command_tx
            .send(WorkerCommand::Connect(config))
            .map_err(|error| error.to_string())
    }

    fn disconnect(&self) -> Result<(), String> {
        self.command_tx
            .send(WorkerCommand::Disconnect)
            .map_err(|error| error.to_string())
    }

    fn send(&self, bytes: Vec<u8>) -> Result<(), String> {
        self.command_tx
            .send(WorkerCommand::Send(bytes))
            .map_err(|error| error.to_string())
    }

    fn poll(&mut self) -> Vec<TransportEvent> {
        self.event_rx.try_iter().collect()
    }
}

fn worker(command_rx: Receiver<WorkerCommand>, event_tx: Sender<TransportEvent>) {
    let mut port: Option<Box<dyn serialport::SerialPort>> = None;
    let mut connected_address: Option<String> = None;
    let mut read_buffer = vec![0_u8; 8192];

    loop {
        loop {
            match command_rx.try_recv() {
                Ok(WorkerCommand::RefreshDevices) => refresh_devices(&event_tx),
                Ok(WorkerCommand::Connect(config)) => {
                    if let Some(address) = connected_address.take() {
                        port = None;
                        let _ = event_tx.send(TransportEvent::Disconnected(address));
                    }
                    match serialport::new(&config.address, config.baud_rate)
                        .timeout(Duration::from_millis(2))
                        .open()
                    {
                        Ok(mut opened) => {
                            if let Err(error) = opened.write_data_terminal_ready(true) {
                                let _ = event_tx.send(TransportEvent::Error(format!(
                                    "could not assert USB CDC DTR: {error}"
                                )));
                            }
                            connected_address = Some(config.address.clone());
                            port = Some(opened);
                            let _ = event_tx.send(TransportEvent::Connected(config.address));
                        }
                        Err(error) => {
                            let _ = event_tx.send(TransportEvent::ConnectFailed(format!(
                                "could not open {}: {error}",
                                config.address
                            )));
                        }
                    }
                }
                Ok(WorkerCommand::Disconnect) => {
                    port = None;
                    if let Some(address) = connected_address.take() {
                        let _ = event_tx.send(TransportEvent::Disconnected(address));
                    }
                }
                Ok(WorkerCommand::Send(bytes)) => {
                    let Some(opened) = port.as_mut() else {
                        let _ = event_tx.send(TransportEvent::Error(
                            "cannot send while transport is disconnected".to_owned(),
                        ));
                        continue;
                    };
                    match opened.write_all(&bytes) {
                        Ok(()) => {
                            let _ = opened.flush();
                            let _ = event_tx.send(TransportEvent::Sent(bytes.len()));
                        }
                        Err(error) => {
                            let address = connected_address.take().unwrap_or_default();
                            port = None;
                            let _ = event_tx.send(TransportEvent::Error(format!(
                                "serial write failed: {error}"
                            )));
                            let _ = event_tx.send(TransportEvent::Disconnected(address));
                        }
                    }
                }
                Ok(WorkerCommand::Shutdown) | Err(TryRecvError::Disconnected) => return,
                Err(TryRecvError::Empty) => break,
            }
        }

        if let Some(opened) = port.as_mut() {
            match opened.read(&mut read_buffer) {
                Ok(0) => {}
                Ok(length) => {
                    let _ = event_tx.send(TransportEvent::Received(read_buffer[..length].to_vec()));
                }
                Err(error) if error.kind() == std::io::ErrorKind::TimedOut => {}
                Err(error) => {
                    let address = connected_address.take().unwrap_or_default();
                    port = None;
                    let _ = event_tx.send(TransportEvent::Error(format!(
                        "serial read failed: {error}"
                    )));
                    let _ = event_tx.send(TransportEvent::Disconnected(address));
                }
            }
        } else {
            match command_rx.recv_timeout(Duration::from_millis(20)) {
                Ok(command) => {
                    // Requeue through the same command path without duplicating state logic.
                    match command {
                        WorkerCommand::RefreshDevices => refresh_devices(&event_tx),
                        WorkerCommand::Connect(config) => {
                            match serialport::new(&config.address, config.baud_rate)
                                .timeout(Duration::from_millis(2))
                                .open()
                            {
                                Ok(mut opened) => {
                                    if let Err(error) = opened.write_data_terminal_ready(true) {
                                        let _ = event_tx.send(TransportEvent::Error(format!(
                                            "could not assert USB CDC DTR: {error}"
                                        )));
                                    }
                                    connected_address = Some(config.address.clone());
                                    port = Some(opened);
                                    let _ =
                                        event_tx.send(TransportEvent::Connected(config.address));
                                }
                                Err(error) => {
                                    let _ = event_tx.send(TransportEvent::ConnectFailed(format!(
                                        "could not open {}: {error}",
                                        config.address
                                    )));
                                }
                            }
                        }
                        WorkerCommand::Disconnect => {}
                        WorkerCommand::Send(_) => {
                            let _ = event_tx.send(TransportEvent::Error(
                                "cannot send while transport is disconnected".to_owned(),
                            ));
                        }
                        WorkerCommand::Shutdown => return,
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
        }
    }
}

fn refresh_devices(event_tx: &Sender<TransportEvent>) {
    match serialport::available_ports() {
        Ok(ports) => {
            let devices = ports
                .into_iter()
                .map(|port| DeviceInfo {
                    description: describe_port(&port),
                    address: port.port_name,
                })
                .collect();
            let _ = event_tx.send(TransportEvent::Devices(devices));
        }
        Err(error) => {
            let _ = event_tx.send(TransportEvent::Error(format!(
                "device discovery failed: {error}"
            )));
        }
    }
}

fn describe_port(port: &serialport::SerialPortInfo) -> String {
    match &port.port_type {
        serialport::SerialPortType::UsbPort(info) => {
            let product = info.product.as_deref().unwrap_or("USB serial device");
            format!("{product} ({:04x}:{:04x})", info.vid, info.pid)
        }
        serialport::SerialPortType::BluetoothPort => "Bluetooth serial device".to_owned(),
        serialport::SerialPortType::PciPort => "PCI serial device".to_owned(),
        serialport::SerialPortType::Unknown => "Serial device".to_owned(),
    }
}
