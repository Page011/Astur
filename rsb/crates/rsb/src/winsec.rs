//! The Windows checks for shared looks: an AMSI scan of a look's text, the
//! Mark of the Web on a downloaded file, and whether this process runs at Low
//! integrity (the `--check` sandbox child).
//!
//! AMSI only ever answers "detected" or "not detected". With Defender off, or
//! an antivirus that registers no AMSI provider, every scan is "not
//! detected", so nothing here can call a look clean.

use std::io::Read;
use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::System::Antimalware::{
    AMSI_RESULT, AmsiCloseSession, AmsiInitialize, AmsiOpenSession, AmsiScanBuffer, HAMSICONTEXT,
};
use windows::core::{HSTRING, w};

use crate::cfgwrite::win::{SECURITY_MANDATORY_MEDIUM_RID, integrity_rid};

/// How much of a `Zone.Identifier` stream is read. A real one is a few
/// hundred bytes.
const ZONE_FILE_MAX: u64 = 4096;

/// Whether AMSI says `text` is malware, or an administrator's policy blocks
/// it. `name` is what the antivirus shows for it (the file's path inside the
/// look). None: AMSI gave no answer, which is logged once.
pub fn detected(name: &str, text: &str) -> Option<bool> {
    // UTF-16LE with an explicit byte length: AmsiScanString would stop at
    // the first NUL and leave the rest unscanned.
    let wide: Vec<u16> = text.encode_utf16().collect();
    let len = u32::try_from(wide.len() * 2).ok()?;
    if len == 0 {
        return Some(false);
    }
    let context = amsi()?;
    // SAFETY: `context` came from AmsiInitialize and is never released.
    let session = unsafe { AmsiOpenSession(context) }.map_err(amsi_failed).ok()?;
    let name = HSTRING::from(name);
    // SAFETY: the buffer holds `len` bytes and outlives the call; `name` is
    // NUL-terminated; the session belongs to `context`.
    let result = unsafe { AmsiScanBuffer(context, wide.as_ptr().cast(), len, &name, Some(session)) };
    // SAFETY: the session was opened above and is closed once.
    unsafe { AmsiCloseSession(context, session) };
    result.map(is_detection).map_err(amsi_failed).ok()
}

/// `AMSI_RESULT_DETECTED` (32768) and above is malware; 16384 to 20479 is
/// "blocked by an administrator".
fn is_detection(r: AMSI_RESULT) -> bool {
    r.0 >= 32768 || (16384..=20479).contains(&r.0)
}

/// The one AMSI context, made on the first scan. None: AMSI is not there, or
/// not ready yet (early after sign-in), so the next scan asks again.
fn amsi() -> Option<HAMSICONTEXT> {
    // Kept as an address: a raw pointer is not Send. The context lives as
    // long as the process.
    static CONTEXT: OnceLock<usize> = OnceLock::new();
    if let Some(&raw) = CONTEXT.get() {
        return Some(HAMSICONTEXT(raw as *mut _));
    }
    // SAFETY: the name is a static NUL-terminated string.
    let context = unsafe { AmsiInitialize(w!("RSB")) }.map_err(amsi_failed).ok()?;
    let _ = CONTEXT.set(context.0 as usize);
    Some(context)
}

fn amsi_failed(e: windows::core::Error) {
    static LOGGED: AtomicBool = AtomicBool::new(false);
    if !LOGGED.swap(true, Ordering::Relaxed) {
        log::warn!("AMSI scan unavailable, looks are not scanned: {e}");
    }
}

/// True when `path` carries the Mark of the Web from the Internet or an
/// untrusted zone (`ZoneId` 3 or 4). No stream and a stream that cannot be
/// read are both false: "not marked" proves nothing, so nothing relies on it.
pub fn downloaded(path: &Path) -> bool {
    let mut stream = path.as_os_str().to_owned();
    stream.push(":Zone.Identifier");
    let mut bytes = Vec::new();
    let read = std::fs::File::open(&stream).and_then(|f| f.take(ZONE_FILE_MAX).read_to_end(&mut bytes));
    read.is_ok() && zone_of(&bytes).is_some_and(|z| z >= 3)
}

/// The `ZoneId` of a `Zone.Identifier` stream.
fn zone_of(bytes: &[u8]) -> Option<u32> {
    String::from_utf8_lossy(bytes).lines().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        key.trim().eq_ignore_ascii_case("ZoneId").then(|| value.trim().parse().ok())?
    })
}

/// True when this process runs below medium integrity. A token that cannot
/// be read is not Low: the sandbox child then refuses to run.
pub fn is_low_integrity() -> bool {
    integrity_rid().is_some_and(|rid| rid < SECURITY_MANDATORY_MEDIUM_RID)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    /// A file in `dir` whose `Zone.Identifier` stream holds `zone`.
    fn marked(dir: &TempDir, name: &str, zone: Option<&[u8]>) -> std::path::PathBuf {
        let file = dir.path().join(name);
        std::fs::write(&file, b"rsblook = 1\n").unwrap();
        if let Some(zone) = zone {
            let mut stream = file.as_os_str().to_owned();
            stream.push(":Zone.Identifier");
            std::fs::write(&stream, zone).unwrap();
        }
        file
    }

    fn zone_file(id: &str) -> Vec<u8> {
        format!(
            "[ZoneTransfer]\r\nZoneId={id}\r\nReferrerUrl=https://example.com/\r\nHostUrl=https://example.com/a\r\n"
        )
        .into_bytes()
    }

    #[test]
    fn zone_3_and_4_are_downloaded() {
        let dir = TempDir::new("winsec-zone-in");
        for id in ["3", "4"] {
            assert!(downloaded(&marked(&dir, &format!("z{id}.rsblook"), Some(&zone_file(id)))), "zone {id}");
        }
        // The key's case and spaces around the value do not matter.
        assert!(downloaded(&marked(&dir, "spaced.rsblook", Some(b"[ZoneTransfer]\nzoneid = 3\n"))));
    }

    #[test]
    fn zone_0_to_2_and_no_stream_are_not() {
        let dir = TempDir::new("winsec-zone-out");
        for id in ["0", "1", "2", "-1", "x", ""] {
            assert!(!downloaded(&marked(&dir, &format!("z{id}.rsblook"), Some(&zone_file(id)))), "zone {id:?}");
        }
        assert!(!downloaded(&marked(&dir, "plain.rsblook", None)));
        assert!(!downloaded(&marked(&dir, "nokey.rsblook", Some(b"[ZoneTransfer]\nHostUrl=x\n"))));
        assert!(!downloaded(&dir.path().join("missing.rsblook")));
    }

    #[test]
    fn amsi_plain_text_is_not_detected() {
        let plain = "return rsb.widget{ render = function() return 1 end }\n";
        assert_ne!(detected("widgets/page011/plain.luau", plain), Some(true));
        assert_eq!(detected("empty.luau", ""), Some(false));
    }

    #[test]
    fn amsi_results_in_the_detected_and_admin_ranges_count() {
        for r in [32768, 40000, 16384, 20479] {
            assert!(is_detection(AMSI_RESULT(r)), "{r}");
        }
        for r in [0, 1, 16383, 20480, 32767] {
            assert!(!is_detection(AMSI_RESULT(r)), "{r}");
        }
    }

    /// Leaves a Defender toast and a history entry, so it is run by hand.
    #[test]
    #[ignore = "leaves a Windows Security notification"]
    fn amsi_detects_the_test_sample() {
        // Built at run time so this source file is not itself a sample.
        let sample = format!("{}{}", "AMSI Test Sample: ", "7e72c3ce-861b-4339-8740-0ac1484c1386");
        assert_eq!(detected("widgets/test/sample.luau", &format!("-- {sample}\nreturn 1\n")), Some(true));
    }

    #[test]
    fn the_test_process_is_not_low_integrity() {
        assert!(integrity_rid().is_some());
        assert!(!is_low_integrity());
    }
}
