#![cfg(not(target_family = "wasm"))]
//! Hardware-free and loopback integration tests for ADR 0103 instrument and
//! industrial protocols: std.scpi, std.modbus, std.mqtt, std.opcua, and
//! policy-enforced Tcp.connect_tls / Serial / Network boundaries.
use serde_json::{Value, json};
use shiki_interpreter::{Policy, check};
use shiki_syntax::load;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    sync::Arc,
    thread,
    time::Duration,
};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{
        ServerConfig,
        pki_types::{CertificateDer, PrivatePkcs8KeyDer},
    },
};

fn run_shiki(source: &str, policy_val: Value) -> String {
    let program = load(source, |_, _| Err(std::io::ErrorKind::NotFound.into()))
        .unwrap_or_else(|d| panic!("load failed: {d:?}"));
    let policy: Policy = serde_json::from_value(policy_val).unwrap();
    let mut out = vec![];
    check(&program)
        .unwrap_or_else(|d| {
            panic!(
                "check failed: {d:?} near {:?}",
                source.get(d.span.start.saturating_sub(20)..d.span.end.min(source.len()))
            )
        })
        .run_with(&mut out, &policy)
        .unwrap_or_else(|d| panic!("run failed: {d:?}"));
    String::from_utf8(out).unwrap()
}

// ---------------------------------------------------------------- SCPI tests

#[test]
fn scpi_mock_effects_units_binary_usbtmc_and_injection_rejection() {
    let src = r##"
import std.scpi

fn run_pure() -> Result[Unit, String] {
  // 1. Strict SCPI command validation (injection rejection)
  assert scpi.validate_command("MEAS:VOLT:DC?")? == "MEAS:VOLT:DC?"
  assert scpi.validate_command("").is_err()
  assert scpi.validate_command("   ").is_err()
  assert scpi.validate_command("MEAS:VOLT?\n*RST").is_err()
  assert scpi.validate_command("MEAS:VOLT?\r\n*RST").is_err()
  assert scpi.validate_command("MEAS:VOLT?\r*RST").is_err()
  assert scpi.validate_command("MEAS:VOLT?\u{0}*RST").is_err()
  assert scpi.validate_command("MEAS:VOLT?\u{1b}").is_err()
  assert scpi.validate_command("MEAS:電圧?").is_err()
  assert scpi.validate_terminator("\n").is_ok()
  assert scpi.validate_terminator("\r\n").is_ok()
  assert scpi.validate_terminator("\r").is_ok()
  assert scpi.validate_terminator(";").is_err()

  // 2. IEEE 488.2 binary block round-trip & malformed rejection
  let waveform = [0, 10, 13, 35, 127, 128, 255, 42]
  let block = scpi.encode_binary_block(waveform)?
  // "#18" + 8 bytes
  assert block.len() == 11
  assert block[0] == 35 && block[1] == 49 && block[2] == 56
  assert scpi.parse_binary_block(block)? == waveform
  // Trailing CRLF allowed
  assert scpi.parse_binary_block(block.concat([13, 10]))? == waveform
  // Malformed blocks rejected
  assert scpi.parse_binary_block([35, 48, 1, 2, 10]).is_err() // #0 indefinite
  assert scpi.parse_binary_block([35, 49, 53, 1, 2]).is_err() // truncated
  assert scpi.parse_binary_block([65, 49, 49, 1]).is_err()    // missing '#'
  assert scpi.parse_binary_block(block.concat([65])).is_err() // non-CRLF trailing byte

  // 3. USBTMC 1.0 framing round-trip & bTag validation
  let out_frame = scpi.usbtmc_encode_dev_dep_msg_out(7, [42, 73, 68, 78, 63], true)?
  // 12 header + 5 payload + 3 padding = 20 bytes (multiple of 4)
  assert out_frame.len() == 20
  assert out_frame[0] == 1 && out_frame[1] == 7 && out_frame[2] == 248 && out_frame[4] == 5 && out_frame[8] == 1
  let req_in = scpi.usbtmc_encode_request_dev_dep_msg_in(7, 256, Some(10))?
  assert req_in.len() == 12 && req_in[0] == 2 && req_in[8] == 2 && req_in[9] == 10
  // Simulated DEV_DEP_MSG_IN frame with MsgID=2, bTag=7, ~bTag=248, len=4, EOM=1
  let in_frame = [2, 7, 248, 0, 4, 0, 0, 0, 1, 0, 0, 0, 49, 46, 50, 51]
  let (decoded_payload, hdr) = scpi.usbtmc_decode_dev_dep_msg_in(in_frame, 7)?
  assert decoded_payload == [49, 46, 50, 51] && hdr.eom && hdr.btag == 7 && hdr.transfer_size == 4
  assert scpi.usbtmc_decode_dev_dep_msg_in(in_frame, 8).is_err()

  // 4. MockDevice + ScpiTransport trait + Quantity measurements
  let mut replies: Map[String, String] = Map.new()
  replies = replies.insert("*IDN?", "Keysight Technologies,34461A,MY53210001,A.02.14-02.40")
  replies = replies.insert("*OPC?", "1")
  replies = replies.insert("SYST:ERR?", "+0,\"No error\"")
  replies = replies.insert("MEAS:VOLT:DC?", "+3.305000E+00")
  replies = replies.insert("MEAS:CURR:DC?", "1.25e-3")
  replies = replies.insert("MEAS:RES?", "4700.0")
  replies = replies.insert("MEAS:FREQ?", "1.0e6")
  replies = replies.insert("MEAS:TEMP?", "25.0")
  replies = replies.insert("MEAS:POW?", "12.5")
  replies = replies.insert("FETC:ARR?", "1.0, -2.5, 3.25e1")
  let dev = scpi.mock_device(replies).with_binary("WAV:DATA?", block)

  let id = scpi.idn(dev)?
  assert id.manufacturer == "Keysight Technologies"
  assert id.model == "34461A"
  assert id.serial == "MY53210001"
  assert id.firmware == "A.02.14-02.40"
  scpi.reset(dev)?
  assert scpi.opc(dev)?
  assert scpi.drain_errors(dev, 8)?.is_empty()

  let v: Quantity[F64, Volt] = scpi.query_voltage(dev, "MEAS:VOLT:DC?")?
  assert (v.to(Milli[Volt]) - 3305.0).abs() < 1e-9
  let mv: Quantity[F64, Milli[Volt]] = scpi.query_quantity(dev, "MEAS:VOLT:DC?", fn(x: F64) { Quantity[F64, Volt](x) })?
  assert (mv.to(Milli[Volt]) - 3305.0).abs() < 1e-9
  let i: Quantity[F64, Ampere] = scpi.query_current(dev, "MEAS:CURR:DC?")?
  assert (i.to(Milli[Ampere]) - 1.25).abs() < 1e-12
  let r: Quantity[F64, Ohm] = scpi.query_resistance(dev, "MEAS:RES?")?
  assert (r.to(Kilo[Ohm]) - 4.7).abs() < 1e-12
  let f: Quantity[F64, Hz] = scpi.query_frequency(dev, "MEAS:FREQ?")?
  assert (f.to(Mega[Hz]) - 1.0).abs() < 1e-12
  let t: Quantity[F64, Celsius] = scpi.query_temperature_c(dev, "MEAS:TEMP?")?
  assert (t.to(Kelvin) - 298.15).abs() < 1e-9
  let p: Quantity[F64, Watt] = scpi.query_power(dev, "MEAS:POW?")?
  assert (p.to(Watt) - 12.5).abs() < 1e-12
  assert scpi.query_array(dev, "FETC:ARR?")? == [1.0, -2.5, 32.5]
  assert scpi.query_binary(dev, "WAV:DATA?")? == waveform

  // Injection rejected before transport runs
  assert scpi.write(dev, "*RST\nOUTP ON").is_err()
  assert scpi.query(dev, "*IDN?\r\n*RST").is_err()

  // 5. Algebraic effect handler test (ScpiQuery + ScpiWrite + ScpiQueryBytes)
  let fx_result = scpi.ScpiQuery.handle(
    fn() -> Result[(scpi.Identity, F64), String] effects { scpi.ScpiQuery } {
      let id_fx = scpi.fx_idn()?
      let volt_fx = scpi.fx_query_f64("MEAS:VOLT:DC?")?
      Ok((id_fx, volt_fx))
    },
    fn(cmd: String) -> Result[String, String] {
      if cmd == "*IDN?" { return Ok("Tektronix,MSO54,C012345,1.44") }
      if cmd == "MEAS:VOLT:DC?" { return Ok("5.0") }
      Err("unknown: " + cmd)
    },
  )?
  assert fx_result.0.manufacturer == "Tektronix" && fx_result.1 == 5.0
  assert scpi.parse_error("-113,\"Undefined header\"")? == scpi.ScpiError { code: -113, message: "Undefined header" }
  Ok(())
}

fn main() effects { Console } {
  println(run_pure())
}
"##;
    assert_eq!(run_shiki(src, json!({})), "Ok(())\n");
}

#[test]
fn scpi_async_byte_buffer_and_loopback_tcp_instrument() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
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
    });

    let src = format!(
        r#"
import std.scpi
import std.io

async fn run_all() -> Result[Unit, String] effects {{ Async, Network }} {{
  let opts = scpi.default_options()
  // 1. Pure in-memory ByteBuffer async SCPI stream (no policy needed)
  let rx = (await io.from_text("Acme,Lab1,SN99,1.0\n42.5\n"))?
  let tx = (await io.buffer())?
  let mem_id = (await scpi.stream_idn(rx, tx, opts))?
  assert mem_id.manufacturer == "Acme" && mem_id.model == "Lab1"
  let mem_v = (await scpi.stream_query_f64(rx, tx, "MEAS:VOLT?", opts))?
  assert mem_v == 42.5
  assert (await io.contents_text(tx))? == "*IDN?\nMEAS:VOLT?\n"

  // 2. Real loopback TCP mock SCPI instrument (policy-granted)
  let sock = (await scpi.tcp_connect("{addr}"))?
  defer {{ let _ = await Tcp.close(sock) }}
  let id = (await scpi.stream_idn(sock, sock, opts))?
  assert id.manufacturer == "Rigol Technologies" && id.model == "DS1054Z"
  (await scpi.stream_reset(sock, opts))?
  assert (await scpi.stream_opc(sock, sock, opts))?
  let volt = (await scpi.stream_query_voltage(sock, sock, "MEAS:VOLT:DC?", opts))?
  assert (volt.to(Volt) - 12.345).abs() < 1e-9
  let trace = (await scpi.stream_query_binary(sock, sock, "TRAC:DATA?", opts))?
  assert trace == [0, 10, 13, 255, 1, 2, 3, 4, 5, 6, 7, 8]
  let errs = (await scpi.stream_drain_errors(sock, sock, opts, 10))?
  assert errs.len() == 2
  assert errs[0].code == -113 && errs[0].message == "Undefined header"
  assert errs[1].code == -222 && errs[1].message == "Data out of range"
  Ok(())
}}

async fn main() effects {{ Async, Network, Console }} {{
  println(await run_all())
}}
"#
    );
    assert_eq!(
        run_shiki(&src, json!({"network": [addr.to_string()]})),
        "Ok(())\n"
    );
    server.join().unwrap();
}

// ---------------------------------------------------------------- Modbus tests

#[test]
fn modbus_crc16_all_fcs_exceptions_helpers_mock_effects_and_rtu() {
    let src = r#"
import std.modbus

fn run_pure() -> Result[Unit, String] {
  // 1. CRC-16/Modbus known vector: [01, 03, 00, 00, 00, 0A] -> 0xCDC5 (wire [0xC5, 0xCD])
  let body = [1, 3, 0, 0, 0, 10]
  assert modbus.crc16(body)? == 52677
  let rtu = modbus.encode_rtu_frame(1, [3, 0, 0, 0, 10])?
  assert rtu == [1, 3, 0, 0, 0, 10, 197, 205]
  assert modbus.verify_crc16(rtu)?
  let (uid, pdu) = modbus.decode_rtu_frame(rtu)?
  assert uid == 1 && pdu == [3, 0, 0, 0, 10]
  // Corrupted byte fails CRC-16 check
  let mut bad_rtu = rtu
  bad_rtu[3] = 99
  assert !modbus.verify_crc16(bad_rtu)?
  assert modbus.decode_rtu_frame(bad_rtu).is_err()

  // 2. TCP MBAP framing
  let tcp_frame = modbus.encode_tcp_frame(42, 1, pdu)?
  assert tcp_frame == [0, 42, 0, 0, 0, 6, 1, 3, 0, 0, 0, 10]
  let (hdr, dec_pdu) = modbus.decode_tcp_frame(tcp_frame)?
  assert hdr.transaction_id == 42 && hdr.protocol_id == 0 && hdr.unit_id == 1 && dec_pdu == pdu

  // 3. Register bit/word helpers (bitfield-ready)
  let r0 = modbus.reg_with_bit(0, 3, true)?
  assert r0 == 8 && modbus.reg_bit(r0, 3)? && !modbus.reg_bit(r0, 2)?
  let r1 = modbus.reg_set_bits(0, 4, 4, 11)?
  assert modbus.reg_bits(r1, 4, 4)? == 11
  assert modbus.reg_to_i16(modbus.i16_to_reg(-1234)?)? == -1234
  assert modbus.regs_to_u32_be(1, 2)? == 65538
  assert modbus.regs_to_u32_le(2, 1)? == 65538
  assert modbus.regs_to_i32_be(65535, 65535)? == -1
  let (fhi, flo) = modbus.f32_to_regs_be(3.5)?
  assert (modbus.regs_to_f32_be(fhi, flo)? - 3.5).abs() < 1e-6
  let (llo, lhi) = modbus.f32_to_regs_le(-12.25)?
  assert (modbus.regs_to_f32_le(llo, lhi)? + 12.25).abs() < 1e-6

  // 4. All 8 Function Codes (FC01-FC06, FC15, FC16) via stateful MockSlave
  let mut slave = modbus.mock_slave(
    1,
    [true, false, true, true, false, false, false, false, true, false],
    [false, true, true, false],
    [100, 200, 300, 400, 500],
    [11, 22, 33],
  )
  // Read via ModbusTransport trait
  assert modbus.read_coils(slave, 1, 0, 10)? == [true, false, true, true, false, false, false, false, true, false]
  assert modbus.read_discrete_inputs(slave, 1, 0, 4)? == [false, true, true, false]
  assert modbus.read_holding_registers(slave, 1, 1, 3)? == [200, 300, 400]
  let u16_regs: Array[U16] = modbus.read_holding_registers_u16(slave, 1, 0, 2)?
  assert modbus.u16_to_registers(u16_regs) == [100, 200]
  assert modbus.read_input_registers(slave, 1, 0, 3)? == [11, 22, 33]

  // Stateful writes FC05, FC06, FC15, FC16
  let (r5, s1) = slave.execute_pdu(1, modbus.encode_write_single_coil(1, true)?)?
  assert modbus.decode_pdu(5, 1, r5)? == modbus.SingleCoil(1, true)
  slave = s1
  let (r6, s2) = slave.execute_pdu(1, modbus.encode_write_single_register(2, 999)?)?
  assert modbus.decode_pdu(6, 1, r6)? == modbus.SingleRegister(2, 999)
  slave = s2
  let (r15, s3) = slave.execute_pdu(1, modbus.encode_write_multiple_coils(4, [true, true, false, true])?)?
  assert modbus.decode_pdu(15, 4, r15)? == modbus.MultipleWrite(4, 4)
  slave = s3
  let (r16, s4) = slave.execute_pdu(1, modbus.encode_write_multiple_registers(0, [1001, 1002])?)?
  assert modbus.decode_pdu(16, 2, r16)? == modbus.MultipleWrite(0, 2)
  slave = s4

  assert modbus.read_coils(slave, 1, 0, 8)? == [true, true, true, true, true, true, false, true]
  assert modbus.read_holding_registers(slave, 1, 0, 4)? == [1001, 1002, 999, 400]

  // 5. Exception response decoding (IllegalFunction, IllegalDataAddress, IllegalDataValue, ServerDeviceFailure)
  let (ex_fn, _) = slave.execute_pdu(1, [99, 0, 0])?
  assert modbus.decode_pdu(99, 1, ex_fn)? == modbus.Exception(modbus.ModbusException { function_code: 99, code: modbus.IllegalFunction })
  let (ex_addr, _) = slave.execute_pdu(1, modbus.encode_read_holding_registers(0, 50)?)?
  assert modbus.decode_pdu(3, 50, ex_addr)? == modbus.Exception(modbus.ModbusException { function_code: 3, code: modbus.IllegalDataAddress })
  assert modbus.decode_pdu(3, 1, [131, 3])? == modbus.Exception(modbus.ModbusException { function_code: 3, code: modbus.IllegalDataValue })
  assert modbus.decode_pdu(3, 1, [131, 4])? == modbus.Exception(modbus.ModbusException { function_code: 3, code: modbus.ServerDeviceFailure })
  // Client surfaces exception cleanly as Err
  assert modbus.read_holding_registers(slave, 1, 0, 50).is_err()

  // 6. Algebraic effect handler (ModbusExchange)
  let snap = slave
  let regs_fx = modbus.ModbusExchange.handle(
    fn() -> Result[Array[Int], String] effects { modbus.ModbusExchange } {
      modbus.fx_read_holding_registers(1, 0, 3)
    },
    fn(u: Int, p: Array[Int]) -> Result[Array[Int], String] {
      let (resp, _) = snap.execute_pdu(u, p)?
      Ok(resp)
    },
  )?
  assert regs_fx == [1001, 1002, 999]
  Ok(())
}

fn main() effects { Console } {
  println(run_pure())
}
"#;
    assert_eq!(run_shiki(src, json!({})), "Ok(())\n");
}

#[test]
fn modbus_loopback_tcp_server() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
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
    });

    let src = format!(
        r#"
import std.modbus

async fn run_tcp() -> Result[Unit, String] effects {{ Async, Network }} {{
  let s = (await modbus.tcp_connect("{addr}"))?
  defer {{ let _ = await Tcp.close(s) }}
  (await modbus.tcp_write_single_coil(s, s, 1, 1, 2, true))?
  (await modbus.tcp_write_multiple_coils(s, s, 2, 1, 4, [true, false, true]))?
  assert (await modbus.tcp_read_coils(s, s, 3, 1, 2, 5))? == [true, false, true, false, true]
  assert (await modbus.tcp_read_discrete_inputs(s, s, 4, 1, 0, 4))? == [true, false, true, false]
  (await modbus.tcp_write_single_register(s, s, 5, 1, 0, 1234))?
  (await modbus.tcp_write_multiple_registers(s, s, 6, 1, 1, [2345, 3456]))?
  assert (await modbus.tcp_read_holding_registers(s, s, 7, 1, 0, 4))? == [1234, 2345, 3456, 40]
  let u16s = (await modbus.tcp_read_holding_registers_u16(s, s, 8, 1, 0, 2))?
  assert modbus.u16_to_registers(u16s) == [1234, 2345]
  assert (await modbus.tcp_read_input_registers(s, s, 9, 1, 0, 4))? == [500, 600, 700, 800]
  // Out-of-range holding register triggers Illegal Data Address exception
  let bad = await modbus.tcp_read_holding_registers(s, s, 10, 1, 0, 99)
  assert bad.is_err()
  Ok(())
}}

async fn main() effects {{ Async, Network, Console }} {{
  println(await run_tcp())
}}
"#
    );
    assert_eq!(
        run_shiki(&src, json!({"network": [addr.to_string()]})),
        "Ok(())\n"
    );
    server.join().unwrap();
}

// ---------------------------------------------------------------- MQTT 3.1.1 tests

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

fn serve_mqtt_broker<S: Read + Write>(mut stream: S) {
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

#[test]
fn mqtt_codec_varint_wildcards_byte_buffer_and_loopback_tcp_broker() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let broker = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        serve_mqtt_broker(stream);
    });

    let src = format!(
        r##"
import std.mqtt
import std.io
import std.sync

fn test_codec() -> Result[Unit, String] {{
  // 1. Remaining length varint boundary values
  for n in [0, 1, 127, 128, 16383, 16384, 2097151, 2097152, 268435455] {{
    let enc = mqtt.encode_remaining_length(n)?
    let (dec, consumed) = mqtt.decode_remaining_length(enc, 0)?
    assert dec == n && consumed == enc.len()
  }}
  assert mqtt.encode_remaining_length(-1).is_err()
  assert mqtt.encode_remaining_length(268435456).is_err()
  // 5-byte malformed varint rejected
  assert mqtt.decode_remaining_length([128, 128, 128, 128, 1], 0).is_err()

  // 2. Topic validation & MQTT 3.1.1 §4.7 wildcard matching
  assert mqtt.validate_topic_name("lab/sensor/temp").is_ok()
  assert mqtt.validate_topic_name("lab/+/temp").is_err()
  assert mqtt.validate_topic_name("lab/#").is_err()
  assert mqtt.validate_topic_name("").is_err()
  assert mqtt.validate_topic_filter("lab/+/temp").is_ok()
  assert mqtt.validate_topic_filter("lab/#").is_ok()
  assert mqtt.validate_topic_filter("lab/#/temp").is_err()
  assert mqtt.validate_topic_filter("lab/te+mp").is_err()
  assert mqtt.topic_matches("lab/+/temp", "lab/room1/temp")?
  assert !mqtt.topic_matches("lab/+/temp", "lab/room1/hum")?
  assert mqtt.topic_matches("lab/#", "lab/room1/bench2/volt")?
  assert !mqtt.topic_matches("#", "$SYS/broker/uptime")?
  assert !mqtt.topic_matches("+/broker/uptime", "$SYS/broker/uptime")?
  assert mqtt.topic_matches("$SYS/#", "$SYS/broker/uptime")?

  // 3. All packet types round-trip
  let lim = mqtt.default_max_packet_bytes()
  let opts = mqtt.ConnectOptions {{
    username: Some("operator"),
    password: Some([115, 101, 99, 114, 101, 116]),
    ..mqtt.connect_options("shiki-lab-01")
  }}
  let c_bytes = mqtt.encode_packet(mqtt.Connect(opts))?
  let (c_pkt, c_len) = mqtt.decode_packet(c_bytes, lim)?
  assert c_len == c_bytes.len()
  match c_pkt {{
    mqtt.Connect(o) => {{ assert o.client_id == "shiki-lab-01" && o.username == Some("operator") }},
    _ => {{ assert false }},
  }}

  let pub_pkt = mqtt.Publish(mqtt.Message {{
    topic: "lab/temp",
    payload: [50, 53, 46, 48],
    qos: mqtt.AtLeastOnce,
    retain: true,
    dup: false,
    packet_id: Some(7),
  }})
  let p_bytes = mqtt.encode_packet(pub_pkt)?
  let (p_dec, _) = mqtt.decode_packet(p_bytes, lim)?
  match p_dec {{
    mqtt.Publish(m) => {{ assert m.topic == "lab/temp" && m.payload_text()? == "25.0" && m.retain && m.packet_id == Some(7) }},
    _ => {{ assert false }},
  }}
  // Packet size bound enforcement
  assert mqtt.decode_packet(p_bytes, 4).is_err()
  // Malformed SUBSCRIBE flags (must be 0x02) rejected
  assert mqtt.decode_packet([128, 5, 0, 1, 0, 1, 97, 0], lim).is_err()

  let sub_bytes = mqtt.encode_packet(mqtt.Subscribe(3, [mqtt.topic_filter("lab/#", mqtt.AtLeastOnce)?]))?
  let (sub_dec, _) = mqtt.decode_packet(sub_bytes, lim)?
  match sub_dec {{
    mqtt.Subscribe(pid, fs) => {{ assert pid == 3 && fs.len() == 1 }},
    _ => {{ assert false }},
  }}
  let (_, _) = mqtt.decode_packet(mqtt.encode_packet(mqtt.SubAck(3, [mqtt.GrantedQoS1, mqtt.Failure]))?, lim)?
  let (_, _) = mqtt.decode_packet(mqtt.encode_packet(mqtt.Unsubscribe(4, ["lab/#"]))?, lim)?
  let (_, _) = mqtt.decode_packet(mqtt.encode_packet(mqtt.UnsubAck(4))?, lim)?
  let (_, _) = mqtt.decode_packet(mqtt.encode_packet(mqtt.PubAck(7))?, lim)?
  let (_, _) = mqtt.decode_packet(mqtt.encode_packet(mqtt.PingReq)?, lim)?
  let (_, _) = mqtt.decode_packet(mqtt.encode_packet(mqtt.PingResp)?, lim)?
  let (_, _) = mqtt.decode_packet(mqtt.encode_packet(mqtt.Disconnect)?, lim)?
  Ok(())
}}

async fn test_async() -> Result[Unit, String] effects {{ Async, Network }} {{
  let lim = mqtt.default_max_packet_bytes()
  // 1. In-memory ByteBuffer mock broker (interleaved PUBLISH before PUBACK!)
  let rx = (await io.buffer())?
  let tx = (await io.buffer())?
  (await mqtt.write_packet(rx, mqtt.ConnAck(false, mqtt.Accepted)))?
  (await mqtt.write_packet(rx, mqtt.Publish(mqtt.Message {{
    topic: "lab/alert",
    payload: [79, 75],
    qos: mqtt.AtLeastOnce,
    retain: false,
    dup: false,
    packet_id: Some(99),
  }})))?
  (await mqtt.write_packet(rx, mqtt.PubAck(5)))?
  assert (await mqtt.connect(rx, tx, mqtt.connect_options("mem-client")))? == mqtt.Accepted
  let interleaved = (await mqtt.publish_text(rx, tx, "lab/cmd", "start", mqtt.AtLeastOnce, false, 5, lim))?
  assert interleaved.len() == 1 && interleaved[0].topic == "lab/alert" && interleaved[0].payload_text()? == "OK"

  // 2. Real loopback TCP MQTT 3.1.1 broker + Channel[Message] delivery
  let sock = (await mqtt.tcp_connect("{addr}"))?
  defer {{ let _ = await Tcp.close(sock) }}
  assert (await mqtt.connect(sock, sock, mqtt.connect_options("shiki-tcp")))? == mqtt.Accepted
  let (codes, _) = (await mqtt.subscribe(sock, sock, 1, [mqtt.topic_filter("lab/#", mqtt.AtLeastOnce)?], lim))?
  assert codes == [mqtt.GrantedQoS1]
  let _ = (await mqtt.ping(sock, sock, lim))?
  // QoS 0 publish echoed back by broker
  let _ = (await mqtt.publish_text(sock, sock, "lab/ch1", "3.30V", mqtt.AtMostOnce, false, 0, lim))?
  // QoS 1 publish: broker echoes lab/ch1 before PUBACK(2), so publish_text buffers lab/ch1 without losing it!
  let buffered = (await mqtt.publish_text(sock, sock, "lab/ch2", "1.25A", mqtt.AtLeastOnce, false, 2, lim))?
  // Send a second QoS 0 publish so 2 messages (lab/ch2 + lab/ch3) wait on the stream for pump_to_channel
  let _ = (await mqtt.publish_text(sock, sock, "lab/ch3", "4.7k", mqtt.AtMostOnce, false, 0, lim))?
  let ch = (await sync.channel[mqtt.Message](4))?
  for bm in buffered {{
    (await sync.send(ch, bm))?
  }}
  let remaining = 3 - buffered.len()
  let pumped = (await mqtt.pump_to_channel(sock, sock, ch, remaining, lim))?
  assert pumped == remaining
  let m1 = (await sync.recv(ch))?.unwrap()
  let m2 = (await sync.recv(ch))?.unwrap()
  let m3 = (await sync.recv(ch))?.unwrap()
  assert m1.topic == "lab/ch1" && m1.payload_text()? == "3.30V"
  assert m2.topic == "lab/ch2" && m2.payload_text()? == "1.25A"
  assert m3.topic == "lab/ch3" && m3.payload_text()? == "4.7k"
  let _ = (await mqtt.unsubscribe(sock, sock, 3, ["lab/#"], lim))?
  (await mqtt.disconnect(sock))?
  Ok(())
}}

async fn main() effects {{ Async, Network, Console }} {{
  let r1 = test_codec()
  let r2 = await test_async()
  println((r1, r2))
}}
"##
    );
    assert_eq!(
        run_shiki(&src, json!({"network": [addr.to_string()]})),
        "(Ok(()), Ok(()))\n"
    );
    broker.join().unwrap();
}

#[test]
fn mqtt_over_tls_loopback_broker_and_policy_verification() {
    let rcgen::CertifiedKey { cert, signing_key } =
        rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    let cert_der = cert.der().to_vec();
    let key_der = signing_key.serialize_der();

    let server_cfg = ServerConfig::builder_with_provider(
        tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().into(),
    )
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(
        vec![CertificateDer::from(cert_der.clone())],
        PrivatePkcs8KeyDer::from(key_der).into(),
    )
    .unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(server_cfg));

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let broker = thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let std_listener = listener;
            std_listener.set_nonblocking(true).unwrap();
            let tokio_listener = tokio::net::TcpListener::from_std(std_listener).unwrap();
            let (tcp, _) = tokio_listener.accept().await.unwrap();
            let mut tls = acceptor.accept(tcp).await.unwrap();
            let mut buf = [0u8; 256];
            // Read CONNECT
            let n = tls.read(&mut buf).await.unwrap();
            assert!(n >= 2 && (buf[0] >> 4) == 1);
            // Send CONNACK Accepted
            tls.write_all(&[0x20, 0x02, 0x00, 0x00]).await.unwrap();
            tls.flush().await.unwrap();
            // Read PINGREQ -> PINGRESP
            let n2 = tls.read(&mut buf).await.unwrap();
            assert_eq!(&buf[..n2], &[0xC0, 0x00]);
            tls.write_all(&[0xD0, 0x00]).await.unwrap();
            tls.flush().await.unwrap();
            // Read DISCONNECT
            let n3 = tls.read(&mut buf).await.unwrap();
            assert_eq!(&buf[..n3], &[0xE0, 0x00]);
        });
    });

    let src = format!(
        r#"
import std.mqtt

async fn run_tls() -> Result[Unit, String] effects {{ Async, Network }} {{
  let s = (await mqtt.tls_connect("localhost", "{addr}"))?
  defer {{ let _ = await Tcp.close(s) }}
  assert (await mqtt.connect(s, s, mqtt.connect_options("shiki-tls")))? == mqtt.Accepted
  let _ = (await mqtt.ping(s, s, mqtt.default_max_packet_bytes()))?
  (await mqtt.disconnect(s))?
  Ok(())
}}

async fn main() effects {{ Async, Network, Console }} {{
  println(await run_tls())
}}
"#
    );
    let policy = json!({
        "network": [addr.to_string()],
        "tls": [{"address": addr.to_string(), "name": "localhost", "ca_der": cert_der}]
    });
    assert_eq!(run_shiki(&src, policy), "Ok(())\n");
    broker.join().unwrap();
}

// ---------------------------------------------------------------- OPC UA tests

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

#[test]
fn opcua_codec_security_boundary_mock_effects_and_loopback_tcp_server() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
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
                    resp.extend_from_slice(&[
                        1,
                        0,
                        449u16.to_le_bytes()[0],
                        449u16.to_le_bytes()[1],
                    ]);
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
    });

    let src = format!(
        r#"
import std.opcua

fn test_pure() -> Result[Unit, String] {{
  // 1. SecurityPolicy#None loopback boundary
  assert opcua.validate_endpoint_url("opc.tcp://127.0.0.1:4840", false).is_ok()
  assert opcua.validate_endpoint_url("opc.tcp://localhost:4840/lab", false).is_ok()
  assert opcua.validate_endpoint_url("opc.tcp://[::1]:4840", false).is_ok()
  assert opcua.validate_endpoint_url("opc.tcp://10.0.0.5:4840", false).is_err()
  assert opcua.validate_endpoint_url("opc.tcp://10.0.0.5:4840", true).is_ok()
  assert opcua.validate_endpoint_url("http://127.0.0.1:4840", false).is_err()

  // 2. NodeId encoding/decoding & parsing
  for text in ["i=2258", "ns=2;i=1001", "ns=3;i=70000", "ns=2;s=Sensor.Temp"] {{
    let nid = opcua.parse_node_id(text)?
    assert opcua.format_node_id(nid) == text
    let raw = opcua.encode_node_id(nid)?
    let (dec, consumed) = opcua.decode_node_id(raw)?
    assert dec == nid && consumed == raw.len()
  }}

  // 3. DataValue / Variant / StatusCode round-trip
  let variants = [
    opcua.Boolean(true),
    opcua.Int32(-42),
    opcua.Int64(9000000000),
    opcua.Float(1.5),
    opcua.Double(3.1415926535),
    opcua.StringVal("shiki-opcua"),
    opcua.StatusVal(opcua.status_code(opcua.status_bad_not_readable())),
  ]
  for v in variants {{
    let dv = opcua.data_value(v)
    let raw = opcua.encode_data_value(dv)?
    let (dec, _) = opcua.decode_data_value(raw)?
    assert dec.status.is_good() && dec.value == Some(v)
  }}
  assert opcua.status_code(opcua.status_good()).is_good()
  assert opcua.status_code(opcua.status_bad_node_id_unknown()).is_bad()
  assert opcua.status_name(opcua.status_bad_node_id_unknown()) == "BadNodeIdUnknown"

  // 4. MockServer full binary handshake + ReadRequest + OpcUaExchange effect
  let mut nodes: Map[String, opcua.DataValue] = Map.new()
  nodes = nodes.insert("ns=2;i=1001", opcua.data_value(opcua.Double(300.5)))
  nodes = nodes.insert("ns=2;s=Cell.Name", opcua.data_value(opcua.StringVal("Cryostat-1")))
  nodes = nodes.insert("ns=2;i=1002", opcua.data_value(opcua.Int32(7)))
  let srv = opcua.mock_server("opc.tcp://127.0.0.1:4840", nodes)
  let s0 = opcua.connect_transport(srv, "opc.tcp://127.0.0.1:4840", false)?
  let (vals, s1) = opcua.read_nodes_transport(srv, s0, [
    opcua.parse_node_id("ns=2;i=1001")?,
    opcua.parse_node_id("ns=2;s=Cell.Name")?,
    opcua.parse_node_id("ns=2;i=9999")?,
  ])?
  assert vals.len() == 3
  assert vals[0].status.is_good() && vals[0].value == Some(opcua.Double(300.5))
  assert vals[1].status.is_good() && vals[1].value == Some(opcua.StringVal("Cryostat-1"))
  assert vals[2].status.is_bad() && vals[2].status.code == opcua.status_bad_node_id_unknown()

  // Effect handler path (OpcUaExchange)
  let (fx_vals, s2) = opcua.OpcUaExchange.handle(
    fn() -> Result[(Array[opcua.DataValue], opcua.Session), String] effects {{ opcua.OpcUaExchange }} {{
      opcua.fx_read_nodes(s1, [opcua.parse_node_id("ns=2;i=1002")?])
    }},
    fn(frame: Array[Int]) -> Result[Array[Int], String] {{
      srv.exchange(frame)
    }},
  )?
  assert fx_vals.len() == 1 && fx_vals[0].value == Some(opcua.Int32(7))
  opcua.close_transport(srv, s2)?
  Ok(())
}}

async fn test_loopback() -> Result[Unit, String] effects {{ Async, Network }} {{
  let sock = (await opcua.tcp_connect("{addr}", false))?
  defer {{ let _ = await Tcp.close(sock) }}
  let url = "opc.tcp://{addr}"
  let s0 = (await opcua.connect_session(sock, sock, url, false))?
  let (vals, s1) = (await opcua.read_nodes(sock, sock, s0, [
    opcua.parse_node_id("ns=2;i=1001")?,
    opcua.parse_node_id("ns=2;s=Reactor.Label")?,
    opcua.parse_node_id("ns=2;i=1002")?,
    opcua.parse_node_id("ns=2;i=404")?,
  ]))?
  assert vals.len() == 4
  assert vals[0].status.is_good() && vals[0].value == Some(opcua.Double(23.75))
  assert vals[1].status.is_good() && vals[1].value == Some(opcua.StringVal("Furnace-A"))
  assert vals[2].status.is_good() && vals[2].value == Some(opcua.Boolean(true))
  assert vals[3].status.is_bad() && vals[3].status.code == opcua.status_bad_node_id_unknown()
  (await opcua.close_session(sock, sock, s1))?
  Ok(())
}}

async fn main() effects {{ Async, Network, Console }} {{
  let r1 = test_pure()
  let r2 = await test_loopback()
  println((r1, r2))
}}
"#
    );
    assert_eq!(
        run_shiki(&src, json!({"network": [addr.to_string()]})),
        "(Ok(()), Ok(()))\n"
    );
    server.join().unwrap();
}

// ---------------------------------------------------------------- Policy denial tests

#[test]
fn policy_denial_enforced_across_all_protocols() {
    let src = r##"
import std.scpi
import std.modbus
import std.mqtt
import std.opcua

fn err_msg[T](r: Result[T, String]) -> String {
  match r {
    Ok(_) => "unexpected-ok",
    Err(e) => e,
  }
}

async fn main() effects { Async, Network, Serial, Console } {
  println(err_msg(await scpi.tcp_connect("127.0.0.1:5025")))
  println(err_msg(await scpi.serial_open("/dev/ttyUSB0", 9600, 1000)))
  println(err_msg(await modbus.tcp_connect("127.0.0.1:502")))
  println(err_msg(await modbus.rtu_serial_open("/dev/ttyUSB0", 9600, "none", 1, 1000)))
  println(err_msg(await mqtt.tcp_connect("127.0.0.1:1883")))
  println(err_msg(await mqtt.tls_connect("broker.test", "127.0.0.1:8883")))
  println(err_msg(await opcua.tcp_connect("127.0.0.1:4840", false)))
}
"##;
    let empty_out = run_shiki(src, json!({}));
    assert_eq!(
        empty_out,
        "permission denied: Tcp.connect\n\
         permission denied: Serial.open\n\
         permission denied: Tcp.connect\n\
         permission denied: Serial.open_with\n\
         permission denied: Tcp.connect\n\
         permission denied: Tcp.connect_tls\n\
         permission denied: Tcp.connect\n"
    );

    // Granting network without tls (or wrong tls name) must still deny Tcp.connect_tls!
    let tls_only_src = r#"
import std.mqtt
fn err_msg[T](r: Result[T, String]) -> String {
  match r { Ok(_) => "ok", Err(e) => e }
}
async fn main() effects { Async, Network, Console } {
  println(err_msg(await mqtt.tls_connect("broker.test", "127.0.0.1:8883")))
}
"#;
    assert_eq!(
        run_shiki(
            tls_only_src,
            json!({
                "network": ["127.0.0.1:8883"],
                "tls": [{"address": "127.0.0.1:8883", "name": "other.test"}]
            })
        ),
        "permission denied: Tcp.connect_tls\n"
    );
}

// ---------------------------------------------------------------- P0/P1/P2 Adversarial Security & Protocol Regression Tests

#[test]
fn opcua_p0_loopback_bypass_and_p1_correlation_and_wire_regressions() {
    let src = r##"
import std.opcua
import std.binary
import std.bytes

fn test_p0_and_p1_pure() -> Result[Unit, String] {
  // P0: Loopback URL bypass attacks MUST be rejected!
  for bad in [
    "opc.tcp://127.evil.com:4840",
    "opc.tcp://127.0.0.256:4840",
    "opc.tcp://127.01.0.1:4840",
    "opc.tcp://127.0.0:4840",
    "opc.tcp://localhost:1@evil.com:4840",
    "opc.tcp://[::1]@evil.com:4840",
    "opc.tcp://[::1]evil.com:4840",
    "opc.tcp://localhost?@evil.com",
    "opc.tcp://localhost#evil",
    "opc.tcp://127.0.0.1:0",
    "opc.tcp://127.0.0.1:70000",
    "opc.tcp://127.0.0.1:abc",
    "opc.tcp://[::1]:0",
  ] {
    assert opcua.validate_endpoint_url(bad, false).is_err()
  }
  // Valid strict loopback URLs accepted
  assert opcua.validate_endpoint_url("opc.tcp://127.0.0.1:4840", false).is_ok()
  assert opcua.validate_endpoint_url("opc.tcp://127.1.2.3:4840", false).is_ok()
  assert opcua.validate_endpoint_url("opc.tcp://localhost:4840/lab", false).is_ok()
  assert opcua.validate_endpoint_url("opc.tcp://[::1]:4840", false).is_ok()

  // P1: StatusCode 0xC0000000 (3221225472) MUST be Bad!
  let sc_c = opcua.status_code(3221225472)
  assert sc_c.is_bad() && !sc_c.is_good() && !sc_c.is_uncertain()
  assert opcua.status_name(3221225472).starts_with("Bad(")

  // P1: Variant with ArrayDimensions bit 6 (0x46 = Int32 | 0x40) rejected
  assert opcua.decode_data_value([1, 70, 1, 0, 0, 0]).is_err()

  // P1: Correlation & malformed ResponseHeader regressions using MockServer frames
  let mut nodes: Map[String, opcua.DataValue] = Map.new()
  nodes = nodes.insert("ns=2;i=1001", opcua.data_value(opcua.Int32(99)))
  let srv = opcua.mock_server("opc.tcp://127.0.0.1:4840", nodes)
  let lim = opcua.default_max_message_bytes()

  // 1) OpenSecureChannelResponse: header SecureChannelId == 0 rejected
  let opn_resp = srv.exchange(opcua.encode_open_secure_channel(1, 1, 60000)?)?
  let (ch, seq1) = opcua.decode_open_secure_channel_response(opn_resp, 1, lim)?
  assert ch.channel_id == 100 && ch.token_id == 1 && seq1 == 1
  // Wrong expected_request_id rejected
  assert opcua.decode_open_secure_channel_response(opn_resp, 99, lim).is_err()
  // Mutate header SecureChannelId (bytes 8..12) to 0 -> rejected
  let mut bad_opn_zero = opn_resp
  bad_opn_zero[8] = 0
  bad_opn_zero[9] = 0
  bad_opn_zero[10] = 0
  bad_opn_zero[11] = 0
  assert opcua.decode_open_secure_channel_response(bad_opn_zero, 1, lim).is_err()
  // Mutate header SecureChannelId to 101 (mismatch with body 100) -> rejected
  let mut bad_opn_mismatch = opn_resp
  bad_opn_mismatch[8] = 101
  assert opcua.decode_open_secure_channel_response(bad_opn_mismatch, 1, lim).is_err()

  // 2) MSG correlation: mismatched TokenId, RequestId, SequenceNumber, RequestHandle, result count
  let s0 = opcua.connect_transport(srv, "opc.tcp://127.0.0.1:4840", false)?
  let read_req = opcua.encode_read_request(s0, [opcua.parse_node_id("ns=2;i=1001")?])?
  let read_resp = srv.exchange(read_req)?
  // Valid decode succeeds
  let (vals, _) = opcua.decode_read_response(read_resp, s0.channel, s0.next_request_id, s0.last_server_sequence, 1, lim)?
  assert vals.len() == 1
  // Mismatched expected result count (2 vs 1) rejected
  assert opcua.decode_read_response(read_resp, s0.channel, s0.next_request_id, s0.last_server_sequence, 2, lim).is_err()
  // Mismatched TokenId (bytes 12..16) rejected
  let mut bad_tok = read_resp
  bad_tok[12] = 99
  assert opcua.decode_read_response(bad_tok, s0.channel, s0.next_request_id, s0.last_server_sequence, 1, lim).is_err()
  // Non-advancing SequenceNumber (pass last_server_sequence >= response seq) rejected
  assert opcua.decode_read_response(read_resp, s0.channel, s0.next_request_id, s0.next_sequence, 1, lim).is_err()
  // Mismatched RequestId (bytes 20..24) rejected
  let mut bad_rid = read_resp
  bad_rid[20] = 77
  assert opcua.decode_read_response(bad_rid, s0.channel, s0.next_request_id, s0.last_server_sequence, 1, lim).is_err()
  // Mismatched RequestHandle in ResponseHeader (header starts after TypeId FourByte 4B at byte 24 -> Timestamp 8B at 28..36 -> Handle at 36..40)
  let mut bad_handle = read_resp
  bad_handle[36] = 88
  assert opcua.decode_read_response(bad_handle, s0.channel, s0.next_request_id, s0.last_server_sequence, 1, lim).is_err()
  // Malformed ResponseHeader StringTable length = -2 (at byte 45..49) rejected
  let mut bad_strtab = read_resp
  bad_strtab[45] = 254
  bad_strtab[46] = 255
  bad_strtab[47] = 255
  bad_strtab[48] = 255
  assert opcua.decode_read_response(bad_strtab, s0.channel, s0.next_request_id, s0.last_server_sequence, 1, lim).is_err()
  // Malformed ResponseHeader AdditionalHeader ext_enc = 2 (XML, unsupported; at byte 51) rejected
  let mut bad_ext = read_resp
  bad_ext[51] = 2
  assert opcua.decode_read_response(bad_ext, s0.channel, s0.next_request_id, s0.last_server_sequence, 1, lim).is_err()

  // 3) CloseSessionResponse verification: wrong TypeId (e.g. ReadResponse passed as CloseSessionResponse) rejected
  assert opcua.decode_close_session_response(read_resp, s0.channel, s0.next_request_id, s0.last_server_sequence, lim).is_err()

  Ok(())
}

async fn test_p0_tcp_connect_guard() -> Result[Unit, String] effects { Async, Network } {
  // Even when Policy.network grants 10.0.0.5:4840, tcp_connect(..., false) MUST reject remote IP!
  assert (await opcua.tcp_connect("10.0.0.5:4840", false)).is_err()
  assert (await opcua.tcp_connect("127.evil.com:4840", false)).is_err()
  assert (await opcua.tcp_connect("127.0.0.1", false)).is_err()
  Ok(())
}

async fn main() effects { Async, Network, Console } {
  println((test_p0_and_p1_pure(), await test_p0_tcp_connect_guard()))
}
"##;
    assert_eq!(
        run_shiki(src, json!({"network": ["10.0.0.5:4840"]})),
        "(Ok(()), Ok(()))\n"
    );
}

#[test]
fn mqtt_p1_varint_flags_dos_cap_and_chunked_write_regressions() {
    let src = r##"
import std.mqtt
import std.io

fn test_codec_regressions() -> Result[Unit, String] {
  let lim = mqtt.default_max_packet_bytes()

  // 1. Overlong Remaining Length varints rejected!
  assert mqtt.decode_remaining_length([128, 0], 0).is_err()
  assert mqtt.decode_remaining_length([129, 128, 0], 0).is_err()
  assert mqtt.decode_remaining_length([128, 128, 128, 0], 0).is_err()
  // Overlong PINGREQ [0xC0, 0x80, 0x00] rejected by decode_packet
  assert mqtt.decode_packet([192, 128, 0], lim).is_err()

  // 2. PUBLISH with QoS=0 && DUP=1 ([MQTT-3.3.1-2]) rejected!
  // 0x38 = PUBLISH | DUP=1 | QoS=0 | RETAIN=0, rem_len=3, topic="a"
  assert mqtt.decode_packet([56, 3, 0, 1, 97], lim).is_err()

  // 3. CONNECT flag validation ([MQTT-3.1.2-13/14/15/22])
  // Base valid CONNECT: [0x10, 13, 0,4,'M','Q','T','T', 4, cflags, 0,60, 0,1,'a']
  let base_conn = [16, 13, 0, 4, 77, 81, 84, 84, 4, 2, 0, 60, 0, 1, 97]
  assert mqtt.decode_packet(base_conn, lim).is_ok()
  // Will Flag=0, Will QoS=1 (cflags = 0x0A) -> rejected
  let mut bad_will_qos = base_conn
  bad_will_qos[9] = 10
  assert mqtt.decode_packet(bad_will_qos, lim).is_err()
  // Will Flag=0, Will Retain=1 (cflags = 0x22) -> rejected
  let mut bad_will_ret = base_conn
  bad_will_ret[9] = 34
  assert mqtt.decode_packet(bad_will_ret, lim).is_err()
  // Will Flag=1, Will QoS=3 (cflags = 0x1E) -> rejected
  let mut bad_will_q3 = [16, 17, 0, 4, 77, 81, 84, 84, 4, 30, 0, 60, 0, 1, 97, 0, 0, 0, 0]
  assert mqtt.decode_packet(bad_will_q3, lim).is_err()
  // Password Flag=1 without Username Flag (cflags = 0x42) -> rejected
  let bad_pw_no_user = [16, 16, 0, 4, 77, 81, 84, 84, 4, 66, 0, 60, 0, 1, 97, 0, 1, 120]
  assert mqtt.decode_packet(bad_pw_no_user, lim).is_err()

  // 4. CONNACK with session_present=1 and return_code!=0 ([MQTT-3.2.2-4]) rejected!
  assert mqtt.decode_packet([32, 2, 1, 5], lim).is_err()
  assert mqtt.decode_packet([32, 2, 1, 0], lim).is_ok()
  Ok(())
}

async fn test_async_regressions() -> Result[Unit, String] effects { Async } {
  // 1. Overlong varint rejected in read_packet stream reader too
  let bad_rx = (await io.from_bytes([192, 128, 0]))?
  assert (await mqtt.read_packet(bad_rx, 1024)).is_err()

  // 2. Outbound publish exceeding max_packet_bytes rejected
  let rx0 = (await io.buffer())?
  let tx0 = (await io.buffer())?
  assert (await mqtt.publish_text(rx0, tx0, "lab/big", "0123456789abcdef", mqtt.AtMostOnce, false, 0, 16)).is_err()

  // 3. Interleaved PUBLISH cumulative byte cap prevents memory amplification DoS!
  // With limit = 64, pending_byte_cap = 256 bytes. Queue 8 interleaved 40-byte PUBLISHes before PUBACK.
  let rx_dos = (await io.buffer())?
  let tx_dos = (await io.buffer())?
  let mut payload40: Array[Int] = []
  for _ in 0..<40 { payload40 = payload40.push(65) }
  for _ in 0..<8 {
    (await mqtt.write_packet(rx_dos, mqtt.Publish(mqtt.Message {
      topic: "lab/flood",
      payload: payload40,
      qos: mqtt.AtMostOnce,
      retain: false,
      dup: false,
      packet_id: None,
    })))?
  }
  (await mqtt.write_packet(rx_dos, mqtt.PubAck(1)))?
  let dos_res = await mqtt.publish_text(rx_dos, tx_dos, "lab/x", "hi", mqtt.AtLeastOnce, false, 1, 64)
  assert dos_res.is_err()

  // 4. Chunked write_packet handles > 64 KiB packets (70,000 byte payload) cleanly!
  let big_buf = (await io.buffer())?
  let mut big_payload: Array[Int] = []
  for i in 0..<70000 { big_payload = big_payload.push(i & 255) }
  (await mqtt.write_packet(big_buf, mqtt.Publish(mqtt.Message {
    topic: "lab/wave",
    payload: big_payload,
    qos: mqtt.AtMostOnce,
    retain: false,
    dup: false,
    packet_id: None,
  })))?
  let decoded = (await mqtt.read_packet(big_buf, 131072))?.unwrap()
  match decoded {
    mqtt.Publish(m) => { assert m.topic == "lab/wave" && m.payload.len() == 70000 && m.payload[69999] == (69999 & 255) },
    _ => { assert false },
  }
  Ok(())
}

async fn main() effects { Async, Console } {
  println((test_codec_regressions(), await test_async_regressions()))
}
"##;
    assert_eq!(run_shiki(src, json!({})), "(Ok(()), Ok(()))\n");
}

#[test]
fn modbus_rtu_p1_and_scpi_p2_regressions() {
    let src = r##"
import std.modbus
import std.scpi
import std.io

async fn run_all() -> Result[Unit, String] effects { Async } {
  // 1. Modbus RTU P1 regressions via rtu_stream_exchange over ByteBuffer
  // Broadcast unit_id == 0 rejected
  let rx0 = (await io.buffer())?
  let tx0 = (await io.buffer())?
  assert (await modbus.rtu_stream_exchange(rx0, tx0, 0, [3, 0, 0, 0, 1])).is_err()

  // Mismatched response FC (req FC03, reply FC04) rejected
  let wrong_fc = modbus.encode_rtu_frame(1, [4, 2, 0, 42])?
  let rx1 = (await io.from_bytes(wrong_fc))?
  let tx1 = (await io.buffer())?
  assert (await modbus.rtu_stream_exchange(rx1, tx1, 1, [3, 0, 0, 0, 1])).is_err()

  // Zero byte count (bc == 0) on FC03 response rejected
  let zero_bc = modbus.encode_rtu_frame(1, [3, 0])?
  let rx2 = (await io.from_bytes(zero_bc))?
  let tx2 = (await io.buffer())?
  assert (await modbus.rtu_stream_exchange(rx2, tx2, 1, [3, 0, 0, 0, 1])).is_err()

  // Valid FC03 response & valid exception (0x83) response succeed
  let good_fc3 = modbus.encode_rtu_frame(1, [3, 2, 0, 42])?
  let rx3 = (await io.from_bytes(good_fc3))?
  let tx3 = (await io.buffer())?
  assert (await modbus.rtu_stream_exchange(rx3, tx3, 1, [3, 0, 0, 0, 1]))? == [3, 2, 0, 42]

  let ex_fc3 = modbus.encode_rtu_frame(1, [131, 2])?
  let rx4 = (await io.from_bytes(ex_fc3))?
  let tx4 = (await io.buffer())?
  assert (await modbus.rtu_stream_exchange(rx4, tx4, 1, [3, 0, 0, 0, 1]))? == [131, 2]

  // 2. SCPI P2 regressions
  // Reject "+-1", "++1", "+" in parse_error
  assert scpi.parse_error("+-1,\"Bad\"").is_err()
  assert scpi.parse_error("++1,\"Bad\"").is_err()
  assert scpi.parse_error("+,\"Bad\"").is_err()
  assert scpi.parse_error("-113,\"Undefined header\"")? == scpi.ScpiError { code: -113, message: "Undefined header" }
  assert scpi.parse_error("+0,\"No error\"")? == scpi.ScpiError { code: 0, message: "No error" }

  // USBTMC exact 4-byte alignment padding & byte range checks
  // size=5 requires 3 padding bytes (total 20); unpadded 17-byte frame rejected
  let unpadded = [2, 7, 248, 0, 5, 0, 0, 0, 1, 0, 0, 0, 65, 66, 67, 68, 69]
  assert scpi.usbtmc_decode_dev_dep_msg_in(unpadded, 7).is_err()
  let padded = unpadded.concat([0, 0, 0])
  let (upay, _) = scpi.usbtmc_decode_dev_dep_msg_in(padded, 7)?
  assert upay == [65, 66, 67, 68, 69]
  // Out-of-range byte (256) rejected
  let bad_byte = [2, 7, 248, 0, 4, 0, 0, 0, 1, 0, 0, 0, 256, 0, 0, 0]
  assert scpi.usbtmc_decode_dev_dep_msg_in(bad_byte, 7).is_err()

  // SCPI stream_query_binary CRLF terminator handling without leaving stray bytes
  let blk = scpi.encode_binary_block([1, 2, 3, 4])?
  let opts_crlf = scpi.Options { terminator: "\r\n", max_response_bytes: 1024, timeout_ms: 1000 }
  // Valid CRLF followed by a second text response stays perfectly synchronized!
  let s_rx = (await io.from_bytes(blk.concat([13, 10, 49, 13, 10])))?
  let s_tx = (await io.buffer())?
  assert (await scpi.stream_query_binary(s_rx, s_tx, "WAV?", opts_crlf))? == [1, 2, 3, 4]
  assert (await scpi.stream_opc(s_rx, s_tx, opts_crlf))?
  // CR followed by non-LF rejected when terminator == "\r\n"
  let bad_crlf = (await io.from_bytes(blk.concat([13, 65])))?
  let bad_tx = (await io.buffer())?
  assert (await scpi.stream_query_binary(bad_crlf, bad_tx, "WAV?", opts_crlf)).is_err()
  // Bare LF rejected when terminator == "\r\n"
  let bare_lf = (await io.from_bytes(blk.concat([10])))?
  assert (await scpi.stream_query_binary(bare_lf, bad_tx, "WAV?", opts_crlf)).is_err()
  // LF mode consumes CRLF cleanly without leaving stray LF before next query
  let opts_lf = scpi.default_options()
  let crlf_in_lf = (await io.from_bytes(blk.concat([13, 10, 49, 10])))?
  assert (await scpi.stream_query_binary(crlf_in_lf, bad_tx, "WAV?", opts_lf))? == [1, 2, 3, 4]
  assert (await scpi.stream_opc(crlf_in_lf, bad_tx, opts_lf))?

  Ok(())
}

async fn main() effects { Async, Console } {
  println(await run_all())
}
"##;
    assert_eq!(run_shiki(src, json!({})), "Ok(())\n");
}

#[test]
fn scpi_stream_timeout_and_unterminated_binary_block() {
    // Keep-alive server sends an unterminated definite-length binary block,
    // then stalls on the next text query to prove `Options.timeout_ms` bounds latency.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 64];
        let _ = stream.read(&mut buf);
        // Send `#14ABCD` with NO trailing CR/LF and keep the socket open.
        stream.write_all(b"#14ABCD").unwrap();
        stream.flush().unwrap();
        // Wait for the next command and stall longer than `timeout_ms`.
        let _ = stream.read(&mut buf);
        thread::sleep(Duration::from_millis(600));
    });

    let src = format!(
        r#"
import std.scpi as scpi

async fn run_all() -> Result[Unit, String] effects {{ Async, Network }} {{
  let sock = (await scpi.tcp_connect("{addr}"))?
  defer {{ let _ = await Tcp.close(sock) }}
  let opts = scpi.Options {{ terminator: "\n", max_response_bytes: 1024, timeout_ms: 120 }}
  // Unterminated binary block returns immediately on an open keep-alive TCP socket.
  let raw = (await scpi.stream_query_binary_raw(sock, sock, "WAV?", opts))?
  assert raw == [65, 66, 67, 68]
  // Stalled query honors opts.timeout_ms instead of waiting for host default timeout.
  match await scpi.stream_query(sock, sock, "SLOW?", opts) {{
    Ok(_) => {{ return Err("expected SCPI stream timeout") }},
    Err(msg) => {{ assert msg.contains("timeout") }},
  }}
  Ok(())
}}

async fn main() effects {{ Async, Network, Console }} {{
  println(await run_all())
}}
"#
    );
    let start = std::time::Instant::now();
    assert_eq!(
        run_shiki(&src, json!({"network": [addr.to_string()]})),
        "Ok(())\n"
    );
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "SCPI timeout took {:?}",
        start.elapsed()
    );
    let _ = server.join();
}
