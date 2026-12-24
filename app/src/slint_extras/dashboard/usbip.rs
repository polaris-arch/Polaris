use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use polaris_singbox_grpc::{daemon, tonic, ClientError, SNAPSHOT_TIMEOUT};
use polaris_slint_desktop_update_window::{DashboardUsbDevice, DashboardUsbService};
use slint::{ModelRc, VecModel};

use super::{management, remote, words, DashboardSource, Lang, Presentation};
use crate::runtime::AppRuntime;

pub(super) struct Status {
    latest: Arc<Mutex<Option<Arc<daemon::UsbipServerStatusUpdate>>>>,
    displayed: Option<(Lang, Option<Arc<daemon::UsbipServerStatusUpdate>>)>,
    lifetime: Presentation,
}

impl Status {
    pub(super) fn attach(
        runtime: &AppRuntime,
        source: &DashboardSource,
        executor: &tokio::runtime::Handle,
    ) -> Option<Self> {
        let client = source.client(runtime)?;
        let attachment = Self {
            latest: Arc::default(),
            displayed: None,
            lifetime: Presentation::new(),
        };
        let lifetime = attachment.lifetime.clone();
        let latest = Arc::clone(&attachment.latest);
        drop(executor.spawn(async move {
            lifetime
                .while_current(async move {
                    loop {
                        let result = receive(&client, &latest).await;
                        *latest.lock().unwrap_or_else(|error| error.into_inner()) = None;
                        if result == Err(StreamError::Unsupported) {
                            return;
                        }
                        tokio::time::sleep(Duration::from_secs(2)).await;
                    }
                })
                .await;
        }));
        Some(attachment)
    }

    pub(super) fn model(&mut self, lang: Lang) -> Option<ModelRc<DashboardUsbService>> {
        let latest = self
            .latest
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        if self
            .displayed
            .as_ref()
            .is_some_and(|(previous_lang, previous)| {
                *previous_lang == lang
                    && match (previous, &latest) {
                        (None, None) => true,
                        (Some(previous), Some(latest)) => Arc::ptr_eq(previous, latest),
                        _ => false,
                    }
            })
        {
            return None;
        }
        let model = ModelRc::new(VecModel::from(
            latest
                .iter()
                .flat_map(|status| &status.servers)
                .map(|server| DashboardUsbService {
                    label: if server.server_tag.is_empty() {
                        "USB/IP".into()
                    } else {
                        format!("USB/IP · {}", server.server_tag).into()
                    },
                    empty: words(lang, "dashboardEndpoints", "usbEmpty").into(),
                    devices: ModelRc::new(VecModel::from(
                        server
                            .devices
                            .iter()
                            .map(|device| device_model(device, lang))
                            .collect::<Vec<_>>(),
                    )),
                })
                .collect::<Vec<_>>(),
        ));
        self.displayed = Some((lang, latest));
        Some(model)
    }
}

impl Drop for Status {
    fn drop(&mut self) {
        self.lifetime.revoke();
    }
}

#[derive(PartialEq, Eq)]
enum StreamError {
    Unsupported,
    Unavailable,
}

impl From<tonic::Status> for StreamError {
    fn from(error: tonic::Status) -> Self {
        if error.code() == tonic::Code::Unimplemented {
            Self::Unsupported
        } else {
            Self::Unavailable
        }
    }
}

impl From<remote::Error> for StreamError {
    fn from(error: remote::Error) -> Self {
        if error == remote::Error::Status(tonic::Code::Unimplemented as u8) {
            Self::Unsupported
        } else {
            Self::Unavailable
        }
    }
}

enum Stream {
    Local(tonic::Streaming<daemon::UsbipServerStatusUpdate>),
    Remote(remote::Stream<daemon::UsbipServerStatusUpdate>),
}

impl Stream {
    async fn open(client: &management::Client) -> Result<Self, StreamError> {
        match client {
            management::Client::Local(client) => client
                .open_usbip_status_stream()
                .await
                .map(Self::Local)
                .map_err(|error| match error {
                    ClientError::Status(status) => status.into(),
                    _ => StreamError::Unavailable,
                }),
            management::Client::Remote(client) => client
                .open("SubscribeUSBIPServerStatus", daemon::Empty {})
                .await
                .map(Self::Remote)
                .map_err(Into::into),
        }
    }

    async fn next(&mut self) -> Result<Option<daemon::UsbipServerStatusUpdate>, StreamError> {
        match self {
            Self::Local(stream) => stream.message().await.map_err(Into::into),
            Self::Remote(stream) => stream.next().await.map_err(Into::into),
        }
    }
}

async fn receive(
    client: &management::Client,
    latest: &Mutex<Option<Arc<daemon::UsbipServerStatusUpdate>>>,
) -> Result<(), StreamError> {
    let mut stream = Stream::open(client).await?;
    let Some(first) = tokio::time::timeout(SNAPSHOT_TIMEOUT, stream.next())
        .await
        .map_err(|_| StreamError::Unavailable)??
    else {
        return Ok(());
    };
    let publish =
        |frame| *latest.lock().unwrap_or_else(|error| error.into_inner()) = Some(Arc::new(frame));
    publish(first);
    while let Some(frame) = stream.next().await? {
        publish(frame);
    }
    Ok(())
}

fn device_model(device: &daemon::UsbSharedDevice, lang: Lang) -> DashboardUsbDevice {
    let title = |key| words(lang, "dashboardEndpoints", key);
    let identity = device
        .descriptor
        .as_ref()
        .map(|descriptor| format!("{:04x}:{:04x}", descriptor.vendor_id, descriptor.product_id));
    let product = device
        .descriptor
        .as_ref()
        .map(|descriptor| descriptor.product.trim())
        .filter(|product| !product.is_empty());
    let label = product
        .or(identity.as_deref())
        .filter(|label| !label.is_empty())
        .or_else(|| (!device.bus_id.is_empty()).then_some(device.bus_id.as_str()))
        .unwrap_or_else(|| title("usbDevice"));
    let backend = match daemon::UsbBackend::try_from(device.backend) {
        Ok(daemon::UsbBackend::LinuxSysfs) => "linux-sysfs",
        Ok(daemon::UsbBackend::Dynamic) => "dynamic",
        Ok(daemon::UsbBackend::DarwinIokit) => "darwin-iokit",
        Ok(daemon::UsbBackend::WindowsVboxusb) => "windows-vboxusb",
        _ => "",
    };
    let detail = [
        identity.as_deref().unwrap_or_default(),
        device.bus_id.as_str(),
        backend,
    ]
    .into_iter()
    .filter(|value| !value.is_empty() && *value != label)
    .collect::<Vec<_>>()
    .join(" · ");
    let state = match daemon::UsbDeviceState::try_from(device.state) {
        Ok(daemon::UsbDeviceState::Idle) => title("usbIdle"),
        Ok(daemon::UsbDeviceState::Attached) => title("usbAttached"),
        Ok(daemon::UsbDeviceState::Unavailable) => title("usbUnavailable"),
        Err(_) => "",
    };
    DashboardUsbDevice {
        label: label.into(),
        detail: detail.into(),
        state: state.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_shows_product_and_observed_bus_but_does_not_display_serials() {
        let device = daemon::UsbSharedDevice {
            bus_id: "1-2".into(),
            stable_id: "private-id".into(),
            descriptor: Some(daemon::UsbDeviceDescriptor {
                vendor_id: 0x1234,
                product_id: 0x5678,
                product: "Sample sensor".into(),
                serial: "private-serial".into(),
                ..Default::default()
            }),
            backend: daemon::UsbBackend::LinuxSysfs as i32,
            state: daemon::UsbDeviceState::Attached as i32,
        };
        let model = device_model(&device, Lang::EnUS);
        assert_eq!(model.label, "Sample sensor");
        assert_eq!(model.detail, "1234:5678 · 1-2 · linux-sysfs");
        assert_eq!(model.state, "Attached");
        let unknown = daemon::UsbSharedDevice {
            state: -1,
            ..device
        };
        assert!(device_model(&unknown, Lang::EnUS).state.is_empty());
    }
}
