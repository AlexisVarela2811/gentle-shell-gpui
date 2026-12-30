//! What other programs get when they paste a text copied in the app, on X11
//! (and through XWayland, whose bridge asks for the MIME types): the patch in
//! `vendor/gpui_platform_linux`.
#![cfg(target_os = "linux")]

use std::time::{Duration, Instant};

// By name: the Kit's own `test` would shadow Rust's.
use gpui_kit::{ClipboardItem, GraphicalEnvironment, WindowingRequest};
use x11rb::COPY_DEPTH_FROM_PARENT;
use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, GetPropertyReply, Property,
    Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;

/// The program pasting: a connection and a window of its own.
struct Paster {
    conn: RustConnection,
    window: Window,
}

impl Paster {
    fn new() -> Self {
        let (conn, screen) = x11rb::connect(None).unwrap();
        let root = conn.setup().roots[screen].root;
        let window = conn.generate_id().unwrap();
        conn.create_window(
            COPY_DEPTH_FROM_PARENT,
            window,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            0,
            &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )
        .unwrap();
        Self { conn, window }
    }

    fn atom(&self, name: &str) -> Atom {
        let cookie = self.conn.intern_atom(false, name.as_bytes()).unwrap();
        cookie.reply().unwrap().atom
    }

    fn next_event(&self) -> Event {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(event) = self.conn.poll_for_event().unwrap() {
                return event;
            }
            assert!(Instant::now() < deadline, "the app stopped answering");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// The answer's property, taken (which asks for the next piece of a long
    /// one).
    fn take(&self, property: Atom) -> GetPropertyReply {
        self.conn
            .get_property(true, self.window, property, AtomEnum::ANY, 0, u32::MAX / 4)
            .unwrap()
            .reply()
            .unwrap()
    }

    /// The clipboard as `target`; `None` when the app refuses.
    fn ask(&self, target: &str) -> Option<GetPropertyReply> {
        self.ask_into("PASTED", target)
    }

    fn ask_into(&self, property: &str, target: &str) -> Option<GetPropertyReply> {
        let property = self.atom(property);
        self.conn
            .convert_selection(
                self.window,
                self.atom("CLIPBOARD"),
                self.atom(target),
                property,
                x11rb::CURRENT_TIME,
            )
            .unwrap();
        self.conn.flush().unwrap();
        loop {
            if let Event::SelectionNotify(event) = self.next_event() {
                return (event.property != x11rb::NONE).then(|| self.take(property));
            }
        }
    }

    /// The whole clipboard as `target`, with the type it came as.
    fn paste(&self, target: &str) -> Option<(Atom, Vec<u8>)> {
        let answer = self.ask(target)?;
        if answer.type_ != self.atom("INCR") {
            return Some((answer.type_, answer.value));
        }
        let mut whole = Vec::new();
        loop {
            let Event::PropertyNotify(event) = self.next_event() else {
                continue;
            };
            if event.state != Property::NEW_VALUE {
                continue;
            }
            let piece = self.take(event.atom);
            // The notice of the INCR answer itself, already taken.
            if piece.type_ == x11rb::NONE {
                continue;
            }
            if piece.value.is_empty() {
                return Some((piece.type_, whole));
            }
            whole.extend(piece.value);
        }
    }
}

#[test]
#[ignore = "replaces the X clipboard: run it on a display of its own, `xvfb-run cargo test -p gentle-shell-gpui --test x11_clipboard -- --ignored`"]
fn other_programs_paste_every_text_type_the_app_offers() {
    // Under a Wayland session `xvfb-run` leaves `WAYLAND_DISPLAY` set.
    let x11 = WindowingRequest::Windowed(GraphicalEnvironment {
        wayland_display: None,
        ..GraphicalEnvironment::detect()
    });
    gpui_kit::application().with_windowing(x11).run(|cx| {
        let paster = Paster::new();
        let pastes = |text: &str| {
            let offered: Vec<Atom> = paster.ask("TARGETS").unwrap().value32().unwrap().collect();
            for target in [
                "UTF8_STRING",
                "text/plain;charset=utf-8",
                "text/plain;charset=UTF-8",
            ] {
                assert!(offered.contains(&paster.atom(target)), "{target}");
                let (kind, bytes) = paster
                    .paste(target)
                    .unwrap_or_else(|| panic!("{target} is offered but refused"));
                assert_eq!(kind, paster.atom(target), "{target}");
                assert!(bytes == text.as_bytes(), "{target}: {} bytes", bytes.len());
            }
        };

        let copy = ClipboardItem::new_string_with_metadata("copié ✓".into(), "own".into());
        cx.write_to_clipboard(copy.clone());
        pastes("copié ✓");
        assert_eq!(cx.read_from_clipboard(), Some(copy));

        // Longer than one X request carries (16 MB).
        let long = "línea ✓\n".repeat(2_000_000);
        cx.write_to_clipboard(ClipboardItem::new_string(long.clone()));
        pastes(&long);

        // A program that drops a long paste and asks for something else in the
        // same place gets only that. The app has seen it taken by the time it
        // answers the next request.
        assert_eq!(
            paster.ask("UTF8_STRING").unwrap().type_,
            paster.atom("INCR")
        );
        paster.ask("TARGETS").unwrap();
        paster.ask_into("NEXT", "TARGETS").unwrap();
        let rest = paster.take(paster.atom("PASTED")).value.len();
        assert_eq!(rest, 0, "bytes of the dropped paste");

        // A program that goes away halfway leaves the next one its paste.
        let gone = Paster::new();
        assert_eq!(gone.ask("UTF8_STRING").unwrap().type_, paster.atom("INCR"));
        drop(gone);
        cx.write_to_clipboard(ClipboardItem::new_string("after".into()));
        pastes("after");

        // Once the loop runs: it forgets a quit from before.
        cx.spawn(async |cx| cx.update(|cx| cx.quit())).detach();
    });
}
