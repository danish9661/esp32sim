//! The native host-side RADIUS authenticator client (RFC 2865/3579/2548): it wraps the
//! EAP packets the enterprise access point passes through (`StationLink`'s radius queue)
//! into Access-Requests to a `HOST:PORT` RADIUS server, unwraps the answers, and hands the
//! PMK from an Access-Accept's MPPE-Send-Key (the first 32 bytes of the MSK) back to the
//! access point. The browser build has no sockets: there the same packet queue is the
//! contract (`esp32sim_wifi_radius*` in `wasm/src/s3.rs`), and a gateway outside the
//! emulator speaks RADIUS to a real server. This client is therefore compiled but never
//! constructed on wasm32 (its stub `parse_spec` says so).
//!
//! One EAP session at a time (the virtual access point serves one station), requests are
//! retransmitted on the emulated clock (2 s, five tries), and timeouts or a Reject end the
//! session with an EAP-Failure to the supplicant.

#[cfg(not(target_arch = "wasm32"))]
use std::collections::VecDeque;

/// Retransmit / give-up times on the emulated clock.
#[cfg(not(target_arch = "wasm32"))]
const RETRY_US: u64 = 2_000_000;
#[cfg(not(target_arch = "wasm32"))]
const TRIES_MAX: u8 = 5;
/// The longest EAP packet a RADIUS EAP-Message attribute stream carries here (the 802.11
/// payload an EAPOL-EAP frame can hold is smaller; the bound only refuses absurd input).
pub const EAP_PACKET_MAX: usize = 2048;

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::*;
    use esp_periph::crypto::{hmac_md5, md5, sha256};
    use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};

    struct Pending {
        packet: Vec<u8>,
        id: u8,
        authenticator: [u8; 16],
        eap: Vec<u8>,
        sent_us: u64,
        tries: u8,
    }

    pub struct RadiusClient {
        socket: UdpSocket,
        server: SocketAddr,
        secret: Vec<u8>,
        identifier: u8,
        pending: Option<Pending>,
        state: Vec<u8>,
        queue: VecDeque<Vec<u8>>,
        user_name: Option<Vec<u8>>,
        counter: u64,
        log: bool,
    }

    /// What one poll produced for the station: EAP packets to hand it, and a PMK to deliver.
    #[derive(Default)]
    pub struct RadiusPoll {
        pub to_sta: Vec<Vec<u8>>,
        pub pmk: Option<[u8; 32]>,
    }

    /// One verified RADIUS response, unwrapped.
    struct ParsedResponse {
        code: u8,
        eap: Vec<u8>,
        state: Vec<u8>,
        pmk: Option<[u8; 32]>,
    }

    impl RadiusClient {
        /// `HOST:PORT,secret=SECRET`: the RADIUS server and the shared secret (1 to 64 bytes
        /// of the printable ASCII a RADIUS secret is made of). The host is resolved now.
        pub fn parse_spec(spec: &str, log: bool) -> Result<Self, String> {
            // `HOST:PORT,secret=SECRET`: the first comma-separated token is the address
            // (a host name holds no comma), the rest are key=value options.
            let mut parts = spec.split(',');
            let addr = parts.next().unwrap_or("").trim().to_string();
            if addr.is_empty() || addr.contains('=') {
                return Err("a RADIUS spec starts with HOST:PORT, then ,secret=SECRET".into());
            }
            let mut secret: Option<String> = None;
            for entry in parts {
                let (key, value) = entry.split_once('=').ok_or_else(|| format!("invalid RADIUS option '{entry}': expected secret=SECRET"))?;
                match key {
                    "secret" => secret = Some(value.to_string()),
                    _ => return Err(format!("unknown RADIUS option '{key}'")),
                }
            }
            let secret = secret.ok_or("a RADIUS spec needs secret=SECRET")?;
            if secret.is_empty() || secret.len() > 64 || !secret.is_ascii() {
                return Err("the RADIUS secret must be 1 to 64 ASCII bytes".into());
            }
            let server = addr.to_socket_addrs().map_err(|e| format!("cannot resolve '{addr}': {e}"))?
                .next().ok_or_else(|| format!("cannot resolve '{addr}': no address"))?;
            let socket = UdpSocket::bind("0.0.0.0:0").map_err(|e| format!("cannot bind a UDP socket: {e}"))?;
            socket.set_nonblocking(true).map_err(|e| format!("cannot make the UDP socket non-blocking: {e}"))?;
            Ok(RadiusClient { socket, server, secret: secret.into_bytes(), identifier: 0, pending: None,
                              state: Vec::new(), queue: VecDeque::new(), user_name: None, counter: 0, log })
        }

        fn note(&self, s: &str) { if self.log { eprintln!("[radius] {s}"); } }

        /// Queue one EAP packet from the supplicant.
        pub fn enqueue(&mut self, eap: Vec<u8>) { self.queue.push_back(eap); }

        fn mac_text(mac: &[u8; 6]) -> String {
            mac.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(":")
        }

        fn attr(out: &mut Vec<u8>, ty: u8, value: &[u8]) {
            out.push(ty);
            out.push((value.len() + 2) as u8);
            out.extend_from_slice(value);
        }

        fn build_request(&mut self, eap: &[u8], sta: &[u8; 6], bssid: &[u8; 6]) -> Pending {
            // User-Name from an EAP Response/Identity (code 2, type 1)
            if eap.len() >= 5 && eap[0] == 2 && eap[4] == 1 {
                let n = u16::from_be_bytes([eap[2], eap[3]]) as usize;
                if n >= 5 && n <= eap.len() { self.user_name = Some(eap[5..n].to_vec()); }
            }
            let id = self.identifier;
            self.identifier = self.identifier.wrapping_add(1);
            self.counter += 1;
            let mut binding = self.secret.clone();
            binding.extend_from_slice(&self.counter.to_le_bytes());
            binding.extend_from_slice(eap);
            binding.push(id);
            let mut authenticator = [0u8; 16];
            authenticator.copy_from_slice(&sha256(&binding)[..16]);
            let mut attrs: Vec<u8> = Vec::new();
            if let Some(name) = &self.user_name { if !name.is_empty() { Self::attr(&mut attrs, 1, name); } }
            Self::attr(&mut attrs, 31, Self::mac_text(sta).as_bytes());       // Calling-Station-Id
            Self::attr(&mut attrs, 30, Self::mac_text(bssid).as_bytes());     // Called-Station-Id
            Self::attr(&mut attrs, 61, &19u32.to_be_bytes());                 // NAS-Port-Type: wireless
            Self::attr(&mut attrs, 5, &1u32.to_be_bytes());                   // NAS-Port
            for chunk in eap.chunks(253) { Self::attr(&mut attrs, 79, chunk); }   // EAP-Message
            if !self.state.is_empty() { let st = self.state.clone(); Self::attr(&mut attrs, 33, &st); }
            attrs.extend_from_slice(&[80, 18]);
            attrs.extend_from_slice(&[0u8; 16]);                             // Message-Authenticator
            let ma_at = 20 + attrs.len() - 16;
            let mut packet = vec![1, id];
            packet.extend_from_slice(&((20 + attrs.len()) as u16).to_be_bytes());
            packet.extend_from_slice(&authenticator);
            packet.extend_from_slice(&attrs);
            let ma = hmac_md5(&self.secret, &[&packet[..]]);
            packet[ma_at..ma_at + 16].copy_from_slice(&ma);
            Pending { packet, id, authenticator, eap: eap.to_vec(), sent_us: 0, tries: 0 }
        }

        fn send_pending(&mut self, now_us: u64) {
            let Some(p) = &mut self.pending else { return };
            p.sent_us = now_us;
            p.tries += 1;
            let (pkt, server, id) = (p.packet.clone(), self.server, p.id);
            match self.socket.send_to(&pkt, server) {
                Ok(_) => if self.log { eprintln!("[radius] Access-Request id {id} sent ({} bytes)", pkt.len()) },
                Err(e) => self.note(&format!("Access-Request send failed: {e}")),
            }
        }

        /// Decrypt an MPPE key attribute (RFC 2548): salt || encrypted, the key stream from
        /// MD5(secret || request authenticator) chained over the previous ciphertext block.
        fn mppe_decrypt(&self, value: &[u8], request_authenticator: &[u8; 16]) -> Option<Vec<u8>> {
            if value.len() < 2 { return None; }
            let enc = &value[2..];
            let mut out = Vec::with_capacity(enc.len());
            let mut prev: Vec<u8> = Vec::new();
            for (i, chunk) in enc.chunks(16).enumerate() {
                let mut binding = self.secret.clone();
                if i == 0 { binding.extend_from_slice(request_authenticator); } else { binding.extend_from_slice(&prev); binding.extend_from_slice(request_authenticator); }
                let stream = md5(&binding);
                out.extend(chunk.iter().zip(&stream).map(|(c, s)| c ^ s));
                prev = chunk.to_vec();
            }
            Some(out)
        }

        /// Verify a response and unwrap it. `Some` only for the pending request's identifier.
        fn parse_response(&self, buf: &[u8], pending: &Pending) -> Option<ParsedResponse> {
            if buf.len() < 20 { return None; }
            let (code, id) = (buf[0], buf[1]);
            let len = u16::from_be_bytes([buf[2], buf[3]]) as usize;
            if len < 20 || len > buf.len() || id != pending.id { return None; }
            if !matches!(code, 2 | 3 | 11) { return None; }
            let buf = &buf[..len];
            // Response Authenticator = MD5(code||id||len||request-auth||attrs||secret)
            let mut binding = Vec::with_capacity(4 + 20 + (len - 20) + self.secret.len());
            binding.extend_from_slice(&buf[..4]);
            binding.extend_from_slice(&pending.authenticator);
            binding.extend_from_slice(&buf[20..]);
            binding.extend_from_slice(&self.secret);
            if md5(&binding)[..] != buf[4..20] { self.note("response authenticator mismatch: dropped"); return None; }
            // attributes
            let mut eap: Vec<u8> = Vec::new();
            let mut state: Vec<u8> = Vec::new();
            let mut mppe_send: Option<Vec<u8>> = None;
            let mut i = 20usize;
            let mut ma_at: Option<usize> = None;
            while i + 2 <= len {
                let (ty, l) = (buf[i], buf[i + 1] as usize);
                if l < 2 || i + l > len { break; }
                let value = &buf[i + 2..i + l];
                match ty {
                    79 => eap.extend_from_slice(value),
                    33 => state = value.to_vec(),
                    16 => mppe_send = self.mppe_decrypt(value, &pending.authenticator),
                    80 => ma_at = Some(i + 2),
                    _ => {}
                }
                i += l;
            }
            if let Some(at) = ma_at {
                let mut probe = buf.to_vec();
                probe[at..at + 16].fill(0);
                // RFC 3579 s3.2: a response's Message-Authenticator is computed with the
                // Request Authenticator in the Authenticator field, not the response's
                probe[4..20].copy_from_slice(&pending.authenticator);
                if hmac_md5(&self.secret, &[&probe[..]]) != buf[at..at + 16] {
                    self.note("message authenticator mismatch: dropped");
                    return None;
                }
            }
            let pmk = if code == 2 { mppe_send.and_then(|k| k.get(..32).and_then(|s| s.try_into().ok())) } else { None };
            Some(ParsedResponse { code, eap, state, pmk })
        }

        /// One poll: send the next queued EAP packet if idle, collect the responses
        /// waiting, and retransmit or fail a timed-out request (on the emulated clock).
        pub fn poll(&mut self, now_us: u64, sta: &[u8; 6], bssid: &[u8; 6]) -> RadiusPoll {
            let mut out = RadiusPoll::default();
            if self.pending.is_none() {
                if let Some(eap) = self.queue.pop_front() {
                    let mut p = self.build_request(&eap, sta, bssid);
                    p.sent_us = now_us;
                    self.pending = Some(p);
                    self.send_pending(now_us);
                }
            }
            let mut buf = [0u8; 4096];
            loop {
                match self.socket.recv_from(&mut buf) {
                    Ok((n, _from)) => {
                        let Some(pending) = self.pending.as_ref() else { break };
                        let Some(ParsedResponse { code, eap, state, pmk }) = self.parse_response(&buf[..n], pending) else { continue };
                        self.note(&format!("response code {} id {}", code, pending.id));
                        let pend_eap_id = pending.eap.get(1).copied().unwrap_or(0);
                        self.pending = None;
                        self.state = state;
                        if !eap.is_empty() { out.to_sta.push(eap); }
                        match code {
                            2 => match pmk {
                                Some(p) => out.pmk = Some(p),
                                None => self.note("Access-Accept without an MPPE-Send-Key: no PMK"),
                            },
                            3 => {
                                if out.to_sta.is_empty() {
                                    out.to_sta.push(vec![4, pend_eap_id, 0, 4]);
                                }
                                self.state.clear();
                                self.user_name = None;
                            }
                            _ => {} // challenge: conversation continues with the next queued packet
                        }
                        break;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(e) => { self.note(&format!("recv failed: {e}")); break; }
                }
            }
            if let Some(p) = &self.pending {
                if now_us >= p.sent_us.saturating_add(RETRY_US) {
                    if p.tries >= TRIES_MAX {
                        let p = self.pending.take().unwrap();
                        self.note(&format!("request id {} timed out after {} tries: EAP-Failure", p.id, p.tries));
                        self.state.clear();
                        self.user_name = None;
                        out.to_sta.push(vec![4, p.eap.get(1).copied().unwrap_or(0), 0, 4]);
                    } else {
                        self.send_pending(now_us);
                    }
                }
            }
            out
        }
    }

    impl std::fmt::Debug for RadiusClient {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "RadiusClient({})", self.server)
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use native::{RadiusClient, RadiusPoll};

#[cfg(target_arch = "wasm32")]
mod stub {
    /// No sockets in the browser: the packet-level contract replaces this client.
    #[derive(Debug)]
    pub struct RadiusClient;
    #[derive(Default, Debug)]
    pub struct RadiusPoll { pub to_sta: Vec<Vec<u8>>, pub pmk: Option<[u8; 32]> }
    impl RadiusClient {
        pub fn parse_spec(_spec: &str, _log: bool) -> Result<Self, String> {
            Err("the RADIUS client needs sockets; in the browser the host speaks RADIUS through esp32sim_wifi_radius*".into())
        }
        pub fn enqueue(&mut self, _eap: Vec<u8>) {}
        pub fn poll(&mut self, _now_us: u64, _sta: &[u8; 6], _bssid: &[u8; 6]) -> RadiusPoll { RadiusPoll::default() }
    }
}

#[cfg(target_arch = "wasm32")]
pub use stub::{RadiusClient, RadiusPoll};

#[cfg(test)]
mod tests {
    use super::*;
    use esp_periph::crypto::md5;

    #[test]
    fn mppe_and_message_authenticator_roundtrip() {
        // Build a response the way a server does (RFC 2548 encryption + RFC 3579
        // Message-Authenticator + Response Authenticator) and check the client unwraps it.
        #[cfg(not(target_arch = "wasm32"))]
        {
            let server = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
            let addr = server.local_addr().unwrap();
            let spec = format!("{addr},secret=testing-secret");
            let mut client = RadiusClient::parse_spec(&spec, false).unwrap();
            let sta = [2, 0x53, 0x54, 0x41, 0, 1];
            let ap = [2, 0x53, 0x49, 0x4d, 0, 1];
            let eap_identity = vec![2, 7, 0, 10, 1, b'b', b'o', b'b', b'@', b'x'];
            client.enqueue(eap_identity.clone());
            let mut out = client.poll(0, &sta, &ap);
            assert!(out.to_sta.is_empty() && out.pmk.is_none());
            server.set_read_timeout(Some(std::time::Duration::from_secs(2))).unwrap();
            let mut buf = [0u8; 4096];
            let (n, from) = server.recv_from(&mut buf).unwrap();
            let req = &buf[..n];
            assert_eq!(req[0], 1);
            let req_auth: [u8; 16] = req[4..20].try_into().unwrap();
            let secret = b"testing-secret";
            let mut i = 20usize;
            let mut req_eap = Vec::new();
            while i + 2 <= req.len() {
                let (ty, l) = (req[i], req[i + 1] as usize);
                if ty == 79 { req_eap.extend_from_slice(&req[i + 2..i + l]); }
                if ty == 80 {
                    let mut probe = req.to_vec();
                    probe[i + 2..i + 18].fill(0);
                    assert_eq!(esp_periph::crypto::hmac_md5(secret, &[&probe[..]])[..], req[i + 2..i + 18]);
                }
                i += l;
            }
            assert_eq!(req_eap, eap_identity);
            // build Access-Accept: EAP-Success + MPPE-Send-Key(MSK[0..32]) + Recv-Key(MSK[32..64])
            let msk: Vec<u8> = (0..64u8).collect();
            let mppe = |value: &[u8]| -> Vec<u8> {
                let salt = [0x12u8, 0x34];
                let mut enc = salt.to_vec();
                let mut prev: Vec<u8> = Vec::new();
                for (idx, chunk) in value.chunks(16).enumerate() {
                    let stream = if idx == 0 {
                        let mut b = secret.to_vec();
                        b.extend_from_slice(&req_auth);
                        md5(&b)
                    } else {
                        let mut b = secret.to_vec();
                        b.extend_from_slice(&prev);
                        b.extend_from_slice(&req_auth);
                        md5(&b)
                    };
                    let c: Vec<u8> = chunk.iter().zip(&stream).map(|(p, s)| p ^ s).collect();
                    enc.extend_from_slice(&c);
                    prev = c;
                }
                enc
            };
            let mut attrs: Vec<u8> = Vec::new();
            let add = |attrs: &mut Vec<u8>, ty: u8, v: &[u8]| { attrs.push(ty); attrs.push((v.len() + 2) as u8); attrs.extend_from_slice(v); };
            add(&mut attrs, 79, &[3, 7, 0, 4]);
            add(&mut attrs, 16, &mppe(&msk[..32]));
            add(&mut attrs, 17, &mppe(&msk[32..]));
            attrs.extend_from_slice(&[80, 18]);
            attrs.extend_from_slice(&[0u8; 16]);
            let ma_at = 20 + attrs.len() - 16;
            let mut resp = vec![2, req[1]];
            resp.extend_from_slice(&((20 + attrs.len()) as u16).to_be_bytes());
            resp.extend_from_slice(&[0u8; 16]);
            resp.extend_from_slice(&attrs);
            resp[4..20].copy_from_slice(&req_auth);
            let ma = esp_periph::crypto::hmac_md5(secret, &[&resp[..]]);
            resp[ma_at..ma_at + 16].copy_from_slice(&ma);
            let mut binding = resp[..4].to_vec();
            binding.extend_from_slice(&req_auth);
            binding.extend_from_slice(&resp[20..]);
            binding.extend_from_slice(secret);
            resp[4..20].copy_from_slice(&md5(&binding));
            server.send_to(&resp, from).unwrap();
            out = client.poll(1_000, &sta, &ap);
            assert_eq!(out.to_sta, vec![vec![3, 7, 0, 4]]);
            assert_eq!(out.pmk.unwrap()[..], msk[..32]);
        }
        #[cfg(target_arch = "wasm32")]
        { assert!(RadiusClient::parse_spec("127.0.0.1:1812,secret=x", false).is_err()); }
    }
}
