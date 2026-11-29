// Minimal independent H4 controller peer written in Rust. It speaks the same
// H4 framing as the WASM TCP backend but shares no JS/Python code with the
// Bumble or page-side responders. Used by ble-hci-rust-peer-proof.mjs.
use std::io::{Read, Write};
use std::net::TcpStream;

fn params_for(op: u16, p: &[u8]) -> Vec<u8> {
    match op {
        0x0c03 => vec![0],
        0x1001 => vec![0, 8, 0, 0, 8, 0xff, 0xff, 0, 0],
        0x1002 => {
            let mut v = vec![0u8; 65];
            for (octet, bits) in [(0u8, 0x20u8), (2, 0x80), (5, 0xd0), (7, 0xab), (10, 0xf0),
                (14, 0xf8), (15, 0x22), (18, 8), (22, 4), (25, 0xf7), (26, 0xff),
                (27, 0xff), (28, 8), (34, 0xf8), (35, 7), (39, 4)] {
                v[octet as usize + 1] = bits;
            }
            v
        }
        0x1003 => vec![0, 0, 0, 0, 0, 0x40, 0, 0, 0x80],
        0x1005 => vec![0, 0xfb, 0, 0, 8, 0, 0, 0],
        0x1009 => vec![0, 1, 0, 0, 0x49, 0x53, 2],
        0x2002 => vec![0, 0xfb, 0, 8],
        0x2003 => vec![0, 0x40, 0, 0, 0, 0, 0, 0, 0],
        0x2018 => vec![0, 1, 2, 3, 4, 5, 6, 7, 8],
        0x0c14 => { let mut v = vec![0u8; 249]; v },
        _ if (op & 0xfc00) == 0xfc00 => vec![1],
        _ => vec![0],
    }
}

fn frame_len(b: &[u8]) -> Option<usize> {
    match b[0] {
        1 | 3 => Some(4 + b[3] as usize),
        2 => Some(5 + ((b[3] as usize) | ((b[4] as usize) << 8))),
        4 => Some(3 + b[2] as usize),
        _ => None,
    }
}

fn main() {
    let port: u16 = std::env::args().nth(1).and_then(|s| s.parse().ok()).expect("port argument");
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect to esp32sim backend");
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let n = match stream.read(&mut chunk) { Ok(0) => break, Ok(n) => n, Err(_) => break };
        buf.extend_from_slice(&chunk[..n]);
        loop {
            if buf.is_empty() { break }
            let Some(len) = frame_len(&buf) else { panic!("bad H4 type {}", buf[0]) };
            if buf.len() < len { break }
            let packet = buf.drain(..len).collect::<Vec<u8>>();
            if packet[0] != 1 { continue }
            let op = (packet[1] as u16) | ((packet[2] as u16) << 8);
            let params = params_for(op, &packet[4..]);
            let mut event = vec![4u8, 14, (3 + params.len()) as u8, 1, packet[1], packet[2]];
            event.extend_from_slice(&params);
            stream.write_all(&event).expect("write H4 event");
        }
    }
}
