use std::{
    io,
    time::{Duration, Instant},
};

use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_registry, wl_seat},
};
use wayland_protocols::ext::idle_notify::v1::client::{
    ext_idle_notification_v1::{self, ExtIdleNotificationV1},
    ext_idle_notifier_v1::ExtIdleNotifierV1,
};

use super::ActivitySource;

pub(crate) struct WaylandActivitySource {
    _notifier: ExtIdleNotifierV1,
    _seat: wl_seat::WlSeat,
    _notification: ExtIdleNotificationV1,
    queue: EventQueue<WaylandState>,
    state: WaylandState,
}

#[derive(Default)]
struct WaylandState {
    idle_since: Option<Instant>,
}

impl WaylandState {
    fn mark_idle(&mut self, now: Instant) {
        self.idle_since = Some(now);
    }

    fn mark_active(&mut self) {
        self.idle_since = None;
    }

    fn idle_duration_at(&self, now: Instant) -> Duration {
        self.idle_since.map_or(Duration::ZERO, |idle_since| {
            now.saturating_duration_since(idle_since)
        })
    }
}

impl WaylandActivitySource {
    pub(crate) fn connect() -> io::Result<Self> {
        let connection = Connection::connect_to_env().map_err(wayland_error)?;
        let (globals, mut queue) =
            registry_queue_init::<WaylandState>(&connection).map_err(wayland_error)?;
        let queue_handle = queue.handle();
        let notifier = globals
            .bind::<ExtIdleNotifierV1, _, _>(&queue_handle, 1..=2, ())
            .map_err(|error| {
                io::Error::new(
                    io::ErrorKind::Unsupported,
                    format!("compositor does not offer ext-idle-notify-v1: {error}"),
                )
            })?;
        let seat = globals
            .bind::<wl_seat::WlSeat, _, _>(&queue_handle, 1..=9, ())
            .map_err(wayland_error)?;
        let notification = if notifier.version() >= 2 {
            notifier.get_input_idle_notification(0, &seat, &queue_handle, ())
        } else {
            // Version 1 still reports idle transitions, but may honor active idle inhibitors.
            notifier.get_idle_notification(0, &seat, &queue_handle, ())
        };
        let mut state = WaylandState::default();
        queue.roundtrip(&mut state).map_err(wayland_error)?;

        Ok(Self {
            _notifier: notifier,
            _seat: seat,
            _notification: notification,
            queue,
            state,
        })
    }
}

impl ActivitySource for WaylandActivitySource {
    fn idle_duration(&mut self) -> io::Result<Duration> {
        // Let the compositor deliver pending idled/resumed events for this sample.
        self.queue
            .roundtrip(&mut self.state)
            .map_err(wayland_error)?;
        Ok(self.state.idle_duration_at(Instant::now()))
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for WaylandState {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtIdleNotificationV1, ()> for WaylandState {
    fn event(
        state: &mut Self,
        _: &ExtIdleNotificationV1,
        event: ext_idle_notification_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_idle_notification_v1::Event::Idled => state.mark_idle(Instant::now()),
            ext_idle_notification_v1::Event::Resumed => state.mark_active(),
            _ => {}
        }
    }
}

wayland_client::delegate_noop!(WaylandState: ignore wl_seat::WlSeat);
wayland_client::delegate_noop!(WaylandState: ignore ExtIdleNotifierV1);

fn wayland_error(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(
        io::ErrorKind::NotConnected,
        format!("could not use the Wayland idle-notify protocol: {error}"),
    )
}

#[cfg(test)]
mod tests {
    use super::WaylandState;
    use std::time::{Duration, Instant};

    #[test]
    fn elapsed_idle_duration_tracks_idle_and_resume_events() {
        let mut state = WaylandState::default();
        let started = Instant::now();
        state.mark_idle(started);
        assert_eq!(
            state.idle_duration_at(started + Duration::from_secs(5)),
            Duration::from_secs(5)
        );
        state.mark_active();
        assert_eq!(
            state.idle_duration_at(started + Duration::from_secs(10)),
            Duration::ZERO
        );
    }
}
