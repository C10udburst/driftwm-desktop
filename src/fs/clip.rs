//! The clipboard, as content providers (§D6).
//!
//! Offering: `text/uri-list` *and* the KDE/GNOME cut flag in `x-special/gnome-copied-files`,
//! unioned so a file manager sees both. Reading: probe the formats the clipboard offers,
//! then read whichever one we can use — files first, then an image, then text.
//!
//! The provider construction and the format probes are pure enough to unit-test; the
//! asynchronous reads need a display and run inside the harness.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk4::gdk::prelude::*;

use crate::error::{Error, Result};

/// The KDE/GNOME cut-and-paste flag, whose body is `"cut:"` or `"copy:"` followed by the
/// URI list. `trash`-aware file managers read this to decide between move and copy.
pub const COPIED_FILES_MIME: &str = "x-special/gnome-copied-files";
pub const URI_LIST_MIME: &str = "text/uri-list";

/// What we can do with the clipboard right now, from its advertised formats alone — no
/// bytes read, which is what makes `enabled = "clip"` cheap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ClipState {
    pub files: bool,
    pub text: bool,
    pub image: bool,
    pub uri: bool,
}

impl ClipState {
    /// Anything the desktop can accept at all (§6.1's "anything else is a no-op").
    pub fn pasteable(&self) -> bool {
        self.files || self.text || self.image || self.uri
    }

    /// Read the advertised formats of a clipboard. Safe to call on the UI thread at any
    /// time: it consults the provider we already hold, no round trip.
    pub fn of(clipboard: &gtk4::gdk::Clipboard) -> ClipState {
        let formats = clipboard.formats();
        let contains = |mime: &str| formats.contain_mime_type(mime);
        let image = [
            "image/png",
            "image/jpeg",
            "image/bmp",
            "image/tiff",
            "image/webp",
        ]
        .iter()
        .any(|m| contains(m));
        ClipState {
            files: contains(COPIED_FILES_MIME) || contains(URI_LIST_MIME),
            text: contains("text/plain") || contains("UTF8_STRING") || contains("STRING"),
            image,
            uri: contains("text/html") || contains("x-special/gnome-icon-list"),
        }
    }
}

/// The clipboard's usable content, after the bytes have been read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipContent {
    Nothing,
    /// A file list, with the cut flag from `x-special/gnome-copied-files` when present.
    Files {
        paths: Vec<PathBuf>,
        cut: bool,
    },
    /// A screenshot or browser image: no source file to copy from, so §6.1 asks for a name.
    Image {
        bytes: Vec<u8>,
        mime: String,
    },
    Text(String),
    /// A single `http(s)` URI, which becomes a `.desktop` link file.
    Url(String),
}

/// What this process last put on the clipboard, and whether it was a cut.
///
/// The desktop's own Copy→Paste is the single most common clipboard trip there is, and it is
/// the one trip that does not need the compositor: we know exactly what we offered. Wayland
/// hands a selection's bytes to the focused client only, so a desktop whose icons are
/// unfocusable furniture can ask for its own copy and wait forever for a delivery that is
/// never coming — which is a genuinely absurd way to discover that `Ctrl+C` worked and
/// `Ctrl+V` did not. So the offer is remembered, and handed back while GTK still says this
/// client owns the selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Owned {
    pub paths: Vec<PathBuf>,
    pub cut: bool,
}

thread_local! {
    static OFFERED: RefCell<Option<Owned>> = const { RefCell::new(None) };
}

/// The last thing this process offered, but only while nobody else has taken the clipboard
/// since. `gdk_clipboard_is_local` is the authority: it goes false the moment another client
/// owns the selection, so a copy made here, a copy made in a file manager, and a paste back
/// here cannot paste a stale list.
pub fn still_ours(clipboard: &gtk4::gdk::Clipboard) -> Option<Owned> {
    if !clipboard.is_local() {
        return None;
    }
    OFFERED.with(|o| o.borrow().clone())
}

/// Forget the remembered offer. A cut is spendable once: the move landed, the names are gone
/// from where they were, and a second Paste would only report files that no longer exist.
pub fn forget() {
    OFFERED.with(|o| *o.borrow_mut() = None);
}

/// Build the provider for a copy or cut of `paths`: the URI list plus the cut flag,
/// unioned so both spellings are offered at once.
pub fn offer(clipboard: &gtk4::gdk::Clipboard, paths: &[PathBuf], cut: bool) -> Result<()> {
    if paths.is_empty() {
        return Err(Error::other("nothing to copy"));
    }
    let uris: Vec<String> = paths.iter().map(|p| file_uri(p)).collect();
    let uri_provider = gtk4::gdk::ContentProvider::for_value(&uris.to_value());
    let flag = if cut {
        b"cut:".as_slice()
    } else {
        b"copy:".as_slice()
    };
    let mut body = Vec::with_capacity(flag.len() + uris.iter().map(|u| u.len() + 1).sum::<usize>());
    body.extend_from_slice(flag);
    for u in &uris {
        body.extend_from_slice(u.as_bytes());
        body.push(b'\n');
    }
    let flag_provider =
        gtk4::gdk::ContentProvider::for_bytes(COPIED_FILES_MIME, &gtk4::glib::Bytes::from(&body));
    let union = gtk4::gdk::ContentProvider::new_union(&[uri_provider, flag_provider]);
    clipboard
        .set_content(Some(&union))
        .map_err(|e| Error::other(format!("clipboard offer refused: {e}")))?;
    // Only remembered once the compositor accepted it: an offer that was refused must not be
    // what a later Paste hands back.
    OFFERED.with(|o| {
        *o.borrow_mut() = Some(Owned {
            paths: paths.to_vec(),
            cut,
        })
    });
    Ok(())
}

/// `file://` URI for a path (percent-encoded by GLib, as `text/uri-list` requires).
pub fn file_uri(path: &Path) -> String {
    gtk4::gio::File::for_path(path).uri().to_string()
}

/// Parse a `text/uri-list` body: one URI per line, `#` comments and CR ignored, only
/// `file:` URIs become paths.
pub fn parse_uri_list(text: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim().trim_end_matches('\r');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(path) = uri_to_path(line) {
            out.push(path);
        }
    }
    out
}

/// `file:///a%20b` → `/a b`; anything else is not a local path. `file://host/path` is
/// refused: a remote host is not this desktop, and pasting one would write a file we
/// cannot read.
pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    if !rest.starts_with('/') {
        return None;
    }
    let decoded = gtk4::glib::uri_unescape_string(rest, None::<&str>)?;
    if decoded.is_empty() {
        return None;
    }
    Some(PathBuf::from(decoded.to_string()))
}

/// The path a `x-special/gnome-copied-files` body refers to, and whether it says cut.
pub fn parse_copied_files(text: &str) -> (bool, Vec<PathBuf>) {
    let (cut, body) = match text.split_once(':') {
        Some(("cut", rest)) => (true, rest),
        Some(("copy", rest)) => (false, rest),
        // Some tools write a bare URI list under this mime type.
        _ => (false, text),
    };
    (cut, parse_uri_list(body))
}

/// The first `http(s)` URI a clipboard body mentions, if any.
pub fn first_http_uri(text: &str) -> Option<String> {
    for token in text.split_whitespace() {
        let trimmed = token.trim_matches(|c| c == '<' || c == '>' || c == ',' || c == '"');
        if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
            return Some(trimmed.to_string());
        }
    }
    None
}

/// Turn whatever was read off the clipboard into a [`ClipContent`]. Pure, and the whole
/// decision table of §6.1 in one place: files beat an image, an image beats text.
pub fn classify(
    copied_files: Option<String>,
    uri_list: Option<String>,
    image: Option<(Vec<u8>, String)>,
    text: Option<String>,
) -> ClipContent {
    if let Some(body) = copied_files {
        let (cut, paths) = parse_copied_files(&body);
        if !paths.is_empty() {
            return ClipContent::Files { paths, cut };
        }
    }
    if let Some(list) = uri_list {
        let paths = parse_uri_list(&list);
        if !paths.is_empty() {
            return ClipContent::Files { paths, cut: false };
        }
    }
    if let Some((bytes, mime)) = image {
        if !bytes.is_empty() {
            return ClipContent::Image { bytes, mime };
        }
    }
    if let Some(body) = text {
        if !body.trim().is_empty() {
            // A clipboard holding exactly one http(s) URI is a link, not a note (§6.1).
            if let Some(url) = first_http_uri(body.trim()) {
                if url == body.trim() {
                    return ClipContent::Url(url);
                }
            }
            return ClipContent::Text(body);
        }
    }
    ClipContent::Nothing
}

/// Read the clipboard into a [`ClipContent`] and hand it to `on_done` on the UI thread.
///
/// Every read is asynchronous by nature (another process owns the bytes); the format
/// probe already told us which of them are worth asking for, so a clipboard with nothing
/// usable costs no round trip. Reads run in parallel and the first shapes to arrive win
/// the `classify` precedence, so a slow source cannot make the paste wait for it.
///
/// It refuses to read what this client owns, and answers `Nothing` instead. That is not
/// shirking: a Wayland selection's bytes are written by its owner, and the owner is asked on
/// the thread that called `read_async` — this one. Reading our own offer therefore waits for a
/// delivery only the waiting thread could make. Measured here, that is a process parked on a
/// futex with its D-Bus thread still answering politely while the loop that draws the desktop,
/// dismisses a menu and saves the layout never wakes again. Callers that want their own copy
/// ask [`still_ours`], which knows the paths without leaving the thread.
pub fn read<F>(clipboard: &gtk4::gdk::Clipboard, on_done: F)
where
    F: FnOnce(ClipContent) + 'static,
{
    if clipboard.is_local() {
        tracing::debug!("the clipboard is this client's; its bytes are not readable from here");
        on_done(ClipContent::Nothing);
        return;
    }
    let state = ClipState::of(clipboard);
    if !state.pasteable() {
        on_done(ClipContent::Nothing);
        return;
    }

    let shared = Rc::new(RefCell::new(Partial::default()));
    let joiner = Joiner {
        shared: Rc::clone(&shared),
        done: Rc::new(RefCell::new(Some(Box::new(on_done)))),
    };

    if state.files {
        joiner.ask(clipboard, COPIED_FILES_MIME, Slot::Copied);
        joiner.ask(clipboard, URI_LIST_MIME, Slot::Uris);
    }
    if state.image {
        joiner.ask_image(
            clipboard,
            &[
                "image/png",
                "image/jpeg",
                "image/bmp",
                "image/tiff",
                "image/webp",
            ],
        );
    }
    if state.text && !state.files {
        joiner.ask(clipboard, "text/plain", Slot::Text);
    }
    joiner.settle_if_nobody();

    // A deadline on the fan-in, not a poll. Wayland delivers a clipboard's *bytes* only to
    // the client holding data-device focus, and a read asked for by a client that does not
    // hold it can simply never be answered — no error, no close, nothing. The person then
    // clicks Paste and the desktop is waiting on a delivery that will not come. So the read
    // is given a moment, and after that it answers with whatever arrived, which is `Nothing`
    // when nothing did: the caller logs it, and the paste fails in a way anyone can read.
    const WAIT: std::time::Duration = std::time::Duration::from_millis(600);
    let armed = joiner.clone_ref();
    tracing::debug!(
        files = state.files,
        text = state.text,
        image = state.image,
        uri = state.uri,
        pending = joiner.shared.borrow().pending,
        "asked the clipboard for bytes; giving the delivery a moment"
    );
    // The local variant: the joiner is `Rc`, because the clipboard is UI-thread-only.
    gtk4::glib::timeout_add_local_once(WAIT, move || armed.give_up());
}

/// Which of the four shapes a read fills.
#[derive(Clone, Copy)]
enum Slot {
    Copied,
    Uris,
    Text,
}

#[derive(Default)]
struct Partial {
    copied: Option<String>,
    uris: Option<String>,
    image: Option<(Vec<u8>, String)>,
    text: Option<String>,
    /// Reads in flight. The answer is delivered when this reaches zero.
    pending: i32,
}

/// Fan-in for the parallel clipboard reads: each completion decrements, the last one
/// answers, and nobody ever answers twice.
/// Whoever asked for the clipboard contents, to be called exactly once.
type OnDone = Box<dyn FnOnce(ClipContent)>;

struct Joiner {
    shared: Rc<RefCell<Partial>>,
    done: Rc<RefCell<Option<OnDone>>>,
}

impl Joiner {
    fn ask(&self, clipboard: &gtk4::gdk::Clipboard, mime: &str, slot: Slot) {
        let shared = Rc::clone(&self.shared);
        let me = self.clone_ref();
        self.shared.borrow_mut().pending += 1;
        let mime = mime.to_string();
        let asked = mime.clone();
        tracing::debug!(mime = %asked, "asking the clipboard for bytes");
        let want = [mime.as_str()];
        clipboard.read_async(
            &want,
            gtk4::glib::Priority::DEFAULT,
            gtk4::gio::Cancellable::NONE,
            move |result| {
                tracing::debug!(mime = %asked, ok = result.is_ok(), "clipboard answered");
                let text = result
                    .ok()
                    .and_then(|(stream, _mime)| read_to_string(stream).ok());
                {
                    let mut p = shared.borrow_mut();
                    match slot {
                        Slot::Copied => p.copied = text,
                        Slot::Uris => p.uris = text,
                        Slot::Text => p.text = text,
                    }
                    p.pending -= 1;
                }
                me.finish();
            },
        );
    }

    fn ask_image(&self, clipboard: &gtk4::gdk::Clipboard, mimes: &[&str]) {
        let shared = Rc::clone(&self.shared);
        let me = self.clone_ref();
        self.shared.borrow_mut().pending += 1;
        let mimes: Vec<String> = mimes.iter().map(|m| m.to_string()).collect();
        let mimes_ref: Vec<&str> = mimes.iter().map(|m| m.as_str()).collect();
        clipboard.read_async(
            &mimes_ref,
            gtk4::glib::Priority::DEFAULT,
            gtk4::gio::Cancellable::NONE,
            move |result| {
                if let Ok((stream, mime)) = result {
                    if let Ok(bytes) = read_to_end(stream) {
                        if !bytes.is_empty() {
                            shared.borrow_mut().image = Some((bytes, mime.to_string()));
                        }
                    }
                }
                shared.borrow_mut().pending -= 1;
                me.finish();
            },
        );
    }

    /// Hand the answer over if nothing is in flight. Idempotent: the `done` slot is taken
    /// exactly once, so a late completion is silently ignored.
    fn finish(&self) {
        if self.shared.borrow().pending > 0 {
            return;
        }
        self.deliver();
    }

    /// A clipboard that advertised something but offered nothing readable still has to
    /// answer, or the paste would hang with a dialog never shown.
    fn settle_if_nobody(&self) {
        if self.shared.borrow().pending == 0 {
            self.deliver();
        }
    }

    fn deliver(&self) {
        let Some(cb) = self.done.borrow_mut().take() else {
            return;
        };
        let p = self.shared.borrow();
        // What came back, byte counts and all. "Paste did nothing" is the report; this is the
        // line that says whether the offer was empty, was named but unreadable, or arrived and
        // parsed to nothing — three different answers that the desktop used to give silently.
        tracing::debug!(
            copied = p.copied.as_deref().unwrap_or(""),
            uris = p.uris.as_deref().unwrap_or(""),
            image = p.image.as_ref().map(|(b, m)| format!("{m}/{}b", b.len())),
            text = p.text.as_deref().unwrap_or(""),
            "clipboard read finished"
        );
        cb(classify(
            p.copied.clone(),
            p.uris.clone(),
            p.image.clone(),
            p.text.clone(),
        ));
    }

    /// Answer with what has arrived so far, because nothing more is coming. Idempotent by
    /// the same `done` slot as `finish`, so a delivery that lands one millisecond late is
    /// ignored rather than double-fired.
    fn give_up(&self) {
        if self.shared.borrow().pending == 0 {
            return;
        }
        tracing::debug!("clipboard read timed out; answering with what arrived");
        self.shared.borrow_mut().pending = 0;
        self.deliver();
    }

    fn clone_ref(&self) -> Self {
        Self {
            shared: Rc::clone(&self.shared),
            done: Rc::clone(&self.done),
        }
    }
}

fn read_to_string(stream: gtk4::gio::InputStream) -> Result<String> {
    String::from_utf8(read_to_end(stream)?)
        .map_err(|e| Error::other(format!("clipboard text is not UTF-8: {e}")))
}

fn read_to_end(stream: gtk4::gio::InputStream) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = stream
            .read(&mut buf, gtk4::gio::Cancellable::NONE)
            .map_err(|e| Error::other(format!("clipboard read: {e}")))?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
        if out.len() > 64 << 20 {
            return Err(Error::other("clipboard offer is over 64 MiB"));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_uri_list_becomes_paths_and_ignores_junk() {
        let text =
            "# comment\nfile:///home/me/a%20b.txt\nfile:///home/me/c.txt\r\nhttp://example.org/x\n";
        let paths = parse_uri_list(text);
        assert_eq!(
            paths,
            vec![
                PathBuf::from("/home/me/a b.txt"),
                PathBuf::from("/home/me/c.txt")
            ]
        );
    }

    #[test]
    fn the_cut_flag_is_read_out_of_the_gnome_body() {
        let (cut, paths) = parse_copied_files("cut:file:///a\nfile:///b\n");
        assert!(cut);
        assert_eq!(paths.len(), 2);
        let (cut, _) = parse_copied_files("copy:file:///a\n");
        assert!(!cut);
        let (cut, paths) = parse_copied_files("file:///a\n");
        assert!(
            !cut,
            "a bare URI list under this mime type still counts as a copy"
        );
        assert_eq!(paths.len(), 1);
    }

    #[test]
    fn the_decision_table_prefers_files_then_image_then_text() {
        let files = Some("cut:file:///a\n".to_string());
        let image = Some((vec![1, 2, 3], "image/png".to_string()));
        let text = Some("hello".to_string());
        assert_eq!(
            classify(files.clone(), None, image.clone(), text.clone()),
            ClipContent::Files {
                paths: vec![PathBuf::from("/a")],
                cut: true
            }
        );
        assert_eq!(
            classify(None, None, image.clone(), text.clone()),
            ClipContent::Image {
                bytes: vec![1, 2, 3],
                mime: "image/png".into()
            }
        );
        assert_eq!(
            classify(None, None, None, text),
            ClipContent::Text("hello".into())
        );
        assert_eq!(classify(None, None, None, None), ClipContent::Nothing);
        assert_eq!(
            classify(None, None, Some((vec![], String::new())), None),
            ClipContent::Nothing
        );
    }

    #[test]
    fn a_lone_url_is_a_link_and_a_sentence_is_text() {
        assert_eq!(
            classify(None, None, None, Some("https://example.org".into())),
            ClipContent::Url("https://example.org".into())
        );
        assert_eq!(
            classify(
                None,
                None,
                None,
                Some("see https://example.org for details".into())
            ),
            ClipContent::Text("see https://example.org for details".into())
        );
    }

    #[test]
    fn an_empty_clipboard_is_not_pasteable() {
        assert!(!ClipState::default().pasteable());
        assert!(ClipState {
            text: true,
            ..Default::default()
        }
        .pasteable());
    }

    #[test]
    fn file_uris_round_trip_through_the_parser() {
        let path = Path::new("/tmp/with space & ünicode.txt");
        let uri = file_uri(path);
        assert_eq!(uri_to_path(&uri).as_deref(), Some(path));
    }
}
