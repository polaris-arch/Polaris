use std::collections::HashMap;
use tokio::{runtime::Handle, sync::Mutex};
use zbus::{Connection, Variant};

const INTERFACE: &str = "org.freedesktop.Notifications";
const OBJECT_PATH: &str = "/org/freedesktop/Notifications";

// Some daemons withdraw notifications when the sending bus connection drops.
// Keep one sender for both notification paths, independent of any window.
static SENDER: Mutex<Option<Connection>> = Mutex::const_new(None);

/// Called by the existing blocking delivery tasks.
pub(crate) fn send_linux_notification(title: &str, body: &str) -> Result<(), String> {
    Handle::current()
        .block_on(send_linux_notification_async(title, body))
        .map_err(|error| error.to_string())
}

async fn connection() -> zbus::Result<Connection> {
    let mut sender = SENDER.lock().await;
    if let Some(bus) = sender.as_ref().filter(|bus| !bus.is_closed()) {
        return Ok(bus.clone());
    }
    let bus = Connection::session().await?;
    *sender = Some(bus.clone());
    Ok(bus)
}

pub(crate) async fn send_linux_notification_async(title: &str, body: &str) -> zbus::Result<()> {
    let bus = connection().await?;
    let response = bus
        .call_method(
            Some(INTERFACE),
            OBJECT_PATH,
            Some(INTERFACE),
            "Notify",
            &notification(title, body),
        )
        .await?;
    let _id: u32 = response.body().deserialize()?;
    Ok(())
}

type Notification<'a> = (
    &'static str,
    u32,
    &'static str,
    &'a str,
    &'a str,
    &'static [&'static str],
    HashMap<&'static str, Variant<'static>>,
    i32,
);

fn notification<'a>(title: &'a str, body: &'a str) -> Notification<'a> {
    ("Polaris", 0, "", title, body, &[], HashMap::new(), -1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_a_plain_notification_without_actions() {
        let message = zbus::Message::method_call(OBJECT_PATH, "Notify")
            .interface(INTERFACE)
            .build(&notification("Connection", "Proxy stopped."))
            .unwrap();
        let payload = message.body();
        type Received<'a> = (
            &'a str,
            u32,
            &'a str,
            &'a str,
            &'a str,
            Vec<&'a str>,
            HashMap<&'a str, Variant<'a>>,
            i32,
        );
        let (app, replaces, icon, title, body, actions, hints, expiration): Received<'_> =
            payload.deserialize().unwrap();
        assert_eq!((app, replaces, icon), ("Polaris", 0, ""));
        assert_eq!((title, body), ("Connection", "Proxy stopped."));
        assert!(actions.is_empty() && hints.is_empty());
        assert_eq!(expiration, -1);
    }
}
