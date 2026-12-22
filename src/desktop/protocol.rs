//! Private parent/terminal-child IPC over an inherited socketpair.
//!
//! Only worker threads touch the socket or JSON. Public send/receive operations
//! never wait for socket I/O or queue capacity. Reliable messages retain FIFO
//! order; replaceable StateChanged messages travel through a single latest-value
//! slot, serviced after reliable messages. Overload fails the whole connection,
//! rather than silently losing a command or acknowledgement.
//!
//! Each endpoint pairs a monotonic epoch with wall time once, in the handshake.
//! Instants are signed nanosecond offsets from that fixed epoch, never raw OS
//! clock readings. The receiver maps the peer epoch into its own monotonic clock
//! once. Transit time therefore counts towards ages, repeated samples retain
//! exact identity, and subsequent wall-clock adjustments cannot move timers.
//! Initial clock pairing assumes no wall-clock jump during the handshake.

use std::{
    collections::VecDeque,
    io::{self, Read, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TryRecvError, TrySendError},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use chrono::NaiveDate;
use deskeye_engine::{MotionSource, TrackRejections};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{
    config::AppConfig,
    detection::{MotionEvidence, MotionReason},
    domain::{
        DeskPosition, MotionDirection, MotionObservation, MotionStatus, TransitionProgress,
        TransitionReason,
    },
    history::{DailySummary, StandingGoalAchievement},
    monitor::{
        ActivityStatus, CameraDiscovery, CaptureDiagnostics, HistoryLoadError, HistorySnapshot,
        MonitorState, ObservationSample, RuntimeEvent, SubsystemWarnings, WarningCategory,
        commands::RuntimeCommand,
    },
    osal::camera::CameraDevice,
    ui::Page,
};

pub(crate) const CONTROL_FD: i32 = 3;
pub(crate) const PROTOCOL_VERSION: u32 = 2;

const MAGIC: &[u8; 8] = b"DSKEYIPC";
const QUEUE_CAPACITY: usize = 64;
const MAX_FRAME_SIZE: usize = 2 * 1024 * 1024;
const IO_POLL: Duration = Duration::from_millis(100);
const QUEUE_POLL: Duration = Duration::from_millis(10);
const FRAME_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Debug)]
pub(crate) enum ToUi {
    Initialize {
        config: AppConfig,
        state: Box<MonitorState>,
        cameras: CameraDiscovery,
    },
    Configuration(AppConfig),
    Event(RuntimeEvent),
    OpenPage(Page),
    RequestQuit,
    Warning(Option<String>),
}

#[derive(Clone, Debug)]
pub(crate) enum FromUi {
    Ready,
    Command(RuntimeCommand),
    Hide,
    Quit,
    QuitPending,
    CancelQuit,
}

#[derive(Clone, Copy)]
enum ConnectionRole {
    Host,
    Ui,
}

impl ConnectionRole {
    fn peer(self) -> Self {
        match self {
            Self::Host => Self::Ui,
            Self::Ui => Self::Host,
        }
    }

    fn wire_value(self) -> u8 {
        match self {
            Self::Host => 1,
            Self::Ui => 0,
        }
    }
}

pub(crate) struct HostConnection(Connection<ToUi, FromUi>);
pub(crate) struct UiConnection(Connection<FromUi, ToUi>);

macro_rules! connection_api {
    ($name:ident, $out:ty, $input:ty, $role:expr) => {
        impl $name {
            pub(crate) fn new(stream: UnixStream) -> io::Result<Self> {
                Connection::new(stream, $role).map(Self)
            }
            pub(crate) fn send(&self, message: $out) -> io::Result<()> {
                self.0.send(message)
            }
            pub(crate) fn try_recv(&self) -> Result<$input, TryRecvError> {
                self.0.try_recv()
            }
            /// Cancel I/O and wake both workers, without joining on the UI thread.
            pub(crate) fn shutdown(&self) {
                self.0.shared.close();
            }
        }
    };
}
connection_api!(HostConnection, ToUi, FromUi, ConnectionRole::Host);
connection_api!(UiConnection, FromUi, ToUi, ConnectionRole::Ui);

struct Shared {
    socket: UnixStream,
    closed: AtomicBool,
    verified: AtomicBool,
}

impl Shared {
    fn close(&self) {
        if !self.closed.swap(true, Ordering::AcqRel) {
            // shutdown wakes read/write even when the other endpoint is stalled.
            let _ = self.socket.shutdown(Shutdown::Both);
        }
    }
    fn check(&self) -> io::Result<()> {
        if self.closed.load(Ordering::Acquire) {
            Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "private UI connection closed",
            ))
        } else {
            Ok(())
        }
    }
}

/// A single-value mailbox. Its short critical sections only transfer ownership;
/// allocation, destruction, serialization, and socket I/O happen outside the lock.
/// This is the same synchronization model used by the monitor's event channel.
struct Latest<T> {
    slot: Mutex<Option<Box<T>>>,
}
impl<T> Default for Latest<T> {
    fn default() -> Self {
        Self {
            slot: Mutex::new(None),
        }
    }
}
impl<T> Latest<T> {
    fn replace(&self, message: T) {
        let message = Box::new(message);
        let previous = self
            .slot
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .replace(message);
        drop(previous);
    }
    fn take(&self) -> Option<T> {
        let message = self
            .slot
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        message.map(|message| *message)
    }
}

struct Connection<O, I> {
    outgoing: SyncSender<O>,
    incoming: Receiver<I>,
    outgoing_state: Arc<Latest<O>>,
    incoming_state: Arc<Latest<I>>,
    shared: Arc<Shared>,
}

impl<O: Message, I: Message> Connection<O, I> {
    fn new(stream: UnixStream, role: ConnectionRole) -> io::Result<Self> {
        // Only connected, unnamed socketpair endpoints are accepted. No public
        // address, filesystem socket, listener, or network transport exists here.
        if !stream.local_addr()?.is_unnamed() || !stream.peer_addr()?.is_unnamed() {
            return Err(invalid("expected a private unnamed socketpair"));
        }
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(IO_POLL))?;
        stream.set_write_timeout(Some(IO_POLL))?;
        let mut reader = stream.try_clone()?;
        let mut writer = stream.try_clone()?;
        let clock = Clock::new()?;
        let shared = Arc::new(Shared {
            socket: stream,
            closed: AtomicBool::new(false),
            verified: AtomicBool::new(false),
        });
        let (outgoing, outgoing_rx) = mpsc::sync_channel::<O>(QUEUE_CAPACITY);
        let (incoming_tx, incoming) = mpsc::sync_channel::<I>(QUEUE_CAPACITY);
        let outgoing_state = Arc::new(Latest::<O>::default());
        let incoming_state = Arc::new(Latest::<I>::default());
        let send_shared = Arc::clone(&shared);
        let send_state = Arc::clone(&outgoing_state);
        // Handles are deliberately detached: close() wakes all socket waits;
        // channel waits are bounded by QUEUE_POLL. No worker owns a Connection,
        // and each worker drops all its socket references when it terminates.
        thread::Builder::new()
            .name("deskeye-ipc-write".into())
            .spawn(move || {
                let _ = write_loop(
                    &mut writer,
                    role,
                    clock,
                    outgoing_rx,
                    send_state,
                    &send_shared,
                );
                send_shared.close();
            })?;
        let receive_shared = Arc::clone(&shared);
        let receive_state = Arc::clone(&incoming_state);
        if let Err(error) = thread::Builder::new()
            .name("deskeye-ipc-read".into())
            .spawn(move || {
                let _ = read_loop(
                    &mut reader,
                    role,
                    clock,
                    incoming_tx,
                    receive_state,
                    &receive_shared,
                );
                receive_shared.close();
            })
        {
            shared.close();
            return Err(error);
        }
        Ok(Self {
            outgoing,
            incoming,
            outgoing_state,
            incoming_state,
            shared,
        })
    }

    fn send(&self, message: O) -> io::Result<()> {
        self.shared.check()?;
        if message.is_snapshot() {
            self.outgoing_state.replace(message);
            return Ok(());
        }
        match self.outgoing.try_send(message) {
            Ok(()) => Ok(()),
            Err(error) => {
                self.shared.close();
                Err(io::Error::new(
                    match error {
                        TrySendError::Full(_) => io::ErrorKind::WouldBlock,
                        TrySendError::Disconnected(_) => io::ErrorKind::BrokenPipe,
                    },
                    "private UI control queue unavailable",
                ))
            }
        }
    }

    fn try_recv(&self) -> Result<I, TryRecvError> {
        // Drain already received reliable events on EOF, before reporting it.
        match self.incoming.try_recv() {
            Ok(message) => return Ok(message),
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                return self.incoming_state.take().ok_or(TryRecvError::Disconnected);
            }
        }
        if let Some(state) = self.incoming_state.take() {
            return Ok(state);
        }
        if self.shared.closed.load(Ordering::Acquire) {
            Err(TryRecvError::Disconnected)
        } else {
            Err(TryRecvError::Empty)
        }
    }
}

impl<O, I> Drop for Connection<O, I> {
    fn drop(&mut self) {
        self.shared.close();
    }
}

trait Message: Sized + Send + Sync + 'static {
    fn is_snapshot(&self) -> bool {
        false
    }
    fn encode(&self, epoch: Instant) -> io::Result<Vec<u8>>;
    fn decode(bytes: &[u8], epoch: Instant) -> io::Result<Self>;
}

fn write_loop<O: Message>(
    stream: &mut UnixStream,
    role: ConnectionRole,
    clock: Clock,
    queue: Receiver<O>,
    latest: Arc<Latest<O>>,
    shared: &Shared,
) -> io::Result<()> {
    let mut hello = Vec::from(*MAGIC);
    hello.extend(PROTOCOL_VERSION.to_be_bytes());
    hello.push(role.wire_value());
    hello.extend(clock.wall_nanos.to_be_bytes());
    write_all(stream, &hello, shared)?;
    let deadline = Instant::now() + FRAME_TIMEOUT;
    while !shared.verified.load(Ordering::Acquire) {
        shared.check()?;
        if Instant::now() >= deadline {
            return Err(invalid("UI handshake timed out"));
        }
        thread::sleep(QUEUE_POLL);
    }
    loop {
        shared.check()?;
        let message = match queue.recv_timeout(QUEUE_POLL) {
            Ok(message) => Some(message),
            Err(RecvTimeoutError::Timeout) => latest.take(),
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        };
        if let Some(message) = message {
            let bytes = message.encode(clock.monotonic)?;
            // A single deadline covers the complete frame, not each write.
            let mut frame = Vec::with_capacity(4 + bytes.len());
            frame.extend((bytes.len() as u32).to_be_bytes());
            frame.extend(bytes);
            write_all(stream, &frame, shared)?;
        }
    }
}

fn read_loop<I: Message>(
    stream: &mut UnixStream,
    role: ConnectionRole,
    clock: Clock,
    queue: SyncSender<I>,
    latest: Arc<Latest<I>>,
    shared: &Shared,
) -> io::Result<()> {
    let mut hello = [0_u8; 29];
    read_exact(
        stream,
        &mut hello,
        shared,
        Some(Instant::now() + FRAME_TIMEOUT),
    )?;
    if &hello[..8] != MAGIC
        || u32::from_be_bytes(hello[8..12].try_into().unwrap()) != PROTOCOL_VERSION
        || hello[12] != role.peer().wire_value()
    {
        return Err(invalid("incompatible private UI protocol"));
    }
    let peer_wall = i128::from_be_bytes(hello[13..].try_into().unwrap());
    let epoch = shift(
        clock.monotonic,
        peer_wall
            .checked_sub(clock.wall_nanos)
            .ok_or_else(|| invalid("invalid peer epoch"))?,
    )?;
    shared.verified.store(true, Ordering::Release);
    loop {
        let mut header = [0_u8; 4];
        // An idle connection is healthy indefinitely. Once a frame starts, the
        // deadline covers header and body, including a peer trickling bytes.
        read_exact(stream, &mut header[..1], shared, None)?;
        let deadline = Instant::now() + FRAME_TIMEOUT;
        read_exact(stream, &mut header[1..], shared, Some(deadline))?;
        let length = u32::from_be_bytes(header) as usize;
        if length == 0 || length > MAX_FRAME_SIZE {
            return Err(invalid("invalid UI frame length"));
        }
        let mut bytes = vec![0; length];
        read_exact(stream, &mut bytes, shared, Some(deadline))?;
        let message = I::decode(&bytes, epoch)?;
        if message.is_snapshot() {
            latest.replace(message);
        } else if queue.try_send(message).is_err() {
            return Err(invalid("UI receive queue overloaded"));
        }
    }
}

fn retryable(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
    )
}
fn read_exact(
    stream: &mut UnixStream,
    mut bytes: &mut [u8],
    shared: &Shared,
    deadline: Option<Instant>,
) -> io::Result<()> {
    while !bytes.is_empty() {
        shared.check()?;
        if deadline.is_some_and(|at| Instant::now() >= at) {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "partial UI frame timed out",
            ));
        }
        match stream.read(bytes) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "UI peer disconnected",
                ));
            }
            Ok(n) => bytes = &mut bytes[n..],
            Err(error) if retryable(&error) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}
fn write_all(stream: &mut UnixStream, mut bytes: &[u8], shared: &Shared) -> io::Result<()> {
    let deadline = Instant::now() + FRAME_TIMEOUT;
    while !bytes.is_empty() {
        shared.check()?;
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "UI write timed out",
            ));
        }
        match stream.write(bytes) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "UI peer disconnected",
                ));
            }
            Ok(n) => bytes = &bytes[n..],
            Err(error) if retryable(&error) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[derive(Clone, Copy)]
struct Clock {
    monotonic: Instant,
    wall_nanos: i128,
}
impl Clock {
    fn new() -> io::Result<Self> {
        let monotonic = Instant::now();
        let wall_nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| invalid("clock predates Unix epoch"))?
            .as_nanos() as i128;
        Ok(Self {
            monotonic,
            wall_nanos,
        })
    }
}
fn offset(epoch: Instant, at: Instant) -> i128 {
    if at >= epoch {
        at.duration_since(epoch).as_nanos() as i128
    } else {
        -(epoch.duration_since(at).as_nanos() as i128)
    }
}
fn shift(epoch: Instant, nanos: i128) -> io::Result<Instant> {
    let magnitude = nanos.unsigned_abs();
    let seconds =
        u64::try_from(magnitude / 1_000_000_000).map_err(|_| invalid("timestamp out of range"))?;
    let duration = Duration::new(seconds, (magnitude % 1_000_000_000) as u32);
    (if nanos >= 0 {
        epoch.checked_add(duration)
    } else {
        epoch.checked_sub(duration)
    })
    .ok_or_else(|| invalid("timestamp out of range"))
}

// Remote derives are intentionally confined here: domain/engine types do not
// acquire a serialization contract merely because the desktop has private IPC.
trait Remote: Sized {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error>;
    fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error>;
}
struct RemoteRef<'a, T>(&'a T);
struct RemoteValue<T>(T);
impl<T: Remote> Serialize for RemoteRef<'_, T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        Remote::serialize(self.0, serializer)
    }
}
impl<'de, T: Remote> Deserialize<'de> for RemoteValue<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Remote::deserialize(deserializer).map(Self)
    }
}
mod remote {
    use super::*;
    pub(super) fn serialize<T: Remote, S: Serializer>(
        value: &T,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        Remote::serialize(value, serializer)
    }
    pub(super) fn deserialize<'de, T: Remote, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<T, D::Error> {
        Remote::deserialize(deserializer)
    }
}
macro_rules! remote_impl {
    ($ty:ty, $def:ident) => {
        impl Remote for $ty {
            fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                $def::serialize(self, s)
            }
            fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                $def::deserialize(d)
            }
        }
    };
}
impl<T: Remote> Remote for Option<T> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.as_ref().map(RemoteRef).serialize(s)
    }
    fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Option::<RemoteValue<T>>::deserialize(d).map(|v| v.map(|v| v.0))
    }
}
impl<T: Remote> Remote for Vec<T> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(self.iter().map(RemoteRef))
    }
    fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Vec::<RemoteValue<T>>::deserialize(d).map(|v| v.into_iter().map(|v| v.0).collect())
    }
}
impl<T: Remote, E: Remote> Remote for Result<T, E> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.as_ref().map(RemoteRef).map_err(RemoteRef).serialize(s)
    }
    fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Result::<RemoteValue<T>, RemoteValue<E>>::deserialize(d)
            .map(|v| v.map(|v| v.0).map_err(|v| v.0))
    }
}
impl Remote for NaiveDate {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.to_string().serialize(s)
    }
    fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "MotionDirection")]
enum DirectionDef {
    Up,
    Down,
}
remote_impl!(MotionDirection, DirectionDef);
#[derive(Serialize, Deserialize)]
#[serde(remote = "MotionObservation")]
enum ObservationDef {
    Direction(#[serde(with = "remote")] MotionDirection),
    Stable,
    Insufficient,
}
remote_impl!(MotionObservation, ObservationDef);
#[derive(Serialize, Deserialize)]
#[serde(remote = "MotionStatus")]
enum StatusDef {
    Observing,
    Moving(#[serde(with = "remote")] MotionDirection),
    WaitingForStability(#[serde(with = "remote")] MotionDirection),
    InsufficientEvidence,
}
remote_impl!(MotionStatus, StatusDef);
#[derive(Serialize, Deserialize)]
#[serde(remote = "TransitionReason")]
enum TransitionReasonDef {
    DirectionStarted,
    DirectionReversed,
    StabilityStarted,
    UncertainEvidence,
    UncertainGapReset,
    MotionTooShort,
    Confirmed,
    PositionUnchanged,
}
remote_impl!(TransitionReason, TransitionReasonDef);
#[derive(Serialize, Deserialize)]
#[serde(remote = "TransitionProgress", deny_unknown_fields)]
struct ProgressDef {
    #[serde(with = "remote")]
    candidate_direction: Option<MotionDirection>,
    motion_elapsed: Duration,
    stability_elapsed: Duration,
    uncertain_elapsed: Duration,
    #[serde(with = "remote")]
    last_reason: Option<TransitionReason>,
}
remote_impl!(TransitionProgress, ProgressDef);
#[derive(Serialize, Deserialize)]
#[serde(remote = "MotionReason")]
enum MotionReasonDef {
    EngineMoving,
    SupportedDirectionalShift,
    EngineStationary,
    TooFewTracks,
    TooFewRegions,
    AmbiguousFlow,
    PhaseCorrelation,
}
remote_impl!(MotionReason, MotionReasonDef);
#[derive(Serialize, Deserialize)]
#[serde(remote = "MotionSource")]
enum SourceDef {
    SparseFlow,
    PhaseCorrelation,
    Combined,
    Unavailable,
}
remote_impl!(MotionSource, SourceDef);
#[derive(Serialize, Deserialize)]
#[serde(remote = "TrackRejections", deny_unknown_fields)]
struct RejectionsDef {
    forward_backward: usize,
    track_error: usize,
    round_trip: usize,
    horizontal_displacement: usize,
    vertical_displacement: usize,
}
remote_impl!(TrackRejections, RejectionsDef);

// Bit patterns preserve all IEEE diagnostic values, including signed zero and
// unavailable/nonfinite measurements, which JSON numbers cannot represent.
mod float {
    use super::*;
    pub(super) fn serialize<S: Serializer>(v: &f64, s: S) -> Result<S::Ok, S::Error> {
        v.to_bits().serialize(s)
    }
    pub(super) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
        u64::deserialize(d).map(f64::from_bits)
    }
}
mod optional_float {
    use super::*;
    pub(super) fn serialize<S: Serializer>(v: &Option<f64>, s: S) -> Result<S::Ok, S::Error> {
        v.map(f64::to_bits).serialize(s)
    }
    pub(super) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
        Option::<u64>::deserialize(d).map(|v| v.map(f64::from_bits))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "MotionEvidence", deny_unknown_fields)]
struct EvidenceDef {
    #[serde(with = "remote")]
    observation: MotionObservation,
    #[serde(with = "remote")]
    reason: MotionReason,
    raw_moving: Option<bool>,
    #[serde(with = "remote")]
    source: MotionSource,
    sparse_moving: Option<bool>,
    phase_moving: Option<bool>,
    #[serde(with = "optional_float")]
    vertical_shift: Option<f64>,
    #[serde(with = "optional_float")]
    sparse_vertical_shift: Option<f64>,
    #[serde(with = "optional_float")]
    phase_vertical_shift: Option<f64>,
    #[serde(with = "optional_float")]
    phase_response: Option<f64>,
    phase_frame_span: usize,
    adjacent_duration: Option<Duration>,
    phase_duration: Option<Duration>,
    measurement_duration: Option<Duration>,
    phase_accumulated_duration: Option<Duration>,
    phase_regions: usize,
    phase_consensus_regions: usize,
    #[serde(with = "optional_float")]
    phase_agreement: Option<f64>,
    #[serde(with = "optional_float")]
    sparse_moving_fraction: Option<f64>,
    #[serde(with = "optional_float")]
    sparse_stationary_fraction: Option<f64>,
    #[serde(with = "optional_float")]
    sparse_direction_agreement: Option<f64>,
    valid_tracks: usize,
    supporting_regions: usize,
    #[serde(with = "float")]
    spatial_coverage: f64,
    #[serde(with = "remote")]
    rejected: TrackRejections,
}
remote_impl!(MotionEvidence, EvidenceDef);

#[derive(Serialize, Deserialize)]
#[serde(remote = "ActivityStatus")]
enum ActivityDef {
    Active,
    Inactive,
    Unavailable(String),
}
remote_impl!(ActivityStatus, ActivityDef);
#[derive(Serialize, Deserialize)]
#[serde(remote = "WarningCategory")]
enum WarningCategoryDef {
    Camera,
    CameraMissedMovement,
    Activity,
    History,
    Motion,
}
remote_impl!(WarningCategory, WarningCategoryDef);
#[derive(Serialize, Deserialize)]
#[serde(remote = "SubsystemWarnings", deny_unknown_fields)]
struct WarningsDef {
    camera: Option<String>,
    camera_missed_movement: bool,
    activity: Option<String>,
    history: Option<String>,
    motion: Option<String>,
}
remote_impl!(SubsystemWarnings, WarningsDef);
#[derive(Serialize, Deserialize)]
#[serde(remote = "CameraDevice", deny_unknown_fields)]
struct DeviceDef {
    index: i32,
    name: Option<String>,
}
remote_impl!(CameraDevice, DeviceDef);
#[derive(Serialize, Deserialize)]
#[serde(remote = "CameraDiscovery", deny_unknown_fields)]
struct DiscoveryDef {
    #[serde(with = "remote")]
    devices: Vec<CameraDevice>,
    error: Option<String>,
}
remote_impl!(CameraDiscovery, DiscoveryDef);
#[derive(Serialize, Deserialize)]
#[serde(remote = "DailySummary", deny_unknown_fields)]
struct SummaryDef {
    #[serde(with = "remote")]
    date: NaiveDate,
    sitting_seconds: u64,
    standing_seconds: u64,
    sitting_sessions: u64,
    standing_sessions: u64,
}
remote_impl!(DailySummary, SummaryDef);
#[derive(Serialize, Deserialize)]
#[serde(remote = "StandingGoalAchievement", deny_unknown_fields)]
struct AchievementDef {
    #[serde(with = "remote")]
    date: NaiveDate,
    goal_minutes: u64,
    achieved_at_unix: i64,
}
remote_impl!(StandingGoalAchievement, AchievementDef);
#[derive(Serialize, Deserialize)]
#[serde(remote = "HistorySnapshot", deny_unknown_fields)]
struct HistoryDef {
    #[serde(with = "remote")]
    today: DailySummary,
    #[serde(with = "remote")]
    dates: Vec<NaiveDate>,
    #[serde(with = "remote")]
    summaries: Vec<DailySummary>,
    #[serde(with = "remote")]
    achievements: Vec<StandingGoalAchievement>,
    #[serde(with = "remote")]
    selected: Option<DailySummary>,
}
remote_impl!(HistorySnapshot, HistoryDef);
#[derive(Serialize, Deserialize)]
#[serde(remote = "HistoryLoadError")]
enum HistoryErrorDef {
    Unavailable(String),
    Failed(String),
}
remote_impl!(HistoryLoadError, HistoryErrorDef);
#[derive(Serialize, Deserialize)]
#[serde(remote = "RuntimeCommand", deny_unknown_fields)]
enum CommandDef {
    DiscoverCameras,
    SetInitialPosition(DeskPosition),
    FlipPosition,
    LoadHistory(#[serde(with = "remote")] Option<NaiveDate>),
    ClearHistory,
    ApplyConfig { request_id: u64, config: AppConfig },
    SnoozeReminder { reminder_id: u64 },
    Shutdown,
}
remote_impl!(RuntimeCommand, CommandDef);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StateDto {
    camera_index: Option<i32>,
    camera_connected: bool,
    position: Option<DeskPosition>,
    position_since: Option<i128>,
    paused_position_elapsed: Option<Duration>,
    timer_paused: bool,
    sitting_reminder_active: bool,
    sitting_reminder_id: u64,
    #[serde(with = "remote")]
    activity: ActivityStatus,
    #[serde(with = "remote")]
    motion_status: MotionStatus,
    #[serde(with = "remote")]
    latest_motion: Option<MotionEvidence>,
    capture: CaptureDto,
    #[serde(with = "remote")]
    transition_progress: TransitionProgress,
    recent_observations: VecDeque<ObservationDto>,
    #[serde(with = "remote")]
    warnings: SubsystemWarnings,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CaptureDto {
    configured_fps: u32,
    #[serde(with = "optional_float")]
    measured_fps: Option<f64>,
    last_frame_received_at: Option<i128>,
    frame_dimensions: Option<(i32, i32)>,
    last_read_duration: Option<Duration>,
    last_analysis_duration: Option<Duration>,
    frames_received: u64,
    frames_processed: u64,
    dropped_frame_updates: u64,
    dropped_state_snapshots: u64,
    reconnects: u64,
    tracking_resets: u64,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ObservationDto {
    received_at: i128,
    frame_interval: Option<Duration>,
    #[serde(with = "remote")]
    evidence: MotionEvidence,
    #[serde(with = "remote")]
    status: MotionStatus,
    #[serde(with = "remote")]
    transition: TransitionProgress,
}

impl StateDto {
    fn from_state(s: &MonitorState, epoch: Instant) -> Self {
        let c = &s.capture;
        Self {
            camera_index: s.camera_index,
            camera_connected: s.camera_connected,
            position: s.position,
            position_since: s.position_since.map(|at| offset(epoch, at)),
            paused_position_elapsed: s.paused_position_elapsed,
            timer_paused: s.timer_paused,
            sitting_reminder_active: s.sitting_reminder_active,
            sitting_reminder_id: s.sitting_reminder_id,
            activity: s.activity.clone(),
            motion_status: s.motion_status,
            latest_motion: s.latest_motion,
            capture: CaptureDto {
                configured_fps: c.configured_fps,
                measured_fps: c.measured_fps,
                last_frame_received_at: c.last_frame_received_at.map(|at| offset(epoch, at)),
                frame_dimensions: c.frame_dimensions,
                last_read_duration: c.last_read_duration,
                last_analysis_duration: c.last_analysis_duration,
                frames_received: c.frames_received,
                frames_processed: c.frames_processed,
                dropped_frame_updates: c.dropped_frame_updates,
                dropped_state_snapshots: c.dropped_state_snapshots,
                reconnects: c.reconnects,
                tracking_resets: c.tracking_resets,
            },
            transition_progress: s.transition_progress,
            recent_observations: s
                .recent_observations
                .iter()
                .map(|o| ObservationDto {
                    received_at: offset(epoch, o.received_at),
                    frame_interval: o.frame_interval,
                    evidence: o.evidence,
                    status: o.status,
                    transition: o.transition,
                })
                .collect(),
            warnings: s.warnings.clone(),
        }
    }
    fn into_state(self, epoch: Instant) -> io::Result<MonitorState> {
        if self.recent_observations.len() > crate::monitor::OBSERVATION_HISTORY_LIMIT {
            return Err(invalid("too many diagnostic observations"));
        }
        let c = self.capture;
        Ok(MonitorState {
            camera_index: self.camera_index,
            camera_connected: self.camera_connected,
            position: self.position,
            position_since: self.position_since.map(|at| shift(epoch, at)).transpose()?,
            paused_position_elapsed: self.paused_position_elapsed,
            timer_paused: self.timer_paused,
            sitting_reminder_active: self.sitting_reminder_active,
            sitting_reminder_id: self.sitting_reminder_id,
            activity: self.activity,
            motion_status: self.motion_status,
            latest_motion: self.latest_motion,
            capture: CaptureDiagnostics {
                configured_fps: c.configured_fps,
                measured_fps: c.measured_fps,
                last_frame_received_at: c
                    .last_frame_received_at
                    .map(|at| shift(epoch, at))
                    .transpose()?,
                frame_dimensions: c.frame_dimensions,
                last_read_duration: c.last_read_duration,
                last_analysis_duration: c.last_analysis_duration,
                frames_received: c.frames_received,
                frames_processed: c.frames_processed,
                dropped_frame_updates: c.dropped_frame_updates,
                dropped_state_snapshots: c.dropped_state_snapshots,
                reconnects: c.reconnects,
                tracking_resets: c.tracking_resets,
            },
            transition_progress: self.transition_progress,
            recent_observations: self
                .recent_observations
                .into_iter()
                .map(|o| {
                    Ok(ObservationSample {
                        received_at: shift(epoch, o.received_at)?,
                        frame_interval: o.frame_interval,
                        evidence: o.evidence,
                        status: o.status,
                        transition: o.transition,
                    })
                })
                .collect::<io::Result<_>>()?,
            warnings: self.warnings,
        })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum EventDto {
    CamerasDiscovered(#[serde(with = "remote")] CameraDiscovery),
    StateChanged(Box<StateDto>),
    ConfigurationApplied {
        request_id: u64,
        config: AppConfig,
    },
    ConfigurationRejected {
        request_id: u64,
        config: AppConfig,
        message: String,
    },
    WarningChanged {
        #[serde(with = "remote")]
        category: WarningCategory,
        message: Option<String>,
    },
    ReminderNotificationRequested {
        reminder_id: u64,
        snooze_minutes: u64,
    },
    GoalAchieved(#[serde(with = "remote")] StandingGoalAchievement),
    HistoryLoaded(#[serde(with = "remote")] Result<HistorySnapshot, HistoryLoadError>),
    Stopped,
}
impl EventDto {
    fn from_event(event: &RuntimeEvent, epoch: Instant) -> Self {
        match event {
            RuntimeEvent::CamerasDiscovered(v) => Self::CamerasDiscovered(v.clone()),
            RuntimeEvent::StateChanged(v) => {
                Self::StateChanged(Box::new(StateDto::from_state(v, epoch)))
            }
            RuntimeEvent::ConfigurationApplied { request_id, config } => {
                Self::ConfigurationApplied {
                    request_id: *request_id,
                    config: config.clone(),
                }
            }
            RuntimeEvent::ConfigurationRejected {
                request_id,
                config,
                message,
            } => Self::ConfigurationRejected {
                request_id: *request_id,
                config: config.clone(),
                message: message.clone(),
            },
            RuntimeEvent::WarningChanged { category, message } => Self::WarningChanged {
                category: *category,
                message: message.clone(),
            },
            RuntimeEvent::ReminderNotificationRequested {
                reminder_id,
                snooze_minutes,
            } => Self::ReminderNotificationRequested {
                reminder_id: *reminder_id,
                snooze_minutes: *snooze_minutes,
            },
            RuntimeEvent::GoalAchieved(v) => Self::GoalAchieved(*v),
            RuntimeEvent::HistoryLoaded(v) => Self::HistoryLoaded(v.clone()),
            RuntimeEvent::Stopped => Self::Stopped,
        }
    }
    fn into_event(self, epoch: Instant) -> io::Result<RuntimeEvent> {
        Ok(match self {
            Self::CamerasDiscovered(v) => RuntimeEvent::CamerasDiscovered(v),
            Self::StateChanged(v) => RuntimeEvent::StateChanged(Box::new(v.into_state(epoch)?)),
            Self::ConfigurationApplied { request_id, config } => {
                RuntimeEvent::ConfigurationApplied { request_id, config }
            }
            Self::ConfigurationRejected {
                request_id,
                config,
                message,
            } => RuntimeEvent::ConfigurationRejected {
                request_id,
                config,
                message,
            },
            Self::WarningChanged { category, message } => {
                RuntimeEvent::WarningChanged { category, message }
            }
            Self::ReminderNotificationRequested {
                reminder_id,
                snooze_minutes,
            } => RuntimeEvent::ReminderNotificationRequested {
                reminder_id,
                snooze_minutes,
            },
            Self::GoalAchieved(v) => RuntimeEvent::GoalAchieved(v),
            Self::HistoryLoaded(v) => RuntimeEvent::HistoryLoaded(v),
            Self::Stopped => RuntimeEvent::Stopped,
        })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum ToUiDto {
    Initialize {
        config: AppConfig,
        state: Box<StateDto>,
        #[serde(with = "remote")]
        cameras: CameraDiscovery,
    },
    Configuration(AppConfig),
    Event(EventDto),
    OpenPage(Page),
    RequestQuit,
    Warning(Option<String>),
}
#[derive(Serialize, Deserialize)]
#[serde(remote = "FromUi", deny_unknown_fields)]
enum FromUiDef {
    Ready,
    Command(#[serde(with = "remote")] RuntimeCommand),
    Hide,
    Quit,
    QuitPending,
    CancelQuit,
}
remote_impl!(FromUi, FromUiDef);

// Enforce the limit while serializing, rather than allocating an arbitrarily
// large JSON string first. Only the writer thread performs this work.
struct FrameBuffer(Vec<u8>);
impl Write for FrameBuffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_FRAME_SIZE.saturating_sub(self.0.len()) {
            return Err(invalid("UI frame too large"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
fn encode<T: Serialize>(value: &T) -> io::Result<Vec<u8>> {
    let mut output = FrameBuffer(Vec::new());
    serde_json::to_writer(&mut output, value).map_err(io::Error::other)?;
    Ok(output.0)
}
fn decode<'de, T: Deserialize<'de>>(bytes: &'de [u8]) -> io::Result<T> {
    if bytes.is_empty() || bytes.len() > MAX_FRAME_SIZE {
        return Err(invalid("invalid UI frame size"));
    }
    serde_json::from_slice(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}
impl Message for ToUi {
    fn is_snapshot(&self) -> bool {
        matches!(self, Self::Event(RuntimeEvent::StateChanged(_)))
    }
    fn encode(&self, epoch: Instant) -> io::Result<Vec<u8>> {
        encode(&match self {
            Self::Initialize {
                config,
                state,
                cameras,
            } => ToUiDto::Initialize {
                config: config.clone(),
                state: Box::new(StateDto::from_state(state, epoch)),
                cameras: cameras.clone(),
            },
            Self::Configuration(v) => ToUiDto::Configuration(v.clone()),
            Self::Event(v) => ToUiDto::Event(EventDto::from_event(v, epoch)),
            Self::OpenPage(v) => ToUiDto::OpenPage(*v),
            Self::RequestQuit => ToUiDto::RequestQuit,
            Self::Warning(v) => ToUiDto::Warning(v.clone()),
        })
    }
    fn decode(bytes: &[u8], epoch: Instant) -> io::Result<Self> {
        Ok(match decode::<ToUiDto>(bytes)? {
            ToUiDto::Initialize {
                config,
                state,
                cameras,
            } => Self::Initialize {
                config,
                state: Box::new(state.into_state(epoch)?),
                cameras,
            },
            ToUiDto::Configuration(v) => Self::Configuration(v),
            ToUiDto::Event(v) => Self::Event(v.into_event(epoch)?),
            ToUiDto::OpenPage(v) => Self::OpenPage(v),
            ToUiDto::RequestQuit => Self::RequestQuit,
            ToUiDto::Warning(v) => Self::Warning(v),
        })
    }
}
impl Message for FromUi {
    fn encode(&self, _: Instant) -> io::Result<Vec<u8>> {
        encode(&RemoteRef(self))
    }
    fn decode(bytes: &[u8], _: Instant) -> io::Result<Self> {
        decode::<RemoteValue<Self>>(bytes).map(|v| v.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> AppConfig {
        let mut c = AppConfig::default();
        c.camera.device_index = Some(9);
        c.camera.processing_fps = 7;
        c.detection.minimum_motion_duration = 11;
        c.detection.stability_duration = 5;
        c.activity.poll_interval = 3;
        c.activity.inactivity_timeout = 900;
        c.user.sitting_reminder_minutes = 61;
        c.user.sitting_reminder_snooze_minutes = 17;
        c.user.daily_standing_goal_minutes = 127;
        c
    }

    fn cameras() -> CameraDiscovery {
        CameraDiscovery {
            devices: vec![
                CameraDevice {
                    index: 9,
                    name: Some("USB camera — 日本語".into()),
                },
                CameraDevice {
                    index: 10,
                    name: None,
                },
            ],
            error: Some("partial discovery error".into()),
        }
    }

    fn evidence() -> MotionEvidence {
        MotionEvidence {
            observation: MotionObservation::Direction(MotionDirection::Down),
            reason: MotionReason::SupportedDirectionalShift,
            raw_moving: Some(true),
            source: MotionSource::Combined,
            sparse_moving: Some(false),
            phase_moving: None,
            vertical_shift: Some(-3.5),
            sparse_vertical_shift: Some(4.5),
            phase_vertical_shift: Some(0.125),
            phase_response: Some(0.95),
            phase_frame_span: 4,
            adjacent_duration: Some(Duration::from_nanos(123456789)),
            phase_duration: Some(Duration::from_millis(456)),
            measurement_duration: Some(Duration::from_secs(3)),
            phase_accumulated_duration: Some(Duration::new(4, 999999999)),
            phase_regions: 8,
            phase_consensus_regions: 7,
            phase_agreement: Some(0.875),
            sparse_moving_fraction: Some(0.5),
            sparse_stationary_fraction: Some(0.25),
            sparse_direction_agreement: Some(0.75),
            valid_tracks: 42,
            supporting_regions: 6,
            spatial_coverage: 0.8,
            rejected: TrackRejections {
                forward_backward: 1,
                track_error: 2,
                round_trip: 3,
                horizontal_displacement: 4,
                vertical_displacement: 5,
            },
        }
    }

    fn state(epoch: Instant) -> MonitorState {
        let e = evidence();
        let progress = TransitionProgress {
            candidate_direction: Some(MotionDirection::Up),
            motion_elapsed: Duration::new(6, 987654321),
            stability_elapsed: Duration::from_millis(721),
            uncertain_elapsed: Duration::from_nanos(30),
            last_reason: Some(TransitionReason::StabilityStarted),
        };
        MonitorState {
            camera_index: Some(9),
            camera_connected: true,
            position: Some(DeskPosition::Standing),
            position_since: Some(epoch - Duration::from_secs(600)),
            paused_position_elapsed: Some(Duration::new(42, 123)),
            timer_paused: true,
            sitting_reminder_active: true,
            sitting_reminder_id: u64::MAX,
            activity: ActivityStatus::Unavailable("idle backend error".into()),
            motion_status: MotionStatus::WaitingForStability(MotionDirection::Down),
            latest_motion: Some(e),
            capture: CaptureDiagnostics {
                configured_fps: 7,
                measured_fps: Some(6.75),
                last_frame_received_at: Some(epoch + Duration::from_nanos(123)),
                frame_dimensions: Some((1920, 1080)),
                last_read_duration: Some(Duration::from_nanos(31)),
                last_analysis_duration: Some(Duration::from_millis(62)),
                frames_received: 123,
                frames_processed: 111,
                dropped_frame_updates: 12,
                dropped_state_snapshots: 4,
                reconnects: 5,
                tracking_resets: 6,
            },
            transition_progress: progress,
            recent_observations: [-500_000_001_i128, 0, 123]
                .into_iter()
                .map(|nanos| ObservationSample {
                    received_at: shift(epoch, nanos).unwrap(),
                    frame_interval: Some(Duration::from_nanos(999)),
                    evidence: e,
                    status: MotionStatus::Moving(MotionDirection::Up),
                    transition: progress,
                })
                .collect(),
            warnings: SubsystemWarnings {
                camera: Some("camera issue".into()),
                camera_missed_movement: true,
                activity: Some("activity issue".into()),
                history: Some("history issue".into()),
                motion: Some("motion issue".into()),
            },
        }
    }

    fn achievement() -> StandingGoalAchievement {
        StandingGoalAchievement {
            date: "2026-12-15".parse().unwrap(),
            goal_minutes: 61,
            achieved_at_unix: 1797330101,
        }
    }

    fn history() -> HistorySnapshot {
        let a = achievement();
        let summary = DailySummary {
            date: a.date,
            sitting_seconds: 1234,
            standing_seconds: 5678,
            sitting_sessions: 9,
            standing_sessions: 10,
        };
        HistorySnapshot {
            today: summary,
            dates: vec![a.date, a.date.pred_opt().unwrap()],
            summaries: vec![summary],
            achievements: vec![a],
            selected: Some(summary),
        }
    }

    fn assert_roundtrip<M: Message + std::fmt::Debug>(message: M, epoch: Instant) {
        let bytes = message.encode(epoch).unwrap();
        let decoded = M::decode(&bytes, epoch).unwrap();
        assert_eq!(format!("{message:?}"), format!("{decoded:?}"));
        assert_eq!(bytes, decoded.encode(epoch).unwrap());
    }

    fn wait_until(mut condition: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(8);
        while !condition() {
            assert!(Instant::now() < deadline, "IPC test timed out");
            thread::sleep(Duration::from_millis(1));
        }
    }

    fn receive<T>(mut poll: impl FnMut() -> Result<T, TryRecvError>) -> T {
        let mut result = None;
        wait_until(|| match poll() {
            Ok(v) => {
                result = Some(v);
                true
            }
            Err(TryRecvError::Empty) => false,
            Err(TryRecvError::Disconnected) => panic!("unexpected IPC disconnect"),
        });
        result.unwrap()
    }

    fn pair() -> (HostConnection, UiConnection) {
        let (a, b) = UnixStream::pair().unwrap();
        (
            HostConnection::new(a).unwrap(),
            UiConnection::new(b).unwrap(),
        )
    }

    #[test]
    fn all_commands_and_child_messages_roundtrip() {
        let epoch = Instant::now();
        for command in [
            RuntimeCommand::DiscoverCameras,
            RuntimeCommand::SetInitialPosition(DeskPosition::Sitting),
            RuntimeCommand::SetInitialPosition(DeskPosition::Standing),
            RuntimeCommand::FlipPosition,
            RuntimeCommand::LoadHistory(None),
            RuntimeCommand::LoadHistory(Some(achievement().date)),
            RuntimeCommand::ClearHistory,
            RuntimeCommand::ApplyConfig {
                request_id: u64::MAX,
                config: config(),
            },
            RuntimeCommand::SnoozeReminder { reminder_id: 123 },
            RuntimeCommand::Shutdown,
        ] {
            assert_roundtrip(FromUi::Command(command), epoch);
        }
        for message in [
            FromUi::Ready,
            FromUi::Hide,
            FromUi::Quit,
            FromUi::QuitPending,
            FromUi::CancelQuit,
        ] {
            assert_roundtrip(message, epoch);
        }
    }

    #[test]
    fn all_events_and_parent_messages_roundtrip() {
        let epoch = Instant::now();
        for event in [
            RuntimeEvent::CamerasDiscovered(cameras()),
            RuntimeEvent::StateChanged(Box::new(state(epoch))),
            RuntimeEvent::ConfigurationApplied {
                request_id: u64::MAX,
                config: config(),
            },
            RuntimeEvent::ConfigurationRejected {
                request_id: 789,
                config: config(),
                message: "save rejected".into(),
            },
            RuntimeEvent::ReminderNotificationRequested {
                reminder_id: 91,
                snooze_minutes: 17,
            },
            RuntimeEvent::GoalAchieved(achievement()),
            RuntimeEvent::HistoryLoaded(Ok(history())),
            RuntimeEvent::HistoryLoaded(Err(HistoryLoadError::Unavailable("not open".into()))),
            RuntimeEvent::HistoryLoaded(Err(HistoryLoadError::Failed("database error".into()))),
            RuntimeEvent::Stopped,
        ] {
            assert_roundtrip(ToUi::Event(event), epoch);
        }
        for category in [
            WarningCategory::Camera,
            WarningCategory::CameraMissedMovement,
            WarningCategory::Activity,
            WarningCategory::History,
            WarningCategory::Motion,
        ] {
            for message in [None, Some("warning".into())] {
                assert_roundtrip(
                    ToUi::Event(RuntimeEvent::WarningChanged { category, message }),
                    epoch,
                );
            }
        }
        for message in [
            ToUi::Initialize {
                config: config(),
                state: Box::new(state(epoch)),
                cameras: cameras(),
            },
            ToUi::Configuration(config()),
            ToUi::RequestQuit,
            ToUi::Warning(None),
            ToUi::Warning(Some("tray unavailable".into())),
            ToUi::Warning(Some("service\n日本語\0".into())),
            ToUi::OpenPage(Page::Dashboard),
            ToUi::OpenPage(Page::History),
            ToUi::OpenPage(Page::Diagnostics),
            ToUi::OpenPage(Page::Settings),
        ] {
            assert_roundtrip(message, epoch);
        }
    }

    #[test]
    fn all_diagnostic_enum_variants_and_absent_fields_roundtrip() {
        let epoch = Instant::now();
        assert_roundtrip(
            ToUi::Event(RuntimeEvent::StateChanged(Box::default())),
            epoch,
        );
        let mut s = state(epoch);
        s.activity = ActivityStatus::Active;
        for reason in [
            MotionReason::EngineMoving,
            MotionReason::SupportedDirectionalShift,
            MotionReason::EngineStationary,
            MotionReason::TooFewTracks,
            MotionReason::TooFewRegions,
            MotionReason::AmbiguousFlow,
            MotionReason::PhaseCorrelation,
        ] {
            s.latest_motion.as_mut().unwrap().reason = reason;
            assert_roundtrip(
                ToUi::Event(RuntimeEvent::StateChanged(Box::new(s.clone()))),
                epoch,
            );
        }
        s.activity = ActivityStatus::Inactive;
        for source in [
            MotionSource::SparseFlow,
            MotionSource::PhaseCorrelation,
            MotionSource::Combined,
            MotionSource::Unavailable,
        ] {
            s.latest_motion.as_mut().unwrap().source = source;
            assert_roundtrip(
                ToUi::Event(RuntimeEvent::StateChanged(Box::new(s.clone()))),
                epoch,
            );
        }
        for observation in [
            MotionObservation::Direction(MotionDirection::Up),
            MotionObservation::Direction(MotionDirection::Down),
            MotionObservation::Stable,
            MotionObservation::Insufficient,
        ] {
            s.latest_motion.as_mut().unwrap().observation = observation;
            assert_roundtrip(
                ToUi::Event(RuntimeEvent::StateChanged(Box::new(s.clone()))),
                epoch,
            );
        }
        for status in [
            MotionStatus::Observing,
            MotionStatus::Moving(MotionDirection::Up),
            MotionStatus::Moving(MotionDirection::Down),
            MotionStatus::WaitingForStability(MotionDirection::Up),
            MotionStatus::WaitingForStability(MotionDirection::Down),
            MotionStatus::InsufficientEvidence,
        ] {
            s.motion_status = status;
            assert_roundtrip(
                ToUi::Event(RuntimeEvent::StateChanged(Box::new(s.clone()))),
                epoch,
            );
        }
        for reason in [
            TransitionReason::DirectionStarted,
            TransitionReason::DirectionReversed,
            TransitionReason::StabilityStarted,
            TransitionReason::UncertainEvidence,
            TransitionReason::UncertainGapReset,
            TransitionReason::MotionTooShort,
            TransitionReason::Confirmed,
            TransitionReason::PositionUnchanged,
        ] {
            s.transition_progress.last_reason = Some(reason);
            assert_roundtrip(
                ToUi::Event(RuntimeEvent::StateChanged(Box::new(s.clone()))),
                epoch,
            );
        }
        let mut h = history();
        h.selected = None;
        assert_roundtrip(ToUi::Event(RuntimeEvent::HistoryLoaded(Ok(h))), epoch);
    }

    #[test]
    fn timestamp_rebasing_is_signed_fixed_and_preserves_sample_identity() {
        let sender_epoch = Instant::now();
        let receiver_epoch = sender_epoch + Duration::from_secs(37);
        let original = state(sender_epoch);
        let bytes = ToUi::Event(RuntimeEvent::StateChanged(Box::new(original.clone())))
            .encode(sender_epoch)
            .unwrap();
        let ToUi::Event(RuntimeEvent::StateChanged(first)) =
            ToUi::decode(&bytes, receiver_epoch).unwrap()
        else {
            panic!()
        };
        // Decode a later snapshot against the *same* connection epoch.
        let mut next = original;
        next.capture.frames_received += 1;
        let later_bytes = ToUi::Event(RuntimeEvent::StateChanged(Box::new(next)))
            .encode(sender_epoch)
            .unwrap();
        let ToUi::Event(RuntimeEvent::StateChanged(later)) =
            ToUi::decode(&later_bytes, receiver_epoch).unwrap()
        else {
            panic!()
        };
        for (a, b) in first
            .recent_observations
            .iter()
            .zip(&later.recent_observations)
        {
            assert_eq!(a.received_at, b.received_at);
        }
        assert_eq!(
            first.recent_observations[0].received_at,
            receiver_epoch - Duration::from_nanos(500_000_001)
        );
        assert_eq!(
            first.recent_observations[2].received_at,
            receiver_epoch + Duration::from_nanos(123)
        );
        assert_eq!(
            first.capture.last_frame_received_at,
            Some(first.recent_observations[2].received_at)
        );
        let frozen_at = receiver_epoch + Duration::from_secs(2);
        assert_eq!(
            frozen_at.duration_since(first.recent_observations[0].received_at),
            Duration::from_nanos(2_500_000_001)
        );
        // The UI can retain frozen_at and the unchanged sample identity forever.
        assert_eq!(
            frozen_at.duration_since(later.recent_observations[0].received_at),
            Duration::from_nanos(2_500_000_001)
        );
        assert_eq!(
            offset(sender_epoch, sender_epoch - Duration::from_nanos(1)),
            -1
        );
        assert!(shift(receiver_epoch, i128::MIN).is_err());
        assert!(shift(receiver_epoch, i128::MAX).is_err());
    }

    #[test]
    fn active_timers_advance_but_paused_and_transition_durations_do_not() {
        let epoch = Instant::now();
        let mut original = state(epoch);
        let elapsed = original.paused_position_elapsed;
        let progress = original.transition_progress;
        let bytes = ToUi::Event(RuntimeEvent::StateChanged(Box::new(original.clone())))
            .encode(epoch)
            .unwrap();
        let ToUi::Event(RuntimeEvent::StateChanged(paused)) = ToUi::decode(&bytes, epoch).unwrap()
        else {
            panic!()
        };
        assert_eq!(paused.position_elapsed(epoch), elapsed);
        assert_eq!(
            paused.position_elapsed(epoch + Duration::from_secs(100)),
            elapsed
        );
        assert_eq!(paused.transition_progress, progress);
        original.timer_paused = false;
        let bytes = ToUi::Event(RuntimeEvent::StateChanged(Box::new(original)))
            .encode(epoch)
            .unwrap();
        let ToUi::Event(RuntimeEvent::StateChanged(active)) = ToUi::decode(&bytes, epoch).unwrap()
        else {
            panic!()
        };
        assert_eq!(
            active.position_elapsed(epoch),
            Some(Duration::from_secs(600))
        );
        assert_eq!(
            active.position_elapsed(epoch + Duration::from_secs(3)),
            Some(Duration::from_secs(603))
        );
        let mut reset = MonitorState {
            timer_paused: true,
            ..MonitorState::default()
        };
        reset.paused_position_elapsed = None;
        assert_roundtrip(
            ToUi::Event(RuntimeEvent::StateChanged(Box::new(reset))),
            epoch,
        );
    }

    #[test]
    fn durations_and_float_bit_patterns_are_lossless() {
        let epoch = Instant::now();
        let mut s = state(epoch);
        s.paused_position_elapsed = Some(Duration::MAX);
        s.capture.last_read_duration = Some(Duration::from_nanos(1));
        s.transition_progress.motion_elapsed = Duration::MAX;
        assert_roundtrip(
            ToUi::Event(RuntimeEvent::StateChanged(Box::new(s.clone()))),
            epoch,
        );
        for value in [
            -0.0,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::from_bits(0x7ff8000000000042),
        ] {
            s.capture.measured_fps = Some(value);
            s.latest_motion.as_mut().unwrap().vertical_shift = Some(value);
            s.latest_motion.as_mut().unwrap().spatial_coverage = value;
            let bytes = ToUi::Event(RuntimeEvent::StateChanged(Box::new(s.clone())))
                .encode(epoch)
                .unwrap();
            let ToUi::Event(RuntimeEvent::StateChanged(result)) =
                ToUi::decode(&bytes, epoch).unwrap()
            else {
                panic!()
            };
            assert_eq!(
                result.capture.measured_fps.unwrap().to_bits(),
                value.to_bits()
            );
            assert_eq!(
                result
                    .latest_motion
                    .unwrap()
                    .vertical_shift
                    .unwrap()
                    .to_bits(),
                value.to_bits()
            );
            assert_eq!(
                result.latest_motion.unwrap().spatial_coverage.to_bits(),
                value.to_bits()
            );
        }
    }

    #[test]
    fn real_socket_handshake_bidirectional_messages_and_ages() {
        let (host, ui) = pair();
        ui.send(FromUi::Ready).unwrap();
        assert!(matches!(receive(|| host.try_recv()), FromUi::Ready));
        let now = Instant::now();
        let mut initial = state(now);
        initial.timer_paused = false;
        host.send(ToUi::Initialize {
            config: config(),
            state: Box::new(initial),
            cameras: cameras(),
        })
        .unwrap();
        let ToUi::Initialize {
            state,
            config: received_config,
            cameras: discovered,
        } = receive(|| ui.try_recv())
        else {
            panic!()
        };
        assert_eq!(received_config, config());
        assert_eq!(discovered.devices, cameras().devices);
        assert!(
            state
                .position_elapsed(Instant::now())
                .unwrap()
                .abs_diff(Duration::from_secs(600))
                < Duration::from_millis(500)
        );
        assert!(
            offset(now, state.capture.last_frame_received_at.unwrap()).unsigned_abs()
                < Duration::from_millis(100).as_nanos()
        );
        ui.send(FromUi::Command(RuntimeCommand::LoadHistory(Some(
            achievement().date,
        ))))
        .unwrap();
        assert!(
            matches!(receive(|| host.try_recv()), FromUi::Command(RuntimeCommand::LoadHistory(Some(date))) if date == achievement().date)
        );
    }

    #[test]
    fn reliable_events_and_commands_keep_fifo_order_amid_snapshot_floods() {
        let (host, ui) = pair();
        for id in 0..32 {
            for n in 0..100 {
                let mut state = MonitorState::default();
                state.capture.frames_received = id * 100 + n;
                host.send(ToUi::Event(RuntimeEvent::StateChanged(Box::new(state))))
                    .unwrap();
            }
            let event = match id % 4 {
                0 => RuntimeEvent::ConfigurationApplied {
                    request_id: id,
                    config: config(),
                },
                1 => RuntimeEvent::CamerasDiscovered(CameraDiscovery {
                    devices: vec![CameraDevice {
                        index: id as i32,
                        name: None,
                    }],
                    error: None,
                }),
                2 => RuntimeEvent::HistoryLoaded(Err(HistoryLoadError::Failed(id.to_string()))),
                _ => RuntimeEvent::ReminderNotificationRequested {
                    reminder_id: id,
                    snooze_minutes: 17,
                },
            };
            host.send(ToUi::Event(event)).unwrap();
            ui.send(FromUi::Command(RuntimeCommand::ApplyConfig {
                request_id: id,
                config: config(),
            }))
            .unwrap();
        }
        host.send(ToUi::RequestQuit).unwrap();
        ui.send(FromUi::Quit).unwrap();
        let mut expected = 0;
        loop {
            match receive(|| ui.try_recv()) {
                ToUi::Event(RuntimeEvent::StateChanged(_)) => {}
                ToUi::Event(event) => {
                    let id = match event {
                        RuntimeEvent::ConfigurationApplied { request_id, .. } => request_id,
                        RuntimeEvent::CamerasDiscovered(v) => v.devices[0].index as u64,
                        RuntimeEvent::HistoryLoaded(Err(HistoryLoadError::Failed(v))) => {
                            v.parse().unwrap()
                        }
                        RuntimeEvent::ReminderNotificationRequested { reminder_id, .. } => {
                            reminder_id
                        }
                        _ => panic!("unexpected control event"),
                    };
                    assert_eq!(id, expected);
                    expected += 1;
                }
                ToUi::RequestQuit => break,
                _ => panic!("unexpected message"),
            }
        }
        assert_eq!(expected, 32);
        for id in 0..32 {
            assert!(
                matches!(receive(|| host.try_recv()), FromUi::Command(RuntimeCommand::ApplyConfig { request_id, .. }) if request_id == id)
            );
        }
        assert!(matches!(receive(|| host.try_recv()), FromUi::Quit));
    }

    #[test]
    fn snapshot_slot_is_bounded_and_keeps_latest_while_controls_have_reserved_capacity() {
        // Build an endpoint with a deliberately stalled writer, deterministically.
        let (socket, _peer) = UnixStream::pair().unwrap();
        let shared = Arc::new(Shared {
            socket,
            closed: AtomicBool::new(false),
            verified: AtomicBool::new(true),
        });
        let (outgoing, receiver) = mpsc::sync_channel(QUEUE_CAPACITY);
        let (_sender, incoming) = mpsc::sync_channel::<FromUi>(QUEUE_CAPACITY);
        let connection = Connection {
            outgoing,
            incoming,
            outgoing_state: Arc::new(Latest::default()),
            incoming_state: Arc::new(Latest::default()),
            shared,
        };
        for id in 0..10_000 {
            let mut state = MonitorState::default();
            state.capture.frames_received = id;
            connection
                .send(ToUi::Event(RuntimeEvent::StateChanged(Box::new(state))))
                .unwrap();
        }
        assert!(matches!(receiver.try_recv(), Err(TryRecvError::Empty)));
        let ToUi::Event(RuntimeEvent::StateChanged(state)) =
            connection.outgoing_state.take().unwrap()
        else {
            panic!()
        };
        assert_eq!(state.capture.frames_received, 9_999);
        assert!(connection.outgoing_state.take().is_none());
        for _ in 0..QUEUE_CAPACITY {
            connection.send(ToUi::RequestQuit).unwrap();
        }
        let start = Instant::now();
        assert_eq!(
            connection.send(ToUi::RequestQuit).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        assert!(start.elapsed() < Duration::from_millis(100));
        assert!(connection.shared.closed.load(Ordering::Acquire));
        for _ in 0..QUEUE_CAPACITY {
            assert!(matches!(receiver.try_recv(), Ok(ToUi::RequestQuit)));
        }
    }

    #[test]
    fn incoming_snapshots_coalesce_without_filling_reliable_queue() {
        let (host, ui) = pair();
        let snapshot = |id| {
            let mut state = MonitorState::default();
            state.capture.frames_received = id;
            ToUi::Event(RuntimeEvent::StateChanged(Box::new(state)))
        };
        for id in 0..1000 {
            host.send(snapshot(id)).unwrap();
        }
        // Wait for both single-slot stages to converge without polling the UI.
        wait_until(
            || matches!(ui.0.incoming_state.take(), Some(ToUi::Event(RuntimeEvent::StateChanged(s))) if s.capture.frames_received == 999),
        );
        assert!(matches!(ui.0.incoming.try_recv(), Err(TryRecvError::Empty)));
        host.send(ToUi::Configuration(config())).unwrap();
        host.send(ToUi::RequestQuit).unwrap();
        assert!(matches!(receive(|| ui.try_recv()), ToUi::Configuration(_)));
        assert!(matches!(receive(|| ui.try_recv()), ToUi::RequestQuit));
    }

    fn raw_peer() -> (HostConnection, UnixStream) {
        let (a, mut b) = UnixStream::pair().unwrap();
        b.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let host = HostConnection::new(a).unwrap();
        let mut hello = [0_u8; 29];
        b.read_exact(&mut hello).unwrap();
        assert_eq!(&hello[..8], MAGIC);
        hello[12] = 0;
        b.write_all(&hello).unwrap();
        wait_until(|| host.0.shared.verified.load(Ordering::Acquire));
        (host, b)
    }

    fn assert_workers_stopped<O, I>(connection: &Connection<O, I>) {
        wait_until(|| {
            connection.shared.closed.load(Ordering::Acquire)
                && Arc::strong_count(&connection.shared) == 1
        });
    }

    #[test]
    fn eof_shutdown_and_drop_wake_both_workers_and_peer() {
        let (host, ui) = pair();
        ui.send(FromUi::Ready).unwrap();
        receive(|| host.try_recv());
        ui.shutdown();
        ui.shutdown();
        assert_workers_stopped(&ui.0);
        assert_workers_stopped(&host.0);
        assert!(matches!(host.try_recv(), Err(TryRecvError::Disconnected)));
        assert!(host.send(ToUi::RequestQuit).is_err());
        let (host, ui) = pair();
        let weak = Arc::downgrade(&host.0.shared);
        drop(host);
        assert_workers_stopped(&ui.0);
        wait_until(|| weak.upgrade().is_none());
        assert!(matches!(ui.try_recv(), Err(TryRecvError::Disconnected)));
        let (host, peer) = raw_peer();
        drop(peer);
        assert_workers_stopped(&host.0);
    }

    #[test]
    fn receive_queue_overload_closes_instead_of_silently_discarding_controls() {
        let (host, mut peer) = raw_peer();
        let bytes = FromUi::Ready.encode(Instant::now()).unwrap();
        let mut frames = Vec::new();
        for _ in 0..=QUEUE_CAPACITY {
            frames.extend((bytes.len() as u32).to_be_bytes());
            frames.extend(&bytes);
        }
        peer.write_all(&frames).unwrap();
        assert_workers_stopped(&host.0);
        let mut count = 0;
        while let Ok(FromUi::Ready) = host.try_recv() {
            count += 1;
        }
        assert_eq!(count, QUEUE_CAPACITY);
        assert!(matches!(host.try_recv(), Err(TryRecvError::Disconnected)));
    }

    #[test]
    fn malformed_unknown_direction_and_oversized_frames_fail_closed() {
        for body in [
            b"not JSON".as_slice(),
            b"\"RequestQuit\"",
            b"{\"Command\":{\"LoadHistory\":123}}",
            b"\"Ready\" trailing",
            b"{\"Command\":{\"ApplyConfig\":{\"request_id\":1,\"config\":{},\"unknown\":true}}}",
        ] {
            let (host, mut peer) = raw_peer();
            peer.write_all(&(body.len() as u32).to_be_bytes()).unwrap();
            peer.write_all(body).unwrap();
            assert_workers_stopped(&host.0);
            assert!(matches!(host.try_recv(), Err(TryRecvError::Disconnected)));
        }
        for size in [0, MAX_FRAME_SIZE as u32 + 1, u32::MAX] {
            let (host, mut peer) = raw_peer();
            peer.write_all(&size.to_be_bytes()).unwrap();
            assert_workers_stopped(&host.0);
        }
        assert!(
            ToUi::Warning(Some("x".repeat(MAX_FRAME_SIZE)))
                .encode(Instant::now())
                .is_err()
        );
    }

    #[test]
    fn malformed_version_magic_and_same_role_handshakes_fail_closed() {
        for position in [0, 11, 12] {
            let (a, mut peer) = UnixStream::pair().unwrap();
            let host = HostConnection::new(a).unwrap();
            let mut hello = [0_u8; 29];
            peer.read_exact(&mut hello).unwrap();
            hello[12] = 0;
            hello[position] ^= 1;
            peer.write_all(&hello).unwrap();
            assert_workers_stopped(&host.0);
        }
        let (a, b) = UnixStream::pair().unwrap();
        let first = HostConnection::new(a).unwrap();
        let second = HostConnection::new(b).unwrap();
        assert_workers_stopped(&first.0);
        assert_workers_stopped(&second.0);
    }

    #[test]
    fn partial_header_body_and_handshake_eof_fail_cleanly() {
        for bytes in [vec![0], vec![0, 0, 0], vec![0, 0, 0, 10, b'{']] {
            let (host, mut peer) = raw_peer();
            peer.write_all(&bytes).unwrap();
            peer.shutdown(Shutdown::Both).unwrap();
            assert_workers_stopped(&host.0);
        }
        let (a, mut peer) = UnixStream::pair().unwrap();
        let host = HostConnection::new(a).unwrap();
        peer.write_all(b"DSKEY").unwrap();
        drop(peer);
        assert_workers_stopped(&host.0);
    }

    #[test]
    fn partial_frame_and_handshake_have_absolute_deadlines() {
        let (host, mut peer) = raw_peer();
        peer.write_all(&[0]).unwrap();
        assert_workers_stopped(&host.0);
        let (a, _peer) = UnixStream::pair().unwrap();
        let host = HostConnection::new(a).unwrap();
        assert_workers_stopped(&host.0);
    }

    #[test]
    fn oversized_outgoing_message_closes_both_peers() {
        let (host, ui) = pair();
        host.send(ToUi::Warning(Some("x".repeat(MAX_FRAME_SIZE))))
            .unwrap();
        assert_workers_stopped(&ui.0);
        assert_workers_stopped(&host.0);
    }

    #[test]
    fn invalid_state_timestamps_and_excess_observations_are_rejected() {
        let epoch = Instant::now();
        let mut dto = StateDto::from_state(&state(epoch), epoch);
        dto.position_since = Some(i128::MAX);
        assert!(dto.into_state(epoch).is_err());
        let mut dto = StateDto::from_state(&state(epoch), epoch);
        dto.recent_observations = (0..=crate::monitor::OBSERVATION_HISTORY_LIMIT)
            .map(|_| ObservationDto {
                received_at: 0,
                frame_interval: None,
                evidence: evidence(),
                status: MotionStatus::Observing,
                transition: TransitionProgress::default(),
            })
            .collect();
        assert!(dto.into_state(epoch).is_err());
    }

    #[test]
    fn snapshot_ownership_is_unique_and_every_replaced_value_is_dropped() {
        use std::{collections::HashSet, sync::atomic::AtomicUsize};
        struct Tracked {
            id: usize,
            dropped: Arc<AtomicUsize>,
        }
        impl Drop for Tracked {
            fn drop(&mut self) {
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
        let slot = Arc::new(Latest::default());
        let dropped = Arc::new(AtomicUsize::new(0));
        let producers_done = Arc::new(AtomicUsize::new(0));
        thread::scope(|scope| {
            for producer in 0..4 {
                let slot = Arc::clone(&slot);
                let dropped = Arc::clone(&dropped);
                let done = Arc::clone(&producers_done);
                scope.spawn(move || {
                    for index in 0..1000 {
                        slot.replace(Tracked {
                            id: producer * 1000 + index,
                            dropped: Arc::clone(&dropped),
                        });
                    }
                    done.fetch_add(1, Ordering::Release);
                });
            }
            let mut observed = HashSet::new();
            while producers_done.load(Ordering::Acquire) != 4 {
                if let Some(value) = slot.take() {
                    assert!(observed.insert(value.id), "snapshot delivered twice");
                }
                thread::yield_now();
            }
            if let Some(value) = slot.take() {
                assert!(observed.insert(value.id));
            }
        });
        drop(slot);
        assert_eq!(dropped.load(Ordering::Relaxed), 4000);
        // Also exercise destruction of a slot with a retained final snapshot.
        let slot = Latest::default();
        slot.replace(Tracked {
            id: 4000,
            dropped: Arc::clone(&dropped),
        });
        drop(slot);
        assert_eq!(dropped.load(Ordering::Relaxed), 4001);
    }

    #[test]
    fn stalled_socket_writer_times_out_and_wakes_its_reader() {
        let (host, _peer) = raw_peer();
        host.send(ToUi::Warning(Some("x".repeat(MAX_FRAME_SIZE / 2))))
            .unwrap();
        assert_workers_stopped(&host.0);
        assert!(matches!(host.try_recv(), Err(TryRecvError::Disconnected)));
    }

    #[test]
    fn valid_fragmented_frames_are_reassembled() {
        let (host, mut peer) = raw_peer();
        let body = FromUi::Command(RuntimeCommand::LoadHistory(Some(achievement().date)))
            .encode(Instant::now())
            .unwrap();
        for byte in (body.len() as u32).to_be_bytes().iter().chain(&body) {
            peer.write_all(&[*byte]).unwrap();
            thread::yield_now();
        }
        assert!(
            matches!(receive(|| host.try_recv()), FromUi::Command(RuntimeCommand::LoadHistory(Some(date))) if date == achievement().date)
        );
    }
}
