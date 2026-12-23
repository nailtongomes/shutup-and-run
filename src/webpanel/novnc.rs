//! noVNC's core, as its 1.7.0 release has it (MPL 2.0, and pako's MIT:
//! `src/monitor/novnc/LICENSE.txt`), served to the page that shows a
//! Windows server's desktop (`super::desktop`). No file of it is changed: a
//! newer noVNC is its `core/` and `vendor/` copied over these.

/// Every file, by its path under `novnc/`.
pub(super) const FILES: &[(&str, &str)] = &[
    (
        "core/base64.js",
        include_str!("../monitor/novnc/core/base64.js"),
    ),
    (
        "core/crypto/aes.js",
        include_str!("../monitor/novnc/core/crypto/aes.js"),
    ),
    (
        "core/crypto/bigint.js",
        include_str!("../monitor/novnc/core/crypto/bigint.js"),
    ),
    (
        "core/crypto/crypto.js",
        include_str!("../monitor/novnc/core/crypto/crypto.js"),
    ),
    (
        "core/crypto/des.js",
        include_str!("../monitor/novnc/core/crypto/des.js"),
    ),
    (
        "core/crypto/dh.js",
        include_str!("../monitor/novnc/core/crypto/dh.js"),
    ),
    (
        "core/crypto/md5.js",
        include_str!("../monitor/novnc/core/crypto/md5.js"),
    ),
    (
        "core/crypto/rsa.js",
        include_str!("../monitor/novnc/core/crypto/rsa.js"),
    ),
    (
        "core/decoders/copyrect.js",
        include_str!("../monitor/novnc/core/decoders/copyrect.js"),
    ),
    (
        "core/decoders/h264.js",
        include_str!("../monitor/novnc/core/decoders/h264.js"),
    ),
    (
        "core/decoders/hextile.js",
        include_str!("../monitor/novnc/core/decoders/hextile.js"),
    ),
    (
        "core/decoders/jpeg.js",
        include_str!("../monitor/novnc/core/decoders/jpeg.js"),
    ),
    (
        "core/decoders/raw.js",
        include_str!("../monitor/novnc/core/decoders/raw.js"),
    ),
    (
        "core/decoders/rre.js",
        include_str!("../monitor/novnc/core/decoders/rre.js"),
    ),
    (
        "core/decoders/tight.js",
        include_str!("../monitor/novnc/core/decoders/tight.js"),
    ),
    (
        "core/decoders/tightpng.js",
        include_str!("../monitor/novnc/core/decoders/tightpng.js"),
    ),
    (
        "core/decoders/zlib.js",
        include_str!("../monitor/novnc/core/decoders/zlib.js"),
    ),
    (
        "core/decoders/zrle.js",
        include_str!("../monitor/novnc/core/decoders/zrle.js"),
    ),
    (
        "core/deflator.js",
        include_str!("../monitor/novnc/core/deflator.js"),
    ),
    (
        "core/display.js",
        include_str!("../monitor/novnc/core/display.js"),
    ),
    (
        "core/encodings.js",
        include_str!("../monitor/novnc/core/encodings.js"),
    ),
    (
        "core/inflator.js",
        include_str!("../monitor/novnc/core/inflator.js"),
    ),
    (
        "core/input/domkeytable.js",
        include_str!("../monitor/novnc/core/input/domkeytable.js"),
    ),
    (
        "core/input/fixedkeys.js",
        include_str!("../monitor/novnc/core/input/fixedkeys.js"),
    ),
    (
        "core/input/gesturehandler.js",
        include_str!("../monitor/novnc/core/input/gesturehandler.js"),
    ),
    (
        "core/input/keyboard.js",
        include_str!("../monitor/novnc/core/input/keyboard.js"),
    ),
    (
        "core/input/keysym.js",
        include_str!("../monitor/novnc/core/input/keysym.js"),
    ),
    (
        "core/input/keysymdef.js",
        include_str!("../monitor/novnc/core/input/keysymdef.js"),
    ),
    (
        "core/input/util.js",
        include_str!("../monitor/novnc/core/input/util.js"),
    ),
    (
        "core/input/vkeys.js",
        include_str!("../monitor/novnc/core/input/vkeys.js"),
    ),
    (
        "core/input/xtscancodes.js",
        include_str!("../monitor/novnc/core/input/xtscancodes.js"),
    ),
    ("core/ra2.js", include_str!("../monitor/novnc/core/ra2.js")),
    ("core/rfb.js", include_str!("../monitor/novnc/core/rfb.js")),
    (
        "core/util/browser.js",
        include_str!("../monitor/novnc/core/util/browser.js"),
    ),
    (
        "core/util/cursor.js",
        include_str!("../monitor/novnc/core/util/cursor.js"),
    ),
    (
        "core/util/element.js",
        include_str!("../monitor/novnc/core/util/element.js"),
    ),
    (
        "core/util/events.js",
        include_str!("../monitor/novnc/core/util/events.js"),
    ),
    (
        "core/util/eventtarget.js",
        include_str!("../monitor/novnc/core/util/eventtarget.js"),
    ),
    (
        "core/util/int.js",
        include_str!("../monitor/novnc/core/util/int.js"),
    ),
    (
        "core/util/logging.js",
        include_str!("../monitor/novnc/core/util/logging.js"),
    ),
    (
        "core/util/strings.js",
        include_str!("../monitor/novnc/core/util/strings.js"),
    ),
    (
        "core/websock.js",
        include_str!("../monitor/novnc/core/websock.js"),
    ),
    (
        "vendor/pako/lib/utils/common.js",
        include_str!("../monitor/novnc/vendor/pako/lib/utils/common.js"),
    ),
    (
        "vendor/pako/lib/zlib/adler32.js",
        include_str!("../monitor/novnc/vendor/pako/lib/zlib/adler32.js"),
    ),
    (
        "vendor/pako/lib/zlib/constants.js",
        include_str!("../monitor/novnc/vendor/pako/lib/zlib/constants.js"),
    ),
    (
        "vendor/pako/lib/zlib/crc32.js",
        include_str!("../monitor/novnc/vendor/pako/lib/zlib/crc32.js"),
    ),
    (
        "vendor/pako/lib/zlib/deflate.js",
        include_str!("../monitor/novnc/vendor/pako/lib/zlib/deflate.js"),
    ),
    (
        "vendor/pako/lib/zlib/gzheader.js",
        include_str!("../monitor/novnc/vendor/pako/lib/zlib/gzheader.js"),
    ),
    (
        "vendor/pako/lib/zlib/inffast.js",
        include_str!("../monitor/novnc/vendor/pako/lib/zlib/inffast.js"),
    ),
    (
        "vendor/pako/lib/zlib/inflate.js",
        include_str!("../monitor/novnc/vendor/pako/lib/zlib/inflate.js"),
    ),
    (
        "vendor/pako/lib/zlib/inftrees.js",
        include_str!("../monitor/novnc/vendor/pako/lib/zlib/inftrees.js"),
    ),
    (
        "vendor/pako/lib/zlib/messages.js",
        include_str!("../monitor/novnc/vendor/pako/lib/zlib/messages.js"),
    ),
    (
        "vendor/pako/lib/zlib/trees.js",
        include_str!("../monitor/novnc/vendor/pako/lib/zlib/trees.js"),
    ),
    (
        "vendor/pako/lib/zlib/zstream.js",
        include_str!("../monitor/novnc/vendor/pako/lib/zlib/zstream.js"),
    ),
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// A file left out of `FILES` would be a page that never connects.
    #[test]
    fn every_file_of_novnc_is_served_and_every_import_is_there() {
        fn walk(dir: &Path, found: &mut usize) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, found);
                } else if path.extension().is_some_and(|e| e == "js") {
                    *found += 1;
                }
            }
        }
        let mut found = 0;
        walk(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("src/monitor/novnc"),
            &mut found,
        );
        assert_eq!(found, FILES.len());
        for (name, body) in FILES {
            for line in body.lines().filter(|l| l.starts_with("import")) {
                let Some(from) = line.split(['"', '\'']).nth(1) else {
                    continue;
                };
                let mut at: Vec<&str> = name.split('/').collect();
                at.pop();
                for part in from.split('/') {
                    match part {
                        "." => {}
                        ".." => {
                            at.pop();
                        }
                        part => at.push(part),
                    }
                }
                let at = at.join("/");
                assert!(FILES.iter().any(|(n, _)| *n == at), "{name}: {from}");
            }
        }
    }
}
