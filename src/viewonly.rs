//! A screen watched, never driven: the browser's half of a noVNC
//! WebSocket, read frame by frame, with every RFB message that would type,
//! move the mouse, paste, resize the desktop or power it off dropped before
//! it reaches the job (0.2.57, the web panel's links that may watch a
//! screen but not control it). noVNC's own `view_only=1` is the page's
//! word only; this is the proxy's. The server's half passes as it is.
//!
//! The browser speaks RFB 3.7 or 3.8 with security None or VNC
//! authentication (noVNC against x11vnc or TigerVNC); anything else, a
//! text frame, a compressed frame or a message this does not know, ends
//! the connection rather than pass unread.

/// The largest WebSocket frame and the largest message taken from the
/// browser; noVNC's are a few bytes, a paste aside.
const MAX: usize = 1 << 20;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Stage {
    Version,
    Security,
    Auth,
    Init,
    Messages,
}

pub struct ViewOnly {
    frames: Vec<u8>,
    rfb: Vec<u8>,
    stage: Stage,
}

impl Default for ViewOnly {
    fn default() -> Self {
        ViewOnly::new()
    }
}

impl ViewOnly {
    pub fn new() -> Self {
        ViewOnly {
            frames: Vec::new(),
            rfb: Vec::new(),
            stage: Stage::Version,
        }
    }

    /// Bytes from the browser in; what goes on to the job out, as masked
    /// WebSocket frames. An error ends the connection.
    pub fn feed(&mut self, bytes: &[u8]) -> Result<Vec<u8>, &'static str> {
        self.frames.extend_from_slice(bytes);
        let mut out = Vec::new();
        while let Some((opcode, payload, used)) = parse_frame(&self.frames)? {
            self.frames.drain(..used);
            match opcode {
                // Binary, or the rest of one: RFB is a stream, the frames'
                // edges mean nothing to it.
                0x0 | 0x2 => {
                    self.rfb.extend_from_slice(&payload);
                    let pass = self.messages()?;
                    if !pass.is_empty() {
                        frame(&mut out, 0x2, &pass);
                    }
                }
                // Close, ping, pong.
                0x8..=0xA => frame(&mut out, opcode, &payload),
                _ => return Err("not a binary WebSocket frame"),
            }
        }
        Ok(out)
    }

    /// The complete RFB messages in `rfb`: the ones that only ask for
    /// pictures pass, the rest are dropped.
    fn messages(&mut self) -> Result<Vec<u8>, &'static str> {
        let mut pass = Vec::new();
        loop {
            let buf = &self.rfb;
            let (need, keep, next) = match self.stage {
                Stage::Version => {
                    if buf.len() < 12 {
                        break;
                    }
                    let minor = std::str::from_utf8(&buf[8..11])
                        .ok()
                        .and_then(|m| m.parse::<u32>().ok());
                    if !buf.starts_with(b"RFB 003.") || buf[11] != b'\n' {
                        return Err("not RFB");
                    }
                    match minor {
                        Some(m) if m >= 7 => (12, true, Stage::Security),
                        _ => return Err("RFB 3.3 is not watched through this proxy"),
                    }
                }
                Stage::Security => match buf.first() {
                    None => break,
                    Some(1) => (1, true, Stage::Init),
                    Some(2) => (1, true, Stage::Auth),
                    Some(_) => return Err("a VNC security type this proxy does not read"),
                },
                Stage::Auth => (16, true, Stage::Init),
                Stage::Init => (1, true, Stage::Messages),
                Stage::Messages => {
                    let Some(&kind) = buf.first() else { break };
                    let need = match kind {
                        // SetPixelFormat
                        0 => Some(20),
                        // SetEncodings
                        2 => (buf.len() >= 4)
                            .then(|| 4 + 4 * usize::from(u16::from_be_bytes([buf[2], buf[3]]))),
                        // FramebufferUpdateRequest
                        3 => Some(10),
                        // KeyEvent
                        4 => Some(8),
                        // PointerEvent
                        5 => Some(6),
                        // ClientCutText; a negative length is the extended
                        // clipboard's, the same bytes either way.
                        6 => (buf.len() >= 8).then(|| {
                            8 + i32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]).unsigned_abs()
                                as usize
                        }),
                        // EnableContinuousUpdates
                        150 => Some(10),
                        // ClientFence
                        248 => (buf.len() >= 9).then(|| 9 + usize::from(buf[8])),
                        // xvp: shutdown, reboot, reset
                        250 => Some(4),
                        // SetDesktopSize
                        251 => (buf.len() >= 8).then(|| 8 + 16 * usize::from(buf[6])),
                        // QEMU's extended key event
                        255 => match buf.get(1) {
                            None => None,
                            Some(0) => Some(12),
                            Some(_) => return Err("a QEMU message this proxy does not read"),
                        },
                        _ => return Err("an RFB message this proxy does not read"),
                    };
                    let Some(need) = need else { break };
                    (need, matches!(kind, 0 | 2 | 3 | 150 | 248), Stage::Messages)
                }
            };
            if need > MAX {
                return Err("an RFB message too big");
            }
            if self.rfb.len() < need {
                break;
            }
            if keep {
                pass.extend_from_slice(&self.rfb[..need]);
            }
            self.rfb.drain(..need);
            self.stage = next;
        }
        Ok(pass)
    }
}

/// A frame read: its opcode, its payload unmasked, and how many bytes it
/// took.
pub(crate) type Frame = (u8, Vec<u8>, usize);

/// One whole frame at the start of `buf`; `None` until it is all there.
pub(crate) fn parse_frame(buf: &[u8]) -> Result<Option<Frame>, &'static str> {
    if buf.len() < 2 {
        return Ok(None);
    }
    if buf[0] & 0x70 != 0 {
        return Err("a compressed WebSocket frame");
    }
    if buf[1] & 0x80 == 0 {
        return Err("an unmasked frame from the browser");
    }
    let opcode = buf[0] & 0x0f;
    let (len, mut at) = match buf[1] & 0x7f {
        126 => {
            if buf.len() < 4 {
                return Ok(None);
            }
            (usize::from(u16::from_be_bytes([buf[2], buf[3]])), 4)
        }
        127 => {
            if buf.len() < 10 {
                return Ok(None);
            }
            let mut eight = [0u8; 8];
            eight.copy_from_slice(&buf[2..10]);
            (
                usize::try_from(u64::from_be_bytes(eight)).unwrap_or(usize::MAX),
                10,
            )
        }
        n => (usize::from(n), 2),
    };
    if len > MAX {
        return Err("a WebSocket frame too big");
    }
    if buf.len() < at + 4 + len {
        return Ok(None);
    }
    let key = [buf[at], buf[at + 1], buf[at + 2], buf[at + 3]];
    at += 4;
    let payload = buf[at..at + len]
        .iter()
        .enumerate()
        .map(|(i, b)| b ^ key[i % 4])
        .collect();
    Ok(Some((opcode, payload, at + len)))
}

/// A frame to the job: final, masked as a client's must be (with a key of
/// zeros: the connection is the proxy's own, nothing in between to fool).
pub(crate) fn frame(out: &mut Vec<u8>, opcode: u8, payload: &[u8]) {
    out.push(0x80 | opcode);
    match payload.len() {
        n if n < 126 => out.push(0x80 | n as u8),
        n if n <= 0xffff => {
            out.push(0x80 | 126);
            out.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            out.push(0x80 | 127);
            out.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(payload);
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A browser's frame: masked with a key that is not zeros.
    pub(crate) fn browser(opcode: u8, payload: &[u8]) -> Vec<u8> {
        let key = [0x37, 0xfa, 0x21, 0x3d];
        let mut out = vec![0x80 | opcode];
        match payload.len() {
            n if n < 126 => out.push(0x80 | n as u8),
            n => {
                out.push(0x80 | 126);
                out.extend_from_slice(&(n as u16).to_be_bytes());
            }
        }
        out.extend_from_slice(&key);
        out.extend(payload.iter().enumerate().map(|(i, b)| b ^ key[i % 4]));
        out
    }

    /// The payloads of the frames the job gets.
    pub(crate) fn payloads(mut bytes: &[u8]) -> Vec<(u8, Vec<u8>)> {
        let mut out = Vec::new();
        while let Some((opcode, payload, used)) = parse_frame(bytes).unwrap() {
            out.push((opcode, payload));
            bytes = &bytes[used..];
        }
        assert!(bytes.is_empty());
        out
    }

    pub(crate) const HANDSHAKE: &[u8] = b"RFB 003.008\n\x01\x01";
    pub(crate) const UPDATE: [u8; 10] = [3, 1, 0, 0, 0, 0, 4, 0, 3, 0];
    pub(crate) const KEY: [u8; 8] = [4, 1, 0, 0, 0, 0, 0, 0x61];
    pub(crate) const POINTER: [u8; 6] = [5, 1, 0, 10, 0, 20];

    #[test]
    fn it_passes_what_asks_for_pictures_and_drops_every_hand_on_the_job() {
        let mut stream = HANDSHAKE.to_vec();
        let encodings = [2u8, 0, 0, 2, 0, 0, 0, 7, 0xff, 0xff, 0xff, 0x21];
        let pixel = [0u8; 20];
        let fence = [248u8, 0, 0, 0, 0, 0, 0, 1, 2, 0xaa, 0xbb];
        let paste = [6u8, 0, 0, 0, 0, 0, 0, 3, b'a', b'b', b'c'];
        let caps = [6u8, 0, 0, 0, 0xff, 0xff, 0xff, 0xfc, 1, 2, 3, 4];
        let resize = [251u8, 0, 4, 0, 3, 0, 1, 0]
            .into_iter()
            .chain([0u8; 16])
            .collect::<Vec<_>>();
        let qemu = [255u8, 0, 0, 1, 0, 0, 0, 0x61, 0, 0, 0, 30];
        let xvp = [250u8, 0, 1, 2];
        let continuous = [150u8, 1, 0, 0, 0, 0, 4, 0, 3, 0];
        for part in [
            &encodings[..],
            &pixel,
            &KEY,
            &UPDATE,
            &POINTER,
            &paste,
            &caps,
            &resize,
            &qemu,
            &xvp,
            &fence,
            &continuous,
        ] {
            stream.extend_from_slice(part);
        }
        let expected: Vec<u8> = HANDSHAKE
            .iter()
            .chain(&encodings)
            .chain(&pixel)
            .chain(&UPDATE)
            .chain(&fence)
            .chain(&continuous)
            .copied()
            .collect();
        // In one frame, in frames of every size, split anywhere.
        for size in [stream.len(), 1, 2, 3, 5, 7, 13] {
            let mut wire = Vec::new();
            for chunk in stream.chunks(size) {
                wire.extend(browser(0x2, chunk));
            }
            for cut in [wire.len(), 1, 4, 9] {
                let mut filter = ViewOnly::new();
                let mut out = Vec::new();
                for piece in wire.chunks(cut) {
                    out.extend(filter.feed(piece).unwrap());
                }
                let passed: Vec<u8> = payloads(&out)
                    .into_iter()
                    .flat_map(|(opcode, p)| {
                        assert_eq!(opcode, 0x2);
                        p
                    })
                    .collect();
                assert_eq!(passed, expected, "frames of {size}, cut every {cut}");
            }
        }
    }

    #[test]
    fn control_frames_pass_and_the_unknown_ends_the_connection() {
        let mut filter = ViewOnly::new();
        let out = filter.feed(&browser(0x9, b"hi")).unwrap();
        assert_eq!(payloads(&out), vec![(0x9, b"hi".to_vec())]);
        let out = filter.feed(&browser(0x8, &[3, 232])).unwrap();
        assert_eq!(payloads(&out), vec![(0x8, vec![3, 232])]);

        let fails = |bytes: Vec<u8>| ViewOnly::new().feed(&bytes).is_err();
        assert!(fails(browser(0x1, b"RFB 003.008\n")), "a text frame");
        assert!(fails(browser(0x2, b"RFB 003.003\n")), "RFB 3.3");
        assert!(fails(browser(0x2, b"HTTP/1.1 200\n")), "not RFB");
        assert!(fails(browser(0x2, b"RFB 003.008\n\x13")), "VeNCrypt");
        let mut unknown = HANDSHAKE.to_vec();
        unknown.push(99);
        assert!(fails(browser(0x2, &unknown)), "an unknown message");
        let mut huge = HANDSHAKE.to_vec();
        huge.extend([6, 0, 0, 0, 0x7f, 0xff, 0xff, 0xff]);
        assert!(fails(browser(0x2, &huge)), "a paste of 2 GiB");
        let mut unmasked = browser(0x2, b"RFB 003.008\n");
        unmasked[1] &= 0x7f;
        assert!(fails(unmasked), "an unmasked frame");
        let mut deflated = browser(0x2, b"RFB 003.008\n");
        deflated[0] |= 0x40;
        assert!(fails(deflated), "a compressed frame");

        // VNC authentication: its 16 bytes of answer pass.
        let mut auth = b"RFB 003.008\n\x02".to_vec();
        auth.extend([7u8; 16]);
        auth.push(1);
        auth.extend(KEY);
        auth.extend(UPDATE);
        let out = ViewOnly::new().feed(&browser(0x2, &auth)).unwrap();
        let mut expected = auth.clone();
        expected.drain(30..38);
        assert_eq!(payloads(&out), vec![(0x2, expected)]);
    }
}
