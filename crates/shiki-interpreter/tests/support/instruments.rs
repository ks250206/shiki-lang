//! Mock instruments on one TCP stream: SCPI, Modbus TCP, MQTT 3.1.1 and
//! OPC UA. The native tests of `shiki-cli` use them too.
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    time::Duration,
};

fn limit(stream: &TcpStream) {
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
}

/// An oscilloscope with two errors in its queue.
pub fn scpi(mut stream: TcpStream) {
    limit(&stream);
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut errs = vec![
        "-113,\"Undefined header\"\n",
        "-222,\"Data out of range\"\n",
        "0,\"No error\"\n",
    ];
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).unwrap();
        if n == 0 {
            break;
        }
        let cmd = line.trim();
        match cmd {
            "*IDN?" => {
                stream
                    .write_all(b"Rigol Technologies,DS1054Z,DS1ZA12345,00.04.04\n")
                    .unwrap();
            }
            "*RST" => {}
            "*OPC?" => stream.write_all(b"1\n").unwrap(),
            "MEAS:VOLT:DC?" => stream.write_all(b"+1.2345E+01\n").unwrap(),
            "SYST:ERR?" => {
                let next = if errs.is_empty() {
                    "0,\"No error\"\n"
                } else {
                    errs.remove(0)
                };
                stream.write_all(next.as_bytes()).unwrap();
            }
            "TRAC:DATA?" => {
                // Binary block containing 0x0A, 0x0D, 0x00, 0xFF!
                let payload = [0u8, 10, 13, 255, 1, 2, 3, 4, 5, 6, 7, 8];
                let hdr = format!("#2{}", payload.len());
                stream.write_all(hdr.as_bytes()).unwrap();
                stream.write_all(&payload).unwrap();
                stream.write_all(b"\n").unwrap();
            }
            _ => stream.write_all(b"-100,\"Command error\"\n").unwrap(),
        }
        stream.flush().unwrap();
    }
}

/// A server with 16 coils and 8 holding registers.
pub fn modbus(mut stream: TcpStream) {
    limit(&stream);
    let mut coils = [false; 16];
    let discrete = [true, false, true, false];
    let mut holding: [u16; 8] = [10, 20, 30, 40, 50, 60, 70, 80];
    let input: [u16; 4] = [500, 600, 700, 800];
    loop {
        let mut hdr = [0u8; 7];
        if stream.read_exact(&mut hdr).is_err() {
            break;
        }
        let tid = u16::from_be_bytes([hdr[0], hdr[1]]);
        let len = u16::from_be_bytes([hdr[4], hdr[5]]) as usize;
        let uid = hdr[6];
        let mut pdu = vec![0u8; len - 1];
        stream.read_exact(&mut pdu).unwrap();
        let fc = pdu[0];
        let resp_pdu: Vec<u8> = match fc {
            1 | 2 => {
                let start = u16::from_be_bytes([pdu[1], pdu[2]]) as usize;
                let count = u16::from_be_bytes([pdu[3], pdu[4]]) as usize;
                let src: &[bool] = if fc == 1 { &coils } else { &discrete };
                if start + count > src.len() {
                    vec![fc | 0x80, 0x02]
                } else {
                    let bc = count.div_ceil(8);
                    let mut out = vec![fc, bc as u8];
                    for b in 0..bc {
                        let mut byte = 0u8;
                        for bit in 0..8 {
                            let idx = b * 8 + bit;
                            if idx < count && src[start + idx] {
                                byte |= 1 << bit;
                            }
                        }
                        out.push(byte);
                    }
                    out
                }
            }
            3 | 4 => {
                let start = u16::from_be_bytes([pdu[1], pdu[2]]) as usize;
                let count = u16::from_be_bytes([pdu[3], pdu[4]]) as usize;
                let src: &[u16] = if fc == 3 { &holding } else { &input };
                if start + count > src.len() {
                    vec![fc | 0x80, 0x02]
                } else {
                    let mut out = vec![fc, (count * 2) as u8];
                    for v in &src[start..start + count] {
                        out.extend_from_slice(&v.to_be_bytes());
                    }
                    out
                }
            }
            5 => {
                let a = u16::from_be_bytes([pdu[1], pdu[2]]) as usize;
                let val = u16::from_be_bytes([pdu[3], pdu[4]]);
                coils[a] = val == 0xFF00;
                pdu.clone()
            }
            6 => {
                let a = u16::from_be_bytes([pdu[1], pdu[2]]) as usize;
                let val = u16::from_be_bytes([pdu[3], pdu[4]]);
                holding[a] = val;
                pdu.clone()
            }
            15 => {
                let start = u16::from_be_bytes([pdu[1], pdu[2]]) as usize;
                let count = u16::from_be_bytes([pdu[3], pdu[4]]) as usize;
                for i in 0..count {
                    coils[start + i] = ((pdu[6 + i / 8] >> (i % 8)) & 1) != 0;
                }
                pdu[0..5].to_vec()
            }
            16 => {
                let start = u16::from_be_bytes([pdu[1], pdu[2]]) as usize;
                let count = u16::from_be_bytes([pdu[3], pdu[4]]) as usize;
                for i in 0..count {
                    holding[start + i] = u16::from_be_bytes([pdu[6 + i * 2], pdu[7 + i * 2]]);
                }
                pdu[0..5].to_vec()
            }
            _ => vec![fc | 0x80, 0x01],
        };
        let mut reply = Vec::with_capacity(7 + resp_pdu.len());
        reply.extend_from_slice(&tid.to_be_bytes());
        reply.extend_from_slice(&0u16.to_be_bytes());
        reply.extend_from_slice(&((1 + resp_pdu.len()) as u16).to_be_bytes());
        reply.push(uid);
        reply.extend_from_slice(&resp_pdu);
        stream.write_all(&reply).unwrap();
        stream.flush().unwrap();
    }
}

fn read_mqtt_packet<R: Read>(r: &mut R) -> Option<(u8, Vec<u8>)> {
    let mut head = [0u8; 1];
    if r.read_exact(&mut head).is_err() {
        return None;
    }
    let mut mult: usize = 1;
    let mut rem: usize = 0;
    for _ in 0..4 {
        let mut b = [0u8; 1];
        r.read_exact(&mut b).unwrap();
        rem += ((b[0] & 0x7F) as usize) * mult;
        if (b[0] & 0x80) == 0 {
            break;
        }
        mult *= 128;
    }
    let mut body = vec![0u8; rem];
    r.read_exact(&mut body).unwrap();
    Some((head[0], body))
}

/// A broker that sends a subscriber its own messages.
pub fn mqtt(mut stream: TcpStream) {
    limit(&stream);
    let mut subscribed = false;
    while let Some((head, body)) = read_mqtt_packet(&mut stream) {
        let pkt_type = head >> 4;
        match pkt_type {
            1 => {
                // CONNECT -> CONNACK Accepted
                stream.write_all(&[0x20, 0x02, 0x00, 0x00]).unwrap();
                stream.flush().unwrap();
            }
            3 => {
                // PUBLISH
                let qos = (head >> 1) & 3;
                let tlen = u16::from_be_bytes([body[0], body[1]]) as usize;
                let topic = &body[2..2 + tlen];
                let payload = if qos == 1 {
                    let pid = u16::from_be_bytes([body[2 + tlen], body[3 + tlen]]);
                    // Reply PUBACK
                    let mut ack = vec![0x40, 0x02];
                    ack.extend_from_slice(&pid.to_be_bytes());
                    stream.write_all(&ack).unwrap();
                    &body[4 + tlen..]
                } else {
                    &body[2 + tlen..]
                };
                if subscribed {
                    // Echo back to subscriber as QoS 1 (with packet_id = 77)
                    let mut p = Vec::new();
                    p.extend_from_slice(&(topic.len() as u16).to_be_bytes());
                    p.extend_from_slice(topic);
                    p.extend_from_slice(&77u16.to_be_bytes());
                    p.extend_from_slice(payload);
                    let mut out = vec![0x32, p.len() as u8];
                    out.extend_from_slice(&p);
                    stream.write_all(&out).unwrap();
                }
                stream.flush().unwrap();
            }
            4 => {
                // PUBACK from client — ignore
            }
            8 => {
                // SUBSCRIBE -> SUBACK GrantedQoS1
                let pid = u16::from_be_bytes([body[0], body[1]]);
                subscribed = true;
                let mut ack = vec![0x90, 0x03];
                ack.extend_from_slice(&pid.to_be_bytes());
                ack.push(0x01);
                stream.write_all(&ack).unwrap();
                stream.flush().unwrap();
            }
            10 => {
                // UNSUBSCRIBE -> UNSUBACK
                let pid = u16::from_be_bytes([body[0], body[1]]);
                subscribed = false;
                let mut ack = vec![0xB0, 0x02];
                ack.extend_from_slice(&pid.to_be_bytes());
                stream.write_all(&ack).unwrap();
                stream.flush().unwrap();
            }
            12 => {
                // PINGREQ -> PINGRESP
                stream.write_all(&[0xD0, 0x00]).unwrap();
                stream.flush().unwrap();
            }
            14 => {
                // DISCONNECT
                break;
            }
            _ => break,
        }
    }
}

fn write_ua_str(buf: &mut Vec<u8>, s: Option<&str>) {
    match s {
        None => buf.extend_from_slice(&(-1i32).to_le_bytes()),
        Some(t) => {
            buf.extend_from_slice(&(t.len() as i32).to_le_bytes());
            buf.extend_from_slice(t.as_bytes());
        }
    }
}

fn read_ua_str(buf: &[u8], pos: &mut usize) -> Option<String> {
    let n = i32::from_le_bytes(buf[*pos..*pos + 4].try_into().unwrap());
    *pos += 4;
    if n < 0 {
        None
    } else {
        let s = String::from_utf8(buf[*pos..*pos + n as usize].to_vec()).unwrap();
        *pos += n as usize;
        Some(s)
    }
}

fn read_ua_node_id(buf: &[u8], pos: &mut usize) -> String {
    let enc = buf[*pos] & 0x3F;
    *pos += 1;
    match enc {
        0 => {
            let id = buf[*pos];
            *pos += 1;
            format!("i={id}")
        }
        1 => {
            let ns = buf[*pos];
            let id = u16::from_le_bytes([buf[*pos + 1], buf[*pos + 2]]);
            *pos += 3;
            if ns == 0 {
                format!("i={id}")
            } else {
                format!("ns={ns};i={id}")
            }
        }
        2 => {
            let ns = u16::from_le_bytes([buf[*pos], buf[*pos + 1]]);
            let id = u32::from_le_bytes(buf[*pos + 2..*pos + 6].try_into().unwrap());
            *pos += 6;
            if ns == 0 {
                format!("i={id}")
            } else {
                format!("ns={ns};i={id}")
            }
        }
        3 => {
            let ns = u16::from_le_bytes([buf[*pos], buf[*pos + 1]]);
            *pos += 2;
            let s = read_ua_str(buf, pos).unwrap_or_default();
            if ns == 0 {
                format!("s={s}")
            } else {
                format!("ns={ns};s={s}")
            }
        }
        _ => panic!("unexpected NodeId enc {enc}"),
    }
}

fn wrap_ua_chunk(tag: &[u8; 3], body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + body.len());
    out.extend_from_slice(tag);
    out.push(b'F');
    out.extend_from_slice(&((8 + body.len()) as u32).to_le_bytes());
    out.extend_from_slice(body);
    out
}

fn write_ua_resp_hdr(body: &mut Vec<u8>, req_handle: u32) {
    body.extend_from_slice(&0i64.to_le_bytes()); // Timestamp
    body.extend_from_slice(&req_handle.to_le_bytes());
    body.extend_from_slice(&0u32.to_le_bytes()); // Good
    body.push(0); // ServiceDiagnostics
    body.extend_from_slice(&0i32.to_le_bytes()); // StringTable
    body.extend_from_slice(&[0, 0, 0]); // AdditionalHeader
}

fn skip_ua_req_hdr(buf: &[u8], pos: &mut usize) -> u32 {
    let _ = read_ua_node_id(buf, pos); // AuthToken
    *pos += 8; // Timestamp
    let handle = u32::from_le_bytes(buf[*pos..*pos + 4].try_into().unwrap());
    *pos += 4;
    *pos += 4; // ReturnDiagnostics
    let _ = read_ua_str(buf, pos); // AuditEntryId
    *pos += 4; // TimeoutHint
    let _ = read_ua_node_id(buf, pos); // AdditionalHeader
    *pos += 1; // enc
    handle
}

/// A server without security that knows three nodes.
pub fn opcua(mut stream: TcpStream) {
    limit(&stream);
    loop {
        let mut hdr = [0u8; 8];
        if stream.read_exact(&mut hdr).is_err() {
            break;
        }
        let size = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as usize;
        let mut body = vec![0u8; size - 8];
        stream.read_exact(&mut body).unwrap();
        match &hdr[0..3] {
            b"HEL" => {
                // Echo first 20 bytes (ProtocolVersion..MaxChunkCount) as ACK
                let ack = wrap_ua_chunk(b"ACK", &body[0..20]);
                stream.write_all(&ack).unwrap();
            }
            b"OPN" => {
                let mut pos = 4; // SecureChannelId
                let policy = read_ua_str(&body, &mut pos).unwrap();
                assert_eq!(policy, "http://opcfoundation.org/UA/SecurityPolicy#None");
                let _ = read_ua_str(&body, &mut pos); // cert
                let _ = read_ua_str(&body, &mut pos); // thumbprint
                let seq = u32::from_le_bytes(body[pos..pos + 4].try_into().unwrap());
                let rid = u32::from_le_bytes(body[pos + 4..pos + 8].try_into().unwrap());
                pos += 8;
                let _ = read_ua_node_id(&body, &mut pos);
                let handle = skip_ua_req_hdr(&body, &mut pos);
                let mut resp = Vec::new();
                resp.extend_from_slice(&77u32.to_le_bytes());
                write_ua_str(&mut resp, Some(&policy));
                write_ua_str(&mut resp, None);
                write_ua_str(&mut resp, None);
                resp.extend_from_slice(&seq.to_le_bytes());
                resp.extend_from_slice(&rid.to_le_bytes());
                resp.extend_from_slice(&[1, 0, 449u16.to_le_bytes()[0], 449u16.to_le_bytes()[1]]);
                write_ua_resp_hdr(&mut resp, handle);
                resp.extend_from_slice(&0u32.to_le_bytes()); // ServerProtocolVersion
                resp.extend_from_slice(&77u32.to_le_bytes()); // ChannelId
                resp.extend_from_slice(&1u32.to_le_bytes()); // TokenId
                resp.extend_from_slice(&0i64.to_le_bytes()); // CreatedAt
                resp.extend_from_slice(&60000u32.to_le_bytes());
                write_ua_str(&mut resp, None);
                stream.write_all(&wrap_ua_chunk(b"OPN", &resp)).unwrap();
            }
            b"CLO" => break,
            b"MSG" => {
                let cid = u32::from_le_bytes(body[0..4].try_into().unwrap());
                let tid = u32::from_le_bytes(body[4..8].try_into().unwrap());
                let seq = u32::from_le_bytes(body[8..12].try_into().unwrap());
                let rid = u32::from_le_bytes(body[12..16].try_into().unwrap());
                let mut pos = 16;
                let type_id = read_ua_node_id(&body, &mut pos);
                let handle = skip_ua_req_hdr(&body, &mut pos);
                let mut resp = Vec::new();
                resp.extend_from_slice(&cid.to_le_bytes());
                resp.extend_from_slice(&tid.to_le_bytes());
                resp.extend_from_slice(&seq.to_le_bytes());
                resp.extend_from_slice(&rid.to_le_bytes());
                match type_id.as_str() {
                    "i=461" => {
                        resp.extend_from_slice(&[
                            1,
                            0,
                            464u16.to_le_bytes()[0],
                            464u16.to_le_bytes()[1],
                        ]);
                        write_ua_resp_hdr(&mut resp, handle);
                        resp.extend_from_slice(&[1, 1, 10, 0]); // SessionId ns=1;i=10
                        resp.extend_from_slice(&[1, 1, 11, 0]); // AuthToken ns=1;i=11
                    }
                    "i=467" => {
                        resp.extend_from_slice(&[
                            1,
                            0,
                            470u16.to_le_bytes()[0],
                            470u16.to_le_bytes()[1],
                        ]);
                        write_ua_resp_hdr(&mut resp, handle);
                        write_ua_str(&mut resp, None);
                        resp.extend_from_slice(&0i32.to_le_bytes());
                        resp.extend_from_slice(&0i32.to_le_bytes());
                    }
                    "i=473" => {
                        resp.extend_from_slice(&[
                            1,
                            0,
                            476u16.to_le_bytes()[0],
                            476u16.to_le_bytes()[1],
                        ]);
                        write_ua_resp_hdr(&mut resp, handle);
                    }
                    "i=631" => {
                        pos += 8 + 4; // MaxAge + TimestampsToReturn
                        let count = i32::from_le_bytes(body[pos..pos + 4].try_into().unwrap());
                        pos += 4;
                        resp.extend_from_slice(&[
                            1,
                            0,
                            634u16.to_le_bytes()[0],
                            634u16.to_le_bytes()[1],
                        ]);
                        write_ua_resp_hdr(&mut resp, handle);
                        resp.extend_from_slice(&count.to_le_bytes());
                        for _ in 0..count {
                            let nid = read_ua_node_id(&body, &mut pos);
                            pos += 4; // AttrId
                            let _ = read_ua_str(&body, &mut pos); // IndexRange
                            pos += 2; // DataEncoding ns
                            let _ = read_ua_str(&body, &mut pos); // DataEncoding name
                            match nid.as_str() {
                                "ns=2;i=1001" => {
                                    // Double 23.75
                                    resp.push(0x01); // HasValue
                                    resp.push(11); // Double
                                    resp.extend_from_slice(&23.75f64.to_le_bytes());
                                }
                                "ns=2;s=Reactor.Label" => {
                                    // String "Furnace-A"
                                    resp.push(0x01);
                                    resp.push(12); // String
                                    write_ua_str(&mut resp, Some("Furnace-A"));
                                }
                                "ns=2;i=1002" => {
                                    // Boolean true
                                    resp.push(0x01);
                                    resp.push(1);
                                    resp.push(1);
                                }
                                _ => {
                                    // BadNodeIdUnknown (0x80340000)
                                    resp.push(0x02); // HasStatusCode
                                    resp.extend_from_slice(&0x8034_0000u32.to_le_bytes());
                                }
                            }
                        }
                        resp.extend_from_slice(&0i32.to_le_bytes()); // DiagnosticInfos
                    }
                    other => panic!("unexpected service {other}"),
                }
                stream.write_all(&wrap_ua_chunk(b"MSG", &resp)).unwrap();
            }
            _ => break,
        }
        stream.flush().unwrap();
    }
}
