use std::{io, time::Duration};

use futures_lite::future::block_on;
use zbus::{Connection, Proxy};

use super::ActivitySource;

const MUTTER_BUS_NAME: &str = "org.gnome.Mutter.IdleMonitor";
const MUTTER_OBJECT_PATH: &str = "/org/gnome/Mutter/IdleMonitor/Core";
const MUTTER_INTERFACE: &str = "org.gnome.Mutter.IdleMonitor";
const DBUS_METHOD_TIMEOUT: Duration = Duration::from_secs(2);

pub(crate) struct MutterActivitySource {
    connection: Connection,
}

impl MutterActivitySource {
    pub(crate) fn connect() -> io::Result<Self> {
        let connection = block_on(
            zbus::connection::Builder::session()
                .method_timeout(DBUS_METHOD_TIMEOUT)
                .build(),
        )
        .map_err(dbus_error)?;
        let mut source = Self { connection };
        source.idle_duration()?;
        Ok(source)
    }
}

impl ActivitySource for MutterActivitySource {
    fn idle_duration(&mut self) -> io::Result<Duration> {
        let idle_millis = block_on(async {
            let proxy = Proxy::new(
                &self.connection,
                MUTTER_BUS_NAME,
                MUTTER_OBJECT_PATH,
                MUTTER_INTERFACE,
            )
            .await?;
            proxy.call::<_, _, u64>("GetIdletime", &()).await
        })
        .map_err(dbus_error)?;
        Ok(Duration::from_millis(idle_millis))
    }
}

fn dbus_error(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(
        io::ErrorKind::NotConnected,
        format!("could not query Mutter idle time over the session bus: {error}"),
    )
}
