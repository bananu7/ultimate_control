use std::collections::HashMap;
use std::io::{Error, ErrorKind};
use std::ops::RangeInclusive;
use std::string::ToString;
use std::sync::Arc;
use std::sync::atomic::{AtomicU16, Ordering};

use futures::StreamExt;
use futures::sink::SinkExt;
use futures::stream::SplitStream;

use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::mpsc;
use tokio::time::{Duration, Instant, interval, timeout};
use tokio_util::codec::Framed;

use crate::async_packet::PacketCodec;
use crate::meters::{MeterBlock, parse_meter_packet};
use crate::semantic::{Param, params_from_zm, print_packet};
use crate::types::{AddressPair, UcPacket};

/// Universal Control hosts a UCNET server for USB devices on this port.
pub const DEFAULT_ADDR: &str = "127.0.0.1:49670";

/// How often we send a keep-alive. The reference StudioLive client uses 1 s
/// and treats 3 s of silence as a dead connection.
const KEEPALIVE_PERIOD: Duration = Duration::from_secs(1);

/// Client ids are drawn from here. Addresses are routed globally across all
/// connections to the service, and Universal Control itself uses one-letter
/// ids (0x64, 0x6a, 0x6b, ...), so sharing one would steal its replies.
/// The service accepts any 16-bit id.
const CLIENT_ID_RANGE: std::ops::Range<u16> = 0x1000..0x8000;

/// Endpoint addresses probed when looking for the device. The server hands
/// out small consecutive numbers per service run (one for the MIDI endpoint
/// list, one per device, one for the device list), e.g. 0x66/0x67/0x68, so
/// the device's address is not fixed. Endpoints that do not exist never reply.
pub const ENDPOINT_RANGE: RangeInclusive<u16> = 0x60..=0x7f;

/// How long a pinned endpoint gets to answer with its state.
const SUBSCRIBE_WAIT: Duration = Duration::from_secs(5);

/// How long each candidate gets during discovery. Real endpoints answer in
/// well under 100 ms. Candidates are tried one at a time, lowest first, and
/// the scan stops at the device, so it rarely reaches the addresses other
/// clients (such as the UC window) use, which would receive our Subscribe.
const PROBE_WAIT: Duration = Duration::from_millis(300);

fn random_client_id() -> u16 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u32(std::process::id());
    let span = CLIENT_ID_RANGE.end - CLIENT_ID_RANGE.start;
    CLIENT_ID_RANGE.start + (h.finish() % span as u64) as u16
}

/// Meter blocks buffered for `take_meters` (about a second's worth).
const METER_QUEUE: usize = 64;

const SUBSCRIBE_MSG: &str = r#"{"id": "Subscribe","clientName": "Universal Control","clientInternalName": "ucapp","clientType": "PC","clientDescription": "ultimate_control","clientIdentifier": "ultimate_control","clientOptions": "perm users","clientEncoding": 23117}"#;

pub struct AsyncUcDriver {
    reader: SplitStream<Framed<TcpStream, PacketCodec>>,
    cmd_tx: mpsc::Sender<UcPacket>,
    udp_port: u16,
    /// Our own address (the "a" side of every address pair we send).
    client_id: u16,
    /// Endpoint address of the device; 0 until known.
    device: Arc<AtomicU16>,
    /// The `Synchronize` dump received while subscribing, handed out by the
    /// next `wait_for_state`.
    state: Option<Vec<Param>>,
    /// Numeric parameter values as last reported by the device.
    known: HashMap<String, f32>,
    meters: Option<mpsc::Receiver<MeterBlock>>,
    /// Echo outgoing packets to stdout.
    pub trace: bool,
}

/// Sends PVs to the device on a driver's connection; see
/// `AsyncUcDriver::param_sender`. Fails once the connection is gone.
#[derive(Clone)]
pub struct ParamSender {
    ap: AddressPair,
    cmd_tx: mpsc::Sender<UcPacket>,
}

impl ParamSender {
    pub async fn set_param(&self, name: &str, value: f32) -> std::io::Result<()> {
        self.cmd_tx
            .send(UcPacket::PV(self.ap.clone(), name.to_string(), value))
            .await
            .map_err(to_io_err)
    }
}

fn to_io_err(e: impl ToString) -> std::io::Error {
    Error::other(e.to_string())
}

impl AsyncUcDriver {
    /// Connect to Universal Control on the local machine.
    pub async fn new() -> std::io::Result<AsyncUcDriver> {
        Self::connect(DEFAULT_ADDR).await
    }

    pub async fn connect(addr: &str) -> std::io::Result<AsyncUcDriver> {
        let stream = TcpStream::connect(addr).await?;

        let codec = PacketCodec {};
        let (mut writer, reader) = Framed::new(stream, codec).split();

        let (tx, mut rx) = mpsc::channel(100);

        let device = Arc::new(AtomicU16::new(0));
        let client_id = random_client_id();

        // spawn hb task
        let hb_tx = tx.clone();
        let hb_device = device.clone();
        tokio::spawn(async move {
            let mut interval = interval(KEEPALIVE_PERIOD);

            loop {
                interval.tick().await;
                let ep = hb_device.load(Ordering::Relaxed);
                if ep == 0 {
                    continue;
                }
                let res = hb_tx
                    .send(UcPacket::KA(AddressPair {
                        a: client_id,
                        b: ep,
                    }))
                    .await;

                // explicit break to annotate return type
                // and avoid turbofish "unreachable"
                if let Some(e) = res.err() {
                    break to_io_err(e);
                }
            }
        });

        // spawn sender task
        tokio::spawn(async move {
            while let Some(packet) = rx.recv().await {
                writer.send(packet).await?;
            }
            Ok::<(), std::io::Error>(())
        });

        // The device streams meter packets here once subscribed (see UM).
        let udp_socket = UdpSocket::bind("127.0.0.1:0").await?;
        let udp_port = udp_socket.local_addr()?.port();

        let (meter_tx, meter_rx) = mpsc::channel(METER_QUEUE);
        tokio::spawn(async move {
            let mut buf = [0; 2048];
            loop {
                tokio::select! {
                    // driver (and its receiver) dropped
                    _ = meter_tx.closed() => break,
                    r = udp_socket.recv_from(&mut buf) => {
                        let Ok((len, _)) = r else { break };
                        if let Ok(block) = parse_meter_packet(&buf[..len]) {
                            // Nobody reading fast enough: drop, meters are lossy.
                            let _ = meter_tx.try_send(block);
                        }
                    }
                }
            }
        });

        Ok(AsyncUcDriver {
            reader,
            cmd_tx: tx,
            udp_port,
            client_id,
            device,
            state: None,
            known: HashMap::new(),
            meters: Some(meter_rx),
            trace: true,
        })
    }

    /// Meter blocks (`levl`, `redu`, ...) the device streams over UDP while
    /// subscribed, ~40/s each. Can be taken once; blocks are dropped while
    /// the receiver lags. Only arrives when this process runs on the same
    /// machine as the service (it sends to 127.0.0.1).
    pub fn take_meters(&mut self) -> Option<mpsc::Receiver<MeterBlock>> {
        self.meters.take()
    }

    async fn send(&mut self, packet: UcPacket) -> std::io::Result<()> {
        if self.trace {
            print_packet(&packet, true);
        }
        self.cmd_tx.send(packet).await.map_err(to_io_err)
    }

    /// A cloneable handle for setting parameters while another task reads
    /// from this driver with `next_packet`. Call after `subscribe`.
    pub fn param_sender(&self) -> std::io::Result<ParamSender> {
        Ok(ParamSender {
            ap: self.device_ap()?,
            cmd_tx: self.cmd_tx.clone(),
        })
    }

    /// Use a known device endpoint instead of discovering it. `subscribe`
    /// then only subscribes to this one, and `set_param` works without
    /// subscribing at all.
    pub fn set_device_endpoint(&mut self, endpoint: u16) {
        self.device.store(endpoint, Ordering::Relaxed);
    }

    /// Our client id; replies from the device are addressed to it.
    pub fn client_id(&self) -> u16 {
        self.client_id
    }

    /// Endpoint address of the device, once known.
    pub fn device_endpoint(&self) -> Option<u16> {
        match self.device.load(Ordering::Relaxed) {
            0 => None,
            ep => Some(ep),
        }
    }

    fn device_ap(&self) -> std::io::Result<AddressPair> {
        let ep = self.device_endpoint().ok_or_else(|| {
            Error::new(
                ErrorKind::NotConnected,
                "device endpoint unknown: call subscribe() or set_device_endpoint() first",
            )
        })?;
        Ok(AddressPair {
            a: self.client_id,
            b: ep,
        })
    }

    /// Subscribe to the device and wait for its `Synchronize` state dump.
    ///
    /// Without a pinned endpoint this tries the addresses in
    /// `ENDPOINT_RANGE` one at a time, lowest first, and takes the first one
    /// that answers with a parameter tree as the device. The dump is kept
    /// for `wait_for_state`. Returns the device's endpoint address.
    pub async fn subscribe(&mut self) -> std::io::Result<u16> {
        if self.trace {
            println!(
                "Subscribing as client {:#06x} on UDP port {}",
                self.client_id, self.udp_port
            );
        }
        if let Some(ep) = self.device_endpoint() {
            return match self.try_endpoint(ep, &[ep], SUBSCRIBE_WAIT).await? {
                Some(found) => Ok(found),
                None => Err(Error::new(
                    ErrorKind::TimedOut,
                    format!("endpoint {ep:#04x} did not answer with device state"),
                )),
            };
        }
        let mut tried = Vec::new();
        for ep in ENDPOINT_RANGE {
            tried.push(ep);
            if let Some(found) = self.try_endpoint(ep, &tried, PROBE_WAIT).await? {
                return Ok(found);
            }
        }
        Err(Error::new(
            ErrorKind::TimedOut,
            "no device answered the subscription with its state \
             (is the PreSonus service running and the device connected?)",
        ))
    }

    /// Subscribe to `ep` and wait up to `wait` for a state dump from any
    /// endpoint in `accept` (a slow earlier candidate may answer late).
    async fn try_endpoint(
        &mut self,
        ep: u16,
        accept: &[u16],
        wait: Duration,
    ) -> std::io::Result<Option<u16>> {
        // Tell the endpoint which UDP port to send updates to, then subscribe.
        self.send(UcPacket::UM {
            ap: AddressPair { a: 0, b: ep },
            udp_port: self.udp_port,
        })
        .await?;
        self.send(UcPacket::JM(
            AddressPair {
                a: self.client_id,
                b: ep,
            },
            SUBSCRIBE_MSG.to_string(),
        ))
        .await?;

        let deadline = Instant::now() + wait;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let Ok(next) = timeout(remaining, self.next_packet()).await else {
                return Ok(None);
            };
            match next {
                Some(Ok(UcPacket::ZM {
                    ap,
                    compressed_payload,
                    ..
                })) => {
                    // Lobby endpoints answer with device/MIDI lists; only a
                    // device sends a parameter tree.
                    let params = params_from_zm(&compressed_payload).unwrap_or_default();
                    if !params.is_empty() && accept.contains(&ap.a) {
                        self.set_device_endpoint(ap.a);
                        self.known = params
                            .iter()
                            .filter_map(|p| Some((p.path.clone(), p.value.as_f64()? as f32)))
                            .collect();
                        self.state = Some(params);
                        return Ok(Some(ap.a));
                    }
                }
                Some(Ok(other)) => {
                    if self.trace {
                        print_packet(&other, false);
                    }
                }
                Some(Err(e)) => return Err(e),
                None => return Err(Error::new(ErrorKind::ConnectionAborted, "stream ended")),
            }
        }
    }

    /// Set any numeric parameter, e.g. `main/ch1/hardwareMute` to `1.0`.
    pub async fn set_param(&mut self, name: &str, value: f32) -> std::io::Result<()> {
        let ap = self.device_ap()?;
        self.send(UcPacket::PV(ap, name.to_string(), value)).await
    }

    /// Set a boolean parameter (`1.0` on, `0.0` off).
    pub async fn set_bool(&mut self, name: &str, on: bool) -> std::io::Result<()> {
        self.set_param(name, if on { 1.0 } else { 0.0 }).await
    }

    /// Set a parameter and wait for the device to echo it back. Returns the
    /// echoed value.
    ///
    /// The device only echoes a PV that changes the value, so when the state
    /// from `subscribe` already holds `value` this returns it without waiting.
    pub async fn set_param_confirmed(
        &mut self,
        name: &str,
        value: f32,
        wait: Duration,
    ) -> std::io::Result<f32> {
        self.set_param(name, value).await?;
        if self.known.get(name) == Some(&value) {
            return Ok(value);
        }

        let deadline = Instant::now() + wait;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let next = timeout(remaining, self.next_packet()).await.map_err(|_| {
                Error::new(
                    ErrorKind::TimedOut,
                    format!("device did not echo {name} within {wait:?}"),
                )
            })?;
            match next {
                Some(Ok(UcPacket::PV(_, echoed, v))) if echoed == name => {
                    self.known.insert(echoed, v);
                    return Ok(v);
                }
                Some(Ok(other)) => {
                    if self.trace {
                        print_packet(&other, false);
                    }
                }
                Some(Err(e)) => return Err(e),
                None => return Err(Error::new(ErrorKind::ConnectionAborted, "stream ended")),
            }
        }
    }

    pub async fn ch1_mute(&mut self, mute: bool) -> std::io::Result<()> {
        self.set_bool(crate::params::CH1_MUTE, mute).await
    }

    pub async fn ch1_volume(&mut self, volume: f32) -> std::io::Result<()> {
        self.set_param(crate::params::CH1_VOLUME, volume).await
    }

    /// Software mute of the main bus (not exposed in the UC window).
    pub async fn main_mute(&mut self, mute: bool) -> std::io::Result<()> {
        self.set_bool(crate::params::MAIN_MUTE, mute).await
    }

    /// The mute the physical button on the device toggles.
    pub async fn hardware_mute(&mut self, mute: bool) -> std::io::Result<()> {
        self.set_bool(crate::params::HARDWARE_MUTE, mute).await
    }

    /// Next packet from the device. `None` means the connection is gone
    /// (closed by the peer, or the framing got out of sync).
    pub async fn next_packet(&mut self) -> Option<std::io::Result<UcPacket>> {
        self.reader.next().await
    }

    /// Wait for the `Synchronize` state dump the device sends after a
    /// subscription and return it as flat `path = value` parameters.
    pub async fn wait_for_state(&mut self, wait: Duration) -> std::io::Result<Vec<Param>> {
        if let Some(state) = self.state.take() {
            return Ok(state);
        }
        let deadline = Instant::now() + wait;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let next = timeout(remaining, self.next_packet())
                .await
                .map_err(|_| Error::new(ErrorKind::TimedOut, "no state dump received"))?;
            match next {
                Some(Ok(UcPacket::ZM {
                    compressed_payload, ..
                })) => {
                    let params = params_from_zm(&compressed_payload)?;
                    // The device sends several ZMs; only the Synchronize one
                    // carries the parameter tree.
                    if !params.is_empty() {
                        return Ok(params);
                    }
                }
                Some(Ok(other)) => {
                    if self.trace {
                        print_packet(&other, false);
                    }
                }
                Some(Err(e)) => return Err(e),
                None => return Err(Error::new(ErrorKind::ConnectionAborted, "stream ended")),
            }
        }
    }

    /// Print everything the device sends until the connection drops.
    pub async fn read_response(&mut self) {
        while let Some(data) = self.next_packet().await {
            match data {
                Ok(packet) => print_packet(&packet, false),
                Err(e) => {
                    println!("Packet parsing failed! - {}", e);
                    break;
                }
            }
        }
    }
}
