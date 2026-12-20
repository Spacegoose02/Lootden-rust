//! A small MQTT 3.1.1 client that only publishes (QoS 0) and subscribes, enough for Home
//! Assistant sensors and buttons: connect with a user name and password, a last-will "offline"
//! message, keep-alive pings. Port of the TS `integrations/mqtt.ts`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;

#[derive(Debug, Clone, Default)]
pub struct MqttOptions {
    /// mqtt://host:1883 or mqtts://host:8883
    pub url: String,
    pub username: Option<String>,
    pub password: Option<String>,
    pub client_id: String,
    pub will: Option<Will>,
    pub keep_alive_seconds: Option<u16>,
}

#[derive(Debug, Clone)]
pub struct Will {
    pub topic: String,
    pub payload: String,
    pub retain: bool,
}

fn str(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = (b.len() as u16).to_be_bytes().to_vec();
    out.extend_from_slice(b);
    out
}

/// MQTT's variable-length "remaining length".
pub fn remaining_length(mut n: usize) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let mut byte = (n % 128) as u8;
        n /= 128;
        if n > 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if n == 0 {
            return out;
        }
    }
}

fn packet(kind: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![kind];
    out.extend(remaining_length(body.len()));
    out.extend_from_slice(body);
    out
}

pub fn connect_packet(o: &MqttOptions) -> Vec<u8> {
    let mut flags = 0x02u8; // clean session
    if let Some(w) = &o.will {
        flags |= 0x04 | if w.retain { 0x20 } else { 0 };
    }
    let user = o.username.as_deref().filter(|u| !u.is_empty());
    let pass = o.password.as_deref().filter(|p| !p.is_empty());
    if user.is_some() {
        flags |= 0x80;
    }
    if pass.is_some() {
        flags |= 0x40;
    }
    let mut body = str("MQTT");
    body.extend([4, flags]);
    body.extend(o.keep_alive_seconds.unwrap_or(60).to_be_bytes());
    body.extend(str(&o.client_id));
    if let Some(w) = &o.will {
        body.extend(str(&w.topic));
        body.extend(str(&w.payload));
    }
    if let Some(u) = user {
        body.extend(str(u));
    }
    if let Some(p) = pass {
        body.extend(str(p));
    }
    packet(0x10, &body)
}

pub fn publish_packet(topic: &str, payload: &str, retain: bool) -> Vec<u8> {
    let mut body = str(topic);
    body.extend_from_slice(payload.as_bytes());
    packet(0x30 | u8::from(retain), &body)
}

fn connack_error(rc: u8) -> String {
    match rc {
        1 => "the broker doesn't speak MQTT 3.1.1".into(),
        2 => "the broker refused the client id".into(),
        3 => "the broker is unavailable".into(),
        4 => "wrong user name or password".into(),
        5 => "not authorised".into(),
        _ => format!("refused ({rc})"),
    }
}

/// What the connection hears.
#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    /// A message on a subscribed topic.
    Message(String, String),
    /// The broker closed the connection (not after [`Mqtt::close`]).
    Closed,
}

enum Out {
    Bytes(Vec<u8>),
    Close,
}

trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

/// A connected client. Dropping it closes the connection without the polite goodbye.
pub struct Mqtt {
    out: mpsc::UnboundedSender<Out>,
    alive: Arc<AtomicBool>,
    packet_id: AtomicU16,
}

async fn open(host: &str, port: u16, secure: bool) -> Result<Box<dyn Stream>, String> {
    let tcp = tokio::net::TcpStream::connect((host, port))
        .await
        .map_err(|e| e.to_string())?;
    if !secure {
        return Ok(Box::new(tcp));
    }
    use tokio_rustls::rustls;
    let roots = rustls::RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    // ring is the TLS backend already in the build (reqwest uses it); its provider is marked
    // deprecated only for lacking post-quantum key exchange, which brokers don't need.
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_root_certificates(roots)
        .with_no_client_auth();
    let name = rustls::pki_types::ServerName::try_from(host.to_string()).map_err(|e| e.to_string())?;
    let tls = tokio_rustls::TlsConnector::from(Arc::new(config))
        .connect(name, tcp)
        .await
        .map_err(|e| e.to_string())?;
    Ok(Box::new(tls))
}

impl Mqtt {
    /// Connects and waits for the broker's answer.
    pub async fn connect(o: &MqttOptions) -> Result<(Self, mpsc::UnboundedReceiver<Incoming>), String> {
        let u =
            url::Url::parse(&o.url).map_err(|_| "The broker address starts with mqtt:// or mqtts://".to_string())?;
        let secure = u.scheme() == "mqtts";
        if !secure && u.scheme() != "mqtt" {
            return Err("The broker address starts with mqtt:// or mqtts://".into());
        }
        let host = u.host_str().unwrap_or_default().trim_matches(['[', ']']).to_string();
        let port = u.port().unwrap_or(if secure { 8883 } else { 1883 });
        let mut sock = tokio::time::timeout(Duration::from_secs(15), async {
            let mut s = open(&host, port, secure).await?;
            s.write_all(&connect_packet(o)).await.map_err(|e| e.to_string())?;
            let mut ack = [0u8; 4];
            s.read_exact(&mut ack)
                .await
                .map_err(|_| "The broker closed the connection".to_string())?;
            if ack[0] != 0x20 {
                return Err("The broker answered something that isn't MQTT".to_string());
            }
            if ack[3] != 0 {
                return Err(format!("MQTT: {}", connack_error(ack[3])));
            }
            Ok(s)
        })
        .await
        .map_err(|_| "The broker didn't answer".to_string())??;
        sock.flush().await.map_err(|e| e.to_string())?;

        let (mut reader, mut writer) = tokio::io::split(sock);
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Out>();
        let (in_tx, in_rx) = mpsc::unbounded_channel();
        let alive = Arc::new(AtomicBool::new(true));
        let closing = Arc::new(AtomicBool::new(false));

        // Writes in order; pings at half the keep-alive.
        let every = Duration::from_millis(u64::from(o.keep_alive_seconds.unwrap_or(60)) * 500);
        let (w_alive, w_closing) = (alive.clone(), closing.clone());
        tokio::spawn(async move {
            let mut ping = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
            loop {
                tokio::select! {
                    msg = out_rx.recv() => match msg {
                        Some(Out::Bytes(b)) => {
                            if writer.write_all(&b).await.is_err() { break; }
                        }
                        Some(Out::Close) | None => {
                            w_closing.store(true, Ordering::SeqCst);
                            let _ = writer.write_all(&[0xe0, 0]).await;
                            let _ = writer.shutdown().await;
                            break;
                        }
                    },
                    _ = ping.tick() => {
                        if writer.write_all(&[0xc0, 0]).await.is_err() { break; }
                    }
                }
            }
            w_alive.store(false, Ordering::SeqCst);
        });

        // Reads whole packets: messages on subscribed topics; ping answers and SUBACKs are dropped.
        let r_alive = alive.clone();
        tokio::spawn(async move {
            let mut buf: Vec<u8> = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                match reader.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => buf.extend_from_slice(&chunk[..n]),
                }
                for m in read_packets(&mut buf) {
                    let _ = in_tx.send(m);
                }
            }
            r_alive.store(false, Ordering::SeqCst);
            if !closing.load(Ordering::SeqCst) {
                let _ = in_tx.send(Incoming::Closed);
            }
        });
        Ok((
            Self {
                out: out_tx,
                alive,
                packet_id: AtomicU16::new(0),
            },
            in_rx,
        ))
    }

    pub fn connected(&self) -> bool {
        self.alive.load(Ordering::SeqCst) && !self.out.is_closed()
    }

    pub fn publish(&self, topic: &str, payload: &str, retain: bool) -> Result<(), String> {
        if !self.connected() {
            return Err("Not connected to the MQTT broker".into());
        }
        self.out
            .send(Out::Bytes(publish_packet(topic, payload, retain)))
            .map_err(|_| "Not connected to the MQTT broker".to_string())
    }

    /// Subscribes (QoS 0) to topic filters such as lootden/cmd/# or a smart plug's power topic.
    pub fn subscribe(&self, filters: &[String]) {
        if !self.connected() || filters.is_empty() {
            return;
        }
        let id = self.packet_id.fetch_add(1, Ordering::SeqCst) % 65535 + 1;
        let mut body = id.to_be_bytes().to_vec();
        for f in filters {
            body.extend(str(f));
            body.push(0);
        }
        let _ = self.out.send(Out::Bytes(packet(0x82, &body)));
    }

    /// Disconnects politely (the broker doesn't send the last will).
    pub fn close(&self) {
        let _ = self.out.send(Out::Close);
    }
}

/// Takes whole packets off the front of `buf`, leaving a packet still arriving.
fn read_packets(buf: &mut Vec<u8>) -> Vec<Incoming> {
    let mut out = Vec::new();
    loop {
        if buf.len() < 2 {
            return out;
        }
        let (mut len, mut mul, mut i) = (0usize, 1usize, 1usize);
        loop {
            if i >= buf.len() {
                return out;
            }
            let b = buf[i];
            len += usize::from(b & 0x7f) * mul;
            mul *= 128;
            if b & 0x80 == 0 || i == 4 {
                break;
            }
            i += 1;
        }
        let start = i + 1;
        if buf.len() < start + len {
            return out;
        }
        if buf[0] >> 4 == 3 && len >= 2 {
            let qos = (buf[0] >> 1) & 3;
            let tl = usize::from(u16::from_be_bytes([buf[start], buf[start + 1]]));
            let topic_end = (start + 2 + tl).min(start + len);
            let topic = String::from_utf8_lossy(&buf[start + 2..topic_end]).into_owned();
            let payload_start = (topic_end + if qos > 0 { 2 } else { 0 }).min(start + len);
            let payload = String::from_utf8_lossy(&buf[payload_start..start + len]).into_owned();
            out.push(Incoming::Message(topic, payload));
        }
        buf.drain(..start + len);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_mqtt_packets() {
        assert_eq!(remaining_length(0), [0]);
        assert_eq!(remaining_length(321), [0xc1, 0x02]);
        let c = connect_packet(&MqttOptions {
            url: "mqtt://x".into(),
            client_id: "id".into(),
            username: Some("u".into()),
            password: Some("p".into()),
            will: Some(Will {
                topic: "t".into(),
                payload: "offline".into(),
                retain: true,
            }),
            keep_alive_seconds: None,
        });
        assert_eq!(c[0], 0x10);
        assert_eq!(&c[2..8], b"\x00\x04MQTT");
        assert_eq!(c[9], 0x80 | 0x40 | 0x20 | 0x04 | 0x02);
        assert_eq!(
            publish_packet("a/b", "hi", true),
            [0x31, 7, 0, 3, 0x61, 0x2f, 0x62, 0x68, 0x69]
        );
    }

    #[test]
    fn reads_messages_in_pieces() {
        let mut p = publish_packet("a/b", "hi", false);
        let tail = p.split_off(4);
        let mut buf = p;
        assert!(read_packets(&mut buf).is_empty());
        buf.extend(tail);
        buf.extend([0xd0, 0]);
        assert_eq!(read_packets(&mut buf), [Incoming::Message("a/b".into(), "hi".into())]);
        assert!(buf.is_empty());
    }
}
