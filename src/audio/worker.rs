//! Dedicated MTA (Multi-Threaded Apartment) audio worker owning all WASAPI COM objects,
//! callback registrations, debounced topology refresh, and command execution.

use std::collections::HashMap;
use std::sync::{mpsc, Arc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Media::Audio::Endpoints::{IAudioEndpointVolume, IAudioEndpointVolumeCallback};
use windows::Win32::Media::Audio::{
    IAudioSessionControl2, IAudioSessionEvents, IAudioSessionManager2, IAudioSessionNotification,
    IMMDeviceEnumerator, IMMNotificationClient, ISimpleAudioVolume,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

use crate::audio::callbacks::{
    DeviceNotificationClient, EndpointVolumeCallback, SessionEventsCallback,
    SessionNotificationCallback, WorkerMessage, WorkerSignal,
};
use crate::audio::enumerator::{
    create_enumerator, enumerate_all, is_recoverable_audio_error, EnumeratedDevice,
};
use crate::audio::policy_config::set_default_endpoint_all_roles;
use crate::audio::{AudioError, Result};
use crate::domain::{AudioCommand, AudioEvent, DeviceId, SessionId, Volume};

/// Callback invoked after sending an `AudioEvent` to wake the UI message loop (e.g. via `PostMessageW`).
pub type WakeCallback = Arc<dyn Fn() + Send + Sync + 'static>;

/// Debounce window for coalescing bursts of WASAPI topology/session notifications.
const REFRESH_DEBOUNCE: Duration = Duration::from_millis(100);

/// Public handle to the background MTA audio worker thread.
pub struct AudioEngineHandle {
    tx: mpsc::Sender<WorkerMessage>,
    join_handle: Option<JoinHandle<()>>,
}

impl AudioEngineHandle {
    /// Spawns the dedicated MTA audio worker thread and returns `(handle, event_receiver)`.
    pub fn spawn(wake_cb: WakeCallback) -> Result<(Self, mpsc::Receiver<AudioEvent>)> {
        let (msg_tx, msg_rx) = mpsc::channel::<WorkerMessage>();
        let (event_tx, event_rx) = mpsc::channel::<AudioEvent>();
        let worker_tx = msg_tx.clone();

        let join_handle = thread::Builder::new()
            .name("audio-mta-worker".to_string())
            .spawn(move || {
                run_worker_thread(worker_tx, msg_rx, event_tx, wake_cb);
            })?;

        Ok((
            Self {
                tx: msg_tx,
                join_handle: Some(join_handle),
            },
            event_rx,
        ))
    }

    /// Sends an `AudioCommand` to the MTA audio worker.
    pub fn send(&self, command: AudioCommand) -> Result<()> {
        self.tx
            .send(WorkerMessage::Command(command))
            .map_err(|_| AudioError::ChannelClosed)
    }

    /// Signals the MTA worker to shut down gracefully and waits for it to exit.
    pub fn shutdown(mut self) {
        let _ = self.tx.send(WorkerMessage::Command(AudioCommand::Shutdown));
        if let Some(handle) = self.join_handle.take() {
            if let Err(err) = handle.join() {
                tracing::error!(?err, "audio worker thread panicked during shutdown");
            }
        }
    }
}

impl Drop for AudioEngineHandle {
    fn drop(&mut self) {
        let _ = self.tx.send(WorkerMessage::Command(AudioCommand::Shutdown));
        if let Some(handle) = self.join_handle.take() {
            let _ = handle.join();
        }
    }
}

/// RAII guard guaranteeing balanced `CoInitializeEx` / `CoUninitialize` on the MTA worker thread.
struct ComMtaGuard;

impl ComMtaGuard {
    fn init() -> Result<Self> {
        // SAFETY: Called once at the start of the dedicated audio worker thread.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
        Ok(Self)
    }
}

impl Drop for ComMtaGuard {
    fn drop(&mut self) {
        // SAFETY: Balanced with `CoInitializeEx` in `ComMtaGuard::init` after all COM objects are dropped.
        unsafe { CoUninitialize() };
    }
}

struct ActiveSession {
    control: IAudioSessionControl2,
    simple_volume: ISimpleAudioVolume,
    events_callback: Option<IAudioSessionEvents>,
}

impl ActiveSession {
    fn unregister(&mut self) {
        if let Some(cb) = self.events_callback.take() {
            // SAFETY: Unregistering callback on the same MTA apartment where it was registered.
            if let Err(err) = unsafe { self.control.UnregisterAudioSessionNotification(&cb) } {
                tracing::debug!(error = %err, "failed to unregister session events callback");
            }
        }
    }
}

struct ActiveDevice {
    endpoint_volume: IAudioEndpointVolume,
    volume_callback: Option<IAudioEndpointVolumeCallback>,
    session_manager: Option<IAudioSessionManager2>,
    session_notification: Option<IAudioSessionNotification>,
    sessions: HashMap<SessionId, ActiveSession>,
}

impl ActiveDevice {
    fn unregister_all(&mut self) {
        for session in self.sessions.values_mut() {
            session.unregister();
        }
        self.sessions.clear();

        if let (Some(mgr), Some(cb)) = (&self.session_manager, self.session_notification.take()) {
            // SAFETY: Unregistering session notification on the owning MTA thread.
            if let Err(err) = unsafe { mgr.UnregisterSessionNotification(&cb) } {
                tracing::debug!(error = %err, "failed to unregister session notification");
            }
        }

        if let Some(cb) = self.volume_callback.take() {
            // SAFETY: Unregistering endpoint volume callback on the owning MTA thread.
            if let Err(err) = unsafe { self.endpoint_volume.UnregisterControlChangeNotify(&cb) } {
                tracing::debug!(error = %err, "failed to unregister endpoint volume callback");
            }
        }
    }
}

struct WorkerState {
    enumerator: IMMDeviceEnumerator,
    device_notification: Option<IMMNotificationClient>,
    devices: HashMap<DeviceId, ActiveDevice>,
    worker_tx: mpsc::Sender<WorkerMessage>,
    event_tx: mpsc::Sender<AudioEvent>,
    wake_cb: WakeCallback,
}

impl WorkerState {
    fn new(
        worker_tx: mpsc::Sender<WorkerMessage>,
        event_tx: mpsc::Sender<AudioEvent>,
        wake_cb: WakeCallback,
    ) -> Result<Self> {
        let enumerator = create_enumerator()?;
        let notification: IMMNotificationClient =
            DeviceNotificationClient::new(worker_tx.clone()).into();
        // SAFETY: Registering COM notification client on the MTA worker thread.
        unsafe { enumerator.RegisterEndpointNotificationCallback(&notification)? };

        Ok(Self {
            enumerator,
            device_notification: Some(notification),
            devices: HashMap::new(),
            worker_tx,
            event_tx,
            wake_cb,
        })
    }

    fn emit(&self, event: AudioEvent) {
        if self.event_tx.send(event).is_ok() {
            (self.wake_cb)();
        }
    }

    fn clear_devices(&mut self) {
        for device in self.devices.values_mut() {
            device.unregister_all();
        }
        self.devices.clear();
    }

    fn shutdown_com(&mut self) {
        self.clear_devices();
        if let Some(cb) = self.device_notification.take() {
            // SAFETY: Unregistering endpoint notification client before dropping enumerator.
            if let Err(err) = unsafe { self.enumerator.UnregisterEndpointNotificationCallback(&cb) }
            {
                tracing::debug!(error = %err, "failed to unregister device notification client");
            }
        }
    }

    fn refresh_all(&mut self) {
        self.clear_devices();

        match enumerate_all(&self.enumerator) {
            Ok(result) => {
                for enum_dev in result.devices {
                    self.register_device(enum_dev);
                }
                self.emit(AudioEvent::SnapshotUpdated(result.snapshot));
            }
            Err(err) => {
                tracing::warn!(error = %err, "failed to enumerate audio devices");
                self.emit(AudioEvent::BackendError(format!(
                    "Failed to enumerate audio devices: {err}"
                )));
            }
        }
    }

    fn register_device(&mut self, enum_dev: EnumeratedDevice) {
        let device_id = enum_dev.domain.id.clone();

        let vol_cb: IAudioEndpointVolumeCallback =
            EndpointVolumeCallback::new(device_id.clone(), self.worker_tx.clone()).into();
        let volume_callback = match unsafe {
            enum_dev
                .endpoint_volume
                .RegisterControlChangeNotify(&vol_cb)
        } {
            Ok(()) => Some(vol_cb),
            Err(err) => {
                tracing::warn!(device_id = %device_id, error = %err, "failed to register endpoint volume callback");
                None
            }
        };

        let session_notification = if let Some(mgr) = &enum_dev.session_manager {
            let notif: IAudioSessionNotification =
                SessionNotificationCallback::new(device_id.clone(), self.worker_tx.clone()).into();
            match unsafe { mgr.RegisterSessionNotification(&notif) } {
                Ok(()) => Some(notif),
                Err(err) => {
                    tracing::warn!(device_id = %device_id, error = %err, "failed to register session notification");
                    None
                }
            }
        } else {
            None
        };

        let mut active_sessions = HashMap::with_capacity(enum_dev.sessions.len());
        for enum_sess in enum_dev.sessions {
            let session_id = enum_sess.domain.id.clone();
            let sess_cb: IAudioSessionEvents = SessionEventsCallback::new(
                device_id.clone(),
                session_id.clone(),
                self.worker_tx.clone(),
            )
            .into();
            let events_callback =
                match unsafe { enum_sess.control.RegisterAudioSessionNotification(&sess_cb) } {
                    Ok(()) => Some(sess_cb),
                    Err(err) => {
                        tracing::debug!(
                            device_id = %device_id,
                            session_id = %session_id,
                            error = %err,
                            "failed to register session events callback"
                        );
                        None
                    }
                };

            active_sessions.insert(
                session_id,
                ActiveSession {
                    control: enum_sess.control,
                    simple_volume: enum_sess.simple_volume,
                    events_callback,
                },
            );
        }

        self.devices.insert(
            device_id,
            ActiveDevice {
                endpoint_volume: enum_dev.endpoint_volume,
                volume_callback,
                session_manager: enum_dev.session_manager,
                session_notification,
                sessions: active_sessions,
            },
        );
    }

    /// Handles a command from the UI thread. Returns `true` if the worker should exit.
    fn handle_command(
        &mut self,
        command: AudioCommand,
        pending_refresh: &mut Option<Instant>,
    ) -> bool {
        match command {
            AudioCommand::SetDeviceVolume { device_id, volume } => {
                self.set_device_volume(&device_id, volume, pending_refresh);
            }
            AudioCommand::SetDeviceMute { device_id, muted } => {
                self.set_device_mute(&device_id, muted, pending_refresh);
            }
            AudioCommand::SetSessionVolume {
                device_id,
                session_id,
                volume,
            } => {
                self.set_session_volume(&device_id, &session_id, volume, pending_refresh);
            }
            AudioCommand::SetSessionMute {
                device_id,
                session_id,
                muted,
            } => {
                self.set_session_mute(&device_id, &session_id, muted, pending_refresh);
            }
            AudioCommand::SetDefaultDevice { device_id } => {
                if let Err(err) = set_default_endpoint_all_roles(device_id.as_str()) {
                    tracing::warn!(device_id = %device_id, error = %err, "failed to set default audio endpoint");
                    self.emit(AudioEvent::BackendError(format!(
                        "Failed to switch default audio device: {err}"
                    )));
                } else {
                    schedule_refresh(pending_refresh);
                }
            }
            AudioCommand::RefreshAll => {
                *pending_refresh = None;
                self.refresh_all();
            }
            AudioCommand::Shutdown => {
                tracing::debug!("audio worker received shutdown command");
                return true;
            }
        }
        false
    }

    fn handle_signal(&mut self, signal: WorkerSignal, pending_refresh: &mut Option<Instant>) {
        match signal {
            WorkerSignal::TopologyChanged
            | WorkerSignal::SessionCreated { .. }
            | WorkerSignal::SessionMetadataChanged { .. } => {
                schedule_refresh(pending_refresh);
            }
            WorkerSignal::DefaultDeviceChanged(device_id) => {
                self.emit(AudioEvent::DefaultDeviceChanged { device_id });
                schedule_refresh(pending_refresh);
            }
            WorkerSignal::DeviceVolumeChanged {
                device_id,
                volume,
                muted,
            } => {
                self.emit(AudioEvent::DeviceVolumeChanged {
                    device_id,
                    volume,
                    muted,
                });
            }
            WorkerSignal::SessionVolumeChanged {
                device_id,
                session_id,
                volume,
                muted,
            } => {
                self.emit(AudioEvent::SessionVolumeChanged {
                    device_id,
                    session_id,
                    volume,
                    muted,
                });
            }
        }
    }

    fn set_device_volume(
        &self,
        device_id: &DeviceId,
        volume: Volume,
        pending_refresh: &mut Option<Instant>,
    ) {
        let Some(dev) = self.devices.get(device_id) else {
            tracing::debug!(device_id = %device_id, "set_device_volume for unknown device; scheduling refresh");
            schedule_refresh(pending_refresh);
            return;
        };

        let scalar = volume.as_scalar();
        if let Err(err) = unsafe {
            dev.endpoint_volume
                .SetMasterVolumeLevelScalar(scalar, std::ptr::null())
        } {
            self.handle_com_write_error("set device volume", err, pending_refresh);
        }
    }

    fn set_device_mute(
        &self,
        device_id: &DeviceId,
        muted: bool,
        pending_refresh: &mut Option<Instant>,
    ) {
        let Some(dev) = self.devices.get(device_id) else {
            tracing::debug!(device_id = %device_id, "set_device_mute for unknown device; scheduling refresh");
            schedule_refresh(pending_refresh);
            return;
        };

        if let Err(err) = unsafe { dev.endpoint_volume.SetMute(muted, std::ptr::null()) } {
            self.handle_com_write_error("set device mute", err, pending_refresh);
        }
    }

    fn set_session_volume(
        &self,
        device_id: &DeviceId,
        session_id: &SessionId,
        volume: Volume,
        pending_refresh: &mut Option<Instant>,
    ) {
        let Some(sess) = self
            .devices
            .get(device_id)
            .and_then(|d| d.sessions.get(session_id))
        else {
            tracing::debug!(
                device_id = %device_id,
                session_id = %session_id,
                "set_session_volume for unknown session; scheduling refresh"
            );
            schedule_refresh(pending_refresh);
            return;
        };

        let scalar = volume.as_scalar();
        if let Err(err) = unsafe { sess.simple_volume.SetMasterVolume(scalar, std::ptr::null()) } {
            self.handle_com_write_error("set session volume", err, pending_refresh);
        }
    }

    fn set_session_mute(
        &self,
        device_id: &DeviceId,
        session_id: &SessionId,
        muted: bool,
        pending_refresh: &mut Option<Instant>,
    ) {
        let Some(sess) = self
            .devices
            .get(device_id)
            .and_then(|d| d.sessions.get(session_id))
        else {
            tracing::debug!(
                device_id = %device_id,
                session_id = %session_id,
                "set_session_mute for unknown session; scheduling refresh"
            );
            schedule_refresh(pending_refresh);
            return;
        };

        if let Err(err) = unsafe { sess.simple_volume.SetMute(muted, std::ptr::null()) } {
            self.handle_com_write_error("set session mute", err, pending_refresh);
        }
    }

    fn handle_com_write_error(
        &self,
        action: &str,
        err: windows::core::Error,
        pending_refresh: &mut Option<Instant>,
    ) {
        if is_recoverable_audio_error(&err) {
            tracing::warn!(action, error = %err, "audio endpoint invalidated; scheduling refresh");
            schedule_refresh(pending_refresh);
        } else {
            tracing::warn!(action, error = %err, "COM audio write failed");
            self.emit(AudioEvent::BackendError(format!(
                "Failed to {action}: {err}"
            )));
        }
    }
}

/// Schedules (or resets) the debounced refresh deadline.
pub(crate) fn schedule_refresh(pending_refresh: &mut Option<Instant>) {
    *pending_refresh = Some(Instant::now() + REFRESH_DEBOUNCE);
}

fn run_worker_thread(
    worker_tx: mpsc::Sender<WorkerMessage>,
    msg_rx: mpsc::Receiver<WorkerMessage>,
    event_tx: mpsc::Sender<AudioEvent>,
    wake_cb: WakeCallback,
) {
    let _com_guard = match ComMtaGuard::init() {
        Ok(guard) => guard,
        Err(err) => {
            tracing::error!(error = %err, "failed to initialize COM MTA on audio worker thread");
            let _ = event_tx.send(AudioEvent::BackendError(format!(
                "Audio backend COM initialization failed: {err}"
            )));
            (wake_cb)();
            return;
        }
    };

    let mut state = match WorkerState::new(worker_tx, event_tx.clone(), wake_cb.clone()) {
        Ok(s) => s,
        Err(err) => {
            tracing::error!(error = %err, "failed to initialize WASAPI enumerator");
            let _ = event_tx.send(AudioEvent::BackendError(format!(
                "Audio backend initialization failed: {err}"
            )));
            (wake_cb)();
            return;
        }
    };

    // Perform initial snapshot enumeration immediately.
    state.refresh_all();

    let mut pending_refresh: Option<Instant> = None;

    loop {
        let next_msg = if let Some(deadline) = pending_refresh {
            let timeout = deadline.saturating_duration_since(Instant::now());
            match msg_rx.recv_timeout(timeout) {
                Ok(msg) => Some(msg),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    pending_refresh = None;
                    state.refresh_all();
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        } else {
            match msg_rx.recv() {
                Ok(msg) => Some(msg),
                Err(_) => break,
            }
        };

        if let Some(msg) = next_msg {
            match msg {
                WorkerMessage::Command(cmd) => {
                    if state.handle_command(cmd, &mut pending_refresh) {
                        break;
                    }
                }
                WorkerMessage::Signal(signal) => {
                    state.handle_signal(signal, &mut pending_refresh);
                }
            }
        }
    }

    // Explicitly unregister and drop all COM interfaces before `_com_guard` calls `CoUninitialize`.
    state.shutdown_com();
    drop(state);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedule_refresh_sets_future_deadline() {
        let mut deadline = None;
        let before = Instant::now();
        schedule_refresh(&mut deadline);
        let target = deadline.expect("deadline should be scheduled");
        assert!(target >= before + REFRESH_DEBOUNCE);
    }
}
