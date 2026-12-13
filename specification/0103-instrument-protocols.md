# 0103 — 計測器・産業装置プロトコル層（VISA/SCPI・Modbus・MQTT・OPC UA）

採用。実験室計測器および産業装置との連携に必要な 4 つのプロトコル標準モジュール（`std.scpi`、`std.modbus`、`std.mqtt`、`std.opcua`）と、既存の `Policy.tls` 許可に従う生 TLS ソケット接続 `Tcp.connect_tls` を追加する（#164）。新しい Cargo 依存クレートは一切追加せず、Edition 2026 の言語コアおよび公開 API の互換性を 100% 維持する。

## 設計原則とセキュリティ・ポリシー境界

1. **ポリシー回避の禁止**: すべてのネットワーク接続・シリアル接続は既存のホスト能力モデル（`Network`・`Serial` エフェクトおよび `Policy` の明示許可リスト）を通過する。
   - 平文 TCP（`Tcp.connect`）は `Policy.network` の正確な `IP:port` 一致を要求する。
   - TLS TCP（`Tcp.connect_tls(name, address)`、MQTTS 等で使用）は `Policy.network` の `address` と `Policy.tls` の `(address, name)` 組および証明書検証（独自 `ca_der` または webpki ルート）を両方要求する。ALPN に `http/1.1` を強制しないため、MQTT over TLS（8883 番）などの非 HTTP バイナリプロトコルにそのまま使える。
   - シリアル接続（`Serial.open` / `Serial.open_with`）は `Policy.serial_ports` の正確なデバイスパス一致を要求する。
   - ホストの `timeout_ms`、`receive_limit`、`Task.timeout` による打ち切りがすべての通信操作に適用される。
2. **差し替え可能なトランスポートとハードウェア不要テスト**:
   すべてのプロトコルモジュールは以下の 3 層を提供し、物理計測器や外部ネットワークなしで完全な単体・結合テストを可能にする。
   - **純粋コーデック & 同期トレイト層**: `ScpiTransport` / `ModbusTransport` / `MqttTransport` / `OpcUaTransport` と組み込みモック（`MockDevice`、`MockSlave`、`MockServer`）。`Async` もホストポリシーも不要。
   - **代数的エフェクトハンドラー層**: `ScpiWrite` / `ScpiQuery` / `ScpiQueryBytes`、`ModbusExchange`、`MqttSend` / `MqttRecv`、`OpcUaExchange` と `.handle(...)` による差し替え可能な計算。
   - **非同期ストリーム層（ADR 0082 `Reader` / `Writer`）**: `TcpStream`（平文・TLS、`Network` 効果）と `ByteBuffer`（メモリ内、`Async` のみでポリシー不要）の両方で同一の非同期クライアント関数が動作する。シリアル機器向けには `SerialPort`（`Serial` 効果）の非同期ラッパーを提供する。
3. **厳格な入力検証とサイズ上限**: すべてのフレーム・コマンド・トピック・ペイロードに上限（既定 64 KiB、最大 512 KiB）と構文検証を課し、不正入力・インジェクション・無限ループ・メモリ枯渇を未然に防ぐ。

## 1. `std.scpi` — VISA / SCPI 計測器層

- **インジェクション防止**: `validate_command` は空コマンド、4096 バイト超過、非 ASCII バイト、および CR（`\r`）・LF（`\n`）・NUL（`\0`）・ESC などの ASCII 制御文字をすべて拒否する。終端文字 `Options.terminator` は `"\n"`・`"\r\n"`・`"\r"` のみを許可する。
- **IEEE 488.2 共通コマンドとエラーキュー**:
  - `*IDN?` → `Identity { manufacturer, model, serial, firmware }`（`parse_identity`）
  - `*RST`（`reset`）、`*OPC?` → `Bool`（`parse_opc`）
  - `SYST:ERR?` → `ScpiError { code, message }`（`parse_error`、`is_ok()`）および上限付きエラーキュー排出 `drain_errors(max_count <= 256)`。
- **数値・配列・単位付き物理量（`Quantity`）**:
  - `parse_f64`（非有限値 NaN/Inf 拒否）、`parse_array`（カンマ区切り、上限 65,536 要素）。
  - 単位付きパーサーおよびクエリ: `parse_voltage`（`Quantity[F64, Volt]`）、`parse_current`（`Ampere`）、`parse_resistance`（`Ohm`）、`parse_frequency`（`Hz`）、`parse_temperature_c`（`Celsius`）、`parse_temperature_k`（`Kelvin`）、`parse_power`（`Watt`）、および任意の `Quantity` へ変換できる総称 `query_quantity[T, Q](..., convert: fn(F64) -> Q)`。
- **IEEE 488.2 確定長バイナリブロック**: `#<d><len><bytes>` の `encode_binary_block` / `parse_binary_block`（および非同期ストリームの正確長読み取り `stream_query_binary`）。不定長 `#0`、長さ桁不足、切り詰め、上限超過（512 KiB）、CR/LF 以外の末尾ゴミバイトを拒否する。
- **USBTMC 1.0 フレーミング抽象**: 12 バイトヘッダー（`MsgID`、`bTag`、`~bTag`、32 ビット LE `TransferSize`、EOM/TermChar 属性）と 4 バイト境界パディングを備えた `usbtmc_encode_dev_dep_msg_out`、`usbtmc_encode_request_dev_dep_msg_in`、`usbtmc_decode_dev_dep_msg_in`。
- **トランスポート**: `ScpiTransport` トレイト、`MockDevice`、エフェクト（`ScpiWrite`・`ScpiQuery`・`ScpiQueryBytes`）、非同期 `Reader`/`Writer` ストリーム（`tcp_connect`、`stream_*`）、および `SerialPort`（`serial_open`・`serial_write`・`serial_query`・`serial_close`）。

## 2. `std.modbus` — Modbus TCP & RTU

- **プロトコルコーデック**:
  - 対応ファンクションコード: FC01（Read Coils、1..=2000）、FC02（Read Discrete Inputs、1..=2000）、FC03（Read Holding Registers、1..=125）、FC04（Read Input Registers、1..=125）、FC05（Write Single Coil）、FC06（Write Single Register）、FC15（Write Multiple Coils、1..=1968）、FC16（Write Multiple Registers、1..=123）。
  - `Array[Int]` と `Array[U16]` の両方でレジスタを扱える補助（`registers_to_u16`、`u16_to_registers`、`read_holding_registers_u16`、`read_input_registers_u16`）。
  - 例外応答（`fc | 0x80`）を `ExceptionCode`（`IllegalFunction`・`IllegalDataAddress`・`IllegalDataValue`・`ServerDeviceFailure`・`Acknowledge`・`ServerDeviceBusy`・`MemoryParityError`・`GatewayPathUnavailable`・`GatewayTargetFailed`・`OtherException(Int)`）へ型付き復号。
- **フレーミング**:
  - **Modbus TCP（MBAP）**: 7 バイトヘッダー（`transaction_id`、`protocol_id == 0`、`length`、`unit_id`）、PDU 最大 253 バイト。応答の `transaction_id`・`unit_id`・`protocol_id` 一致を検証する。
  - **Modbus RTU**: `[unit_id (0..=247), PDU..., crc_lo, crc_hi]`。`crc16` / `verify_crc16` は Modbus 多項式 `0xA001`（初期値 `0xFFFF`、リトルエンディアン送出）を実装し、破損フレームを拒否する。
- **ビット・ワード補助（将来のビットフィールド #160 と連携）**:
  - `reg_bit`、`reg_with_bit`、`reg_bits`、`reg_set_bits`、`reg_to_i16`、`i16_to_reg`、`regs_to_u32_be/le`、`regs_to_i32_be/le`、`regs_to_f32_be/le`、`f32_to_regs_be/le`、`pack_coils`、`unpack_coils`。
- **トランスポート & モック**: `ModbusTransport`、`ModbusExchange` エフェクト、FC01〜FC16 と例外応答を完全模擬する `MockSlave`、非同期 TCP MBAP クライアント（`tcp_connect`、`tcp_*`）、およびポリシー検証付きシリアル RTU クライアント（`rtu_serial_open`、`rtu_serial_exchange`）。

## 3. `std.mqtt` — MQTT 3.1.1 クライアント

- **パケットコーデック（MQTT 3.1.1）**:
  - `CONNECT`、`CONNACK`、`PUBLISH`（QoS 0 / QoS 1）、`PUBACK`、`SUBSCRIBE`、`SUBACK`、`UNSUBSCRIBE`、`UNSUBACK`、`PINGREQ`、`PINGRESP`、`DISCONNECT`。
  - 残余長 varint（1〜4 バイト、最大 268,435,455）の厳密な符号化・復号（5 バイト以上・切り詰め・パケット上限超過を拒否）。
  - 固定ヘッダーの予約フラグ（例: `SUBSCRIBE`/`UNSUBSCRIBE` の `0x02`、`PUBLISH` の不正 QoS=3）とパケット ID（1..=65535）を検証する。
  - トピック名検証（空・NUL・`+`/`#` 禁止）、トピックフィルタ検証（§4.7 ワイルドカード規則）、および `$` トピック規則を含む `topic_matches`。
- **非同期クライアントとストリーム / チャネル配送**:
  - `tcp_connect`（平文 TCP）および `tls_connect`（`Tcp.connect_tls`、MQTTS 8883 番向け、`Policy.network` + `Policy.tls` 検証）。
  - `connect`、`publish`、`publish_text`、`subscribe`、`unsubscribe`、`ping`、`disconnect`。QoS 1 `PUBACK` や `SUBACK` の待機中に到着した割り込み `PUBLISH` を取りこぼさず自動 `PUBACK` 応答したうえで呼び出し元へ返す。
  - 受信ストリーム操作 `next_message`（QoS 1 自動 `PUBACK`、`PINGREQ` 自動 `PINGRESP`）および Shiki の `Channel[Message]` へ転送する `pump_to_channel`。
  - `MqttTransport`、`MqttSend` / `MqttRecv` エフェクト、および `ByteBuffer` / ループバック TCP ブローカーによるハードウェア不要テストに対応。

## 4. `std.opcua` — OPC UA 初期読み取り専用サブセット

### 対象範囲（v1 読み取り専用サブセット）

- **バイナリフレーミング（OPC UA Part 6）**:
  - チャンクヘッダー（8 バイト: `HEL`/`ACK`/`ERR`/`OPN`/`CLO`/`MSG` + ChunkType `'F'` + 32 ビット LE `MessageSize`）。`ERR` チャンクはサーバーの `StatusCode` と理由文字列をエラーとして返す。
  - チャネル・セッションのライフサイクル: `HEL`→`ACK`、`OpenSecureChannel`（`i=446`/`449`）、`CreateSession`（`i=461`/`464`）、`ActivateSession`（`i=467`/`470`、AnonymousIdentityToken `i=321`）、`CloseSession`（`i=473`/`476`）、`CloseSecureChannel`（`i=452`）。
  - 読み取りサービス: `ReadRequest`（`i=631`、AttributeId 13 = Value、最大 1024 ノード）と `ReadResponse`（`i=634`）。
- **データ型**:
  - `NodeId`: `Numeric(ns, id)`（TwoByte/FourByte/Numeric 自動選択）と `StringId(ns, id)`。標準文字列表記（`"i=2258"`、`"ns=2;i=1001"`、`"ns=2;s=Sensor.Temp"`）の `parse_node_id` / `format_node_id`。
  - `Variant`: `Null`、`Boolean`、`Int32`、`UInt32`、`Int64`、`Float`、`Double`、`StringVal`、`StatusVal`（受信時は SByte/Byte/Int16/UInt16 も対応；配列 Variant は明示エラーで拒否）。
  - `DataValue`（エンコーディングマスク全ビット: Value・StatusCode・Source/Server Timestamp・Picoseconds）と `StatusCode`（`is_good`/`is_uncertain`/`is_bad`、`status_name`）。
- **テスト性**: バイナリフレーム全体を処理する純粋な `MockServer`（`OpcUaTransport` 実装）、`OpcUaExchange` エフェクト、および `Reader`/`Writer` 非同期クライアント（`connect_session`、`read_nodes`、`read_node`、`close_session`）。

### セキュリティポリシー境界（重要）

- 初期サブセットは `SecurityPolicy#None`（`http://opcfoundation.org/UA/SecurityPolicy#None`）のみを実装する。
- `validate_endpoint_url(url, allow_remote_insecure)` および `tcp_connect(address, allow_remote_insecure)` は既定（`allow_remote_insecure = false`）で **厳密なループバック（`localhost`、4 オクテット十進 `127.0.0.0/8`、`[::1]`）のみを許可** し、authority 内の `@`/`?`/`#` や不正ポート・末尾ゴミを拒否することで、平文・無認証 OPC UA が誤ってリモート装置へ送出されることを防ぐ。
- リモートの平文エンドポイントへ接続するには、呼び出し側が明示的に `allow_remote_insecure = true` を指定したうえで、さらに実行ポリシーの `Policy.network` に当該 `IP:port` が許可されている必要がある。
- 応答検証では `SecureChannelId`（非ゼロ・ヘッダー/本文一致）、`TokenId`、`RequestId`、`RequestHandle`、サーバー `SequenceNumber` の単調増加、`ReadResponse` 要素数一致、および `CloseSessionResponse`（`i=476`）を厳格に照合する。

### 今後のロードマップ（OPC UA 拡張）

1. **暗号化・署名チャネル**: `Basic256Sha256` / `Aes128_Sha256_RsaOaep` の非対称・対称署名暗号化、X.509 アプリケーション証明書検証（`Policy` 管理）、ユーザー名/パスワード認証（資格情報はポリシー環境変数参照）。
2. **アドレス空間参照と書き込み**: `BrowseRequest` / `BrowseNextRequest`、`WriteRequest` / `WriteResponse`（明示的な書き込み許可境界と併設）、配列・構造体 Variant。
3. **購読・監視アイテム**: `CreateSubscription`、`CreateMonitoredItems`、`Publish` ループによる非同期 `Channel[DataValue]` 配信およびマルチチャンク（`'C'`/`'F'`）再構成。

## 互換性

- 新規追加はすべて標準ライブラリモジュール（`std.scpi`、`std.modbus`、`std.mqtt`、`std.opcua`、`std.net.tcp_connect_tls`）およびホスト操作 `Tcp.connect_tls` のみ。
- Edition 2026 の予約語・演算子・組み込み型・組み込みメソッド・エフェクト一覧は変更しない（`shiki compat --against specification/edition-2026.json` が `"compatible": true` を返す）。

## 検証

`crates/shiki-interpreter/tests/instrument_protocols.rs` で以下をハードウェア不要で包括的に検証する。

- **SCPI**: `*IDN?`、`*RST`、`*OPC?`、`SYST:ERR?` エラーキュー排出、数値・配列・`Quantity` 単位変換（Volt/Ampere/Ohm/Hz/Celsius）、IEEE 488.2 確定長バイナリブロック往復・異常系拒否、USBTMC 1.0 フレーミング、改行/制御文字インジェクション拒否、モック・エフェクトハンドラー・`ByteBuffer`・ループバック TCP 計測器。
- **Modbus**: CRC-16/Modbus 既知ベクター検証と破損拒否、FC01〜FC06・FC15・FC16 全機能、例外コード（IllegalFunction/IllegalDataAddress/IllegalDataValue/ServerDeviceFailure）復号、ビット/ワード/`U16`/`I16`/`I32`/`F32` 変換、RTU フレーム往復、`MockSlave`、エフェクトハンドラー、ループバック Modbus TCP サーバー。
- **MQTT 3.1.1**: 全パケット種別（CONNECT〜DISCONNECT）の符号化/復号、残余長 varint 境界値（0、127、128、16383、16384、268435455）と異常拒否、トピックワイルドカード（`+`、`#`、`$` 規則）検証、割り込み PUBLISH 処理、`ByteBuffer` モック、ループバック TCP ブローカーと `Channel[Message]` 配信、およびループバック TLS（`Tcp.connect_tls`）検証。
- **OPC UA**: `NodeId`（Numeric/String）・`Variant`・`DataValue`・`StatusCode` 符号化/復号、`SecurityPolicy#None` ループバック境界拒否と明示許可、`MockServer` による全バイナリハンドシェイク（HEL/ACK/OPN/CreateSession/ActivateSession/Read/CloseSession/CLO）、エフェクトハンドラー、ループバック TCP OPC UA サーバー。
- **ポリシー拒否**: 未許可 `Tcp.connect`、`Tcp.connect_tls`、`Serial.open` がすべて `Err("permission denied: ...")` となることの確認。
