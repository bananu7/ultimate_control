//! The service assigns endpoint addresses per run: in a capture from
//! Universal Control 2026-11 the MIDI endpoint list was 0x66, the Revelator
//! io24 0x67 and the device list 0x68 (an older capture had the device at
//! 0x66). The driver must find the device instead of assuming an address.

use std::time::Duration;

use futures::{SinkExt, StreamExt};
use miniz_oxide::deflate::compress_to_vec_zlib;
use tokio::net::TcpListener;
use tokio_util::codec::Framed;
use ultimate_control::async_driver::{AsyncUcDriver, CLIENT_ID};
use ultimate_control::async_packet::PacketCodec;
use ultimate_control::types::{AddressPair, UcPacket};

const IO24_STATE: &[u8] = include_bytes!("fixtures/io24_synchronize.zlib");
const MIDI: u16 = 0x66;
const DEVICE: u16 = 0x67;
const DEVICES: u16 = 0x68;

fn zm(from: u16, compressed: Vec<u8>) -> UcPacket {
    UcPacket::ZM {
        ap: AddressPair {
            a: from,
            b: CLIENT_ID,
        },
        unknown: 0,
        compressed_payload: compressed,
    }
}

/// Answers subscriptions like the real service: lobby endpoints with lists,
/// the device with its state, unknown endpoints not at all. Echoes PVs sent
/// to the device; records every endpoint a PV or KA was addressed to.
async fn fake_service(listener: TcpListener, seen: tokio::sync::mpsc::Sender<UcPacket>) {
    let (sock, _) = listener.accept().await.unwrap();
    let mut framed = Framed::new(sock, PacketCodec {});
    while let Some(Ok(packet)) = framed.next().await {
        let reply = match &packet {
            UcPacket::JM(ap, json) if json.contains("Subscribe") => match ap.b {
                MIDI => Some(zm(
                    MIDI,
                    compress_to_vec_zlib(br#"{"id": "UpdateMidiEndpoints","endpointList": []}"#, 6),
                )),
                DEVICE => Some(zm(DEVICE, IO24_STATE.to_vec())),
                DEVICES => Some(zm(
                    DEVICES,
                    compress_to_vec_zlib(br#"{"id": "UpdateDevices","deviceList": []}"#, 6),
                )),
                _ => None,
            },
            // The real device stays silent when a PV does not change the
            // value; this one is only ever set to its current value below.
            UcPacket::PV(ap, name, v) if ap.b == DEVICE && name != "main/ch1/hardwareMute" => {
                Some(UcPacket::PV(
                    AddressPair {
                        a: DEVICE,
                        b: CLIENT_ID,
                    },
                    name.clone(),
                    *v,
                ))
            }
            _ => None,
        };
        if matches!(packet, UcPacket::PV(..) | UcPacket::KA(..)) {
            let _ = seen.send(packet).await;
        }
        if let Some(r) = reply {
            framed.send(r).await.unwrap();
        }
    }
}

#[tokio::test]
async fn subscribe_finds_the_device_endpoint_and_uses_it() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, mut seen) = tokio::sync::mpsc::channel(64);
    tokio::spawn(fake_service(listener, tx));

    let mut driver = AsyncUcDriver::connect(&addr.to_string()).await.unwrap();
    driver.trace = false;
    assert_eq!(driver.device_endpoint(), None);

    assert_eq!(driver.subscribe().await.unwrap(), DEVICE);
    assert_eq!(driver.device_endpoint(), Some(DEVICE));

    // the state dump received while subscribing is handed out
    let state = driver
        .wait_for_state(Duration::from_millis(100))
        .await
        .unwrap();
    assert!(state.iter().any(|p| p.path == "main/ch1/hardwareMute"));

    // commands go to the discovered endpoint
    let v = driver
        .set_param_confirmed("main/ch1/mute", 1.0, Duration::from_secs(2))
        .await
        .unwrap();
    assert_eq!(v, 1.0);

    // setting a value the device already has gets no echo, and must not
    // be reported as a timeout
    let current = state
        .iter()
        .find(|p| p.path == "main/ch1/hardwareMute")
        .and_then(|p| p.value.as_f64())
        .unwrap() as f32;
    let v = driver
        .set_param_confirmed("main/ch1/hardwareMute", current, Duration::from_secs(2))
        .await
        .unwrap();
    assert_eq!(v, current);

    // keep-alives too (sent every second once the device is known)
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let mut ka_seen = false;
    while let Ok(Some(p)) = tokio::time::timeout_at(deadline, seen.recv()).await {
        match p {
            UcPacket::PV(ap, ..) => assert_eq!(ap.b, DEVICE),
            UcPacket::KA(ap) => {
                assert_eq!(ap.b, DEVICE);
                ka_seen = true;
                break;
            }
            _ => {}
        }
    }
    assert!(ka_seen, "no keep-alive addressed to the device");
}

#[tokio::test]
async fn set_param_without_a_known_endpoint_is_an_error() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _keep = listener.accept().await.unwrap();
        tokio::time::sleep(Duration::from_secs(2)).await;
    });

    let mut driver = AsyncUcDriver::connect(&addr.to_string()).await.unwrap();
    driver.trace = false;
    let err = driver.set_param("main/ch1/mute", 1.0).await.unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::NotConnected);
}
