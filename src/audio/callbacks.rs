//! COM callback implementations for WASAPI topology, endpoint volume, and audio session events.
//!
//! All callbacks translate COM notifications into plain Rust `WorkerSignal` values sent over
//! an `mpsc::Sender` — COM interface pointers never cross thread boundaries.

use std::sync::{mpsc, Mutex};

use windows::core::{implement, GUID, PCWSTR};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::BOOL;
use windows::Win32::Media::Audio::Endpoints::{
    IAudioEndpointVolumeCallback, IAudioEndpointVolumeCallback_Impl,
};
use windows::Win32::Media::Audio::{
    eConsole, eRender, AudioSessionDisconnectReason, AudioSessionState, EDataFlow, ERole,
    IAudioSessionControl, IAudioSessionEvents, IAudioSessionEvents_Impl, IAudioSessionNotification,
    IAudioSessionNotification_Impl, IMMNotificationClient, IMMNotificationClient_Impl,
    AUDIO_VOLUME_NOTIFICATION_DATA, DEVICE_STATE,
};
use windows::Win32::UI::Shell::PropertiesSystem::PROPERTYKEY;

use crate::domain::{DeviceId, SessionId, Volume};

/// Internal signals forwarded from COM callbacks to the MTA audio worker loop.
#[derive(Debug, Clone, PartialEq)]
pub enum WorkerSignal {
    /// Device added, removed, state changed, or friendly name updated.
    TopologyChanged,
    /// Default render endpoint (`eRender` + `eConsole`) changed.
    DefaultDeviceChanged(Option<DeviceId>),
    /// Master volume or mute state changed on a specific device.
    DeviceVolumeChanged {
        device_id: DeviceId,
        volume: Volume,
        muted: bool,
    },
    /// A new audio session was created on a specific device.
    SessionCreated { device_id: DeviceId },
    /// Volume or mute state changed on a specific audio session.
    SessionVolumeChanged {
        device_id: DeviceId,
        session_id: SessionId,
        volume: Volume,
        muted: bool,
    },
    /// Session state, display name, icon, or disconnect status changed.
    SessionMetadataChanged {
        device_id: DeviceId,
        session_id: SessionId,
    },
}

/// Internal channel message type combining UI commands and COM callback signals.
#[derive(Debug)]
pub(crate) enum WorkerMessage {
    Command(crate::domain::AudioCommand),
    Signal(WorkerSignal),
}

fn send_signal(tx: &Mutex<mpsc::Sender<WorkerMessage>>, signal: WorkerSignal) {
    if let Ok(guard) = tx.lock() {
        let _ = guard.send(WorkerMessage::Signal(signal));
    }
}

/// `IMMNotificationClient` implementation watching endpoint topology and default device changes.
#[implement(IMMNotificationClient)]
pub(crate) struct DeviceNotificationClient {
    tx: Mutex<mpsc::Sender<WorkerMessage>>,
}

impl DeviceNotificationClient {
    pub fn new(tx: mpsc::Sender<WorkerMessage>) -> Self {
        Self { tx: Mutex::new(tx) }
    }
}

impl IMMNotificationClient_Impl for DeviceNotificationClient_Impl {
    fn OnDeviceStateChanged(
        &self,
        _pwstrdeviceid: &PCWSTR,
        _dwnewstate: DEVICE_STATE,
    ) -> windows::core::Result<()> {
        send_signal(&self.tx, WorkerSignal::TopologyChanged);
        Ok(())
    }

    fn OnDeviceAdded(&self, _pwstrdeviceid: &PCWSTR) -> windows::core::Result<()> {
        send_signal(&self.tx, WorkerSignal::TopologyChanged);
        Ok(())
    }

    fn OnDeviceRemoved(&self, _pwstrdeviceid: &PCWSTR) -> windows::core::Result<()> {
        send_signal(&self.tx, WorkerSignal::TopologyChanged);
        Ok(())
    }

    fn OnDefaultDeviceChanged(
        &self,
        flow: EDataFlow,
        role: ERole,
        pwstrdefaultdeviceid: &PCWSTR,
    ) -> windows::core::Result<()> {
        if flow == eRender && role == eConsole {
            let device_id = if pwstrdefaultdeviceid.is_null() {
                None
            } else {
                // SAFETY: COM provides a valid null-terminated UTF-16 string when non-null.
                let s = unsafe { pwstrdefaultdeviceid.to_string().unwrap_or_default() };
                if s.is_empty() {
                    None
                } else {
                    Some(DeviceId::new(s))
                }
            };
            send_signal(&self.tx, WorkerSignal::DefaultDeviceChanged(device_id));
        }
        Ok(())
    }

    fn OnPropertyValueChanged(
        &self,
        _pwstrdeviceid: &PCWSTR,
        key: &PROPERTYKEY,
    ) -> windows::core::Result<()> {
        if *key == PKEY_Device_FriendlyName {
            send_signal(&self.tx, WorkerSignal::TopologyChanged);
        }
        Ok(())
    }
}

/// `IAudioEndpointVolumeCallback` implementation forwarding master volume and mute changes.
#[implement(IAudioEndpointVolumeCallback)]
pub(crate) struct EndpointVolumeCallback {
    device_id: DeviceId,
    tx: Mutex<mpsc::Sender<WorkerMessage>>,
}

impl EndpointVolumeCallback {
    pub fn new(device_id: DeviceId, tx: mpsc::Sender<WorkerMessage>) -> Self {
        Self {
            device_id,
            tx: Mutex::new(tx),
        }
    }
}

impl IAudioEndpointVolumeCallback_Impl for EndpointVolumeCallback_Impl {
    fn OnNotify(&self, pnotify: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> windows::core::Result<()> {
        if pnotify.is_null() {
            return Ok(());
        }
        // SAFETY: WASAPI guarantees `pnotify` points to a valid `AUDIO_VOLUME_NOTIFICATION_DATA`.
        let (volume, muted) = unsafe {
            let data = &*pnotify;
            (Volume::new(data.fMasterVolume), data.bMuted.as_bool())
        };
        send_signal(
            &self.tx,
            WorkerSignal::DeviceVolumeChanged {
                device_id: self.device_id.clone(),
                volume,
                muted,
            },
        );
        Ok(())
    }
}

/// `IAudioSessionNotification` implementation watching new audio sessions on a device.
#[implement(IAudioSessionNotification)]
pub(crate) struct SessionNotificationCallback {
    device_id: DeviceId,
    tx: Mutex<mpsc::Sender<WorkerMessage>>,
}

impl SessionNotificationCallback {
    pub fn new(device_id: DeviceId, tx: mpsc::Sender<WorkerMessage>) -> Self {
        Self {
            device_id,
            tx: Mutex::new(tx),
        }
    }
}

impl IAudioSessionNotification_Impl for SessionNotificationCallback_Impl {
    fn OnSessionCreated(
        &self,
        _newsession: Option<&IAudioSessionControl>,
    ) -> windows::core::Result<()> {
        send_signal(
            &self.tx,
            WorkerSignal::SessionCreated {
                device_id: self.device_id.clone(),
            },
        );
        Ok(())
    }
}

/// `IAudioSessionEvents` implementation watching volume, mute, state, and metadata changes on a session.
#[implement(IAudioSessionEvents)]
pub(crate) struct SessionEventsCallback {
    device_id: DeviceId,
    session_id: SessionId,
    tx: Mutex<mpsc::Sender<WorkerMessage>>,
}

impl SessionEventsCallback {
    pub fn new(
        device_id: DeviceId,
        session_id: SessionId,
        tx: mpsc::Sender<WorkerMessage>,
    ) -> Self {
        Self {
            device_id,
            session_id,
            tx: Mutex::new(tx),
        }
    }
}

impl IAudioSessionEvents_Impl for SessionEventsCallback_Impl {
    fn OnDisplayNameChanged(
        &self,
        _newdisplayname: &PCWSTR,
        _eventcontext: *const GUID,
    ) -> windows::core::Result<()> {
        send_signal(
            &self.tx,
            WorkerSignal::SessionMetadataChanged {
                device_id: self.device_id.clone(),
                session_id: self.session_id.clone(),
            },
        );
        Ok(())
    }

    fn OnIconPathChanged(
        &self,
        _newiconpath: &PCWSTR,
        _eventcontext: *const GUID,
    ) -> windows::core::Result<()> {
        send_signal(
            &self.tx,
            WorkerSignal::SessionMetadataChanged {
                device_id: self.device_id.clone(),
                session_id: self.session_id.clone(),
            },
        );
        Ok(())
    }

    fn OnSimpleVolumeChanged(
        &self,
        newvolume: f32,
        newmute: BOOL,
        _eventcontext: *const GUID,
    ) -> windows::core::Result<()> {
        send_signal(
            &self.tx,
            WorkerSignal::SessionVolumeChanged {
                device_id: self.device_id.clone(),
                session_id: self.session_id.clone(),
                volume: Volume::new(newvolume),
                muted: newmute.as_bool(),
            },
        );
        Ok(())
    }

    fn OnChannelVolumeChanged(
        &self,
        _channelcount: u32,
        _newchannelvolumearray: *const f32,
        _changedchannel: u32,
        _eventcontext: *const GUID,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnGroupingParamChanged(
        &self,
        _newgroupingparam: *const GUID,
        _eventcontext: *const GUID,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnStateChanged(&self, _newstate: AudioSessionState) -> windows::core::Result<()> {
        send_signal(
            &self.tx,
            WorkerSignal::SessionMetadataChanged {
                device_id: self.device_id.clone(),
                session_id: self.session_id.clone(),
            },
        );
        Ok(())
    }

    fn OnSessionDisconnected(
        &self,
        _disconnectreason: AudioSessionDisconnectReason,
    ) -> windows::core::Result<()> {
        send_signal(
            &self.tx,
            WorkerSignal::SessionMetadataChanged {
                device_id: self.device_id.clone(),
                session_id: self.session_id.clone(),
            },
        );
        Ok(())
    }
}
