//! A small RFB (VNC) client: enough to sign in to macOS Screen Sharing, keep
//! a copy of the screen, and send pointer and key input.
//!
//! - Versions 3.7 and 3.8 only; Apple's `003.889` is answered as 3.8. In 3.3
//!   the server picks the security type, so it could pick none at all.
//! - Apple Remote Desktop sign-in (security type 30) only. A server that
//!   offers only no authentication or only a VNC password is refused.
//! - Raw encoding plus the DesktopSize pseudo-encoding, 32-bit true colour.
//!
//! The pure parts (message encoding, the sign-in computation, message
//! parsing) are separate from the socket so tests can check them byte for byte.

use std::fmt;
use std::time::Duration;

use aes::cipher::{generic_array::GenericArray, BlockEncrypt, KeyInit};
use md5::{Digest, Md5};
use num_bigint::BigUint;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::Instant;

pub(crate) const SECURITY_NONE: u8 = 1;
pub(crate) const SECURITY_VNC: u8 = 2;
pub(crate) const SECURITY_ARD: u8 = 30;

pub(crate) const ENCODING_RAW: i32 = 0;
pub(crate) const ENCODING_DESKTOP_SIZE: i32 = -223;

/// The largest screen accepted, per side and in bytes.
const MAX_SIDE: usize = 16_384;
const MAX_FRAMEBUFFER_BYTES: usize = 256 * 1024 * 1024;
/// Desktop names, failure reasons and clipboard text longer than this are
/// refused rather than buffered.
const MAX_TEXT: usize = 16 * 1024 * 1024;
/// The largest Diffie-Hellman key the sign-in accepts, in bytes.
const MAX_ARD_KEY: usize = 512;
/// The longest user name or password Apple Remote Desktop carries, in bytes.
const MAX_ARD_FIELD: usize = 63;

/// How long an incremental refresh waits for something to change.
const QUIET: Duration = Duration::from_millis(400);
/// How long a full picture of the screen may take to arrive.
const FULL_PICTURE: Duration = Duration::from_secs(60);
const READ_CHUNK: usize = 64 * 1024;

/// The sign-in for one Mac. `Debug` never shows the password.
pub(crate) struct Credentials {
    pub(crate) user: String,
    pub(crate) password: String,
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credentials")
            .field("user", &self.user)
            .field("password", &"<redacted>")
            .finish()
    }
}

/// Fills a buffer with random bytes. Production uses the OS generator.
pub(crate) type Random<'a> = &'a mut (dyn FnMut(&mut [u8]) -> Result<(), String> + Send);

// ---------------------------------------------------------------------------
// Client messages
// ---------------------------------------------------------------------------

/// SetPixelFormat: 32 bits per pixel, depth 24, little-endian true colour
/// with red in bits 16-23, green in 8-15 and blue in 0-7. Each pixel then
/// arrives as the bytes B, G, R, unused.
pub(crate) const SET_PIXEL_FORMAT: [u8; 20] = [
    0, 0, 0, 0, // message type, padding
    32, 24, 0, 1, // bits per pixel, depth, big-endian flag, true colour flag
    0, 255, 0, 255, 0, 255, // red, green and blue maximums
    16, 8, 0, // red, green and blue shifts
    0, 0, 0, // padding
];

/// SetEncodings: Raw, then the DesktopSize pseudo-encoding.
pub(crate) fn set_encodings() -> Vec<u8> {
    let encodings = [ENCODING_RAW, ENCODING_DESKTOP_SIZE];
    let mut message = vec![2, 0];
    message.extend_from_slice(&(encodings.len() as u16).to_be_bytes());
    for encoding in encodings {
        message.extend_from_slice(&encoding.to_be_bytes());
    }
    message
}

pub(crate) fn update_request(incremental: bool, width: u16, height: u16) -> [u8; 10] {
    let [wh, wl] = width.to_be_bytes();
    let [hh, hl] = height.to_be_bytes();
    [3, u8::from(incremental), 0, 0, 0, 0, wh, wl, hh, hl]
}

pub(crate) fn key_event(down: bool, keysym: u32) -> [u8; 8] {
    let [a, b, c, d] = keysym.to_be_bytes();
    [4, u8::from(down), 0, 0, a, b, c, d]
}

pub(crate) fn pointer_event(buttons: u8, x: u16, y: u16) -> [u8; 6] {
    let [xh, xl] = x.to_be_bytes();
    let [yh, yl] = y.to_be_bytes();
    [5, buttons, xh, xl, yh, yl]
}

// ---------------------------------------------------------------------------
// Apple Remote Desktop sign-in
// ---------------------------------------------------------------------------

fn padded(value: &BigUint, length: usize) -> Vec<u8> {
    let bytes = value.to_bytes_be();
    let mut out = vec![0u8; length.saturating_sub(bytes.len())];
    out.extend_from_slice(&bytes);
    out
}

/// The client's answer to the Apple Remote Desktop challenge: the 128-byte
/// encrypted sign-in followed by the client's Diffie-Hellman public key.
///
/// The server sends a generator, a prime and its public key. Both sides
/// derive the shared secret; its MD5 digest is the AES-128 key. The sign-in
/// is 64 bytes of user name and 64 of password, each NUL-terminated, with the
/// rest random (`padding`), encrypted in ECB mode. `private` is the client's
/// random private key.
pub(crate) fn ard_response(
    generator: &[u8],
    prime: &[u8],
    server_public: &[u8],
    credentials: &Credentials,
    private: &[u8],
    padding: &[u8; 128],
) -> Result<Vec<u8>, String> {
    let key_length = prime.len();
    let p = BigUint::from_bytes_be(prime);
    let g = BigUint::from_bytes_be(generator);
    let y = BigUint::from_bytes_be(server_public);
    let two = BigUint::from(2u8);
    if p <= BigUint::from(3u8) {
        return Err("The remote screen sent an unusable sign-in challenge.".to_string());
    }
    let p_minus_one = &p - 1u8;
    if g < two || g >= p_minus_one || y < two || y >= p_minus_one {
        return Err("The remote screen sent an unusable sign-in challenge.".to_string());
    }
    let mut x = BigUint::from_bytes_be(private) % &p_minus_one;
    if x < two {
        x += &two;
    }
    let client_public = padded(&g.modpow(&x, &p), key_length);
    let shared = padded(&y.modpow(&x, &p), key_length);
    let key = Md5::digest(&shared);

    let user = credentials.user.as_bytes();
    let password = credentials.password.as_bytes();
    if user.len() > MAX_ARD_FIELD {
        return Err(format!(
            "The remote screen's user name is longer than {MAX_ARD_FIELD} bytes."
        ));
    }
    if password.len() > MAX_ARD_FIELD {
        return Err(format!(
            "The remote screen's password is longer than {MAX_ARD_FIELD} bytes."
        ));
    }
    let mut plain = *padding;
    plain[..user.len()].copy_from_slice(user);
    plain[user.len()] = 0;
    plain[64..64 + password.len()].copy_from_slice(password);
    plain[64 + password.len()] = 0;

    let cipher = aes::Aes128::new(GenericArray::from_slice(&key));
    for block in plain.as_chunks_mut::<16>().0 {
        cipher.encrypt_block(GenericArray::from_mut_slice(block));
    }
    let mut response = plain.to_vec();
    response.extend_from_slice(&client_public);
    Ok(response)
}

// ---------------------------------------------------------------------------
// Session
// ---------------------------------------------------------------------------

/// What one parsed server message was.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Parsed {
    /// A framebuffer update covering `area` pixels; `resized` if it changed
    /// the screen size.
    Update {
        area: u64,
        resized: bool,
    },
    Other,
}

/// A signed-in connection and its copy of the screen.
pub(crate) struct Session<S> {
    stream: S,
    inbox: Vec<u8>,
    width: usize,
    height: usize,
    /// B, G, R, unused for each pixel, row by row.
    pixels: Vec<u8>,
    name: String,
    /// Whether `pixels` holds a whole picture of the current screen.
    complete: bool,
    /// The last pointer position sent, in screen pixels.
    pointer: Option<(u16, u16)>,
}

fn unreadable() -> String {
    "The remote screen sent a message the computer tool cannot read.".to_string()
}

fn ended() -> String {
    "The connection to the remote screen ended.".to_string()
}

async fn read_exact<S: AsyncRead + Unpin>(stream: &mut S, buffer: &mut [u8]) -> Result<(), String> {
    stream
        .read_exact(buffer)
        .await
        .map(|_| ())
        .map_err(|_| ended())
}

async fn read_u8<S: AsyncRead + Unpin>(stream: &mut S) -> Result<u8, String> {
    let mut byte = [0u8; 1];
    read_exact(stream, &mut byte).await?;
    Ok(byte[0])
}

async fn read_u16<S: AsyncRead + Unpin>(stream: &mut S) -> Result<u16, String> {
    let mut bytes = [0u8; 2];
    read_exact(stream, &mut bytes).await?;
    Ok(u16::from_be_bytes(bytes))
}

async fn read_u32<S: AsyncRead + Unpin>(stream: &mut S) -> Result<u32, String> {
    let mut bytes = [0u8; 4];
    read_exact(stream, &mut bytes).await?;
    Ok(u32::from_be_bytes(bytes))
}

/// A length-prefixed string such as a failure reason or the desktop name.
async fn read_text<S: AsyncRead + Unpin>(stream: &mut S) -> Result<String, String> {
    let length = read_u32(stream).await? as usize;
    if length > MAX_TEXT {
        return Err(unreadable());
    }
    let mut bytes = vec![0u8; length];
    read_exact(stream, &mut bytes).await?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Server text shown to the reader: one line, at most 200 characters.
fn shown(reason: &str) -> String {
    reason
        .chars()
        .filter(|c| !c.is_control())
        .take(200)
        .collect()
}

fn security_name(kind: u8) -> String {
    match kind {
        SECURITY_NONE => "no authentication".to_string(),
        SECURITY_VNC => "a VNC password".to_string(),
        other => format!("type {other}"),
    }
}

fn check_size(width: usize, height: usize) -> Result<(), String> {
    if width == 0
        || height == 0
        || width > MAX_SIDE
        || height > MAX_SIDE
        || width * height * 4 > MAX_FRAMEBUFFER_BYTES
    {
        return Err(format!(
            "The remote screen reported a size the computer tool cannot hold ({width}x{height})."
        ));
    }
    Ok(())
}

impl<S: AsyncRead + AsyncWrite + Unpin> Session<S> {
    /// Negotiates the version, signs in with Apple Remote Desktop, shares the
    /// screen with other viewers, and asks for the pixel format and
    /// encodings this client reads.
    pub(crate) async fn handshake(
        mut stream: S,
        credentials: &Credentials,
        random: Random<'_>,
    ) -> Result<Self, String> {
        // Version.
        let mut version = [0u8; 12];
        read_exact(&mut stream, &mut version).await?;
        let minor =
            match &version {
                [b'R', b'F', b'B', b' ', b'0', b'0', b'3', b'.', a, b, c, b'\n']
                    if a.is_ascii_digit() && b.is_ascii_digit() && c.is_ascii_digit() =>
                {
                    u32::from(a - b'0') * 100 + u32::from(b - b'0') * 10 + u32::from(c - b'0')
                }
                _ => return Err(
                    "The remote screen does not speak a VNC version the computer tool supports."
                        .to_string(),
                ),
            };
        if minor < 7 {
            return Err(
                "The remote screen speaks an old VNC version (3.3) that lets the server skip sign-in. The computer tool needs 3.7 or later."
                    .to_string(),
            );
        }
        let reply: &[u8; 12] = if minor == 7 {
            b"RFB 003.007\n"
        } else {
            b"RFB 003.008\n"
        };
        stream.write_all(reply).await.map_err(|_| ended())?;

        // Security types.
        let count = read_u8(&mut stream).await? as usize;
        if count == 0 {
            let reason = read_text(&mut stream).await?;
            return Err(format!(
                "The remote screen refused the connection: {}",
                shown(&reason)
            ));
        }
        let mut offered = vec![0u8; count];
        read_exact(&mut stream, &mut offered).await?;
        if !offered.contains(&SECURITY_ARD) {
            let names: Vec<String> = offered.iter().map(|&kind| security_name(kind)).collect();
            return Err(format!(
                "The remote screen offers only {}. The computer tool signs in only with Apple Remote Desktop (a Mac's user name and password), so it does not connect to servers without a password or with only a VNC password.",
                names.join(", ")
            ));
        }
        stream
            .write_all(&[SECURITY_ARD])
            .await
            .map_err(|_| ended())?;

        // Apple Remote Desktop challenge.
        let mut generator = [0u8; 2];
        read_exact(&mut stream, &mut generator).await?;
        let key_length = read_u16(&mut stream).await? as usize;
        if key_length == 0 || key_length > MAX_ARD_KEY {
            return Err("The remote screen sent an unusable sign-in challenge.".to_string());
        }
        let mut prime = vec![0u8; key_length];
        read_exact(&mut stream, &mut prime).await?;
        let mut server_public = vec![0u8; key_length];
        read_exact(&mut stream, &mut server_public).await?;
        let mut private = vec![0u8; key_length];
        random(&mut private)?;
        let mut padding = [0u8; 128];
        random(&mut padding)?;
        let response = ard_response(
            &generator,
            &prime,
            &server_public,
            credentials,
            &private,
            &padding,
        )?;
        stream.write_all(&response).await.map_err(|_| ended())?;

        // Result.
        if read_u32(&mut stream).await? != 0 {
            // 3.8 servers explain; 3.7 servers just close.
            let reason = if minor >= 8 {
                read_text(&mut stream).await.unwrap_or_default()
            } else {
                String::new()
            };
            let reason = shown(&reason);
            return Err(if reason.is_empty() {
                "The Mac refused the sign-in. Check the user name and the password in the keychain."
                    .to_string()
            } else {
                format!(
                    "The Mac refused the sign-in ({reason}). Check the user name and the password in the keychain."
                )
            });
        }

        // Share the screen: other viewers, such as OpenCoven Chat's Screen
        // tab, stay connected.
        stream.write_all(&[1]).await.map_err(|_| ended())?;
        let width = read_u16(&mut stream).await? as usize;
        let height = read_u16(&mut stream).await? as usize;
        let mut server_format = [0u8; 16];
        read_exact(&mut stream, &mut server_format).await?;
        let name = read_text(&mut stream).await?;
        check_size(width, height)?;

        stream
            .write_all(&SET_PIXEL_FORMAT)
            .await
            .map_err(|_| ended())?;
        stream
            .write_all(&set_encodings())
            .await
            .map_err(|_| ended())?;
        stream.flush().await.map_err(|_| ended())?;

        Ok(Self {
            stream,
            inbox: Vec::new(),
            width,
            height,
            pixels: vec![0; width * height * 4],
            name: shown(&name),
            complete: false,
            pointer: None,
        })
    }

    pub(crate) fn size(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    pub(crate) fn pointer(&self) -> Option<(u16, u16)> {
        self.pointer
    }

    pub(crate) async fn send(&mut self, message: &[u8]) -> Result<(), String> {
        self.stream.write_all(message).await.map_err(|_| ended())?;
        self.stream.flush().await.map_err(|_| ended())
    }

    pub(crate) async fn send_pointer(&mut self, buttons: u8, x: u16, y: u16) -> Result<(), String> {
        self.send(&pointer_event(buttons, x, y)).await?;
        self.pointer = Some((x, y));
        Ok(())
    }

    /// Reads whatever arrives within `wait`. Returns whether anything did.
    async fn read_more(&mut self, wait: Duration) -> Result<bool, String> {
        let mut chunk = vec![0u8; READ_CHUNK];
        match tokio::time::timeout(wait, self.stream.read(&mut chunk)).await {
            Err(_) => Ok(false),
            Ok(Ok(0)) | Ok(Err(_)) => Err(ended()),
            Ok(Ok(count)) => {
                self.inbox.extend_from_slice(&chunk[..count]);
                Ok(true)
            }
        }
    }

    /// Applies every message that has already arrived, without waiting.
    pub(crate) async fn drain_ready(&mut self) -> Result<(), String> {
        loop {
            while self.parse_one()?.is_some() {}
            if !self.read_more(Duration::ZERO).await? {
                return Ok(());
            }
        }
    }

    /// Brings the copy of the screen up to date. The first time, and after
    /// the screen changes size, it asks for the whole picture and waits for
    /// all of it; otherwise it asks for changes and waits briefly for them.
    pub(crate) async fn refresh(&mut self) -> Result<(), String> {
        self.drain_ready().await?;
        let started = Instant::now();
        'request: loop {
            if started.elapsed() > FULL_PICTURE {
                return Err("The remote screen did not send a picture in time.".to_string());
            }
            let incremental = self.complete;
            let request = update_request(incremental, self.width as u16, self.height as u16);
            self.send(&request).await?;
            let target = (self.width * self.height) as u64;
            let deadline = Instant::now() + if incremental { QUIET } else { FULL_PICTURE };
            let mut covered = 0u64;
            loop {
                match self.parse_one()? {
                    Some(Parsed::Update { resized: true, .. }) => continue 'request,
                    Some(Parsed::Update { area, .. }) => {
                        if incremental {
                            return Ok(());
                        }
                        covered += area;
                        if covered >= target {
                            self.complete = true;
                            return Ok(());
                        }
                    }
                    Some(Parsed::Other) => {}
                    None => {
                        let left = deadline.saturating_duration_since(Instant::now());
                        if left.is_zero() {
                            return if incremental {
                                Ok(())
                            } else {
                                Err("The remote screen did not send a picture in time.".to_string())
                            };
                        }
                        self.read_more(left).await?;
                    }
                }
            }
        }
    }

    /// Parses and applies one whole message from the inbox, or returns
    /// `None` if the next message has not fully arrived.
    pub(crate) fn parse_one(&mut self) -> Result<Option<Parsed>, String> {
        let Some(&kind) = self.inbox.first() else {
            return Ok(None);
        };
        let (length, parsed) = match kind {
            0 => match self.update_length()? {
                Some(length) => {
                    let inbox = std::mem::take(&mut self.inbox);
                    let applied = self.apply_update(&inbox[..length]);
                    self.inbox = inbox;
                    (length, applied?)
                }
                None => return Ok(None),
            },
            // SetColourMapEntries: not used in true colour; skipped.
            1 => {
                if self.inbox.len() < 6 {
                    return Ok(None);
                }
                let colours = u16::from_be_bytes([self.inbox[4], self.inbox[5]]) as usize;
                (6 + colours * 6, Parsed::Other)
            }
            // Bell.
            2 => (1, Parsed::Other),
            // ServerCutText: the Mac's clipboard. Not kept.
            3 => {
                if self.inbox.len() < 8 {
                    return Ok(None);
                }
                let text = u32::from_be_bytes([
                    self.inbox[4],
                    self.inbox[5],
                    self.inbox[6],
                    self.inbox[7],
                ]) as usize;
                if text > MAX_TEXT {
                    return Err(unreadable());
                }
                (8 + text, Parsed::Other)
            }
            _ => return Err(unreadable()),
        };
        if self.inbox.len() < length {
            return Ok(None);
        }
        self.inbox.drain(..length);
        Ok(Some(parsed))
    }

    /// The length of the FramebufferUpdate at the front of the inbox, if all
    /// of it has arrived.
    fn update_length(&self) -> Result<Option<usize>, String> {
        let inbox = &self.inbox;
        if inbox.len() < 4 {
            return Ok(None);
        }
        let rectangles = u16::from_be_bytes([inbox[2], inbox[3]]);
        let mut offset = 4usize;
        let mut pixel_bytes = 0usize;
        for _ in 0..rectangles {
            if inbox.len() < offset + 12 {
                return Ok(None);
            }
            let header = &inbox[offset..offset + 12];
            let width = u16::from_be_bytes([header[4], header[5]]) as usize;
            let height = u16::from_be_bytes([header[6], header[7]]) as usize;
            let encoding = i32::from_be_bytes([header[8], header[9], header[10], header[11]]);
            offset += 12;
            match encoding {
                ENCODING_RAW => {
                    let bytes = width * height * 4;
                    pixel_bytes += bytes;
                    if pixel_bytes > MAX_FRAMEBUFFER_BYTES {
                        return Err(unreadable());
                    }
                    if inbox.len() < offset + bytes {
                        return Ok(None);
                    }
                    offset += bytes;
                }
                ENCODING_DESKTOP_SIZE => {}
                _ => return Err(unreadable()),
            }
        }
        Ok(Some(offset))
    }

    fn apply_update(&mut self, message: &[u8]) -> Result<Parsed, String> {
        let rectangles = u16::from_be_bytes([message[2], message[3]]);
        let mut offset = 4usize;
        let mut area = 0u64;
        let mut resized = false;
        for _ in 0..rectangles {
            let header = &message[offset..offset + 12];
            let x = u16::from_be_bytes([header[0], header[1]]) as usize;
            let y = u16::from_be_bytes([header[2], header[3]]) as usize;
            let width = u16::from_be_bytes([header[4], header[5]]) as usize;
            let height = u16::from_be_bytes([header[6], header[7]]) as usize;
            let encoding = i32::from_be_bytes([header[8], header[9], header[10], header[11]]);
            offset += 12;
            if encoding == ENCODING_DESKTOP_SIZE {
                check_size(width, height)?;
                self.width = width;
                self.height = height;
                self.pixels = vec![0; width * height * 4];
                self.complete = false;
                resized = true;
                continue;
            }
            let bytes = width * height * 4;
            if x + width > self.width || y + height > self.height {
                return Err(unreadable());
            }
            let source = &message[offset..offset + bytes];
            for row in 0..height {
                let from = row * width * 4;
                let to = ((y + row) * self.width + x) * 4;
                self.pixels[to..to + width * 4].copy_from_slice(&source[from..from + width * 4]);
            }
            area += (width * height) as u64;
            offset += bytes;
        }
        Ok(Parsed::Update { area, resized })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use aes::cipher::BlockDecrypt;
    use tokio::net::{TcpListener, TcpStream};

    /// A 1024-bit prime (RFC 2409's Oakley group 2), the size Apple's server
    /// uses for this sign-in.
    pub(crate) const PRIME: &str = "FFFFFFFFFFFFFFFFC90FDAA22168C234C4C6628B80DC1CD129024E088A67CC74020BBEA63B139B22514A08798E3404DDEF9519B3CD3A431B302B0A6DF25F14374FE1356D6D51C245E485B576625E7EC6F44C42E9A637ED6B0BFF5CB6F406B7EDEE386BFB5A899FA5AE9F24117C4B1FE649286651ECE65381FFFFFFFFFFFFFFFF";

    fn hex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    }

    pub(crate) fn credentials() -> Credentials {
        Credentials {
            user: "familiar".to_string(),
            password: "correct horse".to_string(),
        }
    }

    /// What the fake server's side of the sign-in decrypts, computed from
    /// its own private key, independently of `ard_response`.
    pub(crate) fn server_decrypts(
        prime: &[u8],
        server_private: &BigUint,
        response: &[u8],
    ) -> (String, String, [u8; 128]) {
        let p = BigUint::from_bytes_be(prime);
        let client_public = BigUint::from_bytes_be(&response[128..]);
        let shared = client_public.modpow(server_private, &p);
        let mut shared_bytes = vec![0u8; prime.len() - shared.to_bytes_be().len()];
        shared_bytes.extend_from_slice(&shared.to_bytes_be());
        let key = Md5::digest(&shared_bytes);
        let cipher = aes::Aes128::new(GenericArray::from_slice(&key));
        let mut plain = [0u8; 128];
        plain.copy_from_slice(&response[..128]);
        for block in plain.as_chunks_mut::<16>().0 {
            cipher.decrypt_block(GenericArray::from_mut_slice(block));
        }
        let field = |bytes: &[u8]| {
            let end = bytes.iter().position(|&b| b == 0).unwrap();
            String::from_utf8(bytes[..end].to_vec()).unwrap()
        };
        (field(&plain[..64]), field(&plain[64..]), plain)
    }

    #[test]
    fn client_messages_are_byte_exact() {
        assert_eq!(pointer_event(1, 300, 2), [5, 1, 0x01, 0x2c, 0, 2]);
        assert_eq!(key_event(true, 0xffed), [4, 1, 0, 0, 0, 0, 0xff, 0xed]);
        assert_eq!(key_event(false, 0x61), [4, 0, 0, 0, 0, 0, 0, 0x61]);
        assert_eq!(
            update_request(true, 1920, 1080),
            [3, 1, 0, 0, 0, 0, 0x07, 0x80, 0x04, 0x38]
        );
        assert_eq!(
            set_encodings(),
            vec![2, 0, 0, 2, 0, 0, 0, 0, 0xff, 0xff, 0xff, 0x21]
        );
        assert_eq!(SET_PIXEL_FORMAT[4..8], [32, 24, 0, 1]);
    }

    #[test]
    fn ard_response_decrypts_on_the_server_side() {
        let prime = hex(PRIME);
        let server_private = BigUint::from(0x1234_5678_9abc_def0u64);
        let server_public = padded(
            &BigUint::from(2u8).modpow(&server_private, &BigUint::from_bytes_be(&prime)),
            prime.len(),
        );
        let padding = [0xa5u8; 128];
        let private = [0x42u8; 128];
        let response = ard_response(
            &[0, 2],
            &prime,
            &server_public,
            &credentials(),
            &private,
            &padding,
        )
        .unwrap();
        assert_eq!(response.len(), 128 + prime.len());
        // The client's public key is g^x mod p for the private key given.
        let p = BigUint::from_bytes_be(&prime);
        let x = BigUint::from_bytes_be(&private) % (&p - 1u8);
        assert_eq!(
            &response[128..],
            padded(&BigUint::from(2u8).modpow(&x, &p), prime.len()).as_slice()
        );
        let (user, password, plain) = server_decrypts(&prime, &server_private, &response);
        assert_eq!(user, "familiar");
        assert_eq!(password, "correct horse");
        // Everything after each NUL is the caller's random padding.
        assert!(plain[9..64].iter().all(|&b| b == 0xa5));
        assert!(plain[64 + 14..].iter().all(|&b| b == 0xa5));
    }

    #[test]
    fn ard_response_refuses_degenerate_challenges_and_long_fields() {
        let prime = hex(PRIME);
        let padding = [0u8; 128];
        let one = padded(&BigUint::from(1u8), prime.len());
        assert!(ard_response(&[0, 2], &prime, &one, &credentials(), &[7], &padding).is_err());
        assert!(ard_response(&[0, 1], &prime, &prime, &credentials(), &[7], &padding).is_err());
        let long = Credentials {
            user: "u".repeat(64),
            password: "p".to_string(),
        };
        let server_public = padded(&BigUint::from(5u8), prime.len());
        assert!(ard_response(&[0, 2], &prime, &server_public, &long, &[7], &padding).is_err());
    }

    #[test]
    fn credentials_debug_hides_the_password() {
        let shown = format!("{:?}", credentials());
        assert!(shown.contains("familiar"));
        assert!(!shown.contains("correct horse"));
    }

    // ---- Fake server ---------------------------------------------------------

    /// How the fake server behaves.
    #[derive(Clone)]
    pub(crate) struct Script {
        pub(crate) version: &'static [u8; 12],
        pub(crate) security: Vec<u8>,
        pub(crate) sign_in_ok: bool,
        pub(crate) width: u16,
        pub(crate) height: u16,
    }

    impl Default for Script {
        fn default() -> Self {
            Self {
                version: b"RFB 003.889\n",
                security: vec![SECURITY_VNC, SECURITY_ARD],
                sign_in_ok: true,
                width: 4,
                height: 2,
            }
        }
    }

    /// What the fake server saw before the client started sending input.
    pub(crate) struct Seen {
        pub(crate) client_version: Vec<u8>,
        pub(crate) chosen_security: u8,
        pub(crate) user: String,
        pub(crate) password: String,
        pub(crate) shared_flag: u8,
        pub(crate) pixel_format: Vec<u8>,
        pub(crate) encodings: Vec<u8>,
        pub(crate) stream: TcpStream,
    }

    pub(crate) fn pixel(x: usize, y: usize) -> [u8; 4] {
        // B, G, R, unused.
        [x as u8 * 10, y as u8 * 20, 200, 0]
    }

    /// A Raw rectangle filled with [`pixel`] values offset to its position.
    pub(crate) fn raw_rect(x: u16, y: u16, width: u16, height: u16) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&x.to_be_bytes());
        out.extend_from_slice(&y.to_be_bytes());
        out.extend_from_slice(&width.to_be_bytes());
        out.extend_from_slice(&height.to_be_bytes());
        out.extend_from_slice(&ENCODING_RAW.to_be_bytes());
        for row in 0..height as usize {
            for column in 0..width as usize {
                out.extend_from_slice(&pixel(x as usize + column, y as usize + row));
            }
        }
        out
    }

    pub(crate) fn update(rects: &[Vec<u8>]) -> Vec<u8> {
        let mut out = vec![0, 0];
        out.extend_from_slice(&(rects.len() as u16).to_be_bytes());
        for rect in rects {
            out.extend_from_slice(rect);
        }
        out
    }

    pub(crate) fn desktop_size(width: u16, height: u16) -> Vec<u8> {
        let mut out = vec![0, 0, 0, 0];
        out.extend_from_slice(&width.to_be_bytes());
        out.extend_from_slice(&height.to_be_bytes());
        out.extend_from_slice(&ENCODING_DESKTOP_SIZE.to_be_bytes());
        out
    }

    /// Runs the server side of the handshake on one accepted connection.
    pub(crate) async fn serve_handshake(
        listener: TcpListener,
        script: Script,
    ) -> Result<Seen, String> {
        let (mut stream, _) = listener.accept().await.map_err(|e| e.to_string())?;
        let io = |e: std::io::Error| e.to_string();
        stream.write_all(script.version).await.map_err(io)?;
        let mut client_version = vec![0u8; 12];
        stream.read_exact(&mut client_version).await.map_err(io)?;
        stream
            .write_all(&[script.security.len() as u8])
            .await
            .map_err(io)?;
        stream.write_all(&script.security).await.map_err(io)?;
        let mut chosen = [0u8; 1];
        stream.read_exact(&mut chosen).await.map_err(io)?;

        let prime = hex(PRIME);
        let server_private = BigUint::from(0xfeed_beefu32);
        let p = BigUint::from_bytes_be(&prime);
        let server_public = padded(&BigUint::from(2u8).modpow(&server_private, &p), prime.len());
        stream.write_all(&[0, 2]).await.map_err(io)?;
        stream
            .write_all(&(prime.len() as u16).to_be_bytes())
            .await
            .map_err(io)?;
        stream.write_all(&prime).await.map_err(io)?;
        stream.write_all(&server_public).await.map_err(io)?;
        let mut response = vec![0u8; 128 + prime.len()];
        stream.read_exact(&mut response).await.map_err(io)?;
        let (user, password, _) = server_decrypts(&prime, &server_private, &response);

        if !script.sign_in_ok {
            stream.write_all(&1u32.to_be_bytes()).await.map_err(io)?;
            let reason = b"Authentication failed";
            stream
                .write_all(&(reason.len() as u32).to_be_bytes())
                .await
                .map_err(io)?;
            stream.write_all(reason).await.map_err(io)?;
            return Err("refused".to_string());
        }
        stream.write_all(&0u32.to_be_bytes()).await.map_err(io)?;
        let mut shared = [0u8; 1];
        stream.read_exact(&mut shared).await.map_err(io)?;
        let mut init = Vec::new();
        init.extend_from_slice(&script.width.to_be_bytes());
        init.extend_from_slice(&script.height.to_be_bytes());
        init.extend_from_slice(&[32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0]);
        let name = b"Studio Mac";
        init.extend_from_slice(&(name.len() as u32).to_be_bytes());
        init.extend_from_slice(name);
        stream.write_all(&init).await.map_err(io)?;
        let mut pixel_format = vec![0u8; 20];
        stream.read_exact(&mut pixel_format).await.map_err(io)?;
        let mut encodings = vec![0u8; 12];
        stream.read_exact(&mut encodings).await.map_err(io)?;
        Ok(Seen {
            client_version,
            chosen_security: chosen[0],
            user,
            password,
            shared_flag: shared[0],
            pixel_format,
            encodings,
            stream,
        })
    }

    pub(crate) fn counting_random() -> impl FnMut(&mut [u8]) -> Result<(), String> + Send {
        let mut next = 1u8;
        move |buffer: &mut [u8]| {
            for byte in buffer {
                *byte = next;
                next = next.wrapping_add(7);
            }
            Ok(())
        }
    }

    pub(crate) async fn connect_to(
        script: Script,
    ) -> (
        Result<Session<TcpStream>, String>,
        tokio::task::JoinHandle<Result<Seen, String>>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(serve_handshake(listener, script));
        let stream = TcpStream::connect(address).await.unwrap();
        let mut random = counting_random();
        let session = Session::handshake(stream, &credentials(), &mut random).await;
        (session, server)
    }

    #[tokio::test]
    async fn handshake_signs_in_with_apple_remote_desktop_and_shares_the_screen() {
        let (session, server) = connect_to(Script::default()).await;
        let session = session.unwrap();
        let seen = server.await.unwrap().unwrap();
        assert_eq!(seen.client_version, b"RFB 003.008\n");
        assert_eq!(seen.chosen_security, SECURITY_ARD);
        assert_eq!(seen.user, "familiar");
        assert_eq!(seen.password, "correct horse");
        assert_eq!(seen.shared_flag, 1);
        assert_eq!(seen.pixel_format, SET_PIXEL_FORMAT);
        assert_eq!(seen.encodings, set_encodings());
        assert_eq!(session.size(), (4, 2));
        assert_eq!(session.name(), "Studio Mac");
    }

    #[tokio::test]
    async fn version_3_7_is_answered_as_3_7() {
        let script = Script {
            version: b"RFB 003.007\n",
            ..Script::default()
        };
        let (session, server) = connect_to(script).await;
        session.unwrap();
        assert_eq!(
            server.await.unwrap().unwrap().client_version,
            b"RFB 003.007\n"
        );
    }

    #[tokio::test]
    async fn version_3_3_is_refused() {
        let script = Script {
            version: b"RFB 003.003\n",
            ..Script::default()
        };
        let (session, _server) = connect_to(script).await;
        let error = session.err().unwrap();
        assert!(error.contains("3.7 or later"), "{error}");
    }

    #[tokio::test]
    async fn servers_without_apple_remote_desktop_are_refused() {
        for security in [
            vec![SECURITY_NONE],
            vec![SECURITY_VNC],
            vec![SECURITY_NONE, SECURITY_VNC],
        ] {
            let script = Script {
                security,
                ..Script::default()
            };
            let (session, _server) = connect_to(script).await;
            let error = session.err().unwrap();
            assert!(
                error.contains("signs in only with Apple Remote Desktop"),
                "{error}"
            );
        }
    }

    #[tokio::test]
    async fn a_refused_sign_in_names_the_server_reason_and_not_the_password() {
        let script = Script {
            sign_in_ok: false,
            ..Script::default()
        };
        let (session, _server) = connect_to(script).await;
        let error = session.err().unwrap();
        assert!(error.contains("Authentication failed"), "{error}");
        assert!(!error.contains("correct horse"), "{error}");
    }

    #[tokio::test]
    async fn raw_updates_fill_the_screen_and_desktop_size_resizes_it() {
        let (session, server) = connect_to(Script::default()).await;
        let mut session = session.unwrap();
        let mut seen = server.await.unwrap().unwrap();

        let serve = tokio::spawn(async move {
            // First refresh: a whole picture in two rectangles.
            let mut request = [0u8; 10];
            seen.stream.read_exact(&mut request).await.unwrap();
            assert_eq!(request, update_request(false, 4, 2));
            // A bell and some clipboard text arrive first and are skipped.
            seen.stream.write_all(&[2]).await.unwrap();
            seen.stream
                .write_all(&[3, 0, 0, 0, 0, 0, 0, 2, b'h', b'i'])
                .await
                .unwrap();
            let picture = update(&[raw_rect(0, 0, 4, 1), raw_rect(0, 1, 4, 1)]);
            // Split the update across writes to exercise partial reads.
            let (front, back) = picture.split_at(7);
            seen.stream.write_all(front).await.unwrap();
            seen.stream.flush().await.unwrap();
            tokio::time::sleep(Duration::from_millis(20)).await;
            seen.stream.write_all(back).await.unwrap();

            // Second refresh: incremental; the screen grows instead.
            seen.stream.read_exact(&mut request).await.unwrap();
            assert_eq!(request, update_request(true, 4, 2));
            seen.stream
                .write_all(&update(&[desktop_size(3, 3)]))
                .await
                .unwrap();
            seen.stream.read_exact(&mut request).await.unwrap();
            assert_eq!(request, update_request(false, 3, 3));
            seen.stream
                .write_all(&update(&[raw_rect(0, 0, 3, 3)]))
                .await
                .unwrap();

            // Third refresh: nothing changed, so the quiet wait ends it.
            seen.stream.read_exact(&mut request).await.unwrap();
            assert_eq!(request, update_request(true, 3, 3));
            seen
        });

        session.refresh().await.unwrap();
        assert_eq!(session.size(), (4, 2));
        for y in 0..2 {
            for x in 0..4 {
                let at = (y * 4 + x) * 4;
                assert_eq!(session.pixels()[at..at + 4], pixel(x, y));
            }
        }
        session.refresh().await.unwrap();
        assert_eq!(session.size(), (3, 3));
        assert_eq!(session.pixels()[(2 * 3 + 2) * 4..][..4], pixel(2, 2));
        session.refresh().await.unwrap();
        serve.await.unwrap();
    }

    #[tokio::test]
    async fn an_unrequested_encoding_or_an_out_of_bounds_rect_is_refused() {
        let (session, server) = connect_to(Script::default()).await;
        let mut session = session.unwrap();
        let mut seen = server.await.unwrap().unwrap();
        let mut rect = raw_rect(3, 0, 2, 1);
        seen.stream
            .write_all(&update(&[rect.clone()]))
            .await
            .unwrap();
        let error = session.refresh().await.unwrap_err();
        assert!(error.contains("cannot read"), "{error}");

        let (session, server) = connect_to(Script::default()).await;
        let mut session = session.unwrap();
        let mut seen = server.await.unwrap().unwrap();
        rect[8..12].copy_from_slice(&16i32.to_be_bytes());
        seen.stream.write_all(&update(&[rect])).await.unwrap();
        let error = session.refresh().await.unwrap_err();
        assert!(error.contains("cannot read"), "{error}");
    }
}
