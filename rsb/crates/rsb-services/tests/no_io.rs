//! `IoGrant::no_io`, the deny-all render (`rsb render --no-io`, look
//! previews): every request is answered `Denied` at once, nothing runs or
//! connects, and only the widget's own folder can be opened.

mod common;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use common::server::{Reply, Server};
use common::*;
use rsb_core::io::{FileRequest, IoError, IoEventKind, IoGrant, IoRequest};
use rsb_services::fake::FakeWorld;
use rsb_services::files::open_permitted;

fn no_io(g: Arc<IoGrant>) -> Arc<IoGrant> {
    Arc::new(IoGrant { no_io: true, ..(*g).clone() })
}

#[test]
fn no_io_denies_every_request_softly() {
    let world = FakeWorld::new();
    let (hub, col) = fake_hub(&world);
    let server = Server::start(|_| Reply::ok("hello"));
    let dir = test_dir("no-io");
    let own = dir.join("own.txt");
    std::fs::write(&own, "mine").unwrap();
    // Everything is declared, so only `no_io` stands in the way.
    let helper = helper_exe().to_string_lossy().into_owned();
    let entry = server.entry();
    let g = no_io(grant("t/no-io", &dir, perms(&[&helper], &[], &[&entry, "open-meteo.com"])));
    let file = || FileRequest { path: own.clone(), max_bytes: 100 };
    let requests = [
        IoRequest::ExecRun(helper_spec(&["args", "ran"], Some(Duration::from_secs(5)), 1000)),
        IoRequest::ExecSpawn(helper_spec(&["lines", "3"], None, 1000)),
        IoRequest::Http(get(&server.url("/"))),
        IoRequest::ReadFile(file()),
        IoRequest::WatchFile(file()),
        IoRequest::OpenUrl("https://open-meteo.com/".into()),
    ];
    for (n, request) in requests.into_iter().enumerate() {
        let id = n as u64 + 1;
        let what = format!("{request:?}");
        io(&hub, id, 1, request, &g);
        let (lines, done) = finish(&col, id, WAIT).unwrap_or_else(|| panic!("{what}: no answer"));
        assert!(lines.is_empty(), "{what}: a program ran: {lines:?}");
        let denied = matches!(
            done,
            IoEventKind::ExecDone(Err(IoError::Denied))
                | IoEventKind::Http(Err(IoError::Denied))
                | IoEventKind::File(Err(IoError::Denied))
                | IoEventKind::Opened(Err(IoError::Denied))
        );
        assert!(denied, "{what}: {done:?}");
    }
    assert_eq!(server.count(), 0, "no server was hit");
    assert!(world.opened_urls().is_empty(), "{:?}", world.opened_urls());
    hub.shutdown(WAIT);
}

fn junction(link: &Path, target: &Path) {
    let out = std::process::Command::new("cmd")
        .args(["/d", "/c", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .expect("cmd runs");
    assert!(out.status.success(), "mklink failed: {}", String::from_utf8_lossy(&out.stdout));
}

#[test]
fn no_io_reads_only_the_own_folder() {
    let root = test_dir("no-io-files");
    let (widget, outside) = (root.join("widget"), root.join("outside"));
    std::fs::create_dir_all(&widget).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(widget.join("icon.svg"), "<svg/>").unwrap();
    std::fs::write(outside.join("notes.txt"), "elsewhere").unwrap();
    // A junction inside the own folder that leads to a declared place.
    junction(&widget.join("door"), &outside);
    let declared = format!("{}/**", outside.to_string_lossy().replace('\\', "/"));
    let normal = grant("t/no-io", &widget, perms(&[], &[&declared], &[]));
    let denied = no_io(normal.clone());

    assert!(open_permitted(&widget.join("icon.svg"), &denied).is_ok(), "its own file opens");
    for path in [outside.join("notes.txt"), widget.join("door").join("notes.txt")] {
        assert!(open_permitted(&path, &normal).is_ok(), "{} is declared", path.display());
        let e = open_permitted(&path, &denied).expect_err("a declared place is still refused");
        assert!(matches!(e, IoError::NotPermitted(_)), "{e:?}");
    }
}
