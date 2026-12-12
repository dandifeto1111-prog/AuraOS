//! Native 100% Pure-Rust Google Quick Share LAN + BLE Protocol Engine (`_FC9F5ED42C8A._tcp.local.`).
//! - Implements Nearby Connections (`OfflineFrame`), UKEY2 (`P256_SHA512`), `SecureMessage` (`AES-256-CBC + HMAC-SHA256`),
//!   and Nearby Sharing (`IntroductionFrame` / `PayloadTransferFrame`) purely with `prost` derive structs (no `protoc.exe`).
//! - Uses `mdns-sd` for LAN discovery & advertising plus best-effort WinRT BLE Fast-Initiation (`0xFE2C`) scan/beacon.

use aes::Aes256;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use cipher::{block_padding::Pkcs7, BlockDecryptMut, BlockEncryptMut, KeyIvInit};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use p256::ecdh::diffie_hellman;
use p256::elliptic_curve::rand_core::{OsRng, RngCore};
use p256::elliptic_curve::sec1::{FromEncodedPoint, ToEncodedPoint};
use p256::{EncodedPoint, PublicKey, SecretKey};
use prost::Message;
use sha2::{Digest, Sha256, Sha512};
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot, Mutex};

type Aes256CbcEnc = cbc::Encryptor<Aes256>;
type Aes256CbcDec = cbc::Decryptor<Aes256>;
type HmacSha256 = Hmac<Sha256>;

pub const QUICKSHARE_MDNS_TYPE: &str = "_FC9F5ED42C8A._tcp.local.";
const MAX_FRAME_LEN: usize = 8 * 1024 * 1024;
const FILE_CHUNK_SIZE: usize = 512 * 1024;
const UKEY2_D2D_SALT: &str = "82AA55A0D397F88346CA1CEE8D3909B95F13FA7DEB1D4AB38376B8256DA85510";
const UKEY2_KEY_SALT: &str = "BF9D2A53C63616D75DB0A7165B91C1EF73E537F2427405FA23610A4BE657642E";
const BLE_FAST_INIT_SERVICE_DATA: &[u8] = &[
    252, 18, 142, 1, 66, 0, 0, 0, 0, 0, 0, 0, 0, 0, 191, 45, 91, 160, 225, 216, 117, 36, 202, 0,
];

// ==================== PROTOBUF WIRE DEFINITIONS ====================

pub mod proto {
    use prost::Message;

    #[derive(Clone, PartialEq, Message)]
    pub struct SecureMessage {
        #[prost(bytes = "vec", tag = "1")]
        pub header_and_body: Vec<u8>,
        #[prost(bytes = "vec", tag = "2")]
        pub signature: Vec<u8>,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct Header {
        #[prost(int32, tag = "1")]
        pub signature_scheme: i32,
        #[prost(int32, tag = "2")]
        pub encryption_scheme: i32,
        #[prost(bytes = "vec", optional, tag = "3")]
        pub verification_key_id: Option<Vec<u8>>,
        #[prost(bytes = "vec", optional, tag = "4")]
        pub decryption_key_id: Option<Vec<u8>>,
        #[prost(bytes = "vec", optional, tag = "5")]
        pub iv: Option<Vec<u8>>,
        #[prost(bytes = "vec", optional, tag = "6")]
        pub public_metadata: Option<Vec<u8>>,
        #[prost(uint32, optional, tag = "7")]
        pub associated_data_length: Option<u32>,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct HeaderAndBody {
        #[prost(message, required, tag = "1")]
        pub header: Header,
        #[prost(bytes = "vec", tag = "2")]
        pub body: Vec<u8>,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct EcP256PublicKey {
        #[prost(bytes = "vec", tag = "1")]
        pub x: Vec<u8>,
        #[prost(bytes = "vec", tag = "2")]
        pub y: Vec<u8>,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct GenericPublicKey {
        #[prost(int32, tag = "1")]
        pub r#type: i32,
        #[prost(message, optional, tag = "2")]
        pub ec_p256_public_key: Option<EcP256PublicKey>,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct DeviceToDeviceMessage {
        #[prost(bytes = "vec", optional, tag = "1")]
        pub message: Option<Vec<u8>>,
        #[prost(int32, optional, tag = "2")]
        pub sequence_number: Option<i32>,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct GcmMetadata {
        #[prost(int32, tag = "1")]
        pub r#type: i32,
        #[prost(int32, optional, tag = "2")]
        pub version: Option<i32>,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct Ukey2Message {
        #[prost(int32, optional, tag = "1")]
        pub message_type: Option<i32>,
        #[prost(bytes = "vec", optional, tag = "2")]
        pub message_data: Option<Vec<u8>>,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct Ukey2Alert {
        #[prost(int32, optional, tag = "1")]
        pub r#type: Option<i32>,
        #[prost(string, optional, tag = "2")]
        pub error_message: Option<String>,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct CipherCommitment {
        #[prost(int32, optional, tag = "1")]
        pub handshake_cipher: Option<i32>,
        #[prost(bytes = "vec", optional, tag = "2")]
        pub commitment: Option<Vec<u8>>,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct Ukey2ClientInit {
        #[prost(int32, optional, tag = "1")]
        pub version: Option<i32>,
        #[prost(bytes = "vec", optional, tag = "2")]
        pub random: Option<Vec<u8>>,
        #[prost(message, repeated, tag = "3")]
        pub cipher_commitments: Vec<CipherCommitment>,
        #[prost(string, optional, tag = "4")]
        pub next_protocol: Option<String>,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct Ukey2ServerInit {
        #[prost(int32, optional, tag = "1")]
        pub version: Option<i32>,
        #[prost(bytes = "vec", optional, tag = "2")]
        pub random: Option<Vec<u8>>,
        #[prost(int32, optional, tag = "3")]
        pub handshake_cipher: Option<i32>,
        #[prost(bytes = "vec", optional, tag = "4")]
        pub public_key: Option<Vec<u8>>,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct Ukey2ClientFinished {
        #[prost(bytes = "vec", optional, tag = "1")]
        pub public_key: Option<Vec<u8>>,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct OfflineFrame {
        #[prost(int32, optional, tag = "1")]
        pub version: Option<i32>,
        #[prost(message, optional, tag = "2")]
        pub v1: Option<NcV1Frame>,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct NcV1Frame {
        #[prost(int32, optional, tag = "1")]
        pub r#type: Option<i32>,
        #[prost(message, optional, tag = "2")]
        pub connection_request: Option<NcConnectionRequestFrame>,
        #[prost(message, optional, tag = "3")]
        pub connection_response: Option<NcConnectionResponseFrame>,
        #[prost(message, optional, tag = "4")]
        pub payload_transfer: Option<PayloadTransferFrame>,
        #[prost(message, optional, tag = "5")]
        pub bandwidth_upgrade_negotiation: Option<BandwidthUpgradeNegotiationFrame>,
        #[prost(message, optional, tag = "6")]
        pub keep_alive: Option<KeepAliveFrame>,
        #[prost(message, optional, tag = "7")]
        pub disconnection: Option<DisconnectionFrame>,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct MediumMetadata {
        #[prost(bool, optional, tag = "1")]
        pub supports_5_ghz: Option<bool>,
        #[prost(bool, optional, tag = "4")]
        pub supports_6_ghz: Option<bool>,
        #[prost(bool, optional, tag = "5")]
        pub mobile_radio: Option<bool>,
        #[prost(int32, optional, tag = "6")]
        pub ap_frequency: Option<i32>,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct ConnectionsDevice {
        #[prost(string, optional, tag = "1")]
        pub endpoint_id: Option<String>,
        #[prost(int32, optional, tag = "2")]
        pub endpoint_type: Option<i32>,
        #[prost(bytes = "vec", optional, tag = "4")]
        pub endpoint_info: Option<Vec<u8>>,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct NcConnectionRequestFrame {
        #[prost(string, optional, tag = "1")]
        pub endpoint_id: Option<String>,
        #[prost(bytes = "vec", optional, tag = "2")]
        pub endpoint_name: Option<Vec<u8>>,
        #[prost(bytes = "vec", optional, tag = "3")]
        pub handshake_data: Option<Vec<u8>>,
        #[prost(int32, optional, tag = "4")]
        pub nonce: Option<i32>,
        #[prost(int32, repeated, packed = "false", tag = "5")]
        pub mediums: Vec<i32>,
        #[prost(bytes = "vec", optional, tag = "6")]
        pub endpoint_info: Option<Vec<u8>>,
        #[prost(message, optional, tag = "7")]
        pub medium_metadata: Option<MediumMetadata>,
        #[prost(int32, optional, tag = "8")]
        pub keep_alive_interval_millis: Option<i32>,
        #[prost(int32, optional, tag = "9")]
        pub keep_alive_timeout_millis: Option<i32>,
        #[prost(int32, optional, tag = "10")]
        pub device_type: Option<i32>,
        #[prost(message, optional, tag = "12")]
        pub connections_device: Option<ConnectionsDevice>,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct OsInfo {
        #[prost(int32, optional, tag = "1")]
        pub r#type: Option<i32>,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct NcConnectionResponseFrame {
        #[prost(int32, optional, tag = "1")]
        pub status: Option<i32>,
        #[prost(bytes = "vec", optional, tag = "2")]
        pub handshake_data: Option<Vec<u8>>,
        #[prost(int32, optional, tag = "3")]
        pub response: Option<i32>,
        #[prost(message, optional, tag = "4")]
        pub os_info: Option<OsInfo>,
        #[prost(int32, optional, tag = "5")]
        pub multiplex_socket_bitmask: Option<i32>,
        #[prost(int32, optional, tag = "6")]
        pub nearby_connections_version: Option<i32>,
        #[prost(int32, optional, tag = "7")]
        pub safe_to_disconnect_version: Option<i32>,
        #[prost(int32, optional, tag = "9")]
        pub keep_alive_timeout_millis: Option<i32>,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct PayloadHeader {
        #[prost(int64, optional, tag = "1")]
        pub id: Option<i64>,
        #[prost(int32, optional, tag = "2")]
        pub r#type: Option<i32>,
        #[prost(int64, optional, tag = "3")]
        pub total_size: Option<i64>,
        #[prost(bool, optional, tag = "4")]
        pub is_sensitive: Option<bool>,
        #[prost(string, optional, tag = "5")]
        pub file_name: Option<String>,
        #[prost(string, optional, tag = "6")]
        pub parent_folder: Option<String>,
        #[prost(int64, optional, tag = "7")]
        pub last_modified_timestamp_millis: Option<i64>,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct PayloadChunk {
        #[prost(int32, optional, tag = "1")]
        pub flags: Option<i32>,
        #[prost(int64, optional, tag = "2")]
        pub offset: Option<i64>,
        #[prost(bytes = "vec", optional, tag = "3")]
        pub body: Option<Vec<u8>>,
        #[prost(int32, optional, tag = "4")]
        pub index: Option<i32>,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct ControlMessage {
        #[prost(int32, optional, tag = "1")]
        pub event: Option<i32>,
        #[prost(int64, optional, tag = "2")]
        pub offset: Option<i64>,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct BandwidthUpgradeNegotiationFrame {
        #[prost(int32, optional, tag = "1")]
        pub event_type: Option<i32>,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct PayloadTransferFrame {
        #[prost(int32, optional, tag = "1")]
        pub packet_type: Option<i32>,
        #[prost(message, optional, tag = "2")]
        pub payload_header: Option<PayloadHeader>,
        #[prost(message, optional, tag = "3")]
        pub payload_chunk: Option<PayloadChunk>,
        #[prost(message, optional, tag = "4")]
        pub control_message: Option<ControlMessage>,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct KeepAliveFrame {
        #[prost(bool, optional, tag = "1")]
        pub ack: Option<bool>,
        #[prost(uint32, optional, tag = "2")]
        pub seq_num: Option<u32>,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct DisconnectionFrame {
        #[prost(bool, optional, tag = "1")]
        pub request_safe_to_disconnect: Option<bool>,
        #[prost(bool, optional, tag = "2")]
        pub ack_safe_to_disconnect: Option<bool>,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct FileMetadata {
        #[prost(string, optional, tag = "1")]
        pub name: Option<String>,
        #[prost(int32, optional, tag = "2")]
        pub r#type: Option<i32>,
        #[prost(int64, optional, tag = "3")]
        pub payload_id: Option<i64>,
        #[prost(int64, optional, tag = "4")]
        pub size: Option<i64>,
        #[prost(string, optional, tag = "5")]
        pub mime_type: Option<String>,
        #[prost(int64, optional, tag = "6")]
        pub id: Option<i64>,
        #[prost(string, optional, tag = "7")]
        pub parent_folder: Option<String>,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct TextMetadata {
        #[prost(string, optional, tag = "2")]
        pub text_title: Option<String>,
        #[prost(int32, optional, tag = "3")]
        pub r#type: Option<i32>,
        #[prost(int64, optional, tag = "4")]
        pub payload_id: Option<i64>,
        #[prost(int64, optional, tag = "5")]
        pub size: Option<i64>,
        #[prost(int64, optional, tag = "6")]
        pub id: Option<i64>,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct SharingFrame {
        #[prost(int32, optional, tag = "1")]
        pub version: Option<i32>,
        #[prost(message, optional, tag = "2")]
        pub v1: Option<SharingV1Frame>,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct SharingV1Frame {
        #[prost(int32, optional, tag = "1")]
        pub r#type: Option<i32>,
        #[prost(message, optional, tag = "2")]
        pub introduction: Option<IntroductionFrame>,
        #[prost(message, optional, tag = "3")]
        pub connection_response: Option<SharingResponseFrame>,
        #[prost(message, optional, tag = "4")]
        pub paired_key_encryption: Option<PairedKeyEncryptionFrame>,
        #[prost(message, optional, tag = "5")]
        pub paired_key_result: Option<PairedKeyResultFrame>,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct IntroductionFrame {
        #[prost(message, repeated, tag = "1")]
        pub file_metadata: Vec<FileMetadata>,
        #[prost(message, repeated, tag = "2")]
        pub text_metadata: Vec<TextMetadata>,
        #[prost(string, optional, tag = "3")]
        pub required_package: Option<String>,
        #[prost(bool, optional, tag = "6")]
        pub start_transfer: Option<bool>,
        #[prost(int32, optional, tag = "8")]
        pub use_case: Option<i32>,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct SharingResponseFrame {
        #[prost(int32, optional, tag = "1")]
        pub status: Option<i32>,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct PairedKeyEncryptionFrame {
        #[prost(bytes = "vec", optional, tag = "1")]
        pub signed_data: Option<Vec<u8>>,
        #[prost(bytes = "vec", optional, tag = "2")]
        pub secret_id_hash: Option<Vec<u8>>,
        #[prost(bytes = "vec", optional, tag = "3")]
        pub optional_signed_data: Option<Vec<u8>>,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct PairedKeyResultFrame {
        #[prost(int32, optional, tag = "1")]
        pub status: Option<i32>,
    }
}

// ==================== PUBLIC TYPES & EVENTS ====================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QsDeviceType {
    Unknown = 0,
    Phone = 1,
    Tablet = 2,
    Laptop = 3,
}

impl QsDeviceType {
    pub fn from_raw(v: u8) -> Self {
        match v {
            1 => Self::Phone,
            2 => Self::Tablet,
            3 => Self::Laptop,
            _ => Self::Unknown,
        }
    }

    pub fn label_es(self) -> &'static str {
        match self {
            Self::Phone => "Android",
            Self::Tablet => "Tablet",
            Self::Laptop => "PC / Laptop",
            Self::Unknown => "Quick Share",
        }
    }
}

#[derive(Debug, Clone)]
pub struct QsPeer {
    pub id: String,
    pub fullname: String,
    pub name: String,
    pub ip: IpAddr,
    pub port: u16,
    pub device_type: QsDeviceType,
}

#[derive(Debug)]
pub enum QsEvent {
    PeerDiscovered(QsPeer),
    PeerRemoved(String),
    IncomingOffer {
        id: String,
        sender_name: String,
        pin: String,
        files: Vec<(String, u64)>,
        is_text: bool,
        responder: oneshot::Sender<bool>,
    },
    ReceiveProgress {
        id: String,
        bytes_done: u64,
        total_bytes: u64,
    },
    FileReceived {
        sender_name: String,
        file_name: String,
        path: PathBuf,
        size: u64,
    },
    TextReceived {
        sender_name: String,
        text: String,
    },
}

// ==================== CRYPTO & WIRE HELPERS ====================

fn random_bytes(len: usize) -> Vec<u8> {
    let mut buf = vec![0u8; len];
    OsRng.fill_bytes(&mut buf);
    buf
}

fn random_endpoint_id() -> [u8; 4] {
    const ALNUM: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let mut out = [b'A'; 4];
    let rnd = random_bytes(4);
    for (i, b) in rnd.into_iter().enumerate() {
        out[i] = ALNUM[(b as usize) % ALNUM.len()];
    }
    out
}

pub fn gen_mdns_service_name(endpoint_id: [u8; 4]) -> String {
    let mut b = Vec::with_capacity(10);
    b.push(0x23);
    b.extend_from_slice(&endpoint_id);
    b.extend_from_slice(&[0xFC, 0x9F, 0x5E]);
    b.extend_from_slice(&[0x00, 0x00]);
    URL_SAFE_NO_PAD.encode(&b)
}

pub fn encode_endpoint_info(device_type: u8, name: &str) -> Vec<u8> {
    let mut rec = Vec::with_capacity(18 + name.len());
    rec.push((device_type & 0x07) << 1);
    rec.extend_from_slice(&random_bytes(16));
    let nb = &name.as_bytes()[..name.len().min(200)];
    rec.push(nb.len() as u8);
    rec.extend_from_slice(nb);
    rec
}

pub fn parse_endpoint_info(bytes: &[u8]) -> Result<(QsDeviceType, String), String> {
    if bytes.len() < 19 {
        return Err("Endpoint info demasiado corto".into());
    }
    let dt = (bytes[0] >> 1) & 0x07;
    let nlen = bytes[17] as usize;
    if 18 + nlen > bytes.len() {
        return Err("Longitud de nombre inválida".into());
    }
    let name = String::from_utf8_lossy(&bytes[18..18 + nlen]).trim().to_string();
    Ok((QsDeviceType::from_raw(dt), if name.is_empty() { "Dispositivo".into() } else { name }))
}

pub fn parse_mdns_endpoint_txt(encoded: &str) -> Result<(QsDeviceType, String), String> {
    let raw = URL_SAFE_NO_PAD
        .decode(encoded.as_bytes())
        .map_err(|e| format!("base64 txt inválido: {e}"))?;
    parse_endpoint_info(&raw)
}

fn encode_signed_be(unsigned: &[u8]) -> Vec<u8> {
    let mut trimmed = unsigned;
    while trimmed.len() > 1 && trimmed[0] == 0 {
        trimmed = &trimmed[1..];
    }
    if trimmed.is_empty() {
        return vec![0];
    }
    if (trimmed[0] & 0x80) != 0 {
        let mut out = Vec::with_capacity(1 + trimmed.len());
        out.push(0);
        out.extend_from_slice(trimmed);
        out
    } else {
        trimmed.to_vec()
    }
}

fn to_be_32(signed_be: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    if signed_be.len() >= 32 {
        out.copy_from_slice(&signed_be[signed_be.len() - 32..]);
    } else {
        out[32 - signed_be.len()..].copy_from_slice(signed_be);
    }
    out
}

fn p256_to_generic_key(pk: &PublicKey) -> proto::GenericPublicKey {
    let pt = pk.to_encoded_point(false);
    let x = pt.x().map(|v| v.as_slice()).unwrap_or(&[]);
    let y = pt.y().map(|v| v.as_slice()).unwrap_or(&[]);
    proto::GenericPublicKey {
        r#type: 1, // EC_P256
        ec_p256_public_key: Some(proto::EcP256PublicKey {
            x: encode_signed_be(x),
            y: encode_signed_be(y),
        }),
    }
}

fn generic_key_to_p256(gk: &proto::GenericPublicKey) -> Result<PublicKey, String> {
    let ec = gk
        .ec_p256_public_key
        .as_ref()
        .ok_or_else(|| "Falta ec_p256_public_key".to_string())?;
    let mut sec1 = Vec::with_capacity(65);
    sec1.push(0x04);
    sec1.extend_from_slice(&to_be_32(&ec.x));
    sec1.extend_from_slice(&to_be_32(&ec.y));
    let ep = EncodedPoint::from_bytes(&sec1).map_err(|e| format!("EncodedPoint: {e}"))?;
    Option::from(PublicKey::from_encoded_point(&ep))
        .ok_or_else(|| "Clave pública P-256 inválida".to_string())
}

fn hkdf_sha256(salt: &[u8], ikm: &[u8], info: &[u8]) -> [u8; 32] {
    let hk = Hkdf::<Sha256>::new(Some(salt), ikm);
    let mut out = [0u8; 32];
    let _ = hk.expand(info, &mut out);
    out
}

pub fn four_digit_pin(auth_bytes: &[u8]) -> String {
    let mut hash: i32 = 0;
    let mut mult: i32 = 1;
    for &b in auth_bytes {
        let sb = b as i8 as i32;
        hash = (hash + sb * mult) % 9973;
        mult = (mult * 31) % 9973;
    }
    format!("{:04}", hash.abs())
}

#[derive(Clone)]
struct SendKeyState {
    encrypt_key: [u8; 32],
    send_hmac_key: [u8; 32],
    send_seq: i32,
}

#[derive(Clone)]
struct RecvKeyState {
    decrypt_key: [u8; 32],
    recv_hmac_key: [u8; 32],
    recv_seq: i32,
}

#[derive(Clone)]
struct SessionKeys {
    tx: SendKeyState,
    rx: RecvKeyState,
    pin: String,
}

impl SendKeyState {
    fn encrypt_offline_frame(&mut self, frame: &proto::OfflineFrame) -> Result<Vec<u8>, String> {
        self.send_seq += 1;
        let d2d = proto::DeviceToDeviceMessage {
            sequence_number: Some(self.send_seq),
            message: Some(frame.encode_to_vec()),
        };
        let msg_bytes = d2d.encode_to_vec();
        let iv_vec = random_bytes(16);
        let mut iv = [0u8; 16];
        iv.copy_from_slice(&iv_vec);

        let mut enc_buf = vec![0u8; msg_bytes.len() + 16];
        enc_buf[..msg_bytes.len()].copy_from_slice(&msg_bytes);
        let enc_len = Aes256CbcEnc::new((&self.encrypt_key).into(), (&iv).into())
            .encrypt_padded_mut::<Pkcs7>(&mut enc_buf, msg_bytes.len())
            .map_err(|e| format!("Error cifrando AES-256-CBC: {e}"))?
            .len();
        enc_buf.truncate(enc_len);

        let hb = proto::HeaderAndBody {
            header: proto::Header {
                signature_scheme: 1,  // HMAC_SHA256
                encryption_scheme: 2, // AES_256_CBC
                verification_key_id: None,
                decryption_key_id: None,
                iv: Some(iv_vec),
                public_metadata: Some(
                    proto::GcmMetadata {
                        r#type: 13, // DEVICE_TO_DEVICE_MESSAGE
                        version: Some(1),
                    }
                    .encode_to_vec(),
                ),
                associated_data_length: None,
            },
            body: enc_buf,
        };
        let hb_bytes = hb.encode_to_vec();
        let mut mac = <HmacSha256 as Mac>::new_from_slice(&self.send_hmac_key)
            .map_err(|e| e.to_string())?;
        mac.update(&hb_bytes);
        let sig = mac.finalize().into_bytes().to_vec();

        Ok(proto::SecureMessage {
            header_and_body: hb_bytes,
            signature: sig,
        }
        .encode_to_vec())
    }
}

impl RecvKeyState {
    fn decrypt_offline_frame(&mut self, raw: &[u8]) -> Result<proto::OfflineFrame, String> {
        let smsg = proto::SecureMessage::decode(raw).map_err(|e| format!("SecureMessage: {e}"))?;
        let mut mac = <HmacSha256 as Mac>::new_from_slice(&self.recv_hmac_key)
            .map_err(|e| e.to_string())?;
        mac.update(&smsg.header_and_body);
        mac.verify_slice(&smsg.signature)
            .map_err(|_| "HMAC inválido en SecureMessage".to_string())?;

        let hb = proto::HeaderAndBody::decode(smsg.header_and_body.as_slice())
            .map_err(|e| format!("HeaderAndBody: {e}"))?;
        let iv_slice = hb.header.iv.as_deref().ok_or("Falta IV en SecureMessage")?;
        if iv_slice.len() != 16 {
            return Err("Longitud IV inválida".into());
        }
        let mut iv = [0u8; 16];
        iv.copy_from_slice(iv_slice);

        let mut dec_buf = hb.body.clone();
        let plain_len = Aes256CbcDec::new((&self.decrypt_key).into(), (&iv).into())
            .decrypt_padded_mut::<Pkcs7>(&mut dec_buf)
            .map_err(|_| "Error descifrando AES-256-CBC".to_string())?
            .len();
        dec_buf.truncate(plain_len);
        let plain = dec_buf;

        let d2d = proto::DeviceToDeviceMessage::decode(plain.as_slice())
            .map_err(|e| format!("DeviceToDeviceMessage: {e}"))?;
        self.recv_seq += 1;
        if d2d.sequence_number.unwrap_or(-1) != self.recv_seq {
            return Err(format!(
                "Secuencia fuera de orden ({:?} vs {})",
                d2d.sequence_number, self.recv_seq
            ));
        }

        proto::OfflineFrame::decode(d2d.message.as_deref().unwrap_or(&[]))
            .map_err(|e| format!("OfflineFrame interno: {e}"))
    }
}

impl SessionKeys {
    fn derive(
        local_sk: &SecretKey,
        peer_gk: &proto::GenericPublicKey,
        client_init_bytes: &[u8],
        server_init_bytes: &[u8],
        is_server: bool,
    ) -> Result<Self, String> {
        let peer_pk = generic_key_to_p256(peer_gk)?;
        let shared = diffie_hellman(local_sk.to_nonzero_scalar(), peer_pk.as_affine());
        let derived_secret = Sha256::digest(shared.raw_secret_bytes());

        let mut ukey_info = Vec::with_capacity(client_init_bytes.len() + server_init_bytes.len());
        ukey_info.extend_from_slice(client_init_bytes);
        ukey_info.extend_from_slice(server_init_bytes);

        let auth_string = hkdf_sha256(b"UKEY2 v1 auth", &derived_secret, &ukey_info);
        let next_secret = hkdf_sha256(b"UKEY2 v1 next", &derived_secret, &ukey_info);

        let d2d_salt = hex::decode(UKEY2_D2D_SALT).map_err(|e| e.to_string())?;
        let d2d_client = hkdf_sha256(&d2d_salt, &next_secret, b"client");
        let d2d_server = hkdf_sha256(&d2d_salt, &next_secret, b"server");

        let key_salt = hex::decode(UKEY2_KEY_SALT).map_err(|e| e.to_string())?;
        let c_enc = hkdf_sha256(&key_salt, &d2d_client, b"ENC:2");
        let c_sig = hkdf_sha256(&key_salt, &d2d_client, b"SIG:1");
        let s_enc = hkdf_sha256(&key_salt, &d2d_server, b"ENC:2");
        let s_sig = hkdf_sha256(&key_salt, &d2d_server, b"SIG:1");

        let (encrypt_key, send_hmac_key, decrypt_key, recv_hmac_key) = if is_server {
            (s_enc, s_sig, c_enc, c_sig)
        } else {
            (c_enc, c_sig, s_enc, s_sig)
        };

        Ok(Self {
            tx: SendKeyState {
                encrypt_key,
                send_hmac_key,
                send_seq: 0,
            },
            rx: RecvKeyState {
                decrypt_key,
                recv_hmac_key,
                recv_seq: 0,
            },
            pin: four_digit_pin(&auth_string),
        })
    }

    fn encrypt_offline_frame(&mut self, frame: &proto::OfflineFrame) -> Result<Vec<u8>, String> {
        self.tx.encrypt_offline_frame(frame)
    }

    fn decrypt_offline_frame(&mut self, raw: &[u8]) -> Result<proto::OfflineFrame, String> {
        self.rx.decrypt_offline_frame(raw)
    }

    fn split(self) -> (SendKeyState, RecvKeyState) {
        (self.tx, self.rx)
    }
}

// ==================== FRAMING & FILE SAFETY HELPERS ====================

fn qs_trace(msg: &str) {
    let Some(base) = std::env::var_os("LOCALAPPDATA") else {
        return;
    };
    let dir = PathBuf::from(base).join("AuraShell");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("aurashare_qs.log");
    if std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0) > 131_072 {
        let _ = std::fs::write(&path, "");
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _ = writeln!(f, "[{ts}] {msg}");
    }
}

fn infer_mime_and_file_type(path: &Path) -> (&'static str, i32) {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "jpg" | "jpeg" | "jpe" => ("image/jpeg", 1),
        "png" => ("image/png", 1),
        "gif" => ("image/gif", 1),
        "webp" => ("image/webp", 1),
        "bmp" => ("image/bmp", 1),
        "heic" | "heif" => ("image/heic", 1),
        "svg" => ("image/svg+xml", 1),
        "avif" => ("image/avif", 1),
        "ico" => ("image/x-icon", 1),
        "mp4" | "m4v" => ("video/mp4", 2),
        "mkv" => ("video/x-matroska", 2),
        "webm" => ("video/webm", 2),
        "mov" => ("video/quicktime", 2),
        "avi" => ("video/x-msvideo", 2),
        "3gp" => ("video/3gpp", 2),
        "apk" => ("application/vnd.android.package-archive", 3),
        "mp3" => ("audio/mpeg", 4),
        "wav" => ("audio/wav", 4),
        "ogg" | "opus" => ("audio/ogg", 4),
        "flac" => ("audio/flac", 4),
        "m4a" | "aac" => ("audio/mp4", 4),
        "pdf" => ("application/pdf", 0),
        "zip" => ("application/zip", 0),
        "rar" => ("application/vnd.rar", 0),
        "7z" => ("application/x-7z-compressed", 0),
        "txt" | "log" | "md" => ("text/plain", 0),
        "json" => ("application/json", 0),
        "csv" => ("text/csv", 0),
        "html" | "htm" => ("text/html", 0),
        _ => ("application/octet-stream", 0),
    }
}

fn build_nc_connection_response() -> proto::OfflineFrame {
    proto::OfflineFrame {
        version: Some(1),
        v1: Some(proto::NcV1Frame {
            r#type: Some(2), // CONNECTION_RESPONSE
            connection_response: Some(proto::NcConnectionResponseFrame {
                status: Some(0), // STATUS_OK
                handshake_data: None,
                response: Some(1), // ACCEPT
                os_info: Some(proto::OsInfo { r#type: Some(3) }), // WINDOWS
                multiplex_socket_bitmask: Some(0),
                nearby_connections_version: None,
                safe_to_disconnect_version: Some(1),
                keep_alive_timeout_millis: Some(600_000),
            }),
            ..Default::default()
        }),
    }
}

async fn write_frame_half<W: AsyncWriteExt + Unpin>(wr: &mut W, data: &[u8]) -> Result<(), String> {
    let len = (data.len() as u32).to_be_bytes();
    wr.write_all(&len).await.map_err(|e| e.to_string())?;
    wr.write_all(data).await.map_err(|e| e.to_string())?;
    wr.flush().await.map_err(|e| e.to_string())?;
    Ok(())
}

async fn write_frame(sock: &mut TcpStream, data: &[u8]) -> Result<(), String> {
    write_frame_half(sock, data).await
}

async fn read_frame_half<R: AsyncReadExt + Unpin>(rd: &mut R) -> Result<Option<Vec<u8>>, String> {
    let mut lb = [0u8; 4];
    match rd.read_exact(&mut lb).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e.to_string()),
    }
    let len = u32::from_be_bytes(lb) as usize;
    if len == 0 || len > MAX_FRAME_LEN {
        return Err(format!("Tamaño de trama fuera de rango: {len}"));
    }
    let mut buf = vec![0u8; len];
    rd.read_exact(&mut buf).await.map_err(|e| e.to_string())?;
    Ok(Some(buf))
}

async fn read_frame(sock: &mut TcpStream) -> Result<Vec<u8>, String> {
    read_frame_half(sock)
        .await?
        .ok_or_else(|| "El dispositivo cerró la conexión inesperadamente".to_string())
}

fn payload_offline_wrap_with_mtime(
    payload_id: i64,
    payload_type: i32,
    total_size: i64,
    file_name: Option<String>,
    last_modified_ms: Option<i64>,
    offset: i64,
    flags: i32,
    body: Vec<u8>,
) -> proto::OfflineFrame {
    proto::OfflineFrame {
        version: Some(1),
        v1: Some(proto::NcV1Frame {
            r#type: Some(3), // PAYLOAD_TRANSFER
            payload_transfer: Some(proto::PayloadTransferFrame {
                packet_type: Some(1), // DATA
                payload_header: Some(proto::PayloadHeader {
                    id: Some(payload_id),
                    r#type: Some(payload_type),
                    total_size: Some(total_size),
                    is_sensitive: Some(false),
                    file_name,
                    parent_folder: None,
                    last_modified_timestamp_millis: last_modified_ms.filter(|&v| v > 0),
                }),
                payload_chunk: Some(proto::PayloadChunk {
                    flags: Some(flags),
                    offset: Some(offset),
                    body: Some(body),
                    index: None,
                }),
                control_message: None,
            }),
            ..Default::default()
        }),
    }
}

fn payload_offline_wrap(
    payload_id: i64,
    payload_type: i32,
    total_size: i64,
    file_name: Option<String>,
    offset: i64,
    flags: i32,
    body: Vec<u8>,
) -> proto::OfflineFrame {
    payload_offline_wrap_with_mtime(
        payload_id,
        payload_type,
        total_size,
        file_name,
        None,
        offset,
        flags,
        body,
    )
}

async fn send_sharing_bytes_frame(
    sock: &mut TcpStream,
    keys: &mut SessionKeys,
    frame: &proto::SharingFrame,
) -> Result<(), String> {
    let bytes = frame.encode_to_vec();
    let len = bytes.len() as i64;
    let pid = i64::from_le_bytes(random_bytes(8).try_into().unwrap_or([1; 8])).abs().max(1);
    let f1 = payload_offline_wrap(pid, 1, len, None, 0, 0, bytes);
    let e1 = keys.encrypt_offline_frame(&f1)?;
    write_frame(sock, &e1).await?;

    let f2 = payload_offline_wrap(pid, 1, len, None, len, 1, Vec::new());
    let e2 = keys.encrypt_offline_frame(&f2)?;
    write_frame(sock, &e2).await?;
    Ok(())
}

fn build_disconnection_frame(request_safe: bool, ack_safe: bool) -> proto::OfflineFrame {
    proto::OfflineFrame {
        version: Some(1),
        v1: Some(proto::NcV1Frame {
            r#type: Some(6), // DISCONNECTION
            disconnection: Some(proto::DisconnectionFrame {
                request_safe_to_disconnect: Some(request_safe),
                ack_safe_to_disconnect: Some(ack_safe),
            }),
            ..Default::default()
        }),
    }
}

async fn send_disconnect(sock: &mut TcpStream, keys: Option<&mut SessionKeys>) {
    let frame = build_disconnection_frame(true, false);
    if let Some(k) = keys {
        if let Ok(enc) = k.encrypt_offline_frame(&frame) {
            let _ = write_frame(sock, &enc).await;
            let _ = sock.shutdown().await;
            return;
        }
    }
    let _ = write_frame(sock, &frame.encode_to_vec()).await;
    let _ = sock.shutdown().await;
}

pub fn safe_unique_dest_path(save_dir: &Path, raw_name: &str) -> Result<PathBuf, String> {
    let _ = std::fs::create_dir_all(save_dir);
    let base = Path::new(raw_name)
        .file_name()
        .and_then(|s| s.to_str())
        .map(|s| s.replace(['<', '>', ':', '"', '/', '\\', '|', '?', '*'], "_"))
        .filter(|s| !s.is_empty() && s != "." && s != "..")
        .unwrap_or_else(|| "archivo_recibido".to_string());

    let candidate = save_dir.join(&base);
    if !candidate.exists() {
        return Ok(candidate);
    }
    let stem = Path::new(&base)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("archivo");
    let ext = Path::new(&base).extension().and_then(|s| s.to_str());
    for idx in 1..1000u32 {
        let next_name = match ext {
            Some(e) if !e.is_empty() => format!("{stem} ({idx}).{e}"),
            _ => format!("{stem} ({idx})"),
        };
        let p = save_dir.join(next_name);
        if !p.exists() {
            return Ok(p);
        }
    }
    Err("Demasiadas colisiones de nombre en carpeta destino".into())
}

// ==================== WINRT BLE FAST INITIATION (BEST-EFFORT) ====================

pub struct BleHelperGuard {
    active: bool,
    pub scanning: bool,
    _stop_tx: Option<oneshot::Sender<()>>,
}

impl BleHelperGuard {
    pub fn start(ble_ping_tx: mpsc::Sender<()>) -> Self {
        let mut scanning = false;
        let mut active = false;
        let (stop_tx, stop_rx) = oneshot::channel::<()>();

        // Run WinRT BLE publisher/watcher inside a tiny COM apartment thread so failure on desktop PCs without BT never blocks Tokio.
        let (status_tx, status_rx) = std::sync::mpsc::channel::<(bool, bool)>();
        std::thread::Builder::new()
            .name("AuraOS-QuickShare-BLE".into())
            .spawn(move || {
                use windows::Devices::Bluetooth::Advertisement::{
                    BluetoothLEAdvertisement, BluetoothLEAdvertisementDataSection,
                    BluetoothLEAdvertisementFilter, BluetoothLEAdvertisementPublisher,
                    BluetoothLEAdvertisementWatcher,
                };
                use windows::Foundation::TypedEventHandler;
                use windows::Storage::Streams::DataWriter;
                use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED};

                let ro_ok = unsafe { RoInitialize(RO_INIT_MULTITHREADED).is_ok() };

                let mut adv_ok = false;
                let publisher = (|| -> windows::core::Result<BluetoothLEAdvertisementPublisher> {
                    let dw = DataWriter::new()?;
                    dw.WriteByte(0x2C)?;
                    dw.WriteByte(0xFE)?;
                    dw.WriteBytes(BLE_FAST_INIT_SERVICE_DATA)?;
                    let buf = dw.DetachBuffer()?;
                    let sec = BluetoothLEAdvertisementDataSection::Create(0x16, &buf)?;
                    let adv = BluetoothLEAdvertisement::new()?;
                    adv.DataSections()?.Append(&sec)?;
                    let pub_inst = BluetoothLEAdvertisementPublisher::Create(&adv)?;
                    pub_inst.Start()?;
                    Ok(pub_inst)
                })();
                if publisher.is_ok() {
                    adv_ok = true;
                }

                let mut scan_ok = false;
                let last_ble_ping = std::sync::Arc::new(std::sync::Mutex::new(None::<std::time::Instant>));
                let watcher = (|| -> windows::core::Result<BluetoothLEAdvertisementWatcher> {
                    let filter = BluetoothLEAdvertisementFilter::new()?;
                    let w = BluetoothLEAdvertisementWatcher::Create(&filter)?;
                    let tx_c = ble_ping_tx.clone();
                    let ping_gate = std::sync::Arc::clone(&last_ble_ping);
                    let handler = TypedEventHandler::new(move |_, args: &Option<windows::Devices::Bluetooth::Advertisement::BluetoothLEAdvertisementReceivedEventArgs>| {
                        if let Some(ev) = args.as_ref() {
                            if let Ok(adv) = ev.Advertisement() {
                                if let Ok(secs) = adv.GetSectionsByType(0x16) {
                                    let cnt = secs.Size().unwrap_or(0);
                                    for i in 0..cnt {
                                        if let Ok(sec) = secs.GetAt(i) {
                                            if let Ok(buf) = sec.Data() {
                                                if let Ok(len) = buf.Length() {
                                                    if len >= 2 {
                                                        let mut head = vec![0u8; (len as usize).min(4)];
                                                        if let Ok(dr) = windows::Storage::Streams::DataReader::FromBuffer(&buf) {
                                                            if dr.ReadBytes(&mut head).is_ok()
                                                                && ((head[0] == 0x2C && head[1] == 0xFE)
                                                                    || (head[0] == 0xF3 && head[1] == 0xFE))
                                                            {
                                                                let should_ping = ping_gate
                                                                    .lock()
                                                                    .map(|mut g| {
                                                                        let ok = g.map_or(true, |t| t.elapsed().as_secs() >= 15);
                                                                        if ok {
                                                                            *g = Some(std::time::Instant::now());
                                                                        }
                                                                        ok
                                                                    })
                                                                    .unwrap_or(false);
                                                                if should_ping {
                                                                    let _ = tx_c.try_send(());
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        Ok(())
                    });
                    w.Received(&handler)?;
                    w.Start()?;
                    Ok(w)
                })();
                if watcher.is_ok() {
                    scan_ok = true;
                }

                let _ = status_tx.send((adv_ok, scan_ok));
                let _ = stop_rx.blocking_recv();

                if let Ok(p) = publisher {
                    let _ = p.Stop();
                }
                if let Ok(w) = watcher {
                    let _ = w.Stop();
                }
                if ro_ok {
                    unsafe { RoUninitialize() };
                }
            })
            .ok();

        if let Ok((a, s)) = status_rx.recv_timeout(std::time::Duration::from_millis(600)) {
            active = a;
            scanning = s;
        }
        Self {
            active,
            scanning,
            _stop_tx: Some(stop_tx),
        }
    }

    pub fn is_advertising(&self) -> bool {
        self.active
    }
}

// ==================== SERVER & CLIENT ENGINE ====================

#[derive(Clone)]
pub struct QuickShareConfig {
    pub alias: String,
    pub save_dir: PathBuf,
    pub auto_accept: bool,
    pub preferred_port: u16,
}

pub struct QuickShareHandle {
    pub port: u16,
    pub ble_advertising: bool,
    shutdown_tx: Option<oneshot::Sender<()>>,
    config_shared: Arc<Mutex<QuickShareConfig>>,
}

impl QuickShareHandle {
    pub async fn update_config(&self, alias: String, save_dir: PathBuf, auto_accept: bool) {
        let mut g = self.config_shared.lock().await;
        g.alias = alias;
        g.save_dir = save_dir;
        g.auto_accept = auto_accept;
    }

    pub fn stop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

pub async fn start_quickshare_engine(
    cfg: QuickShareConfig,
    events_tx: mpsc::Sender<QsEvent>,
    advertise_mdns: bool,
) -> Result<QuickShareHandle, String> {
    let listener = match TcpListener::bind(SocketAddr::from(([0, 0, 0, 0], cfg.preferred_port))).await {
        Ok(l) => l,
        Err(_) => TcpListener::bind("0.0.0.0:0")
            .await
            .map_err(|e| format!("No se pudo abrir socket Quick Share: {e}"))?,
    };
    let bound_port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let endpoint_id = random_endpoint_id();
    let own_service_prefix = gen_mdns_service_name(endpoint_id);

    let config_shared = Arc::new(Mutex::new(cfg.clone()));
    let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();

    let (ble_ping_tx, ble_ping_rx) = mpsc::channel::<()>(16);
    let ble_guard = if advertise_mdns {
        Some(BleHelperGuard::start(ble_ping_tx))
    } else {
        None
    };
    let ble_advertising = ble_guard.as_ref().is_some_and(|b| b.is_advertising());

    // Optional mDNS advertiser + browser
    let mdns = if advertise_mdns {
        ServiceDaemon::new().ok()
    } else {
        None
    };
    let mut reg_fullname = String::new();
    let mut browse_rx = if let Some(ref daemon) = mdns {
        let host = format!("{}.local.", cfg.alias.replace(' ', "-"));
        let ei = URL_SAFE_NO_PAD.encode(encode_endpoint_info(QsDeviceType::Laptop as u8, &cfg.alias));
        if let Ok(si) = ServiceInfo::new(
            QUICKSHARE_MDNS_TYPE,
            &own_service_prefix,
            &host,
            "",
            bound_port,
            &[("n", ei.as_str())][..],
        ) {
            let si = si.enable_addr_auto();
            reg_fullname = si.get_fullname().to_string();
            let _ = daemon.register(si);
        }
        daemon.browse(QUICKSHARE_MDNS_TYPE).ok()
    } else {
        None
    };

    let config_spawn = Arc::clone(&config_shared);
    tokio::spawn(async move {
        let _ble_hold = ble_guard;
        let mut ble_rx = Some(ble_ping_rx);
        let mut last_rebrowse = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(20))
            .unwrap_or_else(std::time::Instant::now);
        loop {
            tokio::select! {
                _ = &mut shutdown_rx => {
                    if let Some(ref d) = mdns {
                        if !reg_fullname.is_empty() {
                            let _ = d.unregister(&reg_fullname);
                        }
                        let _ = d.shutdown();
                    }
                    break;
                }
                ble_ev = async {
                    if let Some(ref mut rx) = ble_rx {
                        rx.recv().await
                    } else {
                        std::future::pending().await
                    }
                } => {
                    match ble_ev {
                        Some(()) => {
                            if last_rebrowse.elapsed() >= std::time::Duration::from_secs(15) {
                                last_rebrowse = std::time::Instant::now();
                                if let Some(ref d) = mdns {
                                    if !reg_fullname.is_empty() {
                                        browse_rx = d.browse(QUICKSHARE_MDNS_TYPE).ok();
                                    }
                                }
                            }
                        }
                        None => {
                            ble_rx = None;
                        }
                    }
                }
                accept_res = listener.accept() => {
                    if let Ok((sock, remote)) = accept_res {
                        let tx_c = events_tx.clone();
                        let cfg_c = Arc::clone(&config_spawn);
                        tokio::spawn(async move {
                            let _ = handle_inbound_connection(sock, remote, cfg_c, tx_c).await;
                        });
                    }
                }
                mdns_ev = async {
                    if let Some(ref rx) = browse_rx {
                        Some(rx.recv_async().await.ok())
                    } else {
                        std::future::pending::<Option<Option<ServiceEvent>>>().await
                    }
                } => {
                    match mdns_ev {
                        Some(Some(ev)) => {
                            match ev {
                                ServiceEvent::ServiceResolved(info) => {
                                    if !reg_fullname.is_empty() && info.fullname == reg_fullname {
                                        continue;
                                    }
                                    if let Some(ip) = info.get_addresses_v4().into_iter().next().map(IpAddr::V4)
                                        .or_else(|| info.get_addresses().iter().next().map(|s| s.to_ip_addr()))
                                    {
                                        let (dt, name) = info
                                            .get_property_val_str("n")
                                            .and_then(|s| parse_mdns_endpoint_txt(s).ok())
                                            .unwrap_or_else(|| (QsDeviceType::Unknown, info.fullname.clone()));
                                        let peer = QsPeer {
                                            id: format!("qs:{ip}:{}", info.port),
                                            fullname: info.fullname,
                                            name,
                                            ip,
                                            port: info.port,
                                            device_type: dt,
                                        };
                                        let _ = events_tx.send(QsEvent::PeerDiscovered(peer)).await;
                                    }
                                }
                                ServiceEvent::ServiceRemoved(_, fullname) => {
                                    let _ = events_tx.send(QsEvent::PeerRemoved(fullname)).await;
                                }
                                _ => {}
                            }
                        }
                        Some(None) | None => {
                            // Channel closed (e.g. mDNS daemon stopped); clear receiver so select! pends cleanly.
                            browse_rx = None;
                        }
                    }
                }
            }
        }
    });

    Ok(QuickShareHandle {
        port: bound_port,
        ble_advertising,
        shutdown_tx: Some(shutdown_tx),
        config_shared,
    })
}

struct OpenRecvFile {
    file: File,
    path: PathBuf,
    name: String,
    total_size: u64,
    written: u64,
}

async fn handle_inbound_connection(
    mut sock: TcpStream,
    remote: SocketAddr,
    cfg_shared: Arc<Mutex<QuickShareConfig>>,
    events_tx: mpsc::Sender<QsEvent>,
) -> Result<(), String> {
    let _ = sock.set_nodelay(true);
    let offer_id = format!("qs_{}", remote);

    // 1. ConnectionRequestFrame (plaintext OfflineFrame)
    let f1 = read_frame(&mut sock).await?;
    let off1 = proto::OfflineFrame::decode(f1.as_slice()).map_err(|e| e.to_string())?;
    let mut sender_name = format!("Android ({})", remote.ip());
    if let Some(v1) = off1.v1 {
        if let Some(req) = v1.connection_request {
            if let Some(ei) = req.endpoint_info.as_deref() {
                if let Ok((_, name)) = parse_endpoint_info(ei) {
                    sender_name = name;
                }
            }
        }
    }

    // 2. UKEY2 ClientInit -> ServerInit
    let ukey_ci_bytes = read_frame(&mut sock).await?;
    let ukey_ci_msg = proto::Ukey2Message::decode(ukey_ci_bytes.as_slice()).map_err(|e| e.to_string())?;
    if ukey_ci_msg.message_type.unwrap_or(0) != 2 {
        return Err("Esperaba Ukey2 ClientInit".into());
    }
    let ci = proto::Ukey2ClientInit::decode(ukey_ci_msg.message_data.as_deref().unwrap_or(&[]))
        .map_err(|e| e.to_string())?;
    let p256_commit = ci
        .cipher_commitments
        .into_iter()
        .find(|c| c.handshake_cipher == Some(100))
        .ok_or("No soporta P256_SHA512")?;

    let local_sk = SecretKey::random(&mut OsRng);
    let local_gk = p256_to_generic_key(&local_sk.public_key());
    let server_init = proto::Ukey2ServerInit {
        version: Some(1),
        random: Some(random_bytes(32)),
        handshake_cipher: Some(100),
        public_key: Some(local_gk.encode_to_vec()),
    };
    let server_init_bytes = proto::Ukey2Message {
        message_type: Some(3), // SERVER_INIT
        message_data: Some(server_init.encode_to_vec()),
    }
    .encode_to_vec();
    write_frame(&mut sock, &server_init_bytes).await?;

    // 3. UKEY2 ClientFinish -> verify commitment -> derive session keys
    let ukey_cf_bytes = read_frame(&mut sock).await?;
    let sha512 = Sha512::digest(&ukey_cf_bytes);
    if p256_commit.commitment.as_deref().unwrap_or(&[]) != sha512.as_slice() {
        return Err("Commitment UKEY2 no coincide".into());
    }
    let ukey_cf_msg = proto::Ukey2Message::decode(ukey_cf_bytes.as_slice()).map_err(|e| e.to_string())?;
    let cf = proto::Ukey2ClientFinished::decode(ukey_cf_msg.message_data.as_deref().unwrap_or(&[]))
        .map_err(|e| e.to_string())?;
    let peer_gk = proto::GenericPublicKey::decode(cf.public_key.as_deref().unwrap_or(&[]))
        .map_err(|e| e.to_string())?;

    let mut keys = SessionKeys::derive(&local_sk, &peer_gk, &ukey_ci_bytes, &server_init_bytes, true)?;

    // 4. Plaintext ConnectionResponse exchange
    let peer_cr_bytes = read_frame(&mut sock).await?;
    let _peer_cr = proto::OfflineFrame::decode(peer_cr_bytes.as_slice()).map_err(|e| e.to_string())?;
    let my_cr = build_nc_connection_response();
    write_frame(&mut sock, &my_cr.encode_to_vec()).await?;

    // 5. Send our PairedKeyEncryption
    let my_pke = proto::SharingFrame {
        version: Some(1),
        v1: Some(proto::SharingV1Frame {
            r#type: Some(3), // PAIRED_KEY_ENCRYPTION
            paired_key_encryption: Some(proto::PairedKeyEncryptionFrame {
                signed_data: Some(random_bytes(72)),
                secret_id_hash: Some(random_bytes(6)),
                optional_signed_data: None,
            }),
            ..Default::default()
        }),
    };
    send_sharing_bytes_frame(&mut sock, &mut keys, &my_pke).await?;

    // 6. Receive encrypted Nearby Sharing frames & payloads
    let mut bytes_bufs: HashMap<i64, Vec<u8>> = HashMap::new();
    let mut open_files: HashMap<i64, OpenRecvFile> = HashMap::new();
    let mut planned_files: HashMap<i64, (String, u64)> = HashMap::new();
    let mut planned_texts: HashMap<i64, (String, usize)> = HashMap::new();
    let mut total_expected: u64 = 0;
    let mut total_received: u64 = 0;
    let mut sent_pke_result = false;
    let mut finished = false;

    while !finished {
        let raw = match read_frame(&mut sock).await {
            Ok(b) => b,
            Err(_) => break,
        };
        let offline = keys.decrypt_offline_frame(&raw)?;
        let Some(v1) = offline.v1 else { continue };
        match v1.r#type.unwrap_or(0) {
            5 => {
                // KEEP_ALIVE -> Ack
                let ack = proto::OfflineFrame {
                    version: Some(1),
                    v1: Some(proto::NcV1Frame {
                        r#type: Some(5),
                        keep_alive: Some(proto::KeepAliveFrame { ack: Some(true), seq_num: None }),
                        ..Default::default()
                    }),
                };
                let enc = keys.encrypt_offline_frame(&ack)?;
                write_frame(&mut sock, &enc).await?;
            }
            6 => {
                break;
            }
            3 => {
                // PAYLOAD_TRANSFER
                let Some(pt) = v1.payload_transfer else { continue };
                let Some(ph) = pt.payload_header else { continue };
                let Some(pc) = pt.payload_chunk else { continue };
                let pid = ph.id.unwrap_or(0);
                let flags = pc.flags.unwrap_or(0);
                let chunk_data = pc.body.unwrap_or_default();

                match ph.r#type.unwrap_or(0) {
                    1 => {
                        // BYTES payload (control SharingFrame OR text payload!)
                        let buf = bytes_bufs.entry(pid).or_default();
                        buf.extend_from_slice(&chunk_data);
                        if (flags & 1) == 1 {
                            let full_bytes = bytes_bufs.remove(&pid).unwrap_or_default();
                            if let Some((_title, _sz)) = planned_texts.remove(&pid) {
                                let txt = String::from_utf8_lossy(&full_bytes).to_string();
                                let _ = events_tx
                                    .send(QsEvent::TextReceived {
                                        sender_name: sender_name.clone(),
                                        text: txt,
                                    })
                                    .await;
                                if planned_texts.is_empty() && open_files.is_empty() {
                                    send_disconnect(&mut sock, Some(&mut keys)).await;
                                    finished = true;
                                }
                                continue;
                            }
                            let sf = proto::SharingFrame::decode(full_bytes.as_slice())
                                .map_err(|e| format!("SharingFrame: {e}"))?;
                            if let Some(sv1) = sf.v1 {
                                match sv1.r#type.unwrap_or(0) {
                                    3 => {
                                        // Peer PAIRED_KEY_ENCRYPTION -> respond UNABLE(3)
                                        if !sent_pke_result {
                                            sent_pke_result = true;
                                            let res = proto::SharingFrame {
                                                version: Some(1),
                                                v1: Some(proto::SharingV1Frame {
                                                    r#type: Some(4), // PAIRED_KEY_RESULT
                                                    paired_key_result: Some(proto::PairedKeyResultFrame {
                                                        status: Some(3), // UNABLE
                                                    }),
                                                    ..Default::default()
                                                }),
                                            };
                                            send_sharing_bytes_frame(&mut sock, &mut keys, &res).await?;
                                        }
                                    }
                                    1 => {
                                        // INTRODUCTION
                                        let Some(intro) = sv1.introduction else { continue };
                                        let cfg = cfg_shared.lock().await.clone();
                                        let mut offer_files = Vec::new();
                                        total_expected = 0;
                                        for fm in &intro.file_metadata {
                                            let sz = fm.size.unwrap_or(0).max(0) as u64;
                                            let fname = fm.name.clone().unwrap_or_else(|| "archivo".into());
                                            if let Some(fpid) = fm.payload_id {
                                                planned_files.insert(fpid, (fname.clone(), sz));
                                            }
                                            total_expected += sz;
                                            offer_files.push((fname, sz));
                                        }
                                        for tm in &intro.text_metadata {
                                            let sz = tm.size.unwrap_or(0).max(0) as usize;
                                            let title = tm.text_title.clone().unwrap_or_else(|| "Texto".into());
                                            if let Some(tpid) = tm.payload_id {
                                                planned_texts.insert(tpid, (title.clone(), sz));
                                            }
                                            offer_files.push((format!("Texto: {title}"), sz as u64));
                                        }
                                        let is_text = intro.file_metadata.is_empty() && !intro.text_metadata.is_empty();

                                        let accepted = if cfg.auto_accept {
                                            true
                                        } else {
                                            let (acc_tx, acc_rx) = oneshot::channel();
                                            let _ = events_tx
                                                .send(QsEvent::IncomingOffer {
                                                    id: offer_id.clone(),
                                                    sender_name: sender_name.clone(),
                                                    pin: keys.pin.clone(),
                                                    files: offer_files,
                                                    is_text,
                                                    responder: acc_tx,
                                                })
                                                .await;
                                            tokio::time::timeout(std::time::Duration::from_secs(60), acc_rx)
                                                .await
                                                .ok()
                                                .and_then(|r| r.ok())
                                                .unwrap_or(false)
                                        };

                                        if !accepted {
                                            let rej = proto::SharingFrame {
                                                version: Some(1),
                                                v1: Some(proto::SharingV1Frame {
                                                    r#type: Some(2),
                                                    connection_response: Some(proto::SharingResponseFrame {
                                                        status: Some(2), // REJECT
                                                    }),
                                                    ..Default::default()
                                                }),
                                            };
                                            send_sharing_bytes_frame(&mut sock, &mut keys, &rej).await?;
                                            send_disconnect(&mut sock, Some(&mut keys)).await;
                                            finished = true;
                                            continue;
                                        }

                                        // Prepare open destination files safely on disk
                                        for (fpid, (fname, fsz)) in planned_files.drain() {
                                            let dest = safe_unique_dest_path(&cfg.save_dir, &fname)?;
                                            let fh = OpenOptions::new()
                                                .create(true)
                                                .write(true)
                                                .truncate(true)
                                                .open(&dest)
                                                .map_err(|e| format!("Error creando {}: {e}", dest.display()))?;
                                            open_files.insert(
                                                fpid,
                                                OpenRecvFile {
                                                    file: fh,
                                                    path: dest,
                                                    name: fname,
                                                    total_size: fsz,
                                                    written: 0,
                                                },
                                            );
                                        }

                                        let acc = proto::SharingFrame {
                                            version: Some(1),
                                            v1: Some(proto::SharingV1Frame {
                                                r#type: Some(2),
                                                connection_response: Some(proto::SharingResponseFrame {
                                                    status: Some(1), // ACCEPT
                                                }),
                                                ..Default::default()
                                            }),
                                        };
                                        send_sharing_bytes_frame(&mut sock, &mut keys, &acc).await?;
                                    }
                                    6 => {
                                        send_disconnect(&mut sock, Some(&mut keys)).await;
                                        finished = true;
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                    2 => {
                        // FILE payload chunk
                        if !chunk_data.is_empty() {
                            if let Some(of) = open_files.get_mut(&pid) {
                                if of.written + chunk_data.len() as u64 <= of.total_size {
                                    of.file.write_all(&chunk_data).map_err(|e| e.to_string())?;
                                    of.written += chunk_data.len() as u64;
                                    total_received += chunk_data.len() as u64;
                                    let _ = events_tx
                                        .send(QsEvent::ReceiveProgress {
                                            id: offer_id.clone(),
                                            bytes_done: total_received,
                                            total_bytes: total_expected.max(total_received),
                                        })
                                        .await;
                                }
                            }
                        } else if (flags & 1) == 1 {
                            if let Some(mut done_file) = open_files.remove(&pid) {
                                let _ = done_file.file.flush();
                                let _ = events_tx
                                    .send(QsEvent::FileReceived {
                                        sender_name: sender_name.clone(),
                                        file_name: done_file.name,
                                        path: done_file.path,
                                        size: done_file.written,
                                    })
                                    .await;
                            }
                            if open_files.is_empty() && planned_texts.is_empty() {
                                send_disconnect(&mut sock, Some(&mut keys)).await;
                                finished = true;
                            }
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    Ok(())
}

async fn connect_and_negotiate_intro(
    peer_ip: IpAddr,
    peer_port: u16,
    local_alias: &str,
    file_metadata: Vec<proto::FileMetadata>,
    text_metadata: Vec<proto::TextMetadata>,
) -> Result<(TcpStream, SessionKeys, i32), String> {
    qs_trace(&format!("outbound connect -> {peer_ip}:{peer_port} files={} texts={}", file_metadata.len(), text_metadata.len()));
    let mut sock = tokio::time::timeout(
        std::time::Duration::from_secs(6),
        TcpStream::connect(SocketAddr::new(peer_ip, peer_port)),
    )
    .await
    .map_err(|_| "Tiempo de espera agotado conectando al dispositivo".to_string())?
    .map_err(|e| format!("Conexión Quick Share falló: {e}"))?;
    let _ = sock.set_nodelay(true);

    let ep_id = random_endpoint_id();
    let ep_id_str = String::from_utf8_lossy(&ep_id).to_string();
    let ep_info = encode_endpoint_info(QsDeviceType::Laptop as u8, local_alias);
    let nonce = i32::from_le_bytes(random_bytes(4).try_into().unwrap_or([7, 13, 19, 23]));
    let conn_req = proto::OfflineFrame {
        version: Some(1),
        v1: Some(proto::NcV1Frame {
            r#type: Some(1), // CONNECTION_REQUEST
            connection_request: Some(proto::NcConnectionRequestFrame {
                endpoint_id: Some(ep_id_str.clone()),
                endpoint_name: Some(local_alias.as_bytes().to_vec()),
                handshake_data: None,
                nonce: Some(nonce),
                mediums: vec![5], // WIFI_LAN
                endpoint_info: Some(ep_info.clone()),
                medium_metadata: Some(proto::MediumMetadata {
                    supports_5_ghz: Some(false),
                    supports_6_ghz: Some(false),
                    mobile_radio: Some(false),
                    ap_frequency: Some(-1),
                }),
                keep_alive_interval_millis: Some(10_000),
                keep_alive_timeout_millis: Some(600_000),
                device_type: None,
                connections_device: Some(proto::ConnectionsDevice {
                    endpoint_id: Some(ep_id_str),
                    endpoint_type: Some(1), // CONNECTIONS_ENDPOINT
                    endpoint_info: Some(ep_info),
                }),
            }),
            ..Default::default()
        }),
    };
    write_frame(&mut sock, &conn_req.encode_to_vec()).await?;

    // Build ClientFinish upfront so ClientInit contains its SHA-512 commitment
    let local_sk = SecretKey::random(&mut OsRng);
    let local_gk = p256_to_generic_key(&local_sk.public_key());
    let cf_bytes = proto::Ukey2Message {
        message_type: Some(4), // CLIENT_FINISH
        message_data: Some(
            proto::Ukey2ClientFinished {
                public_key: Some(local_gk.encode_to_vec()),
            }
            .encode_to_vec(),
        ),
    }
    .encode_to_vec();
    let commit = Sha512::digest(&cf_bytes).to_vec();

    let ci_bytes = proto::Ukey2Message {
        message_type: Some(2), // CLIENT_INIT
        message_data: Some(
            proto::Ukey2ClientInit {
                version: Some(1),
                random: Some(random_bytes(32)),
                cipher_commitments: vec![proto::CipherCommitment {
                    handshake_cipher: Some(100), // P256_SHA512
                    commitment: Some(commit),
                }],
                next_protocol: Some("AES_256_CBC-HMAC_SHA256".into()),
            }
            .encode_to_vec(),
        ),
    }
    .encode_to_vec();
    write_frame(&mut sock, &ci_bytes).await?;

    // Wait for ServerInit
    let si_bytes = tokio::time::timeout(std::time::Duration::from_secs(12), read_frame(&mut sock))
        .await
        .map_err(|_| "El dispositivo no respondió al saludo UKEY2".to_string())??;
    let si_msg = proto::Ukey2Message::decode(si_bytes.as_slice()).map_err(|e| e.to_string())?;
    if si_msg.message_type.unwrap_or(0) != 3 {
        return Err("Peer no envió Ukey2 ServerInit".into());
    }
    let si = proto::Ukey2ServerInit::decode(si_msg.message_data.as_deref().unwrap_or(&[]))
        .map_err(|e| e.to_string())?;
    let peer_gk = proto::GenericPublicKey::decode(si.public_key.as_deref().unwrap_or(&[]))
        .map_err(|e| e.to_string())?;

    // Send ClientFinish + plaintext ConnectionResponse(Accept)
    write_frame(&mut sock, &cf_bytes).await?;
    let mut keys = SessionKeys::derive(&local_sk, &peer_gk, &ci_bytes, &si_bytes, false)?;

    let cr = build_nc_connection_response();
    write_frame(&mut sock, &cr.encode_to_vec()).await?;
    let peer_cr_raw = tokio::time::timeout(std::time::Duration::from_secs(12), read_frame(&mut sock))
        .await
        .map_err(|_| "El dispositivo cerró antes de ConnectionResponse".to_string())??;
    let peer_cr = proto::OfflineFrame::decode(peer_cr_raw.as_slice()).map_err(|e| e.to_string())?;
    let (peer_resp, peer_safe_ver) = peer_cr
        .v1
        .as_ref()
        .and_then(|v| v.connection_response.as_ref())
        .map(|c| (c.response.unwrap_or(1), c.safe_to_disconnect_version.unwrap_or(0)))
        .unwrap_or((1, 0));
    qs_trace(&format!("outbound peer ConnectionResponse resp={peer_resp} safe_to_disconnect_v={peer_safe_ver}"));
    if peer_resp != 1 {
        return Err("Conexión rechazada en ConnectionResponse".into());
    }

    // Exchange PairedKeyEncryption -> PairedKeyResult -> Introduction
    let pke = proto::SharingFrame {
        version: Some(1),
        v1: Some(proto::SharingV1Frame {
            r#type: Some(3),
            paired_key_encryption: Some(proto::PairedKeyEncryptionFrame {
                signed_data: Some(random_bytes(72)),
                secret_id_hash: Some(random_bytes(6)),
                optional_signed_data: None,
            }),
            ..Default::default()
        }),
    };
    send_sharing_bytes_frame(&mut sock, &mut keys, &pke).await?;

    let mut peer_pke_seen = false;
    let mut peer_pkr_seen = false;
    let mut intro_sent = false;
    let mut accepted_by_peer = false;
    let mut bytes_bufs: HashMap<i64, Vec<u8>> = HashMap::new();

    while !accepted_by_peer {
        let raw = tokio::time::timeout(std::time::Duration::from_secs(45), read_frame(&mut sock))
            .await
            .map_err(|_| "El dispositivo no aceptó a tiempo".to_string())??;
        let offline = keys.decrypt_offline_frame(&raw)?;
        let Some(v1) = offline.v1 else { continue };
        match v1.r#type.unwrap_or(0) {
            5 => {
                qs_trace("outbound pre-accept rx KEEP_ALIVE");
                let ack = proto::OfflineFrame {
                    version: Some(1),
                    v1: Some(proto::NcV1Frame {
                        r#type: Some(5),
                        keep_alive: Some(proto::KeepAliveFrame { ack: Some(true), seq_num: None }),
                        ..Default::default()
                    }),
                };
                let enc = keys.encrypt_offline_frame(&ack)?;
                write_frame(&mut sock, &enc).await?;
            }
            4 => {
                let ev = v1.bandwidth_upgrade_negotiation.as_ref().and_then(|b| b.event_type).unwrap_or(-1);
                qs_trace(&format!("outbound pre-accept rx BANDWIDTH_UPGRADE ev={ev}"));
            }
            6 => {
                qs_trace("outbound pre-accept rx DISCONNECTION");
                return Err("El dispositivo cerró la conexión antes de aceptar".into());
            }
            3 => {
                let Some(pt) = v1.payload_transfer else { continue };
                let Some(ph) = pt.payload_header else { continue };
                let Some(pc) = pt.payload_chunk else { continue };
                let pid = ph.id.unwrap_or(0);
                let buf = bytes_bufs.entry(pid).or_default();
                buf.extend_from_slice(&pc.body.unwrap_or_default());
                if (pc.flags.unwrap_or(0) & 1) == 1 {
                    let full = bytes_bufs.remove(&pid).unwrap_or_default();
                    let sf = proto::SharingFrame::decode(full.as_slice()).map_err(|e| e.to_string())?;
                    if let Some(sv1) = sf.v1 {
                        match sv1.r#type.unwrap_or(0) {
                            3 => {
                                qs_trace("outbound rx PairedKeyEncryption");
                                peer_pke_seen = true;
                                let res = proto::SharingFrame {
                                    version: Some(1),
                                    v1: Some(proto::SharingV1Frame {
                                        r#type: Some(4),
                                        paired_key_result: Some(proto::PairedKeyResultFrame { status: Some(3) }),
                                        ..Default::default()
                                    }),
                                };
                                send_sharing_bytes_frame(&mut sock, &mut keys, &res).await?;
                            }
                            4 => {
                                qs_trace("outbound rx PairedKeyResult");
                                peer_pkr_seen = true;
                            }
                            2 => {
                                let status = sv1.connection_response.and_then(|c| c.status).unwrap_or(2);
                                qs_trace(&format!("outbound rx SharingResponse status={status}"));
                                match status {
                                    1 => accepted_by_peer = true,
                                    3 => {
                                        send_disconnect(&mut sock, Some(&mut keys)).await;
                                        return Err("El dispositivo no tiene espacio suficiente".into());
                                    }
                                    4 => {
                                        send_disconnect(&mut sock, Some(&mut keys)).await;
                                        return Err("Tipo de archivo no soportado por el dispositivo".into());
                                    }
                                    5 => {
                                        send_disconnect(&mut sock, Some(&mut keys)).await;
                                        return Err("El dispositivo tardó demasiado en responder".into());
                                    }
                                    _ => {
                                        send_disconnect(&mut sock, Some(&mut keys)).await;
                                        return Err("Transferencia rechazada por el dispositivo".into());
                                    }
                                }
                            }
                            6 => {
                                qs_trace("outbound pre-accept rx CANCEL");
                                send_disconnect(&mut sock, Some(&mut keys)).await;
                                return Err("Transferencia cancelada".into());
                            }
                            other => {
                                qs_trace(&format!("outbound pre-accept rx SharingV1={other}"));
                            }
                        }
                        if peer_pke_seen && peer_pkr_seen && !intro_sent {
                            intro_sent = true;
                            qs_trace("outbound tx IntroductionFrame (use_case=NEARBY_SHARE)");
                            let intro = proto::SharingFrame {
                                version: Some(1),
                                v1: Some(proto::SharingV1Frame {
                                    r#type: Some(1),
                                    introduction: Some(proto::IntroductionFrame {
                                        file_metadata: file_metadata.clone(),
                                        text_metadata: text_metadata.clone(),
                                        required_package: None,
                                        start_transfer: None,
                                        use_case: Some(1), // NEARBY_SHARE
                                    }),
                                    ..Default::default()
                                }),
                            };
                            send_sharing_bytes_frame(&mut sock, &mut keys, &intro).await?;
                        }
                    }
                }
            }
            other => {
                qs_trace(&format!("outbound pre-accept rx OfflineV1={other}"));
            }
        }
    }

    Ok((sock, keys, peer_safe_ver))
}

enum OutboundStreamItem {
    File {
        pid: i64,
        path: PathBuf,
        name: String,
        size: u64,
        last_modified_ms: Option<i64>,
    },
    Bytes {
        pid: i64,
        data: Vec<u8>,
    },
}

async fn send_offline_encrypted_locked(
    tx: &Arc<Mutex<(tokio::net::tcp::OwnedWriteHalf, SendKeyState)>>,
    frame: &proto::OfflineFrame,
) -> Result<(), String> {
    let mut guard = tx.lock().await;
    let (ref mut wr, ref mut sk) = *guard;
    let enc = sk.encrypt_offline_frame(frame)?;
    write_frame_half(wr, &enc).await
}

async fn stream_outbound_and_disconnect(
    sock: TcpStream,
    keys: SessionKeys,
    peer_safe_to_disconnect: i32,
    items: Vec<OutboundStreamItem>,
    total_bytes: u64,
    progress_cb: impl Fn(u64, u64) + Send + Sync,
) -> Result<(), String> {
    let (mut rd, wr) = sock.into_split();
    let (tx_keys, mut rx_keys) = keys.split();
    let tx_shared = Arc::new(Mutex::new((wr, tx_keys)));

    let (abort_tx, mut abort_rx) = tokio::sync::watch::channel::<Option<String>>(None);
    let (peer_closed_tx, mut peer_closed_rx) = tokio::sync::watch::channel::<bool>(false);

    let tx_for_rx = Arc::clone(&tx_shared);
    let rx_task = tokio::spawn(async move {
        let mut ctrl_bytes_bufs: HashMap<i64, Vec<u8>> = HashMap::new();
        loop {
            match read_frame_half(&mut rd).await {
                Ok(None) => {
                    qs_trace("outbound rx EOF (peer FIN)");
                    let _ = peer_closed_tx.send(true);
                    break;
                }
                Ok(Some(raw)) => {
                    let offline = match rx_keys.decrypt_offline_frame(&raw) {
                        Ok(f) => f,
                        Err(e) => {
                            qs_trace(&format!("outbound rx decrypt err: {e}"));
                            let _ = abort_tx.send(Some(format!("Error descifrando respuesta: {e}")));
                            break;
                        }
                    };
                    let Some(v1) = offline.v1 else { continue };
                    match v1.r#type.unwrap_or(0) {
                        5 => {
                            let is_ack = v1.keep_alive.as_ref().and_then(|k| k.ack).unwrap_or(false);
                            qs_trace(&format!("outbound rx KEEP_ALIVE ack={is_ack}"));
                            if !is_ack {
                                let ack = proto::OfflineFrame {
                                    version: Some(1),
                                    v1: Some(proto::NcV1Frame {
                                        r#type: Some(5),
                                        keep_alive: Some(proto::KeepAliveFrame {
                                            ack: Some(true),
                                            seq_num: None,
                                        }),
                                        ..Default::default()
                                    }),
                                };
                                let _ = send_offline_encrypted_locked(&tx_for_rx, &ack).await;
                            }
                        }
                        4 => {
                            let ev = v1
                                .bandwidth_upgrade_negotiation
                                .as_ref()
                                .and_then(|b| b.event_type)
                                .unwrap_or(-1);
                            qs_trace(&format!("outbound rx BANDWIDTH_UPGRADE ev={ev}"));
                        }
                        6 => {
                            let req = v1
                                .disconnection
                                .as_ref()
                                .and_then(|d| d.request_safe_to_disconnect)
                                .unwrap_or(false);
                            let ack = v1
                                .disconnection
                                .as_ref()
                                .and_then(|d| d.ack_safe_to_disconnect)
                                .unwrap_or(false);
                            qs_trace(&format!("outbound rx DISCONNECTION req={req} ack={ack}"));
                            if req && !ack {
                                let ack_frame = build_disconnection_frame(false, true);
                                let _ = send_offline_encrypted_locked(&tx_for_rx, &ack_frame).await;
                            }
                            let _ = peer_closed_tx.send(true);
                            break;
                        }
                        3 => {
                            let Some(pt) = v1.payload_transfer else { continue };
                            let ptype = pt.packet_type.unwrap_or(0);
                            if ptype == 2 {
                                let ev = pt.control_message.as_ref().and_then(|c| c.event).unwrap_or(0);
                                qs_trace(&format!("outbound rx CONTROL ev={ev}"));
                                match ev {
                                    1 => {
                                        let _ = abort_tx.send(Some("El dispositivo reportó error al recibir el archivo".into()));
                                        break;
                                    }
                                    2 => {
                                        let _ = abort_tx.send(Some("El dispositivo canceló la transferencia".into()));
                                        break;
                                    }
                                    _ => {}
                                }
                            } else if ptype == 3 {
                                qs_trace("outbound rx PAYLOAD_ACK");
                            } else if ptype == 1 {
                                let Some(ph) = pt.payload_header else { continue };
                                let Some(pc) = pt.payload_chunk else { continue };
                                let pid = ph.id.unwrap_or(0);
                                let buf = ctrl_bytes_bufs.entry(pid).or_default();
                                buf.extend_from_slice(&pc.body.unwrap_or_default());
                                if (pc.flags.unwrap_or(0) & 1) == 1 {
                                    let full = ctrl_bytes_bufs.remove(&pid).unwrap_or_default();
                                    if let Ok(sf) = proto::SharingFrame::decode(full.as_slice()) {
                                        if let Some(sv1) = sf.v1 {
                                            let st = sv1.r#type.unwrap_or(0);
                                            qs_trace(&format!("outbound rx SharingV1={st}"));
                                            if st == 6 {
                                                let _ = abort_tx.send(Some("El dispositivo canceló la recepción".into()));
                                                break;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        other => {
                            qs_trace(&format!("outbound rx OfflineV1={other}"));
                        }
                    }
                }
                Err(e) => {
                    qs_trace(&format!("outbound rx read err: {e}"));
                    let _ = peer_closed_tx.send(true);
                    break;
                }
            }
        }
    });

    let mut sent_total: u64 = 0;
    let mut chunks_sent: usize = 0;
    let mut send_err: Option<String> = None;

    for item in items {
        if let Some(ref reason) = *abort_rx.borrow() {
            send_err = Some(reason.clone());
            break;
        }
        match item {
            OutboundStreamItem::File { pid, path, name, size, last_modified_ms } => {
                qs_trace(&format!("outbound tx file start name={name} size={size} pid={pid}"));
                let mut f = tokio::fs::File::open(&path).await.map_err(|e| e.to_string())?;
                let mut offset: i64 = 0;
                let mut buf = vec![0u8; FILE_CHUNK_SIZE];
                loop {
                    if let Some(ref reason) = *abort_rx.borrow() {
                        send_err = Some(reason.clone());
                        break;
                    }
                    let n = tokio::io::AsyncReadExt::read(&mut f, &mut buf)
                        .await
                        .map_err(|e| e.to_string())?;
                    if n == 0 {
                        break;
                    }
                    let frame = payload_offline_wrap_with_mtime(
                        pid,
                        2, // FILE
                        size as i64,
                        Some(name.clone()),
                        last_modified_ms,
                        offset,
                        0,
                        buf[..n].to_vec(),
                    );
                    if let Err(e) = send_offline_encrypted_locked(&tx_shared, &frame).await {
                        send_err = Some(format!("Error enviando fragmentos a Android: {e}"));
                        break;
                    }
                    offset += n as i64;
                    sent_total += n as u64;
                    chunks_sent += 1;
                    progress_cb(sent_total, total_bytes);
                }
                if send_err.is_some() {
                    break;
                }
                let eof_frame = payload_offline_wrap_with_mtime(
                    pid,
                    2,
                    size as i64,
                    Some(name.clone()),
                    last_modified_ms,
                    offset,
                    1, // LAST_CHUNK
                    Vec::new(),
                );
                if let Err(e) = send_offline_encrypted_locked(&tx_shared, &eof_frame).await {
                    send_err = Some(format!("Error finalizando archivo {name}: {e}"));
                    break;
                }
                chunks_sent += 1;
                qs_trace(&format!("outbound tx file EOF sent name={name} offset={offset}"));
            }
            OutboundStreamItem::Bytes { pid, data } => {
                let total_len = data.len() as i64;
                qs_trace(&format!("outbound tx bytes len={total_len} pid={pid}"));
                let body_frame = payload_offline_wrap(pid, 1, total_len, None, 0, 0, data);
                if let Err(e) = send_offline_encrypted_locked(&tx_shared, &body_frame).await {
                    send_err = Some(format!("Error enviando texto: {e}"));
                    break;
                }
                let eof_frame = payload_offline_wrap(pid, 1, total_len, None, total_len, 1, Vec::new());
                if let Err(e) = send_offline_encrypted_locked(&tx_shared, &eof_frame).await {
                    send_err = Some(format!("Error finalizando texto: {e}"));
                    break;
                }
                chunks_sent += 2;
            }
        }
    }

    if let Some(reason) = send_err {
        qs_trace(&format!("outbound aborting due to send_err: {reason}"));
        let disc = build_disconnection_frame(true, false);
        let _ = send_offline_encrypted_locked(&tx_shared, &disc).await;
        {
            let mut g = tx_shared.lock().await;
            let _ = g.0.shutdown().await;
        }
        rx_task.abort();
        if let Some(peer_reason) = abort_rx.borrow().clone() {
            return Err(peer_reason);
        }
        return Err(reason);
    }

    if peer_safe_to_disconnect >= 1 {
        qs_trace("outbound tx Disconnection(req=true, ack=false); awaiting peer safe ack");
        let disc = build_disconnection_frame(true, false);
        let _ = send_offline_encrypted_locked(&tx_shared, &disc).await;
    } else {
        qs_trace("outbound peer safe_to_disconnect=0; awaiting peer FIN/Disconnection cleanly");
    }

    let wait_ms = (6_000 + (chunks_sent as u64) * 40).min(60_000);
    let wait_res = tokio::time::timeout(std::time::Duration::from_millis(wait_ms), async {
        loop {
            if *peer_closed_rx.borrow() {
                return Ok(());
            }
            if let Some(ref reason) = *abort_rx.borrow() {
                return Err(reason.clone());
            }
            tokio::select! {
                _ = peer_closed_rx.changed() => {
                    if *peer_closed_rx.borrow() {
                        return Ok(());
                    }
                }
                _ = abort_rx.changed() => {
                    if let Some(ref reason) = *abort_rx.borrow() {
                        return Err(reason.clone());
                    }
                }
            }
        }
    })
    .await;

    {
        let mut g = tx_shared.lock().await;
        let _ = g.0.shutdown().await;
    }
    rx_task.abort();

    match wait_res {
        Ok(Err(reason)) => {
            qs_trace(&format!("outbound teardown aborted by peer: {reason}"));
            Err(reason)
        }
        Ok(Ok(())) => {
            qs_trace("outbound completed cleanly with peer safe-disconnect");
            Ok(())
        }
        Err(_) => {
            if let Some(reason) = abort_rx.borrow().clone() {
                return Err(reason);
            }
            if peer_safe_to_disconnect >= 1 {
                qs_trace("outbound teardown wait timeout after peer ack window");
            }
            Ok(())
        }
    }
}

/// Connects to an Android/PC Quick Share peer and transfers `files` via Nearby Connections + UKEY2.
pub async fn send_files_to_peer(
    peer_ip: IpAddr,
    peer_port: u16,
    local_alias: &str,
    files: &[PathBuf],
    progress_cb: impl Fn(u64, u64) + Send + Sync,
) -> Result<(), String> {
    if files.is_empty() {
        return Ok(());
    }

    let mut total_bytes: u64 = 0;
    let mut used_pids: HashMap<i64, ()> = HashMap::new();
    let mut metas: Vec<proto::FileMetadata> = Vec::with_capacity(files.len());
    let mut items: Vec<OutboundStreamItem> = Vec::with_capacity(files.len());

    for path in files {
        let meta = std::fs::metadata(path).map_err(|e| format!("Archivo inaccesible: {e}"))?;
        let fname = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("archivo")
            .to_string();
        let mut pid = i64::from_le_bytes(random_bytes(8).try_into().unwrap_or([2; 8])).abs().max(1);
        while used_pids.contains_key(&pid) {
            pid = pid.wrapping_add(1).abs().max(1);
        }
        used_pids.insert(pid, ());

        let (mime, ftype) = infer_mime_and_file_type(path);
        let mtime_ms = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as i64)
            .filter(|&v| v > 0);
        let fsz = meta.len();
        total_bytes += fsz;

        metas.push(proto::FileMetadata {
            name: Some(fname.clone()),
            r#type: Some(ftype),
            payload_id: Some(pid),
            size: Some(fsz as i64),
            mime_type: Some(mime.to_string()),
            id: Some(pid),
            parent_folder: None,
        });
        items.push(OutboundStreamItem::File {
            pid,
            path: path.clone(),
            name: fname,
            size: fsz,
            last_modified_ms: mtime_ms,
        });
    }

    let (sock, keys, peer_safe_ver) =
        connect_and_negotiate_intro(peer_ip, peer_port, local_alias, metas, Vec::new()).await?;

    stream_outbound_and_disconnect(sock, keys, peer_safe_ver, items, total_bytes, progress_cb).await
}

/// Connects to an Android/PC Quick Share peer and transfers UTF-8 text or URLs via `TextMetadata`.
pub async fn send_text_to_peer(
    peer_ip: IpAddr,
    peer_port: u16,
    local_alias: &str,
    text: &str,
) -> Result<(), String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("El texto o enlace está vacío".into());
    }
    let is_url = trimmed.starts_with("http://") || trimmed.starts_with("https://");
    let pid = i64::from_le_bytes(random_bytes(8).try_into().unwrap_or([3; 8])).abs().max(1);
    let mut preview: String = trimmed.chars().take(48).collect();
    if preview.is_empty() {
        preview = if is_url { "Enlace" } else { "Texto" }.to_string();
    }
    let bytes = trimmed.as_bytes().to_vec();
    let total_len = bytes.len() as i64;
    let tm = proto::TextMetadata {
        text_title: Some(preview),
        r#type: Some(if is_url { 2 } else { 1 }), // 2 = URL, 1 = TEXT
        payload_id: Some(pid),
        size: Some(total_len),
        id: Some(pid),
    };

    let (sock, keys, peer_safe_ver) =
        connect_and_negotiate_intro(peer_ip, peer_port, local_alias, Vec::new(), vec![tm]).await?;

    stream_outbound_and_disconnect(
        sock,
        keys,
        peer_safe_ver,
        vec![OutboundStreamItem::Bytes { pid, data: bytes }],
        total_len as u64,
        |_, _| {},
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_info_roundtrip() {
        let raw = encode_endpoint_info(QsDeviceType::Laptop as u8, "AuraOS-Test");
        let (dt, name) = parse_endpoint_info(&raw).unwrap();
        assert_eq!(dt, QsDeviceType::Laptop);
        assert_eq!(name, "AuraOS-Test");
    }

    #[test]
    fn signed_big_endian_encoding_matches_be_32() {
        let a = [0x85u8; 32];
        let enc = encode_signed_be(&a);
        assert_eq!(enc.len(), 33);
        assert_eq!(enc[0], 0);
        assert_eq!(to_be_32(&enc), a);

        let mut b = [0u8; 32];
        b[10..].fill(0x42);
        let enc_b = encode_signed_be(&b);
        assert_eq!(to_be_32(&enc_b), b);
    }

    #[test]
    fn quickshare_loopback_ukey2_file_transfer() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let tmp_root = std::env::temp_dir().join(format!("aura_qs_test_{}", std::process::id()));
            let recv_dir = tmp_root.join("recv");
            let send_dir = tmp_root.join("send");
            let _ = std::fs::remove_dir_all(&tmp_root);
            std::fs::create_dir_all(&recv_dir).unwrap();
            std::fs::create_dir_all(&send_dir).unwrap();

            let src_file = send_dir.join("android_photo.bin");
            let payload: Vec<u8> = (0..131_072u32).map(|i| (i % 251) as u8).collect();
            std::fs::write(&src_file, &payload).unwrap();

            let (ev_tx, mut ev_rx) = mpsc::channel(16);
            let mut srv = start_quickshare_engine(
                QuickShareConfig {
                    alias: "AuraReceiver".into(),
                    save_dir: recv_dir.clone(),
                    auto_accept: true,
                    preferred_port: 0,
                },
                ev_tx,
                false,
            )
            .await
            .unwrap();

            let port = srv.port;
            let send_res = send_files_to_peer(
                IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
                port,
                "PixelTest",
                &[src_file],
                |_, _| {},
            )
            .await;
            assert!(send_res.is_ok(), "send failed: {:?}", send_res);

            let mut received_path = None;
            for _ in 0..8 {
                if let Ok(Some(ev)) = tokio::time::timeout(std::time::Duration::from_secs(2), ev_rx.recv()).await {
                    if let QsEvent::FileReceived { path, size, .. } = ev {
                        assert_eq!(size as usize, payload.len());
                        received_path = Some(path);
                        break;
                    }
                }
            }
            let rpath = received_path.expect("did not receive QsEvent::FileReceived");
            assert_eq!(std::fs::read(&rpath).unwrap(), payload);

            srv.stop();
            let _ = std::fs::remove_dir_all(&tmp_root);
        });
    }

    #[test]
    fn quickshare_loopback_ukey2_text_transfer() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let tmp_root = std::env::temp_dir().join(format!("aura_qs_txt_test_{}", std::process::id()));
            let recv_dir = tmp_root.join("recv");
            let _ = std::fs::remove_dir_all(&tmp_root);
            std::fs::create_dir_all(&recv_dir).unwrap();

            let (ev_tx, mut ev_rx) = mpsc::channel(16);
            let mut srv = start_quickshare_engine(
                QuickShareConfig {
                    alias: "AuraReceiverTxt".into(),
                    save_dir: recv_dir.clone(),
                    auto_accept: true,
                    preferred_port: 0,
                },
                ev_tx,
                false,
            )
            .await
            .unwrap();

            let test_url = "https://github.com/dandifeto1111-prog/AuraOS";
            let send_res = send_text_to_peer(
                IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
                srv.port,
                "PixelTest",
                test_url,
            )
            .await;
            assert!(send_res.is_ok(), "send_text_to_peer failed: {:?}", send_res);

            let mut received_text = None;
            for _ in 0..8 {
                if let Ok(Some(ev)) = tokio::time::timeout(std::time::Duration::from_secs(2), ev_rx.recv()).await {
                    if let QsEvent::TextReceived { text, .. } = ev {
                        received_text = Some(text);
                        break;
                    }
                }
            }
            assert_eq!(received_text.as_deref(), Some(test_url));

            srv.stop();
            let _ = std::fs::remove_dir_all(&tmp_root);
        });
    }

    #[test]
    fn mime_and_file_type_inference_matches_android_quickshare() {
        assert_eq!(infer_mime_and_file_type(Path::new("photo.jpg")), ("image/jpeg", 1));
        assert_eq!(infer_mime_and_file_type(Path::new("clip.MP4")), ("video/mp4", 2));
        assert_eq!(infer_mime_and_file_type(Path::new("app.apk")), ("application/vnd.android.package-archive", 3));
        assert_eq!(infer_mime_and_file_type(Path::new("song.mp3")), ("audio/mpeg", 4));
        assert_eq!(infer_mime_and_file_type(Path::new("doc.pdf")), ("application/pdf", 0));
    }

    #[test]
    fn safe_disconnect_and_connection_response_wire_flags() {
        let cr = build_nc_connection_response();
        let ncr = cr.v1.unwrap().connection_response.unwrap();
        assert_eq!(ncr.status, Some(0));
        assert_eq!(ncr.response, Some(1));
        assert_eq!(ncr.multiplex_socket_bitmask, Some(0));
        assert_eq!(ncr.safe_to_disconnect_version, Some(1));
        assert_eq!(ncr.keep_alive_timeout_millis, Some(600_000));

        let disc = build_disconnection_frame(true, false);
        let df = disc.v1.unwrap().disconnection.unwrap();
        assert_eq!(df.request_safe_to_disconnect, Some(true));
        assert_eq!(df.ack_safe_to_disconnect, Some(false));
    }

    #[test]
    fn closed_mdns_channel_guard_stops_polling() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        rt.block_on(async {
            let (tx, rx) = mpsc::channel::<u8>(1);
            drop(tx);
            let mut opt_rx = Some(rx);
            let mut polls = 0usize;
            let deadline = tokio::time::sleep(std::time::Duration::from_millis(60));
            tokio::pin!(deadline);
            loop {
                tokio::select! {
                    _ = &mut deadline => break,
                    ev = async {
                        if let Some(ref mut r) = opt_rx {
                            r.recv().await
                        } else {
                            std::future::pending().await
                        }
                    } => {
                        polls += 1;
                        if ev.is_none() {
                            opt_rx = None;
                        }
                    }
                }
            }
            assert_eq!(polls, 1);
            assert!(opt_rx.is_none());
        });
    }
}
