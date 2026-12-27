//! One picture of a screen, as a PNG (0.4.5): what noVNC does in a browser,
//! for a screenshot an agent asked for (`webpanel::prints`). It joins the
//! screen's WebSocket as a browser would, asks for the whole picture and
//! leaves: no key, click or text is ever written here.
//!
//! shortcut: raw pixels only, which every VNC server speaks: 8 MB for a
//! screen of 1920x1080, read a ZRLE one when a server is behind a slow link.

use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

/// Two 4K screens side by side.
const MAX_PIXELS: usize = 3840 * 2160 * 2;
/// The longest name or clipboard text passed over.
const MAX_SKIP: usize = 1 << 20;
/// How long what changes is still taken after the first whole picture: a
/// VNC server nobody watched may begin with the screen as it was when the
/// last one left, and a window that opened since is what matters. x11vnc
/// 0.9.16 and TigerVNC 1.13 begin with the present one; TightVNC was not
/// measured.
const SETTLE: Duration = Duration::from_millis(1500);

type Fault = &'static str;
const CLOSED: Fault = "the screen closed before its picture came";
const STRANGE: Fault = "the screen answered something that is not VNC";

/// Red, green and blue of every pixel, by rows.
pub(crate) struct Picture {
    pub(crate) width: usize,
    pub(crate) height: usize,
    rgb: Vec<u8>,
}

/// What a screen shows now. `stream` is the server's, `target` the path of
/// the screen's WebSocket and `extra` more header lines.
pub(crate) async fn picture<S>(
    mut stream: S,
    host: &str,
    target: &str,
    extra: &str,
) -> Result<Picture, Fault>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    // The key only has to be there: whoever answers is known by the token
    // and the certificate, not by this.
    let head = format!(
        "GET {target} HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
         Sec-WebSocket-Protocol: binary\r\n{extra}\r\n"
    );
    stream
        .write_all(head.as_bytes())
        .await
        .map_err(|_| CLOSED)?;
    let (answer, early) = crate::screen::read_head(&mut stream).await.ok_or(CLOSED)?;
    if answer.split(' ').nth(1) != Some("101") {
        return Err("the server did not open the screen");
    }
    let (from, to) = tokio::io::split(stream);
    let mut wire = Wire {
        from: BufReader::with_capacity(64 * 1024, std::io::Cursor::new(early).chain(from)),
        to,
        left: 0,
    };
    let mut picture = wire.greet().await?;
    wire.ask(&picture, false).await?;
    let mut missing = picture.width * picture.height;
    while missing > 0 {
        missing = missing.saturating_sub(wire.message(&mut picture).await?);
    }
    let _ = tokio::time::timeout(SETTLE, async {
        // A screen that ends now has given its picture already.
        while wire.ask(&picture, true).await.is_ok() && wire.message(&mut picture).await.is_ok() {}
    })
    .await;
    Ok(picture)
}

/// RFB in the binary frames of a WebSocket.
struct Wire<R, W> {
    from: R,
    to: W,
    /// Of the frame being read.
    left: usize,
}

impl<R: AsyncRead + Unpin, W: AsyncWrite + Unpin> Wire<R, W> {
    async fn send(&mut self, message: &[u8]) -> Result<(), Fault> {
        let mut out = Vec::new();
        crate::viewonly::frame(&mut out, 0x2, message);
        self.to.write_all(&out).await.map_err(|_| CLOSED)?;
        self.to.flush().await.map_err(|_| CLOSED)
    }

    /// The bytes of the stream, whatever frames they came in.
    async fn read(&mut self, out: &mut [u8]) -> Result<(), Fault> {
        let mut at = 0;
        while at < out.len() {
            while self.left == 0 {
                self.next_frame().await?;
            }
            let n = self.left.min(out.len() - at);
            let part = &mut out[at..at + n];
            self.from.read_exact(part).await.map_err(|_| CLOSED)?;
            self.left -= n;
            at += n;
        }
        Ok(())
    }

    async fn next_frame(&mut self) -> Result<(), Fault> {
        let mut head = [0u8; 2];
        self.from.read_exact(&mut head).await.map_err(|_| CLOSED)?;
        // Compressed, or masked: not asked for, and not a server's.
        if head[0] & 0x70 != 0 || head[1] & 0x80 != 0 {
            return Err(STRANGE);
        }
        let size = match head[1] {
            126 => u64::from(self.from.read_u16().await.map_err(|_| CLOSED)?),
            127 => self.from.read_u64().await.map_err(|_| CLOSED)?,
            n => u64::from(n),
        };
        match head[0] & 0x0f {
            0x0 | 0x2 => self.left = usize::try_from(size).map_err(|_| STRANGE)?,
            // Ping and pong: it is over before one is missed.
            0x9 | 0xA if size < 126 => {
                let mut told = [0u8; 125];
                let told = &mut told[..size as usize];
                self.from.read_exact(told).await.map_err(|_| CLOSED)?;
            }
            0x8 => return Err(CLOSED),
            _ => return Err(STRANGE),
        }
        Ok(())
    }

    async fn array<const N: usize>(&mut self) -> Result<[u8; N], Fault> {
        let mut out = [0u8; N];
        self.read(&mut out).await?;
        Ok(out)
    }

    /// A text by its length, not kept.
    async fn skip(&mut self, size: u32) -> Result<(), Fault> {
        let size = size as usize;
        if size > MAX_SKIP {
            return Err(STRANGE);
        }
        self.read(&mut vec![0u8; size]).await
    }

    /// The opening, to a black picture of the screen's size.
    async fn greet(&mut self) -> Result<Picture, Fault> {
        let version: [u8; 12] = self.array().await?;
        let minor = std::str::from_utf8(&version[8..11])
            .ok()
            .and_then(|m| m.parse::<u32>().ok());
        let results = match minor {
            Some(minor) if version.starts_with(b"RFB 003.") && minor >= 7 => minor >= 8,
            _ => return Err(STRANGE),
        };
        self.send(if results {
            b"RFB 003.008\n"
        } else {
            b"RFB 003.007\n"
        })
        .await?;
        let [kinds] = self.array().await?;
        let mut offered = vec![0u8; usize::from(kinds)];
        self.read(&mut offered).await?;
        if offered.is_empty() {
            return Err("the screen takes nobody now");
        }
        if !offered.contains(&1) {
            return Err("the screen asks for a VNC password, which the panel does not have");
        }
        self.send(&[1]).await?;
        if results && u32::from_be_bytes(self.array().await?) != 0 {
            return Err("the screen takes nobody now");
        }
        // Shared: whoever has it open stays.
        self.send(&[1]).await?;
        let init: [u8; 24] = self.array().await?;
        let width = usize::from(u16::from_be_bytes([init[0], init[1]]));
        let height = usize::from(u16::from_be_bytes([init[2], init[3]]));
        self.skip(u32::from_be_bytes([init[20], init[21], init[22], init[23]]))
            .await?;
        if width * height == 0 || width * height > MAX_PIXELS {
            return Err("the screen has a size this does not read");
        }
        // 32 bits a pixel, little endian: red, green, blue and one unused.
        self.send(&[
            0, 0, 0, 0, 32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 0, 8, 16, 0, 0, 0,
        ])
        .await?;
        // Raw, and nothing else: the pointer comes drawn in the picture.
        self.send(&[2, 0, 0, 1, 0, 0, 0, 0]).await?;
        Ok(Picture {
            width,
            height,
            rgb: vec![0; width * height * 3],
        })
    }

    async fn ask(&mut self, of: &Picture, changes: bool) -> Result<(), Fault> {
        let [w1, w2] = (of.width as u16).to_be_bytes();
        let [h1, h2] = (of.height as u16).to_be_bytes();
        self.send(&[3, u8::from(changes), 0, 0, 0, 0, w1, w2, h1, h2])
            .await
    }

    /// One message of the server's: how many pixels it drew.
    async fn message(&mut self, on: &mut Picture) -> Result<usize, Fault> {
        match self.array().await? {
            [0u8] => {
                let [_, n1, n2] = self.array().await?;
                let mut drawn = 0;
                for _ in 0..u16::from_be_bytes([n1, n2]) {
                    drawn += self.rectangle(on).await?;
                }
                Ok(drawn)
            }
            // A palette, which true colour has no use for.
            [1] => {
                let [.., n1, n2] = self.array::<5>().await?;
                self.skip(6 * u32::from(u16::from_be_bytes([n1, n2])))
                    .await?;
                Ok(0)
            }
            // A bell.
            [2] => Ok(0),
            // The clipboard.
            [3] => {
                let [_, _, _, size @ ..] = self.array::<7>().await?;
                self.skip(u32::from_be_bytes(size)).await?;
                Ok(0)
            }
            _ => Err(STRANGE),
        }
    }

    async fn rectangle(&mut self, on: &mut Picture) -> Result<usize, Fault> {
        let head: [u8; 12] = self.array().await?;
        let two = |at: usize| usize::from(u16::from_be_bytes([head[at], head[at + 1]]));
        let (x, y, width, height) = (two(0), two(2), two(4), two(6));
        if head[8..] != [0; 4] || x + width > on.width || y + height > on.height {
            return Err(STRANGE);
        }
        let mut row = vec![0u8; width * 4];
        for line in y..y + height {
            self.read(&mut row).await?;
            let start = (line * on.width + x) * 3;
            let (to, _) = on.rgb[start..start + width * 3].as_chunks_mut::<3>();
            for (to, [red, green, blue, _]) in to.iter_mut().zip(row.as_chunks::<4>().0) {
                *to = [*red, *green, *blue];
            }
        }
        Ok(width * height)
    }
}

impl Picture {
    /// The picture as a file.
    pub(crate) fn png(&self) -> std::io::Result<Vec<u8>> {
        use std::io::Write;
        let mut packed =
            flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        for row in self.rgb.chunks_exact(self.width * 3) {
            // Each row as it is, no filter.
            packed.write_all(&[0])?;
            packed.write_all(row)?;
        }
        let mut header = Vec::new();
        header.extend((self.width as u32).to_be_bytes());
        header.extend((self.height as u32).to_be_bytes());
        // 8 bits each of red, green and blue.
        header.extend([8, 2, 0, 0, 0]);
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        for (kind, data) in [
            (b"IHDR", header),
            (b"IDAT", packed.finish()?),
            (b"IEND", Vec::new()),
        ] {
            out.extend((data.len() as u32).to_be_bytes());
            let mut sum = flate2::Crc::new();
            sum.update(kind);
            sum.update(&data);
            out.extend(kind);
            out.extend(data);
            out.extend(sum.sum().to_be_bytes());
        }
        Ok(out)
    }
}
