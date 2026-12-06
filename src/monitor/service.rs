use std::{
    io,
    sync::mpsc::{self, RecvTimeoutError, Sender, TryRecvError},
    thread::{self, JoinHandle},
    time::Duration,
};

use crate::{
    config::{AppConfig, ConfigStore},
    osal,
};

use super::{
    RuntimeEvent,
    channel::{RuntimeEventReceiver, event_channel},
    commands::RuntimeCommand,
    instance_lock::InstanceLock,
    worker::Worker,
};

/// Thread-backed application service for live desk monitoring.
pub struct MonitorService {
    pub(super) commands: Sender<RuntimeCommand>,
    pub(super) events: RuntimeEventReceiver,
    pub(super) worker: Option<JoinHandle<()>>,
    pub(super) instance_lock: Option<InstanceLock>,
}

impl MonitorService {
    pub fn start(config: AppConfig, store: ConfigStore) -> io::Result<Self> {
        config
            .validate()
            .map_err(|message| io::Error::new(io::ErrorKind::InvalidInput, message))?;
        let history_path = osal::default_history_path()?;
        let instance_lock = InstanceLock::acquire(&history_path)?;
        let (command_tx, command_rx) = mpsc::channel();
        let (event_tx, event_rx) = event_channel();
        let worker = thread::Builder::new()
            .name("deskeye-monitor".into())
            .spawn(move || Worker::new(config, store, history_path, command_rx, event_tx).run())?;
        Ok(Self {
            commands: command_tx,
            events: event_rx,
            worker: Some(worker),
            instance_lock: Some(instance_lock),
        })
    }

    pub fn send(&self, command: RuntimeCommand) -> Result<(), mpsc::SendError<RuntimeCommand>> {
        self.commands.send(command)
    }

    pub fn command_sender(&self) -> Sender<RuntimeCommand> {
        self.commands.clone()
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Result<RuntimeEvent, RecvTimeoutError> {
        self.events.recv_timeout(timeout)
    }

    pub fn try_recv(&self) -> Result<RuntimeEvent, TryRecvError> {
        self.events.try_recv()
    }

    pub fn stop(&mut self) {
        let _ = self.commands.send(RuntimeCommand::Shutdown);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        self.instance_lock.take();
    }
}

impl Drop for MonitorService {
    fn drop(&mut self) {
        self.stop();
    }
}
