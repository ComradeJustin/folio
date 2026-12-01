//! Embedded HTML output uses native child webviews clipped to the editor pane.
//! Menus and other overlays temporarily hide the child windows.
//! Each custom protocol handler serves one output file. Pages can run scripts and access the network.

use std::{
    borrow::Cow,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use folio_app::Opener;

/// A rectangle in the window, in its pixels: left, top, right, bottom.
pub type Rect = [f32; 4];

const SCHEME: &str = "folio";

/// Maximum embedded page height as a fraction of pane height.
const TALLEST: f32 = 0.6;

/// Minimum visible height in pixels.
const LEAST: f32 = 4.0;

/// Maximum live webviews, including cached offscreen views.
pub const MOST: usize = 6;

/// How far a page says the wheel has turned for one notch of it, and the
/// most it is believed about one turn.
const NOTCH: f32 = 100.0;
const MOST_WHEEL: f32 = 1200.0;

/// How long after one link is sent to the browser before another is: a
/// page cannot open them in a stream.
const BETWEEN_LINKS: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub note: String,
    pub page: String,
    pub run: u64,
    /// Which pane it is in (the left one or the only one, or the right
    /// one), and whether that pane has the keys.
    pub pane: usize,
    pub keys: bool,
    /// The room made for it under its block, in view or not.
    pub room: Rect,
    /// The part of the window its pane's text may be drawn in.
    pub clip: Rect,
    pub scrolls: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Frame {
    pub places: Vec<Place>,
    /// The notes the panes show, and every page there is in them, laid out
    /// or not: each with its note.
    pub notes: Vec<String>,
    pub pages: Vec<(String, String)>,
    /// Whether a menu, a list, the settings or a line to type in is up.
    pub covered: bool,
    /// What floats over the note besides: suggestions, and what is being
    /// composed.
    pub floats: Vec<Rect>,
    /// How many pixels of the window one of a page's is.
    pub scale: f32,
}

/// The part of a page's room that is in view, which is where its view
/// goes: in whole pixels of the window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Seen {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    /// How much of the top of the room is out of view above this.
    pub cut: f32,
    pub whole: bool,
}

/// How tall the room for a page is, in pixels of the window: as tall as
/// the page says it is (in its own pixels, `scale` of the window's each),
/// but no taller than most of its pane, and never nothing. A page that has
/// not said yet has a few lines, to be going on with.
pub fn room_height(said: Option<f32>, scale: f32, pane: f32, line: f32) -> f32 {
    let tallest = (pane * TALLEST).round().max(line);
    let wanted = said.map_or(4.0 * line, |said| (said * scale).ceil());
    wanted.clamp(line, tallest)
}

pub fn scrolls(said: Option<f32>, scale: f32, room: f32) -> bool {
    said.is_some_and(|said| (said * scale).ceil() > room + 0.5)
}

/// Where the view of a page goes: the part of its room that is in its
/// pane. Nothing, if too little of it is; or if it would have to be
/// narrower than its room, since a page that is made narrower is laid out
/// again to fit, and is then another page.
pub fn seen(place: &Place) -> Option<Seen> {
    let (room, clip) = (place.room.map(f32::round), place.clip);
    let left = room[0].max(clip[0].ceil());
    let top = room[1].max(clip[1].ceil());
    let right = room[2].min(clip[2].floor());
    let bottom = room[3].min(clip[3].floor());
    if left > room[0] || right < room[2] || right - left < 1.0 || bottom - top < LEAST {
        return None;
    }
    Some(Seen {
        x: left as i32,
        y: top as i32,
        width: (right - left) as u32,
        height: (bottom - top) as u32,
        cut: top - room[1],
        whole: top == room[1] && bottom == room[3],
    })
}

fn under(at: &Seen, float: &Rect) -> bool {
    let (left, top) = (at.x as f32, at.y as f32);
    let (right, bottom) = (left + at.width as f32, top + at.height as f32);
    left < float[2] && float[0] < right && top < float[3] && float[1] < bottom
}

#[derive(Debug, Clone, PartialEq)]
pub struct Held {
    pub id: u64,
    pub note: String,
    pub page: String,
    pub run: u64,
    pub pane: usize,
    pub used: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Drop(u64),
    Hide(u64),
    /// Show a view at the place of this number among the frame's; `again`
    /// if its page has been made again since, and is to be loaded afresh.
    Show {
        id: u64,
        place: usize,
        at: Seen,
        again: bool,
    },
    /// Make a view for the place of this number.
    Make {
        place: usize,
        at: Seen,
    },
}

/// What to do to the views there are so that each page in view has one.
///
/// A page in view has the view that was showing it in the same pane, or
/// else one that was showing it anywhere (a view follows its note from one
/// pane to the other), or else a new one. A view whose page is in view
/// nowhere is kept, out of sight, for when it is: unless its note is no
/// longer open in any tab (`open`), or is being shown and no longer has
/// the page (its output was cleared), or there are more than `most` views.
/// Then the ones longest out of sight go first; and a page for which there
/// is no view to be had has none, and its room stays empty.
pub fn plan(have: &[Held], frame: &Frame, open: &[String], most: usize) -> Vec<Step> {
    // The places a view is wanted at: in view, with nothing over them.
    let mut wanted: Vec<(usize, Seen)> = Vec::new();
    for (index, place) in frame.places.iter().enumerate() {
        let at = seen(place).filter(|_| !frame.covered);
        let clear = |at: &Seen| !frame.floats.iter().any(|float| under(at, float));
        wanted.extend(at.filter(clear).map(|at| (index, at)));
    }
    let mut shown: Vec<Step> = Vec::new();
    let mut taken: Vec<u64> = Vec::new();
    let mut unmet: Vec<(usize, Seen)> = Vec::new();
    for same_pane in [true, false] {
        for (index, at) in std::mem::take(&mut wanted) {
            let place = &frame.places[index];
            let fits = |held: &&Held| {
                !taken.contains(&held.id)
                    && held.note == place.note
                    && held.page == place.page
                    && (!same_pane || held.pane == place.pane)
            };
            match have.iter().find(fits) {
                Some(held) => {
                    taken.push(held.id);
                    shown.push(Step::Show {
                        id: held.id,
                        place: index,
                        at,
                        again: held.run != place.run,
                    });
                }
                None if same_pane => wanted.push((index, at)),
                None => unmet.push((index, at)),
            }
        }
    }
    // The views that have nowhere to be: gone with their pages, or kept.
    let mut steps: Vec<Step> = Vec::new();
    let mut idle: Vec<&Held> = Vec::new();
    for held in have.iter().filter(|held| !taken.contains(&held.id)) {
        let closed = !open.contains(&held.note);
        let has = |(note, page): &(String, String)| *note == held.note && *page == held.page;
        let cleared = frame.notes.contains(&held.note) && !frame.pages.iter().any(has);
        match closed || cleared {
            true => steps.push(Step::Drop(held.id)),
            false => idle.push(held),
        }
    }
    // As many are made as there is room for; and those kept out of sight
    // make way for them, the longest out of sight first.
    let made = unmet.len().min(most.saturating_sub(taken.len()));
    let over = (taken.len() + made + idle.len()).saturating_sub(most);
    idle.sort_by_key(|held| held.used);
    for (number, held) in idle.iter().enumerate() {
        steps.push(match number < over {
            true => Step::Drop(held.id),
            false => Step::Hide(held.id),
        });
    }
    steps.extend(shown);
    let made = unmet.into_iter().take(made);
    steps.extend(made.map(|(place, at)| Step::Make { place, at }));
    steps
}

/// What a page may say to the window. There is nothing else it can say.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Message {
    /// How tall it is, in its own pixels.
    Height(f32),
    /// The keys are to go back to the note.
    Keys,
    /// The wheel was turned over it, where it has nowhere further to
    /// scroll: by so many of its pixels, down if more than nothing.
    Wheel(f32),
}

/// What a page said, if it is one of the things a page may say: anything
/// else is refused.
pub fn parse(said: &str) -> Option<Message> {
    // A whole number, of no great length.
    let number = |digits: &str| -> Option<f32> {
        let whole = !digits.is_empty()
            && digits.len() <= 7
            && digits.bytes().all(|byte| byte.is_ascii_digit());
        whole.then(|| digits.parse().ok()).flatten()
    };
    if said == "keys" {
        return Some(Message::Keys);
    }
    if let Some(tall) = said.strip_prefix("height:") {
        return number(tall)
            .filter(|tall| *tall >= 1.0)
            .map(Message::Height);
    }
    if let Some(by) = said.strip_prefix("wheel:") {
        let (up, far) = match by.strip_prefix('-') {
            Some(far) => (true, far),
            None => (false, by),
        };
        let far = number(far).filter(|far| *far > 0.0)?.min(MOST_WHEEL);
        return Some(Message::Wheel(if up { -far } else { far }));
    }
    None
}

/// The address a page is loaded from: the same for every page, since each
/// view is given only its own. (The run that made it is there so that a
/// page made again is another address, and is fetched again.) WebView2
/// does not take a scheme that is not the web's, and `wry` serves ours
/// there as a host of that name instead.
pub fn address(run: u64) -> String {
    match cfg!(windows) {
        true => format!("https://{SCHEME}.localhost/?{run}"),
        false => format!("{SCHEME}://localhost/?{run}"),
    }
}

/// Whether an address is the page's own, as either system has it.
pub fn own(url: &str) -> bool {
    let ours = [
        format!("{SCHEME}://localhost/"),
        format!("https://{SCHEME}.localhost/"),
        format!("http://{SCHEME}.localhost/"),
    ];
    let rest = ours.iter().find_map(|ours| url.strip_prefix(ours.as_str()));
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with(['?', '#']))
}

/// Whether what is asked of the handler of our scheme is the page: there
/// is nothing else under it, whatever a page asks for.
pub fn serves(host: Option<&str>, path: &str) -> bool {
    host == Some("localhost") && path == "/"
}

/// Whether a view may go to an address. Its own page it may; and what a
/// frame inside a page is filled with, which is told here the same way as
/// where the page itself goes, on the systems that tell of frames at all
/// (`frames`): a plot or a map is often a frame. Where only the page's own
/// going is told, it goes nowhere on the web: a link that is followed is
/// sent to the browser before it gets here (see [`link`]).
pub fn may_go(url: &str, frames: bool) -> bool {
    let lower = start_of(url);
    let web = lower.starts_with("http://") || lower.starts_with("https://");
    let inside = ["about:blank", "about:srcdoc", "data:", "blob:"];
    own(url) || inside.iter().any(|kind| lower.starts_with(kind)) || (web && frames)
}

/// How an address starts, in small letters: enough of it to tell what
/// kind of address it is, however that is written.
fn start_of(url: &str) -> String {
    let start: String = url.chars().take(16).collect();
    start.to_ascii_lowercase()
}

/// An address that may be given to the system's browser: one of the web's,
/// and written as one is, with nothing in it that a program started with
/// it could take for anything but an address.
pub fn link(url: &str) -> Option<&str> {
    let lower = start_of(url);
    let web = lower.starts_with("http://") || lower.starts_with("https://");
    let plain = |c: char| c.is_ascii_graphic() && !"\"'<>\\^`{|}".contains(c);
    (web && url.len() <= 2000 && url.chars().all(plain)).then_some(url)
}

/// Show an address in the system's browser. Whether it could be started.
fn browse(url: &Path) -> bool {
    let Some(url) = url.to_str().and_then(link) else {
        return false;
    };
    // (No shell is given the address to read: it is one argument of the
    // program that opens things, on each system.)
    let mut open = match () {
        () if cfg!(windows) => {
            let mut open = std::process::Command::new("rundll32.exe");
            open.arg("url.dll,FileProtocolHandler");
            open
        }
        () if cfg!(target_os = "macos") => std::process::Command::new("open"),
        () => std::process::Command::new("xdg-open"),
    };
    open.arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    // (It is not waited for here: it is, or it starts, the browser.)
    match open.spawn() {
        Ok(mut opening) => {
            std::thread::spawn(move || {
                let _ = opening.wait();
            });
            true
        }
        Err(_) => false,
    }
}

/// How a page is to look where it does not say for itself: in the colours
/// of the note, so that it reads as part of it.
#[derive(Debug, Clone, PartialEq)]
pub struct Look {
    /// Whether the colours are dark on light.
    pub light: bool,
    pub background: [u8; 3],
    pub text: [u8; 3],
    pub accent: [u8; 3],
    pub rule: [u8; 3],
    /// Behind every other row of a table.
    pub band: [u8; 3],
    /// The size of text, in the page's own pixels.
    pub size: f32,
}

/// The few rules of style a page starts from. They come first in the page,
/// so whatever the page says for itself is what holds.
fn style(look: &Look) -> String {
    let colour = |[red, green, blue]: [u8; 3]| format!("#{red:02x}{green:02x}{blue:02x}");
    let scheme = match look.light {
        true => "light",
        false => "dark",
    };
    format!(
        ":root{{color-scheme:{scheme};background:{background};color:{text};\
         font:{size}px/1.5 system-ui,sans-serif}}\
         body{{margin:6px 10px}}\
         a{{color:{accent}}}\
         table{{border-collapse:collapse;font-size:.93em}}\
         th,td{{padding:3px 10px}}\
         thead th{{border-bottom:1px solid {rule}}}\
         tbody tr:nth-child(even){{background:{band}}}",
        background = colour(look.background),
        text = colour(look.text),
        accent = colour(look.accent),
        rule = colour(look.rule),
        band = colour(look.band),
        size = look.size.round().clamp(8.0, 48.0),
    )
}

/// What is run in a page before anything of its own: it says how tall the
/// page is, and again when that changes; sends a link that is followed to
/// where links go; gives the keys back at Ctrl-\ and then Ctrl-N, and at
/// once if the page was not asked to have them (a click in it would
/// otherwise leave them there); and passes the wheel on where the page has
/// nowhere to scroll. Until it has been told how it stands, which it is
/// each time it is loaded, it does not know whether it was asked, and
/// gives nothing back. `STYLE` stands for the rules of style.
const SCRIPT: &str = r#"(function () {
  if (window.top !== window) return;
  var asked = false, fits = true, cut = 0, last = -1;
  var armed = false, held = false, dressed = false, told = false;
  function post(text) {
    try { window.ipc.postMessage(text); } catch (e) {}
  }
  function dress() {
    var root = document.documentElement;
    if (!root) return;
    if (!dressed) {
      dressed = true;
      var style = document.createElement('style');
      style.textContent = 'STYLE';
      var head = document.head || root;
      head.insertBefore(style, head.firstChild);
    }
    root.style.overflowY = fits ? 'hidden' : '';
  }
  function tall() {
    var root = document.documentElement, body = document.body;
    if (!root) return 0;
    var most = root.getBoundingClientRect().height;
    if (body) most = Math.max(most, body.scrollHeight);
    return Math.ceil(most + Math.max(0, window.innerHeight - root.clientHeight));
  }
  function say() {
    var now = tall();
    if (now > 0 && now !== last) { last = now; post('height:' + now); }
  }
  function back() {
    if (told && !asked && !held && document.hasFocus()) post('keys');
  }
  function scrolls(element, down) {
    var how = getComputedStyle(element).overflowY;
    if (how !== 'auto' && how !== 'scroll') return false;
    return down
      ? element.scrollTop + element.clientHeight < element.scrollHeight - 1
      : element.scrollTop > 0;
  }
  Object.defineProperty(window, '__folio', { value: function (a, f, c, again) {
    asked = !!a;
    fits = !!f;
    told = true;
    if (!asked) armed = false;
    dress();
    c = +c || 0;
    if (c !== cut) {
      window.scrollBy({ top: c - cut, behavior: 'instant' });
      cut = c;
    }
    if (again) { last = -1; say(); }
    back();
  } });
  function ready() {
    dress();
    say();
    if (typeof ResizeObserver === 'function') {
      var watch = new ResizeObserver(say);
      watch.observe(document.documentElement);
      if (document.body) watch.observe(document.body);
    }
  }
  dress();
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', ready);
  else ready();
  window.addEventListener('load', say);
  window.addEventListener('resize', say);
  window.addEventListener('focus', back);
  window.addEventListener('pointerdown', function () { held = true; }, true);
  window.addEventListener('pointerup', function () { held = false; back(); }, true);
  window.addEventListener('pointercancel', function () { held = false; back(); }, true);
  window.addEventListener('keydown', function (e) {
    if (!asked) return;
    var ctrl = e.ctrlKey && !e.altKey && !e.metaKey;
    if (armed && ctrl && (e.code === 'KeyN' || e.key === 'n' || e.key === 'N')) {
      armed = false;
      e.preventDefault();
      e.stopImmediatePropagation();
      post('keys');
      return;
    }
    if (e.key === 'Control') return;
    armed = ctrl && (e.code === 'Backslash' || e.key === '\\');
    if (armed) { e.preventDefault(); e.stopImmediatePropagation(); }
  }, true);
  document.addEventListener('click', function (e) {
    if (!e.isTrusted || e.defaultPrevented || e.button !== 0) return;
    var a = e.target && e.target.closest ? e.target.closest('a[href]') : null;
    if (!a || a.origin === location.origin || !/^https?:$/.test(a.protocol)) return;
    e.preventDefault();
    window.open(a.href, '_blank', 'noopener');
  });
  window.addEventListener('wheel', function (e) {
    if (e.defaultPrevented || e.ctrlKey) return;
    var by = e.deltaY * (e.deltaMode === 1 ? 33 : e.deltaMode === 2 ? 400 : 1);
    if (!by || Math.abs(e.deltaX) > Math.abs(e.deltaY)) return;
    var down = by > 0, root = document.documentElement;
    for (var at = e.target; at && at.nodeType === 1 && at !== root; at = at.parentElement) {
      if (scrolls(at, down)) return;
    }
    if (!fits) {
      var foot = root.scrollTop + window.innerHeight < root.scrollHeight - 1;
      if (down ? foot : root.scrollTop - cut > 0.5) return;
    }
    post('wheel:' + Math.round(by));
  }, { passive: true });
})();"#;

/// The script for a page that is to look so.
fn script(look: &Look) -> String {
    SCRIPT.replace("STYLE", &style(look))
}

/// What a page is told of how it stands: whether it has the keys, whether
/// it fits its room (and so does not scroll in it), and how much of its
/// top is out of view, in its own pixels. And whether it is to say again
/// how tall it is.
fn telling((asked, fits, cut): (bool, bool, f32), again: bool) -> String {
    format!("window.__folio&&window.__folio({asked},{fits},{cut:.2},{again})")
}

/// Something that happened in a view, to be taken in by the window.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Said(Message),
    /// A link was followed, or a window asked for: to this address.
    Link(String),
    /// A page has been loaded, at this address.
    Loaded(String),
    /// The page has heard that it is to have the keys.
    Heard,
}

/// Where the views say what happened in them, each by its number; and what
/// wakes the window to take it in.
#[derive(Clone)]
pub struct Events {
    waiting: Arc<Mutex<Vec<(u64, Event)>>>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Events {
    pub fn new(wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        Events {
            waiting: Arc::default(),
            wake,
        }
    }

    pub fn send(&self, id: u64, event: Event) {
        if let Ok(mut waiting) = self.waiting.lock() {
            waiting.push((id, event));
        }
        (self.wake)();
    }

    fn take(&self) -> Vec<(u64, Event)> {
        match self.waiting.lock() {
            Ok(mut waiting) => std::mem::take(&mut *waiting),
            Err(_) => Vec::new(),
        }
    }
}

/// One view of a page, as the system has it.
pub trait Surface {
    /// Put it at a place in the window.
    fn place(&self, at: &Seen);
    /// Show it, or put it out of sight.
    fn show(&self, shown: bool);
    /// Load the page, as the run of this number made it.
    fn load(&self, run: u64);
    /// Run a line of script in it; and say when it has run ([`Event::Heard`])
    /// if that is asked.
    fn tell(&self, script: &str, heard: bool);
    /// Give it the keys, or give them back to the window.
    fn focus(&self);
    fn unfocus(&self);
}

/// A view to be made.
pub struct Making<'a> {
    pub id: u64,
    /// The file the page is in.
    pub file: &'a Path,
    pub run: u64,
    pub at: Seen,
    pub look: &'a Look,
    pub events: &'a Events,
}

/// What makes views: the system's web view, or in a test something that
/// notes what was asked of it.
pub trait Host {
    type Surface: Surface;
    /// Make a view, showing its page at its place: or say why there can
    /// be none.
    fn make(&mut self, making: Making<'_>) -> Result<Self::Surface, String>;
}

/// What the window is to do about something that happened in a view.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    /// A page in a pane says how tall it is.
    Height {
        page: String,
        pane: usize,
        tall: f32,
    },
    /// The page that had the keys gives them back.
    Leave,
    /// The wheel was turned over a page that has nowhere to scroll: its
    /// note is moved by so many lines, in the pane with the keys or the
    /// other.
    Wheel { keys: bool, lines: f32 },
    /// A link was sent to the browser: whether it took it.
    Opened(bool),
}

struct View<S> {
    held: Held,
    surface: S,
    /// Where it is, if it is in sight; and whether that is in the pane
    /// with the keys.
    at: Option<Seen>,
    keys: bool,
    /// What its page was last told of how it stands: nothing, for a page
    /// that has been loaded since.
    told: Option<(bool, bool, f32)>,
    /// How tall its room is, whether it fits it, and how much of its top
    /// is out of view: in the page's own pixels.
    room: f32,
    fits: bool,
    cut: f32,
    /// Whether it is to be asked how tall it is: what it says is taken
    /// only while all of it is in view, so it is asked again when it is.
    ask: bool,
    tall: Option<f32>,
    /// How many times running it has been found somewhere that is not its
    /// page, and put back.
    strayed: u8,
}

/// How many times running a view is put back on its page: one that will
/// not stay there is left where it is, and not loaded for ever.
const MOST_STRAYS: u8 = 3;

/// The views there are, each of a page of output.
pub struct Views<H: Host> {
    host: H,
    views: Vec<View<H::Surface>>,
    events: Events,
    next: u64,
    /// How many frames have been arranged: a view is as lately used as
    /// the frame it was last in view in.
    frame: u64,
    look: Option<Look>,
    /// The view that has the keys; and the one that has been told it is
    /// to have them, and is given them when it has heard.
    keys: Option<u64>,
    asking: Option<u64>,
    /// Why no view can be made, once one could not be.
    refused: Option<String>,
    /// What shows a link, and when one was last shown.
    opener: Opener,
    opened: Option<Instant>,
}

impl<H: Host> Views<H> {
    pub fn new(host: H, wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        Views {
            host,
            views: Vec::new(),
            events: Events::new(wake),
            next: 1,
            frame: 0,
            look: None,
            keys: None,
            asking: None,
            refused: None,
            opener: Arc::new(browse),
            opened: None,
        }
    }

    /// Have links shown by something other than the system's browser: for
    /// tests, which must not bring a browser up.
    #[cfg(test)]
    fn set_opener(&mut self, opener: Opener) {
        self.opener = opener;
    }

    /// Why no view can be made here, once that has been found out.
    pub fn refused(&self) -> Option<&str> {
        self.refused.as_deref()
    }

    /// Whether there is any view at all.
    pub fn is_empty(&self) -> bool {
        self.views.is_empty()
    }

    /// Let every view go: another vault is being shown, or pages are to
    /// look another way than these were made to.
    pub fn clear(&mut self) {
        if let Some(view) = self.keys.take().and_then(|id| self.view(id)) {
            view.surface.unfocus();
        }
        self.asking = None;
        self.views.clear();
    }

    fn view(&mut self, id: u64) -> Option<&mut View<H::Surface>> {
        self.views.iter_mut().find(|view| view.held.id == id)
    }

    /// Bring the views up to a frame that has been laid out: each page in
    /// view has a view where its room is, and the rest are out of sight
    /// or gone. `open` is the notes open in tabs; `root` the vault, which
    /// the pages are files of; `keys` the page that has the keys, if one
    /// has.
    pub fn arrange(
        &mut self,
        frame: &Frame,
        open: &[String],
        root: &Path,
        look: &Look,
        keys: Option<&str>,
    ) {
        if self.refused.is_some() {
            return;
        }
        // A page is dressed in the note's colours when it is made: in
        // other colours, the views are made again.
        if self.look.as_ref() != Some(look) {
            self.clear();
            self.look = Some(look.clone());
        }
        self.frame += 1;
        let have: Vec<Held> = self.views.iter().map(|view| view.held.clone()).collect();
        for step in plan(&have, frame, open, MOST) {
            match step {
                Step::Drop(id) => {
                    self.hide(id);
                    self.views.retain(|view| view.held.id != id);
                }
                Step::Hide(id) => self.hide(id),
                Step::Show {
                    id,
                    place,
                    at,
                    again,
                } => {
                    let (place, used) = (&frame.places[place], self.frame);
                    let Some(view) = self.view(id) else {
                        continue;
                    };
                    if again {
                        view.surface.load(place.run);
                        (view.held.run, view.told, view.tall) = (place.run, None, None);
                    }
                    if view.at != Some(at) {
                        view.surface.place(&at);
                    }
                    if view.at.is_none() {
                        view.surface.show(true);
                    }
                    // (Asked how tall it is when all of it comes into view:
                    // what it said while it was not was not taken.)
                    view.ask |= at.whole && !view.at.is_some_and(|was| was.whole);
                    view.at = Some(at);
                    (view.held.pane, view.held.used, view.keys) = (place.pane, used, place.keys);
                    let scale = frame.scale.max(0.1);
                    view.room = (place.room[3] - place.room[1]) / scale;
                    (view.fits, view.cut) = (!place.scrolls, at.cut / scale);
                }
                Step::Make { place, at } => {
                    let (place, scale) = (&frame.places[place], frame.scale.max(0.1));
                    let id = self.next;
                    let making = Making {
                        id,
                        file: &root.join(&place.page),
                        run: place.run,
                        at,
                        look,
                        events: &self.events,
                    };
                    match self.host.make(making) {
                        Ok(surface) => {
                            self.next += 1;
                            self.views.push(View {
                                held: Held {
                                    id,
                                    note: place.note.clone(),
                                    page: place.page.clone(),
                                    run: place.run,
                                    pane: place.pane,
                                    used: self.frame,
                                },
                                surface,
                                at: Some(at),
                                keys: place.keys,
                                told: None,
                                room: (place.room[3] - place.room[1]) / scale,
                                fits: !place.scrolls,
                                cut: at.cut / scale,
                                ask: false,
                                tall: None,
                                strayed: 0,
                            });
                        }
                        // No view can be made here: there are none, from
                        // now on, and the window is told why.
                        Err(why) => {
                            self.clear();
                            self.refused = Some(why);
                            return;
                        }
                    }
                }
            }
        }
        // The keys go to the view of the page that is to have them, in
        // the pane that has them; and come back from one that had them.
        let has = |view: &&View<H::Surface>| {
            view.at.is_some() && view.keys && Some(view.held.page.as_str()) == keys
        };
        let wanted = self.views.iter().find(has).map(|view| view.held.id);
        if let Some(had) = self.keys.filter(|had| Some(*had) != wanted) {
            self.keys = None;
            if let Some(view) = self.view(had) {
                view.surface.unfocus();
            }
        }
        self.asking = wanted.filter(|wanted| self.keys != Some(*wanted));
        // Each page in sight is told how it stands, if that has changed.
        let (has_keys, asking) = (self.keys, self.asking);
        for view in self.views.iter_mut().filter(|view| view.at.is_some()) {
            let id = Some(view.held.id);
            let asked = id == has_keys || id == asking;
            let stands = (asked, view.fits, view.cut);
            if view.told != Some(stands) || view.ask {
                // (It says when it has heard that it is to have the keys:
                // they are given it then, and not before, or it would take
                // them for keys it was not asked to have.)
                let heard = asked && !view.told.is_some_and(|told| told.0);
                view.surface.tell(&telling(stands, view.ask), heard);
                (view.told, view.ask) = (Some(stands), false);
            }
        }
    }

    /// Put a view out of sight; the keys, if it had them, go back to the
    /// window first.
    fn hide(&mut self, id: u64) {
        if self.keys == Some(id) {
            self.keys = None;
            if let Some(view) = self.view(id) {
                view.surface.unfocus();
            }
        }
        if let Some(view) = self.view(id).filter(|view| view.at.is_some()) {
            view.surface.show(false);
            view.at = None;
        }
    }

    /// The window has been given the keys by the system (it was come back
    /// to from another program, say): they go on to the page that has
    /// them here.
    pub fn refocus(&mut self) {
        if let Some(view) = self.keys.and_then(|id| self.view(id)) {
            view.surface.focus();
        }
    }

    /// Take in what has happened in the views since the last call, and say
    /// what the window is to do about it.
    pub fn pump(&mut self, now: Instant) -> Vec<Effect> {
        let mut effects = Vec::new();
        for (id, event) in self.events.take() {
            let (had_keys, asking) = (self.keys == Some(id), self.asking == Some(id));
            let Some(view) = self.views.iter_mut().find(|view| view.held.id == id) else {
                continue;
            };
            match event {
                // (With part of the page out of view, it is listened to
                // only if it is taller than its room: one that is as tall
                // as its view is, would otherwise grow shorter with every
                // part of it that went out of sight.)
                Event::Said(Message::Height(tall)) => {
                    let whole = view.at.is_some_and(|at| at.whole);
                    if (whole || tall > view.room + 0.5) && view.tall != Some(tall) {
                        view.tall = Some(tall);
                        effects.push(Effect::Height {
                            page: view.held.page.clone(),
                            pane: view.held.pane,
                            tall,
                        });
                    }
                }
                Event::Said(Message::Keys) => {
                    view.surface.unfocus();
                    if had_keys || asking {
                        (self.keys, self.asking) = (None, None);
                        effects.push(Effect::Leave);
                    }
                }
                Event::Said(Message::Wheel(by)) => effects.push(Effect::Wheel {
                    keys: view.keys,
                    lines: by / NOTCH * 3.0,
                }),
                Event::Link(url) => {
                    let soon = (self.opened).is_some_and(|last| now < last + BETWEEN_LINKS);
                    if let Some(url) = link(&url).filter(|_| !soon) {
                        self.opened = Some(now);
                        effects.push(Effect::Opened((self.opener)(Path::new(url))));
                    }
                }
                // A page that has been loaded knows nothing of how it
                // stands, and is told again. And a view that has got to
                // somewhere that is not its page is put back on it.
                Event::Loaded(url) => {
                    view.told = None;
                    if own(&url) {
                        view.strayed = 0;
                    } else if view.strayed < MOST_STRAYS {
                        view.strayed += 1;
                        view.surface.load(view.held.run);
                    }
                }
                Event::Heard => {
                    if asking {
                        view.surface.focus();
                        (self.keys, self.asking) = (Some(id), None);
                    }
                }
            }
        }
        effects
    }
}

/// The system's web view, as `wry` has it: a child of the window.
pub struct System {
    window: Arc<winit::window::Window>,
    /// Where the web view keeps what it keeps (WebView2 wants a folder).
    data: Option<PathBuf>,
    /// Made with the first view and not before: on Linux it is WebKitGTK's,
    /// which cannot be made until GTK is started.
    context: Option<wry::WebContext>,
}

impl System {
    pub fn new(window: Arc<winit::window::Window>, data: Option<PathBuf>) -> Self {
        System {
            window,
            data,
            context: None,
        }
    }
}

/// A place in the window as `wry` is told it: in the window's own pixels.
fn bounds(at: &Seen) -> wry::Rect {
    wry::Rect {
        position: wry::dpi::PhysicalPosition::new(at.x, at.y).into(),
        size: wry::dpi::PhysicalSize::new(at.width, at.height).into(),
    }
}

/// What the handler of our scheme answers: the page, to what asks for the
/// page, and to anything else that there is no such thing.
fn answer(file: &Path, asked: &wry::http::Uri) -> wry::http::Response<Cow<'static, [u8]>> {
    use wry::http::{Response, StatusCode, header};
    let page = serves(asked.host(), asked.path())
        .then(|| std::fs::read(file).ok())
        .flatten();
    let answered = match page {
        Some(page) => Response::builder()
            .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
            .header(header::CACHE_CONTROL, "no-store")
            .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
            .body(Cow::Owned(page)),
        None => Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Cow::Borrowed(&[][..])),
    };
    answered.unwrap_or_else(|_| Response::new(Cow::Borrowed(&[][..])))
}

impl Host for System {
    type Surface = Page;

    fn make(&mut self, making: Making<'_>) -> Result<Page, String> {
        gtk_loop::ready(&self.window)?;
        // (Whether the machine has a web view at all is asked first: it is
        // otherwise found out with a view half made.)
        wry::webview_version().map_err(|e| e.to_string())?;
        let Making {
            id,
            file,
            run,
            at,
            look,
            events,
        } = making;
        let file = file.to_path_buf();
        let [red, green, blue] = look.background;
        let (said, links, loaded) = (events.clone(), events.clone(), events.clone());
        let data = &self.data;
        let context = self
            .context
            .get_or_insert_with(|| wry::WebContext::new(data.clone()));
        let builder = wry::WebViewBuilder::new_with_web_context(context)
            .with_bounds(bounds(&at))
            // (It does not take the keys by being made.)
            .with_focused(false)
            .with_devtools(false)
            .with_incognito(true)
            .with_autoplay(false)
            .with_clipboard(false)
            .with_background_color((red, green, blue, 255))
            .with_initialization_script_for_main_only(script(look), true)
            .with_custom_protocol(SCHEME.to_owned(), move |_, request| {
                answer(&file, request.uri())
            })
            // What the page says is heard only from the page itself, and
            // only if it is one of the things a page may say.
            .with_ipc_handler(move |request| {
                let from = request.uri().to_string();
                if let Some(message) = parse(request.body()).filter(|_| own(&from)) {
                    said.send(id, Event::Said(message));
                }
            })
            .with_navigation_handler(|url| may_go(&url, !cfg!(windows)))
            .with_new_window_req_handler(move |url, _| {
                links.send(id, Event::Link(url));
                wry::NewWindowResponse::Deny
            })
            .with_download_started_handler(|_, _| false)
            .with_permission_handler(|_| wry::PermissionResponse::Deny)
            .with_on_page_load_handler(move |event, url| {
                if let wry::PageLoadEvent::Finished = event {
                    loaded.send(id, Event::Loaded(url));
                }
            })
            .with_url(address(run));
        // (The keys that are a browser's own, to print or to search, are
        // not this page's; nor is the menu a browser has for a page.)
        #[cfg(windows)]
        let builder = {
            use wry::WebViewBuilderExtWindows;
            builder
                .with_https_scheme(true)
                .with_browser_accelerator_keys(false)
                .with_default_context_menus(false)
        };
        #[cfg(target_os = "linux")]
        let (view, child) = x11_page::Child::build(builder, &self.window, &at)?;
        #[cfg(not(target_os = "linux"))]
        let view = {
            let before = holders::of(&self.window);
            builder.build_as_child(&*self.window).map_err(|e| {
                holders::take_away(&self.window, &before);
                e.to_string()
            })?
        };
        Ok(Page {
            view,
            #[cfg(target_os = "linux")]
            child,
            id,
            events: events.clone(),
        })
    }
}

/// A page in a web view of the system's.
pub struct Page {
    view: wry::WebView,
    #[cfg(target_os = "linux")]
    child: x11_page::Child,
    id: u64,
    events: Events,
}

impl Surface for Page {
    fn place(&self, at: &Seen) {
        #[cfg(target_os = "linux")]
        self.child.place(at);
        #[cfg(not(target_os = "linux"))]
        let _ = self.view.set_bounds(bounds(at));
    }

    fn show(&self, shown: bool) {
        #[cfg(target_os = "linux")]
        self.child.show(shown);
        #[cfg(not(target_os = "linux"))]
        let _ = self.view.set_visible(shown);
    }

    fn load(&self, run: u64) {
        let _ = self.view.load_url(&address(run));
    }

    fn tell(&self, script: &str, heard: bool) {
        let _ = match heard {
            true => {
                let (events, id) = (self.events.clone(), self.id);
                self.view
                    .evaluate_script_with_callback(script, move |_| events.send(id, Event::Heard))
            }
            false => self.view.evaluate_script(script),
        };
    }

    fn focus(&self) {
        #[cfg(target_os = "linux")]
        self.child.focus();
        let _ = self.view.focus();
    }

    fn unfocus(&self) {
        #[cfg(target_os = "linux")]
        self.child.unfocus();
        #[cfg(not(target_os = "linux"))]
        let _ = self.view.focus_parent();
    }
}

#[cfg(target_os = "linux")]
mod x11_page {
    use gtk::prelude::*;
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use wry::WebViewBuilderExtUnix;

    // A GTK-owned child gets a frame clock. A foreign GDK window wrapping
    // an Xlib child cannot drive WebKit animations or resizes reliably.
    pub struct Child(gtk::Plug);

    impl Child {
        pub fn build(
            builder: wry::WebViewBuilder<'_>,
            window: &winit::window::Window,
            at: &super::Seen,
        ) -> Result<(wry::WebView, Self), String> {
            let handle = window.window_handle().map_err(|e| e.to_string())?;
            let RawWindowHandle::Xlib(parent) = handle.as_raw() else {
                return Err("HTML embedding requires an X11 window".to_owned());
            };
            let xid = parent
                .window
                .try_into()
                .map_err(|_| "unsupported X11 window ID")?;
            let child = Self(gtk::Plug::new(xid));
            let view = builder.build_gtk(&child.0).map_err(|e| e.to_string())?;
            child.0.show_all();
            child.place(at);
            child.show(true);
            Ok((view, child))
        }

        pub fn place(&self, at: &super::Seen) {
            let scale = f64::from(self.0.scale_factor());
            let bounds = super::bounds(at);
            let (x, y) = bounds.position.to_logical::<i32>(scale).into();
            let (w, h): (i32, i32) = bounds.size.to_logical::<i32>(scale).into();
            if let Some(window) = self.0.window() {
                window.move_resize(x, y, w.max(1), h.max(1));
            }
        }

        pub fn show(&self, visible: bool) {
            if let Some(window) = self.0.window() {
                if visible {
                    window.show();
                } else {
                    window.hide();
                }
            }
        }

        pub fn focus(&self) {
            if let Some(window) = self.0.window() {
                window.focus(0);
            }
        }

        pub fn unfocus(&self) {
            if let Some(parent) = self.0.socket_window() {
                parent.focus(0);
            }
        }
    }

    impl Drop for Child {
        fn drop(&mut self) {
            self.0.close();
        }
    }
}

/// On Windows `wry` makes a window in the window to hold a web view, and
/// then the view; and where the view cannot be made, the window that was to
/// hold it is left there, a blank over the note. So the ones there are, are
/// noted before a view is tried for, and one that is there after a view
/// could not be made is taken away.
#[cfg(windows)]
mod holders {
    use std::ffi::c_void;

    use winit::{
        raw_window_handle::{HasWindowHandle, RawWindowHandle},
        window::Window,
    };

    #[link(name = "user32")]
    unsafe extern "system" {
        fn FindWindowExW(
            parent: *mut c_void,
            after: *mut c_void,
            class: *const u16,
            title: *const u16,
        ) -> *mut c_void;
        fn DestroyWindow(window: *mut c_void) -> i32;
    }

    /// What `wry` calls the kind of window that holds a web view.
    const CLASS: &str = "WRY_WEBVIEW";

    /// The windows in a window that hold a web view, or were to.
    pub fn of(window: &Window) -> Vec<isize> {
        let handle = window.window_handle().map(|handle| handle.as_raw());
        let Ok(RawWindowHandle::Win32(handle)) = handle else {
            return Vec::new();
        };
        let parent = handle.hwnd.get() as *mut c_void;
        let class: Vec<u16> = CLASS.encode_utf16().chain([0]).collect();
        let mut found = Vec::new();
        let mut last = std::ptr::null_mut();
        loop {
            // SAFETY: a call into the system with a window of ours, the
            // window it last gave (or none), and a name that ends in a
            // nought and outlives the call.
            last = unsafe { FindWindowExW(parent, last, class.as_ptr(), std::ptr::null()) };
            if last.is_null() {
                return found;
            }
            found.push(last as isize);
        }
    }

    /// Take away those that were not there before.
    pub fn take_away(window: &Window, before: &[isize]) {
        for holder in of(window) {
            if !before.contains(&holder) {
                // SAFETY: the window is one the system has just said is
                // there, a child of ours, made on this thread.
                unsafe { DestroyWindow(holder as *mut c_void) };
            }
        }
    }
}

/// Elsewhere nothing is left behind.
#[cfg(not(any(windows, target_os = "linux")))]
mod holders {
    use winit::window::Window;

    pub fn of(_window: &Window) -> Vec<isize> {
        Vec::new()
    }

    pub fn take_away(_window: &Window, _before: &[isize]) {}
}

/// Turn GTK's own loop, where the web view is GTK's (Linux): it does
/// nothing unless it is turned, and is turned each time the window's loop
/// is. Returns whether there is one to turn, and so whether the window's
/// loop should come round again soon by itself.
pub fn turn() -> bool {
    gtk_loop::turn()
}

/// On Linux the web view is WebKitGTK. As `wry` says of using it with a
/// window that is not GTK's (and as its own example with `winit` does):
/// GTK is started before a view is made, its loop is turned alongside the
/// window's, and the view is a child of the window under X11 only. Under
/// Wayland a window that is not GTK's has nowhere to put one, and there is
/// no view.
#[cfg(any(
    target_os = "linux",
    target_os = "dragonfly",
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "openbsd",
))]
mod gtk_loop {
    use std::sync::OnceLock;

    use winit::{
        raw_window_handle::{HasWindowHandle, RawWindowHandle},
        window::Window,
    };

    /// Whether GTK could be started, once it has been tried.
    static STARTED: OnceLock<Result<(), String>> = OnceLock::new();

    /// Whether a view can be made in this window: and GTK started, the
    /// first time, if it can.
    pub fn ready(window: &Window) -> Result<(), String> {
        let handle = window.window_handle().map(|handle| handle.as_raw());
        if !matches!(handle, Ok(RawWindowHandle::Xlib(_))) {
            return Err("there is no web view in a window under Wayland".to_owned());
        }
        STARTED.get_or_init(start).clone()
    }

    fn start() -> Result<(), String> {
        use gtk::prelude::DisplayExtManual;
        // The window is X's, so GTK is to be X's too, whatever else the
        // session has.
        gtk::gdk::set_allowed_backends("x11");
        gtk::init().map_err(|e| e.to_string())?;
        let display = gtk::gdk::Display::default();
        if display.is_none_or(|display| display.backend().is_wayland()) {
            return Err("GTK is not using X11".to_owned());
        }
        // (An error of X's that the web view sets off and that is none:
        // the window is told to pass it over, as `wry` does it.)
        winit::platform::x11::register_xlib_error_hook(Box::new(|_display, error| {
            let error = error as *mut x11_dl::xlib::XErrorEvent;
            (unsafe { (*error).error_code }) == 170
        }));
        Ok(())
    }

    pub fn turn() -> bool {
        if !matches!(STARTED.get(), Some(Ok(()))) {
            return false;
        }
        while gtk::events_pending() {
            gtk::main_iteration_do(false);
        }
        true
    }
}

/// Elsewhere the web view is the system's own and wants nothing started.
#[cfg(not(any(
    target_os = "linux",
    target_os = "dragonfly",
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "openbsd",
)))]
mod gtk_loop {
    pub fn ready(_window: &winit::window::Window) -> Result<(), String> {
        Ok(())
    }

    pub fn turn() -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use super::*;

    /// A pane: from 100 to 900 across the window, and from 40 to 640 down.
    const CLIP: Rect = [100.0, 40.0, 900.0, 640.0];

    /// A room in that pane, 700 wide, for a page of the note `lab.md`.
    fn place(page: &str, pane: usize, top: f32, tall: f32) -> Place {
        Place {
            note: "lab.md".to_owned(),
            page: page.to_owned(),
            run: 1,
            pane,
            keys: pane == 0,
            room: [150.0, top, 850.0, top + tall],
            clip: CLIP,
            scrolls: false,
        }
    }

    /// A frame with these rooms laid out, and no more pages than those.
    fn frame(places: Vec<Place>) -> Frame {
        let of = |place: &Place| (place.note.clone(), place.page.clone());
        Frame {
            notes: vec!["lab.md".to_owned()],
            pages: places.iter().map(of).collect(),
            places,
            covered: false,
            floats: Vec::new(),
            scale: 1.0,
        }
    }

    fn held(id: u64, page: &str, pane: usize, used: u64) -> Held {
        Held {
            id,
            note: "lab.md".to_owned(),
            page: page.to_owned(),
            run: 1,
            pane,
            used,
        }
    }

    fn open() -> Vec<String> {
        vec!["lab.md".to_owned()]
    }

    /// Where the view of a room so far down and so tall is.
    fn at(top: f32, tall: f32) -> Seen {
        seen(&place("a.html", 0, top, tall)).expect("in view")
    }

    #[test]
    fn a_view_goes_where_its_room_is_in_its_pane() {
        // All of the room in view: the view is the room.
        let whole = at(200.0, 180.0);
        assert_eq!(
            (whole.x, whole.y, whole.width, whole.height),
            (150, 200, 700, 180)
        );
        assert!(whole.whole && whole.cut == 0.0);
        // Off the foot of the pane: as much of it as is in the pane.
        let foot = at(600.0, 180.0);
        assert_eq!(
            (foot.y, foot.height, foot.cut, foot.whole),
            (600, 40, 0.0, false)
        );
        // Off the top: what is left of it, and how much of its top is cut
        // off, which the page is moved up by in its view.
        let top = at(-60.0, 180.0);
        assert_eq!(
            (top.y, top.height, top.cut, top.whole),
            (40, 80, 100.0, false)
        );
        // Out of the pane, or all but: there is no view.
        assert_eq!(seen(&place("a.html", 0, 700.0, 180.0)), None);
        assert_eq!(seen(&place("a.html", 0, -300.0, 180.0)), None);
        assert_eq!(seen(&place("a.html", 0, 638.0, 180.0)), None);
        // A pane that is narrower than the room: a page is not shown
        // narrower than it is laid out.
        let narrow = Place {
            clip: [200.0, 40.0, 900.0, 640.0],
            ..place("a.html", 0, 200.0, 180.0)
        };
        assert_eq!(seen(&narrow), None);
        // Parts of a pixel come to whole ones, within the pane.
        let parts = Place {
            room: [150.4, 30.2, 850.4, 210.6],
            clip: [100.0, 40.5, 900.0, 640.0],
            ..place("a.html", 0, 0.0, 0.0)
        };
        let parts = seen(&parts).expect("in view");
        assert_eq!(
            (parts.x, parts.y, parts.width, parts.height, parts.cut),
            (150, 41, 700, 170, 11.0)
        );
    }

    #[test]
    fn a_room_is_as_tall_as_its_page_up_to_most_of_its_pane() {
        let (pane, line) = (600.0, 23.0);
        // A page that has not said yet has a few lines.
        assert_eq!(room_height(None, 1.0, pane, line), 92.0);
        // One that has is as tall as it says, in the window's pixels.
        assert_eq!(room_height(Some(206.0), 1.0, pane, line), 206.0);
        assert_eq!(room_height(Some(206.0), 1.5, pane, line), 309.0);
        assert_eq!(room_height(Some(120.4), 1.0, pane, line), 121.0);
        // Never nothing.
        assert_eq!(room_height(Some(3.0), 1.0, pane, line), 23.0);
        // And no taller than six tenths of its pane: it scrolls in that.
        assert_eq!(room_height(Some(2000.0), 1.0, pane, line), 360.0);
        assert!(scrolls(Some(2000.0), 1.0, 360.0));
        assert!(!scrolls(Some(206.0), 1.0, 206.0));
        assert!(!scrolls(None, 1.0, 92.0));
        // (A pane hardly a line tall still has a line of it.)
        assert_eq!(room_height(Some(2000.0), 1.0, 20.0, line), 23.0);
    }

    #[test]
    fn views_are_made_kept_and_dropped_as_pages_come_and_go() {
        // A page in view that has no view has one made.
        let shown = frame(vec![place("a.html", 0, 200.0, 180.0)]);
        let made = Step::Make {
            place: 0,
            at: at(200.0, 180.0),
        };
        assert_eq!(plan(&[], &shown, &open(), MOST), [made]);
        // One that has is shown by it, wherever its room now is.
        let have = [held(7, "a.html", 0, 1)];
        let moved = frame(vec![place("a.html", 0, 90.0, 180.0)]);
        let there = Step::Show {
            id: 7,
            place: 0,
            at: at(90.0, 180.0),
            again: false,
        };
        assert_eq!(plan(&have, &moved, &open(), MOST), [there]);
        // Its room out of the pane, or not laid out at all (the note has
        // been scrolled a long way off): the view is kept, out of sight.
        let below = frame(vec![place("a.html", 0, 900.0, 180.0)]);
        assert_eq!(plan(&have, &below, &open(), MOST), [Step::Hide(7)]);
        let mut far = frame(Vec::new());
        far.pages = vec![("lab.md".to_owned(), "a.html".to_owned())];
        assert_eq!(plan(&have, &far, &open(), MOST), [Step::Hide(7)]);
        // The block's output cleared: the note is there and the page is
        // not, and the view goes.
        far.pages.clear();
        assert_eq!(plan(&have, &far, &open(), MOST), [Step::Drop(7)]);
        // Another note in the pane, and this one still open in its tab:
        // kept for when it is come back to. Its tab closed: gone.
        let mut other = frame(Vec::new());
        other.notes = vec!["other.md".to_owned()];
        let both = ["lab.md".to_owned(), "other.md".to_owned()];
        assert_eq!(plan(&have, &other, &both, MOST), [Step::Hide(7)]);
        assert_eq!(plan(&have, &other, &both[1..], MOST), [Step::Drop(7)]);
        // The block run again: the same view, its page loaded afresh.
        let again = Place {
            run: 2,
            ..place("a.html", 0, 200.0, 180.0)
        };
        let afresh = Step::Show {
            id: 7,
            place: 0,
            at: at(200.0, 180.0),
            again: true,
        };
        assert_eq!(plan(&have, &frame(vec![again]), &open(), MOST), [afresh]);
    }

    #[test]
    fn no_more_views_are_kept_than_a_few() {
        // Three kept out of sight, and room for three in all: one more
        // page in view is given a view, and the one longest out of sight
        // makes way for it.
        let have = [
            held(1, "a.html", 0, 3),
            held(2, "b.html", 0, 1),
            held(3, "c.html", 0, 2),
        ];
        let mut now = frame(vec![place("d.html", 0, 200.0, 180.0)]);
        for page in ["a.html", "b.html", "c.html"] {
            now.pages.push(("lab.md".to_owned(), page.to_owned()));
        }
        let made = Step::Make {
            place: 0,
            at: at(200.0, 180.0),
        };
        assert_eq!(
            plan(&have, &now, &open(), 3),
            [Step::Drop(2), Step::Hide(3), Step::Hide(1), made]
        );
        // More in view at once than there may be views: as many as may
        // be are made, and the rest of the rooms stay empty.
        let rooms = (0..5).map(|n| place(&format!("{n}.html"), 0, 50.0 + 100.0 * n as f32, 90.0));
        let steps = plan(&[], &frame(rooms.collect()), &open(), 3);
        let places: Vec<usize> = steps
            .iter()
            .map(|step| match step {
                Step::Make { place, .. } => *place,
                other => panic!("not made: {other:?}"),
            })
            .collect();
        assert_eq!(places, [0, 1, 2]);
    }

    #[test]
    fn no_view_is_shown_under_what_is_over_the_note() {
        let have = [held(7, "a.html", 0, 1)];
        let rooms = || {
            vec![
                place("a.html", 0, 200.0, 180.0),
                place("b.html", 0, 400.0, 100.0),
            ]
        };
        // A menu or a list is up: the view there is goes out of sight,
        // and is kept; and none is made meanwhile.
        let mut covered = frame(rooms());
        covered.covered = true;
        assert_eq!(plan(&have, &covered, &open(), MOST), [Step::Hide(7)]);
        // Suggestions floating over one page of two: that one is out of
        // sight, and the other is shown.
        let mut floated = frame(rooms());
        floated.floats = vec![[300.0, 300.0, 500.0, 390.0]];
        let made = Step::Make {
            place: 1,
            at: at(400.0, 100.0),
        };
        assert_eq!(plan(&have, &floated, &open(), MOST), [Step::Hide(7), made]);
        // And when they are beside it, not over it, it is shown.
        floated.floats = vec![[860.0, 300.0, 900.0, 390.0]];
        let steps = plan(&have, &floated, &open(), MOST);
        assert!(matches!(steps[0], Step::Show { id: 7, .. }), "{steps:?}");
    }

    #[test]
    fn two_panes_showing_one_note_have_a_view_each_and_a_view_follows_its_note() {
        // The same page in the right-hand pane and in the left.
        let two = frame(vec![
            place("a.html", 1, 200.0, 180.0),
            place("a.html", 0, 300.0, 180.0),
        ]);
        let show = |id: u64, place: usize, top: f32| Step::Show {
            id,
            place,
            at: at(top, 180.0),
            again: false,
        };
        let make = |place: usize, top: f32| Step::Make {
            place,
            at: at(top, 180.0),
        };
        // With no view yet, one is made for each.
        assert_eq!(
            plan(&[], &two, &open(), MOST),
            [make(0, 200.0), make(1, 300.0)]
        );
        // The view the left pane had stays with the left pane, and the
        // right one's is new.
        let left = [held(7, "a.html", 0, 1)];
        assert_eq!(
            plan(&left, &two, &open(), MOST),
            [show(7, 1, 300.0), make(0, 200.0)]
        );
        // Each stays with its own pane, whichever was made first.
        let both = [held(7, "a.html", 0, 1), held(9, "a.html", 1, 1)];
        assert_eq!(
            plan(&both, &two, &open(), MOST),
            [show(9, 0, 200.0), show(7, 1, 300.0)]
        );
        // One pane closed, and the note in the only pane there now is:
        // the view that is left goes there, though it was the other's.
        let right = [held(9, "a.html", 1, 1)];
        let one = frame(vec![place("a.html", 0, 200.0, 180.0)]);
        assert_eq!(plan(&right, &one, &open(), MOST), [show(9, 0, 200.0)]);
    }

    #[test]
    fn a_page_can_say_three_things_and_nothing_else() {
        assert_eq!(parse("height:206"), Some(Message::Height(206.0)));
        assert_eq!(parse("keys"), Some(Message::Keys));
        assert_eq!(parse("wheel:-100"), Some(Message::Wheel(-100.0)));
        assert_eq!(parse("wheel:300"), Some(Message::Wheel(300.0)));
        // (No more than a turn of the wheel can be.)
        assert_eq!(parse("wheel:999999"), Some(Message::Wheel(1200.0)));
        let refused = [
            "",
            "keys ",
            "Keys",
            "height:",
            "height:0",
            "height:-5",
            "height:1e9",
            "height:12.5",
            "height:12345678",
            "height: 12",
            "height:206;keys",
            "height:\u{ff12}\u{ff10}\u{ff16}",
            "wheel:",
            "wheel:0",
            "wheel:--1",
            "wheel:+3",
            "open:https://example.com/",
            "run:rm -rf",
            "{\"command\":\"quit\"}",
        ];
        for said in refused {
            assert_eq!(parse(said), None, "{said:?}");
        }
    }

    #[test]
    fn a_page_is_served_its_own_file_and_goes_nowhere_else() {
        // The address a page is loaded from is its own, on either system.
        assert!(own(&address(3)));
        assert!(own("folio://localhost/"));
        assert!(own("https://folio.localhost/?12"));
        assert!(own("http://folio.localhost/#top"));
        let not_its_own = [
            "",
            "folio://localhost/other.html",
            "folio://elsewhere/",
            "https://folio.localhost.example.com/",
            "https://folio.localhostile.example/",
            "https://example.com/",
            "file:///C:/Users/someone/notes/secret.md",
        ];
        for url in not_its_own {
            assert!(!own(url), "{url}");
        }
        // Under its scheme there is the page, and nothing else whatever
        // is asked for.
        assert!(serves(Some("localhost"), "/"));
        assert!(!serves(Some("localhost"), "/../../secret.md"));
        assert!(!serves(Some("localhost"), "/assets/other.html"));
        assert!(!serves(Some("elsewhere"), "/"));
        assert!(!serves(None, "/"));
        let vault = tempfile::tempdir().unwrap();
        let file = vault.path().join("run-1.html");
        std::fs::write(&file, "<p>the page</p>").unwrap();
        std::fs::write(vault.path().join("secret.md"), "a secret").unwrap();
        let asked = |url: &str| {
            let answered = answer(&file, &url.parse().unwrap());
            (
                answered.status().as_u16(),
                answered.into_body().into_owned(),
            )
        };
        assert_eq!(
            asked("folio://localhost/?3"),
            (200, b"<p>the page</p>".to_vec())
        );
        for other in [
            "folio://localhost/secret.md",
            "folio://localhost/..%2Fsecret.md",
            "folio://localhost//secret.md",
            "folio://elsewhere/",
        ] {
            assert_eq!(asked(other), (404, Vec::new()), "{other}");
        }
        // (A page whose file has gone is not there either.)
        std::fs::remove_file(&file).unwrap();
        assert_eq!(asked("folio://localhost/"), (404, Vec::new()));

        // A view may go to its own page, and to what fills a frame in it;
        // never to a file of the disk, or to anything that is no page.
        for frames in [true, false] {
            assert!(may_go(&address(1), frames));
            assert!(may_go("about:blank", frames));
            assert!(may_go("about:srcdoc", frames));
            assert!(may_go("data:text/html,a frame", frames));
            for url in [
                "file:///etc/passwd",
                "FILE:///C:/Windows/win.ini",
                "folio://localhost/other.html",
                "javascript:alert(1)",
                "ms-settings:privacy",
                "ftp://example.com/",
            ] {
                assert!(!may_go(url, frames), "{url}");
            }
        }
        // The web is for a frame, where the system tells of frames the
        // way it tells of the page; where it tells only of the page, the
        // page does not go there.
        assert!(may_go("https://example.com/map", true));
        assert!(may_go("HTTP://example.com/map", true));
        assert!(!may_go("https://example.com/map", false));
    }

    #[test]
    fn only_an_address_of_the_web_is_given_to_the_browser() {
        let web = "https://example.com/a/b?c=d&e=%20f#g";
        assert_eq!(link(web), Some(web));
        assert!(link("HTTP://Example.com/").is_some());
        let long = format!("https://example.com/{}", "a".repeat(2000));
        let refused = [
            "",
            "example.com",
            "file:///C:/Windows/System32/calc.exe",
            "C:\\Windows\\System32\\calc.exe",
            "javascript:alert(1)",
            "ms-msdt:/id",
            "folio://localhost/",
            "https://example.com/\" & calc & \"",
            "https://example.com/a b",
            "https://example.com/a\tb",
            "https://example.com/a\nb",
            "https://example.com/^x|y",
            "https://example.com/<x>",
            "https://example.com/\u{e9}",
            long.as_str(),
        ];
        for url in refused {
            assert_eq!(link(url), None, "{url:?}");
        }
        // (And what is given to the browser is given whole or not at all.)
        assert!(!browse(Path::new("file:///C:/Windows/System32/calc.exe")));
    }

    #[test]
    fn a_page_starts_in_the_colours_of_the_note() {
        let look = look();
        let rules = style(&look);
        assert!(rules.contains("color-scheme:dark"), "{rules}");
        assert!(
            rules.contains("background:#1f2126;color:#d4d4ce"),
            "{rules}"
        );
        assert!(rules.contains("font:15px/"), "{rules}");
        // Nothing in them can end the string they are written in.
        assert!(!rules.contains(['\'', '\\', '\n']), "{rules}");
        let script = script(&look);
        assert!(script.contains(&rules) && !script.contains("STYLE"));
        let light = Look {
            light: true,
            ..look
        };
        assert!(style(&light).contains("color-scheme:light"));
        // How a page is told how it stands.
        assert_eq!(
            telling((true, false, 12.5), true),
            "window.__folio&&window.__folio(true,false,12.50,true)"
        );
    }

    fn look() -> Look {
        Look {
            light: false,
            background: [31, 33, 38],
            text: [212, 212, 206],
            accent: [126, 178, 250],
            rule: [58, 61, 70],
            band: [42, 44, 48],
            size: 15.0,
        }
    }

    /// What was asked of the views, in order.
    #[derive(Clone, Default)]
    struct Log(Rc<RefCell<Vec<String>>>);

    impl Log {
        fn note(&self, what: String) {
            self.0.borrow_mut().push(what);
        }

        fn take(&self) -> Vec<String> {
            std::mem::take(&mut *self.0.borrow_mut())
        }
    }

    /// A view that notes what is asked of it.
    struct Noted {
        id: u64,
        log: Log,
    }

    impl Surface for Noted {
        fn place(&self, at: &Seen) {
            let Seen {
                x,
                y,
                width,
                height,
                ..
            } = at;
            self.log
                .note(format!("{} at {x},{y} {width}x{height}", self.id));
        }

        fn show(&self, shown: bool) {
            let how = if shown { "in sight" } else { "out of sight" };
            self.log.note(format!("{} {how}", self.id));
        }

        fn load(&self, run: u64) {
            self.log.note(format!("{} loads run {run}", self.id));
        }

        fn tell(&self, script: &str, heard: bool) {
            let told = script.trim_start_matches("window.__folio&&window.__folio");
            let heard = if heard { ", to say when heard" } else { "" };
            self.log.note(format!("{} told {told}{heard}", self.id));
        }

        fn focus(&self) {
            self.log.note(format!("{} given the keys", self.id));
        }

        fn unfocus(&self) {
            self.log
                .note(format!("{} keys back to the window", self.id));
        }
    }

    impl Drop for Noted {
        fn drop(&mut self) {
            self.log.note(format!("{} gone", self.id));
        }
    }

    /// Something that makes such views, or cannot make any.
    struct Noting {
        log: Log,
        cannot: Option<&'static str>,
    }

    impl Host for Noting {
        type Surface = Noted;

        fn make(&mut self, making: Making<'_>) -> Result<Noted, String> {
            if let Some(why) = self.cannot {
                return Err(why.to_owned());
            }
            let Seen {
                x,
                y,
                width,
                height,
                ..
            } = making.at;
            let file = making
                .file
                .strip_prefix("vault")
                .expect("a file of the vault");
            let (id, run) = (making.id, making.run);
            self.log.note(format!(
                "{id} made of {} run {run} at {x},{y} {width}x{height}",
                file.display()
            ));
            Ok(Noted {
                id,
                log: self.log.clone(),
            })
        }
    }

    /// Views that note what is asked of them, and a frame brought to them.
    struct Tried {
        views: Views<Noting>,
        log: Log,
    }

    impl Tried {
        fn new(cannot: Option<&'static str>) -> Self {
            let log = Log::default();
            let host = Noting {
                log: log.clone(),
                cannot,
            };
            Tried {
                views: Views::new(host, Arc::new(|| {})),
                log,
            }
        }

        /// Arrange a frame, and say what was asked of the views for it.
        fn arrange(&mut self, frame: &Frame, keys: Option<&str>) -> Vec<String> {
            self.views
                .arrange(frame, &open(), Path::new("vault"), &look(), keys);
            self.log.take()
        }

        /// Have something happen in a view, and take it in.
        fn happen(&mut self, id: u64, event: Event) -> (Vec<Effect>, Vec<String>) {
            self.views.events.send(id, event);
            (self.views.pump(Instant::now()), self.log.take())
        }
    }

    #[test]
    fn views_are_made_moved_put_out_of_sight_and_let_go() {
        let mut tried = Tried::new(None);
        let room = |top: f32| frame(vec![place("a.html", 0, top, 180.0)]);
        // A page comes into view: its view is made where its room is, and
        // the page told how it stands.
        assert_eq!(
            tried.arrange(&room(200.0), None),
            [
                "1 made of a.html run 1 at 150,200 700x180",
                "1 told (false,true,0.00,false)"
            ]
        );
        // The note moves: the view moves with it, and nothing else.
        assert_eq!(tried.arrange(&room(120.0), None), ["1 at 150,120 700x180"]);
        assert!(tried.arrange(&room(120.0), None).is_empty());
        // Part of it goes off the top of the pane: the view is what is
        // left, and the page is told how much of its top is cut off.
        assert_eq!(
            tried.arrange(&room(-60.0), None),
            ["1 at 150,40 700x80", "1 told (false,true,100.00,false)"]
        );
        // A menu comes up: out of sight. And goes: back where it was;
        // and, all of it being in view again, asked how tall it is.
        let mut covered = room(120.0);
        covered.covered = true;
        assert_eq!(tried.arrange(&covered, None), ["1 out of sight"]);
        assert!(tried.arrange(&covered, None).is_empty());
        assert_eq!(
            tried.arrange(&room(120.0), None),
            [
                "1 at 150,120 700x180",
                "1 in sight",
                "1 told (false,true,0.00,true)"
            ]
        );
        // A page that is taller than its room is told that it scrolls.
        let mut tall = room(120.0);
        tall.places[0].scrolls = true;
        assert_eq!(
            tried.arrange(&tall, None),
            ["1 told (false,false,0.00,false)"]
        );
        // The block is run again: its page is loaded afresh.
        let mut again = room(120.0);
        again.places[0].run = 2;
        assert_eq!(
            tried.arrange(&again, None),
            ["1 loads run 2", "1 told (false,true,0.00,false)"]
        );
        // In other colours, the views are made again.
        let light = Look {
            light: true,
            ..look()
        };
        let (open, root) = (open(), Path::new("vault"));
        tried.views.arrange(&again, &open, root, &light, None);
        assert_eq!(
            tried.log.take(),
            [
                "1 gone",
                "2 made of a.html run 2 at 150,120 700x180",
                "2 told (false,true,0.00,false)"
            ]
        );
        tried.views.look = Some(look());
        // The output is cleared: the view goes.
        let mut cleared = frame(Vec::new());
        cleared.pages.clear();
        assert_eq!(tried.arrange(&cleared, None), ["2 out of sight", "2 gone"]);
        assert!(tried.views.is_empty());
    }

    #[test]
    fn the_keys_go_to_a_page_that_is_asked_and_come_back_from_it() {
        let mut tried = Tried::new(None);
        let room = frame(vec![place("a.html", 0, 200.0, 180.0)]);
        tried.arrange(&room, None);
        // The page is to have the keys: it is told so, and to say when it
        // has heard. It is given them then, and not before.
        assert_eq!(
            tried.arrange(&room, Some("a.html")),
            ["1 told (true,true,0.00,false), to say when heard"]
        );
        assert!(tried.arrange(&room, Some("a.html")).is_empty());
        assert_eq!(
            tried.happen(1, Event::Heard),
            (Vec::new(), vec!["1 given the keys".to_owned()])
        );
        // The window is come back to from another program: the keys the
        // system gives it go on to the page.
        tried.views.refocus();
        assert_eq!(tried.log.take(), ["1 given the keys"]);
        // Ctrl-\ and then Ctrl-N in the page: it says so, the keys go
        // back to the window, and the workspace is told.
        assert_eq!(
            tried.happen(1, Event::Said(Message::Keys)),
            (
                vec![Effect::Leave],
                vec!["1 keys back to the window".to_owned()]
            )
        );
        assert_eq!(
            tried.arrange(&room, None),
            ["1 told (false,true,0.00,false)"]
        );
        // A click in a page that was not asked: it says so the same way,
        // and the keys go back; there is nothing for the workspace in it.
        assert_eq!(
            tried.happen(1, Event::Said(Message::Keys)),
            (Vec::new(), vec!["1 keys back to the window".to_owned()])
        );
        // The keys taken back here (a click on the note): the page that
        // had them is told, and the window has them.
        tried.arrange(&room, Some("a.html"));
        tried.happen(1, Event::Heard);
        assert_eq!(
            tried.arrange(&room, None),
            [
                "1 keys back to the window",
                "1 told (false,true,0.00,false)"
            ]
        );
        // A page with the keys that goes out of sight gives them to the
        // window first; and has them again when it is back.
        tried.arrange(&room, Some("a.html"));
        tried.happen(1, Event::Heard);
        let mut covered = room.clone();
        covered.covered = true;
        assert_eq!(
            tried.arrange(&covered, Some("a.html")),
            ["1 keys back to the window", "1 out of sight"]
        );
        let back = tried.arrange(&room, Some("a.html"));
        assert_eq!(back[..2], ["1 at 150,200 700x180", "1 in sight"]);
        assert_eq!(
            tried.happen(1, Event::Heard).1,
            ["1 given the keys"],
            "{back:?}"
        );
        // Of two panes showing the page, it is the one in the pane with
        // the keys that has them.
        let mut tried = Tried::new(None);
        let two = frame(vec![
            place("a.html", 1, 200.0, 180.0),
            place("a.html", 0, 300.0, 180.0),
        ]);
        tried.arrange(&two, None);
        assert_eq!(
            tried.arrange(&two, Some("a.html")),
            ["2 told (true,true,0.00,false), to say when heard"]
        );
    }

    #[test]
    fn a_page_says_how_tall_it_is_and_the_wheel_over_it_moves_the_note() {
        let mut tried = Tried::new(None);
        let room = |top: f32| frame(vec![place("a.html", 0, top, 180.0)]);
        tried.arrange(&room(200.0), None);
        let tall = |tall: f32| Effect::Height {
            page: "a.html".to_owned(),
            pane: 0,
            tall,
        };
        // What it says is news once.
        let said = Event::Said(Message::Height(206.0));
        assert_eq!(tried.happen(1, said.clone()).0, [tall(206.0)]);
        assert!(tried.happen(1, said).0.is_empty());
        // With part of it out of view it is not listened to: a page that
        // is as tall as its view would grow shorter and shorter. (Unless
        // it is taller than its room, which is no such page.)
        tried.arrange(&room(-60.0), None);
        let said = Event::Said(Message::Height(80.0));
        assert!(tried.happen(1, said).0.is_empty());
        let said = Event::Said(Message::Height(300.0));
        assert_eq!(tried.happen(1, said).0, [tall(300.0)]);
        // And it is asked again when all of it is back.
        assert_eq!(
            tried.arrange(&room(200.0), None),
            ["1 at 150,200 700x180", "1 told (false,true,0.00,true)"]
        );
        let said = Event::Said(Message::Height(240.0));
        assert_eq!(tried.happen(1, said).0, [tall(240.0)]);
        // A page that has been loaded is told again how it stands.
        tried.happen(1, Event::Loaded(address(1)));
        assert_eq!(
            tried.arrange(&room(200.0), None),
            ["1 told (false,true,0.00,false)"]
        );

        // The wheel over a page with nowhere to scroll: a notch of it is
        // three lines of the note, in the pane the page is in.
        let turned = Event::Said(Message::Wheel(100.0));
        let moved = Effect::Wheel {
            keys: true,
            lines: 3.0,
        };
        assert_eq!(tried.happen(1, turned).0, [moved]);
        let mut other = Tried::new(None);
        other.arrange(&frame(vec![place("a.html", 1, 200.0, 180.0)]), None);
        let turned = Event::Said(Message::Wheel(-50.0));
        let moved = Effect::Wheel {
            keys: false,
            lines: -1.5,
        };
        assert_eq!(other.happen(1, turned).0, [moved]);
        // (What a view that is gone had to say is nothing.)
        assert!(other.happen(5, Event::Said(Message::Keys)).0.is_empty());
    }

    #[test]
    fn a_link_followed_in_a_page_is_sent_to_the_browser() {
        let mut tried = Tried::new(None);
        tried.arrange(&frame(vec![place("a.html", 0, 200.0, 180.0)]), None);
        // (No browser is brought up by a test: what would have been shown
        // in one is noted.)
        let opened: Arc<Mutex<Vec<PathBuf>>> = Arc::default();
        let noted = opened.clone();
        tried.views.set_opener(Arc::new(move |url: &Path| {
            noted.lock().unwrap().push(url.to_path_buf());
            true
        }));
        let start = Instant::now();
        let mut follow = |url: &str, after: u64| {
            tried.views.events.send(1, Event::Link(url.to_owned()));
            tried.views.pump(start + Duration::from_millis(after))
        };
        assert_eq!(
            follow("https://example.com/docs", 0),
            [Effect::Opened(true)]
        );
        // What is no address of the web is not sent.
        assert!(follow("file:///C:/Windows/System32/calc.exe", 5000).is_empty());
        assert!(follow("https://example.com/\" & calc", 5000).is_empty());
        // Nor are links sent in a stream: one, and then no more for a
        // moment.
        assert_eq!(
            follow("https://example.com/1", 10_000),
            [Effect::Opened(true)]
        );
        assert!(follow("https://example.com/2", 10_200).is_empty());
        assert_eq!(
            follow("https://example.com/3", 11_500),
            [Effect::Opened(true)]
        );
        let urls: Vec<String> = (opened.lock().unwrap().iter())
            .map(|url| url.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            urls,
            [
                "https://example.com/docs",
                "https://example.com/1",
                "https://example.com/3"
            ]
        );
        // And a view that has got to somewhere that is not its page is
        // put back on its page; on its page, it is left there.
        tried.log.take();
        let strayed = Event::Loaded("https://example.com/".to_owned());
        assert_eq!(tried.happen(1, strayed.clone()).1, ["1 loads run 1"]);
        assert!(tried.happen(1, Event::Loaded(address(1))).1.is_empty());
        // (One that will not stay on its page is not loaded for ever.)
        for _ in 0..3 {
            assert_eq!(tried.happen(1, strayed.clone()).1, ["1 loads run 1"]);
        }
        assert!(tried.happen(1, strayed).1.is_empty());
    }

    #[test]
    fn where_no_view_can_be_made_there_are_none_and_it_is_said_why() {
        let mut tried = Tried::new(Some("no web view on this machine"));
        let room = frame(vec![
            place("a.html", 0, 200.0, 180.0),
            place("b.html", 0, 400.0, 100.0),
        ]);
        assert!(tried.arrange(&room, Some("a.html")).is_empty());
        assert_eq!(tried.views.refused(), Some("no web view on this machine"));
        assert!(tried.views.is_empty());
        // And none is tried for again.
        tried.views.host.cannot = None;
        assert!(tried.arrange(&room, None).is_empty());
        assert!(tried.views.is_empty());
    }
}
