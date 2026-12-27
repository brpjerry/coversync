//! What the agent learns from the desktop, over the system bus: whether the
//! network is metered (NetworkManager), whether the computer runs on its
//! battery (UPower) and when it wakes from sleep (logind).
//!
//! A computer without one of these services is taken to be on an unmetered
//! network and on mains power: a server or a desktop with systemd-networkd
//! has nothing to tell, and nothing to save.

use futures_util::StreamExt;
use serde::de::DeserializeOwned;
use tokio::sync::{mpsc, watch};
use zbus::{Connection, Proxy};

/// What auto sync may depend on (Sync setup's "unmetered networks only"
/// and "while charging").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Conditions {
    pub metered: bool,
    pub on_battery: bool,
}

impl Conditions {
    /// An unmetered network and mains power: nothing in the way.
    pub const FINE: Self = Self {
        metered: false,
        on_battery: false,
    };
}

/// How long the bus, and then each service, gets to say how things are
/// before the agent goes on as if it weren't there.
const ANSWER_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// The desktop, as the agent hears it.
pub struct System {
    pub conditions: watch::Receiver<Conditions>,
    /// The computer woke from sleep: the server's event stream may have
    /// missed something.
    pub wakes: mpsc::UnboundedReceiver<()>,
}

/// The other ends of a [`System`], for whoever tells it things.
pub struct Feed {
    pub conditions: watch::Sender<Conditions>,
    pub wakes: mpsc::UnboundedSender<()>,
}

impl System {
    /// A system told by hand: by tests, and by [`System::desktop`]'s
    /// listeners. It starts out as `conditions`.
    pub fn manual(conditions: Conditions) -> (System, Feed) {
        let (conditions_tx, conditions) = watch::channel(conditions);
        let (wakes_tx, wakes) = mpsc::unbounded_channel();
        (
            System { conditions, wakes },
            Feed {
                conditions: conditions_tx,
                wakes: wakes_tx,
            },
        )
    }

    /// The desktop's services, listened to from here on. Waits for each
    /// one's first answer, or for its time to be up, so that no sync starts
    /// before NetworkManager could say that the network is metered.
    pub async fn desktop() -> System {
        let (system, Feed { conditions, wakes }) = System::manual(Conditions::FINE);
        let bus = match within(Connection::system()).await {
            Ok(bus) => bus,
            Err(e) => {
                tracing::info!(
                    "system D-Bus unavailable ({e}); assuming unmetered network and AC power"
                );
                return system;
            }
        };
        let network = follow(
            &bus,
            "org.freedesktop.NetworkManager",
            "/org/freedesktop/NetworkManager",
            "Metered",
            &conditions,
            |c, metered| c.metered = is_metered(metered),
        );
        let power = follow(
            &bus,
            "org.freedesktop.UPower",
            "/org/freedesktop/UPower",
            "OnBattery",
            &conditions,
            |c, on_battery| c.on_battery = on_battery,
        );
        let (network, power) = tokio::join!(network, power);
        if let Err(e) = network {
            tracing::info!("NetworkManager unavailable ({e}); treating networks as unmetered");
        }
        if let Err(e) = power {
            tracing::info!("UPower unavailable ({e}); assuming AC power");
        }
        tokio::spawn(async move {
            if let Err(e) = sleep(&bus, &wakes).await {
                tracing::info!("not listening to logind: {e}");
            }
        });
        system
    }
}

/// NetworkManager's `Metered`: 0 unknown, 1 yes, 2 no, 3 guessed yes, 4
/// guessed no.
fn is_metered(value: u32) -> bool {
    matches!(value, 1 | 3)
}

/// Has `set` put a service's `property` in `conditions`: what it is now
/// before this returns, and each change from then on. zbus goes on listening
/// when the service restarts, or starts only later, so an error says just
/// that there was no first answer.
async fn follow<T>(
    bus: &Connection,
    service: &'static str,
    path: &'static str,
    property: &'static str,
    conditions: &watch::Sender<Conditions>,
    set: fn(&mut Conditions, T),
) -> zbus::Result<()>
where
    T: DeserializeOwned + zbus::Type + Send + Sync + Unpin + 'static,
{
    let proxy = within(Proxy::new(bus, service, path, service)).await?;
    let mut changes = proxy.receive_property_changed::<T>(property).await;
    let first = within(proxy.get_property(property)).await;
    let conditions = conditions.clone();
    let first = first.map(|value| conditions.send_modify(|c| set(c, value)));
    tokio::spawn(async move {
        while let Some(change) = changes.next().await {
            if let Ok(value) = change.get().await {
                conditions.send_modify(|c| set(c, value));
            }
        }
    });
    first
}

/// A request over the bus, given up on after [`ANSWER_WAIT`].
async fn within<T>(asked: impl Future<Output = zbus::Result<T>>) -> zbus::Result<T> {
    tokio::time::timeout(ANSWER_WAIT, asked)
        .await
        .unwrap_or_else(|_| Err(zbus::Error::Failure("timed out".into())))
}

async fn sleep(bus: &Connection, wakes: &mpsc::UnboundedSender<()>) -> zbus::Result<()> {
    let logind = Proxy::new(
        bus,
        "org.freedesktop.login1",
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
    )
    .await?;
    let mut sleeps = logind.receive_signal("PrepareForSleep").await?;
    while let Some(signal) = sleeps.next().await {
        // True before sleeping, false on waking.
        if signal.body().deserialize::<bool>() == Ok(false) {
            let _ = wakes.send(());
        }
    }
    Ok(())
}
