//! The setup screen: installed browsers on the left, the selected one's state and fixes on the right.
//! A worker thread rescans every 2 s (and on demand); the screen only redraws when something changed.

use crate::setup::{self, BrowserState, Ext, Level, Manifest, RegisterError, Scan, Status};
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::{
    DefaultTerminal, Frame,
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Padding, Paragraph},
};
use std::cell::Cell;
use std::io;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

/// Narrower than this, the browser list sits above the details instead of beside them.
const WIDE: u16 = 72;
/// Lines a PgUp or PgDn moves the detail pane.
const PAGE: usize = 5;
const NOTE_FOR: Duration = Duration::from_secs(8);

pub fn run() -> io::Result<()> {
    let (scan_tx, scan_rx) = mpsc::channel();
    let (poke_tx, poke_rx) = mpsc::channel::<()>();
    std::thread::spawn(move || {
        while scan_tx.send(setup::scan()).is_ok() {
            if poke_rx.recv_timeout(Duration::from_secs(2)) == Err(RecvTimeoutError::Disconnected) {
                break;
            }
        }
    });
    let mut term = ratatui::init();
    let result = event_loop(&mut term, scan_rx, poke_tx);
    ratatui::restore();
    result
}

fn event_loop(term: &mut DefaultTerminal, scans: Receiver<Scan>, poke: Sender<()>) -> io::Result<()> {
    let mut app = App::new();
    let mut dirty = true;
    loop {
        if dirty {
            term.draw(|f| draw(f, &app))?;
            dirty = false;
        }
        if event::poll(Duration::from_millis(150))? {
            match event::read()? {
                Event::Key(k) if k.kind == KeyEventKind::Press => {
                    match app.key(k) {
                        Flow::Quit => return Ok(()),
                        Flow::Rescan => {
                            let _ = poke.send(());
                        }
                        Flow::Stay => {}
                    }
                    dirty = true;
                }
                Event::Resize(..) => dirty = true,
                _ => {}
            }
        }
        while let Ok(s) = scans.try_recv() {
            dirty |= app.set_scan(s);
        }
        dirty |= app.expire_note();
    }
}

#[derive(Debug, PartialEq)]
pub enum Flow {
    Stay,
    Rescan,
    Quit,
}

#[derive(Clone, Copy, PartialEq)]
enum Tone {
    Good,
    Warn,
    Bad,
}

enum Overlay {
    Help,
    Steps { browser: String, lines: Vec<String>, reload: Option<String> },
}

pub struct App {
    scan: Option<Scan>,
    sel: usize,
    overlay: Option<Overlay>,
    note: Option<(Tone, String, Instant)>,
    /// Waiting for y: replace this host entry, which was in this state when we asked.
    confirm: Option<(PathBuf, Manifest)>,
    /// How far the detail pane is scrolled, and the furthest it can go (known after drawing).
    scroll: usize,
    max_scroll: Cell<usize>,
    me: Result<PathBuf, String>,
}

impl App {
    pub fn new() -> App {
        App { scan: None, sel: 0, overlay: None, note: None, confirm: None, scroll: 0, max_scroll: Cell::new(0), me: setup::this_binary() }
    }

    /// True when the screen changes.
    fn set_scan(&mut self, s: Scan) -> bool {
        let changed = self.scan.as_ref() != Some(&s);
        self.scan = Some(s);
        changed
    }

    fn expire_note(&mut self) -> bool {
        let old = self.note.as_ref().is_some_and(|n| n.2.elapsed() > NOTE_FOR) && self.confirm.is_none();
        if old {
            self.note = None;
        }
        old
    }

    fn browsers(&self) -> &[BrowserState] {
        self.scan.as_ref().map_or(&[], |s| &s.browsers)
    }

    fn selected(&self) -> Option<&BrowserState> {
        self.browsers().get(self.sel.min(self.browsers().len().saturating_sub(1)))
    }

    fn say(&mut self, tone: Tone, text: impl Into<String>) {
        self.note = Some((tone, text.into(), Instant::now()));
    }

    pub fn key(&mut self, k: KeyEvent) -> Flow {
        let code = k.code;
        if code == KeyCode::Char('c') && k.modifiers.contains(KeyModifiers::CONTROL) {
            return Flow::Quit;
        }
        if let Some((path, was)) = self.confirm.take() {
            self.note = None;
            return if code == KeyCode::Char('y') { self.replace(&path, &was) } else { Flow::Stay };
        }
        if self.overlay.take().is_some() {
            return Flow::Stay;
        }
        let n = self.browsers().len();
        match code {
            KeyCode::Char('q') | KeyCode::Esc => return Flow::Quit,
            KeyCode::Down | KeyCode::Char('j') if n > 0 => self.select((self.sel + 1).min(n - 1)),
            KeyCode::Up | KeyCode::Char('k') => self.select(self.sel.saturating_sub(1)),
            KeyCode::PageDown => self.scroll = (self.scroll + PAGE).min(self.max_scroll.get()),
            KeyCode::PageUp => self.scroll = self.scroll.saturating_sub(PAGE),
            KeyCode::Char('?') => self.overlay = Some(Overlay::Help),
            KeyCode::Char('r') => return self.register(),
            KeyCode::Char('e') => self.steps(),
            KeyCode::Char('o') => self.open(),
            _ => {}
        }
        Flow::Stay
    }

    fn select(&mut self, i: usize) {
        if i != self.sel {
            self.sel = i;
            self.scroll = 0;
        }
    }

    fn register(&mut self) -> Flow {
        let Some(b) = self.selected().cloned() else { return Flow::Stay };
        if let Some(why) = &b.unsupported {
            self.say(Tone::Warn, why.clone());
            return Flow::Stay;
        }
        let me = match &self.me {
            Ok(me) => me.clone(),
            Err(e) => {
                let e = format!("abu {e}: run abu from its installed path");
                self.say(Tone::Bad, e);
                return Flow::Stay;
            }
        };
        match setup::register(&b.manifest_path, &me, false) {
            Ok(()) => {
                self.say(Tone::Good, format!("Registered: {} can start abu now", b.name()));
                return Flow::Rescan;
            }
            Err(RegisterError::Foreign(m)) => {
                self.say(Tone::Warn, format!("Replace it with this abu? (y/n)  {}", RegisterError::Foreign(m.clone())));
                self.confirm = Some((b.manifest_path, m));
            }
            Err(e) => self.say(Tone::Bad, e.to_string()),
        }
        Flow::Stay
    }

    /// The user said y: replace the host entry, if it is still what they were asked about.
    fn replace(&mut self, path: &Path, was: &Manifest) -> Flow {
        let Ok(me) = self.me.clone() else { return Flow::Stay };
        if setup::manifest_state(path, &me) != *was {
            self.say(Tone::Warn, "That host entry changed while you were deciding, so nothing was replaced. Press r to look again.");
            return Flow::Stay;
        }
        match setup::register(path, &me, true) {
            Ok(()) => {
                self.say(Tone::Good, "Replaced: the browser starts this abu now");
                Flow::Rescan
            }
            Err(e) => {
                self.say(Tone::Bad, e.to_string());
                Flow::Stay
            }
        }
    }

    fn steps(&mut self) {
        let (Some(b), Some(s)) = (self.selected(), &self.scan) else { return };
        let (title, dir, browser) = (b.title(), s.ext_dir.clone(), b.clone());
        match setup::unpack(&dir) {
            Ok(changed) => {
                let reload = setup::reload_hint(changed, &[&browser]);
                self.overlay = Some(Overlay::Steps { browser: title, lines: setup::load_steps(&dir), reload });
            }
            Err(e) => self.say(Tone::Bad, format!("Can't unpack the extension: {e}")),
        }
    }

    fn open(&mut self) {
        let Some(b) = self.selected() else { return };
        let name = b.name();
        let Some(cmd) = b.command.clone() else {
            self.say(Tone::Warn, format!("abu can't find the command that starts {name}"));
            return;
        };
        let child = std::process::Command::new(&cmd)
            .arg("chrome://extensions")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .process_group(0)
            .spawn();
        match child {
            Ok(mut c) => {
                std::thread::spawn(move || {
                    let _ = c.wait();
                });
                self.say(Tone::Good, format!("Asked {name} to open chrome://extensions"));
            }
            Err(e) => self.say(Tone::Bad, format!("Can't start {cmd}: {e}")),
        }
    }
}

// ---- text helpers ----

fn len(s: &str) -> usize {
    s.chars().count()
}

/// `s` cut to `w` characters, with an ellipsis where it was cut.
fn fit(s: &str, w: usize) -> String {
    if len(s) <= w {
        s.into()
    } else {
        s.chars().take(w.saturating_sub(1)).chain(w.checked_sub(1).map(|_| '…')).collect()
    }
}

/// Like `fit`, keeping the end (for paths).
fn fit_left(s: &str, w: usize) -> String {
    if len(s) <= w {
        return s.into();
    }
    let keep = w.saturating_sub(1);
    w.checked_sub(1).map(|_| '…').into_iter().chain(s.chars().skip(len(s) - keep)).collect()
}

/// Word wrap; a word longer than the line is broken.
fn wrap(text: &str, w: usize) -> Vec<String> {
    let w = w.max(1);
    let mut out: Vec<String> = vec![];
    let mut cur = String::new();
    for word in text.split_whitespace() {
        let mut word = word.to_owned();
        while len(&word) > w {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            out.push(word.chars().take(w).collect());
            word = word.chars().skip(w).collect();
        }
        if !cur.is_empty() && len(&cur) + 1 + len(&word) > w {
            out.push(std::mem::take(&mut cur));
        }
        if !cur.is_empty() {
            cur.push(' ');
        }
        cur.push_str(&word);
    }
    if !cur.is_empty() || out.is_empty() {
        out.push(cur);
    }
    out
}

fn bold() -> Style {
    Style::new().add_modifier(Modifier::BOLD)
}
fn dim() -> Style {
    Style::new().add_modifier(Modifier::DIM)
}
fn color(c: Color) -> Style {
    Style::new().fg(c)
}
fn tone(t: Tone) -> Style {
    color(match t {
        Tone::Good => Color::Green,
        Tone::Warn => Color::Yellow,
        Tone::Bad => Color::Red,
    })
}

fn status_style(s: Status) -> Style {
    match s {
        Status::Connected => color(Color::Green),
        Status::Ready => Style::new(),
        Status::NeedsSetup => color(Color::Yellow),
        Status::Error => color(Color::Red),
        Status::Unsupported => dim(),
    }
}

fn level_style(l: Level) -> Style {
    match l {
        Level::Error => color(Color::Red),
        Level::Action => color(Color::Yellow),
        Level::Info => Style::new(),
    }
}

/// A label, then wrapped text hanging under it.
fn hang(label: &str, text: &str, w: usize, style: Style) -> Vec<Line<'static>> {
    const COL: usize = 13;
    wrap(text, w.saturating_sub(COL))
        .into_iter()
        .enumerate()
        .map(|(i, l)| {
            let head = if i == 0 { format!("{label:<COL$}") } else { " ".repeat(COL) };
            Line::from(vec![Span::styled(head, dim()), Span::styled(l, style)])
        })
        .collect()
}

// ---- drawing ----

pub fn draw(f: &mut Frame, app: &App) {
    let area = f.area();
    let note_h = u16::from(app.note.is_some());
    let [head, body, note, keys] =
        Layout::vertical([Constraint::Length(1), Constraint::Min(0), Constraint::Length(note_h), Constraint::Length(1)]).areas(area);
    f.render_widget(Paragraph::new(header(app, head.width as usize)), head);
    draw_body(f, app, body);
    if let Some((t, text, _)) = &app.note {
        f.render_widget(Paragraph::new(Line::styled(format!(" {text}"), tone(*t))), note);
    }
    f.render_widget(Paragraph::new(key_line(app, area.width)), keys);
    match &app.overlay {
        Some(Overlay::Help) => popup(f, area, "Keys", &help_lines()),
        Some(Overlay::Steps { browser, lines, reload }) => {
            let mut body: Vec<String> = lines.iter().enumerate().map(|(i, l)| format!("{}. {l}", i + 1)).collect();
            body.push("Do this once in each profile you want agents to use.".into());
            body.extend(reload.clone());
            popup(f, area, &format!("Load the extension in {browser}"), &body)
        }
        None => {}
    }
}

fn header(app: &App, w: usize) -> Line<'static> {
    let left = " abu setup";
    let (right, style) = match &app.scan {
        None => (String::new(), Style::new()),
        Some(s) => match s.connected() {
            0 => ("Nothing connected yet".to_owned(), dim()),
            1 => ("1 profile connected".to_owned(), color(Color::Green)),
            n => (format!("{n} profiles connected"), color(Color::Green)),
        },
    };
    let pad = w.saturating_sub(len(left) + len(&right) + 1);
    if right.is_empty() || pad < 2 {
        return Line::styled(left, bold());
    }
    Line::from(vec![Span::styled(left, bold()), Span::raw(" ".repeat(pad)), Span::styled(right, style)])
}

fn key_line(app: &App, w: u16) -> Line<'static> {
    let keys: &[(&str, &str)] = if app.confirm.is_some() {
        &[("y", "replace"), ("n", "keep it")]
    } else if app.browsers().is_empty() && app.overlay.is_none() {
        &[("?", "help"), ("q", "quit")]
    } else if app.overlay.is_some() {
        &[("Esc", "close")]
    } else if app.max_scroll.get() > 0 && w >= 78 {
        &[("↑↓", "select"), ("PgUp/PgDn", "scroll"), ("r", "register"), ("e", "how to load"), ("o", "open"), ("?", "help"), ("q", "quit")]
    } else if w >= 78 {
        &[("↑↓", "select"), ("r", "register"), ("e", "how to load"), ("o", "open extensions page"), ("?", "help"), ("q", "quit")]
    } else {
        &[("↑↓", "select"), ("r", "register"), ("e", "steps"), ("o", "open"), ("?", "help"), ("q", "quit")]
    };
    let mut spans = vec![Span::raw(" ")];
    for (k, d) in keys {
        spans.push(Span::styled(*k, bold()));
        spans.push(Span::styled(format!(" {d}  "), dim()));
    }
    Line::from(spans)
}

fn draw_body(f: &mut Frame, app: &App, area: Rect) {
    let Some(scan) = &app.scan else {
        return f.render_widget(Paragraph::new(Line::styled("  Looking for Chromium browsers...", dim())), area);
    };
    if scan.browsers.is_empty() {
        let mut text = vec![Line::styled("No Chromium browser found", bold()), Line::raw("")];
        let how = "abu works with Brave, Chrome, Chromium, Edge, Vivaldi and Helium. Install one and this screen picks it up by itself.";
        text.extend(wrap(how, (area.width as usize).saturating_sub(4)).into_iter().map(Line::from));
        return f.render_widget(Paragraph::new(text), Rect { x: area.x + 2, width: area.width.saturating_sub(2), ..area });
    }
    let sel = app.sel.min(scan.browsers.len() - 1);
    let rows = |w: usize| -> Vec<Line<'static>> { list_lines(scan, sel, w) };
    let (list, detail) = if area.width >= WIDE {
        // Sized for the longest status word so the divider doesn't move when a status changes.
        let want = scan.browsers.iter().map(|b| len(&b.title())).max().unwrap_or(0) + 2 + 2 + len(Status::NeedsSetup.label());
        let lw = (want as u16 + 2).clamp(20, 32);
        let [l, d] = Layout::horizontal([Constraint::Length(lw), Constraint::Min(0)]).areas(area);
        let divider = Block::new().borders(Borders::RIGHT).border_style(dim());
        let inner = divider.inner(l);
        f.render_widget(divider, l);
        (inner, Rect { x: d.x + 2, width: d.width.saturating_sub(3), ..d })
    } else {
        let h = (scan.browsers.len() as u16).min(4).min(area.height / 3).max(1);
        let [l, rule, d] = Layout::vertical([Constraint::Length(h), Constraint::Length(1), Constraint::Min(0)]).areas(area);
        f.render_widget(Paragraph::new(Line::styled("─".repeat(area.width as usize), dim())), rule);
        (l, Rect { x: d.x + 1, width: d.width.saturating_sub(2), ..d })
    };
    let all = rows(list.width as usize);
    let start = (sel + 1).saturating_sub(list.height as usize);
    f.render_widget(Paragraph::new(all.into_iter().skip(start).collect::<Vec<_>>()), list);
    let lines = detail_lines(scan, &scan.browsers[sel], detail.width as usize, detail.height as usize);
    let max = lines.len().saturating_sub(detail.height as usize);
    app.max_scroll.set(max);
    let shown: Vec<_> = lines.into_iter().skip(app.scroll.min(max)).collect();
    f.render_widget(Paragraph::new(shown), detail);
}

fn list_lines(scan: &Scan, sel: usize, w: usize) -> Vec<Line<'static>> {
    scan.browsers
        .iter()
        .enumerate()
        .map(|(i, b)| {
            let st = b.status(&scan.ext_dir);
            let word = st.label();
            let name_w = w.saturating_sub(2 + 2 + len(word));
            let name = fit(&b.title(), name_w.max(3));
            let pad = w.saturating_sub(2 + len(&name) + len(word) + 1);
            let name_style = if i == sel { bold() } else { Style::new() };
            Line::from(vec![
                Span::styled(if i == sel { "> " } else { "  " }, bold()),
                Span::styled(name, name_style),
                Span::raw(" ".repeat(pad)),
                Span::styled(word, status_style(st)),
            ])
        })
        .collect()
}

fn manifest_style(m: &Manifest) -> Style {
    match m {
        Manifest::Ok => color(Color::Green),
        Manifest::Missing | Manifest::Outdated => color(Color::Yellow),
        Manifest::Elsewhere(_) | Manifest::Unreadable(_) => color(Color::Red),
    }
}

/// The selected browser's page: what it is, what to do, then its profiles. All of it; the pane scrolls.
fn detail_lines(scan: &Scan, b: &BrowserState, w: usize, h: usize) -> Vec<Line<'static>> {
    let title = vec![Line::styled(b.title(), bold())];

    let mut facts = vec![Line::from(vec![
        Span::styled(format!("{:<13}", "Data folder"), dim()),
        Span::raw(fit_left(&setup::tilde(&b.user_data_dir), w.saturating_sub(13))),
    ])];
    if b.unsupported.is_none() {
        facts.extend(hang("Host", b.manifest.label(), w, manifest_style(&b.manifest)));
    }

    let mut problems = b.problems(&scan.ext_dir);
    problems.extend(scan.general_problems().into_iter().filter(|p| b.unsupported.is_none() || p.level == Level::Error));
    let mut todo = vec![];
    if problems.is_empty() {
        todo.push(Line::styled("All set: nothing to fix.", color(Color::Green)));
    } else {
        let heading = if problems.iter().any(|p| p.level != Level::Info) { "To do" } else { "Good to know" };
        todo.push(Line::styled(heading, bold()));
    }
    for p in &problems {
        let mark = match p.level {
            Level::Error => "x ",
            Level::Action => "! ",
            Level::Info => "- ",
        };
        for (i, l) in wrap(&p.text, w.saturating_sub(2)).into_iter().enumerate() {
            todo.push(Line::from(vec![Span::styled(if i == 0 { mark } else { "  " }, level_style(p.level)), Span::raw(l)]));
        }
        for l in wrap(&p.fix, w.saturating_sub(2)).into_iter().filter(|l| !l.is_empty()) {
            todo.push(Line::styled(format!("  {l}"), dim()));
        }
    }

    let mut profiles = vec![];
    if b.unsupported.is_none() {
        let heading = if b.profiles.is_empty() { "Profiles".to_owned() } else { format!("Profiles ({})", b.profiles.len()) };
        profiles.push(Line::styled(heading, bold()));
        if b.profiles.is_empty() {
            profiles.push(Line::styled(format!("Start {} once and its profiles show up here.", b.name()), dim()));
        }
    }
    profiles.extend(b.profiles.iter().map(|p| profile_row(p, w)));
    let used = title.len() + facts.len() + profiles.len() + todo.len();
    let gaps = used + 3 <= h; // blank lines between sections, when everything fits

    let mut out = title;
    for section in [facts, todo, profiles] {
        if gaps {
            out.push(Line::raw(""));
        }
        out.extend(section);
    }
    out
}

fn profile_row(p: &setup::ProfileState, w: usize) -> Line<'static> {
    let state = p.label();
    let style = match (p.connected, p.ext) {
        (true, _) => color(Color::Green),
        (_, Ext::On { .. }) => Style::new(),
        _ => color(Color::Yellow),
    };
    let left = w.saturating_sub(2 + len(state) + 2).max(6).min(w.saturating_sub(2));
    let name = fit(&p.profile.name, left);
    let rest = left.saturating_sub(len(&name) + 2);
    let email = if rest >= 4 && !p.profile.email.is_empty() { fit(&p.profile.email, rest) } else { String::new() };
    let used = len(&name) + if email.is_empty() { 0 } else { 2 + len(&email) };
    Line::from(vec![
        Span::raw("  "),
        Span::styled(name, bold()),
        Span::styled(if email.is_empty() { String::new() } else { format!("  {email}") }, dim()),
        Span::raw(" ".repeat(left.saturating_sub(used) + 2)),
        Span::styled(state, style),
    ])
}

fn help_lines() -> Vec<String> {
    [
        "Up, Down, j, k   Choose a browser",
        "r   Let the browser start abu",
        "e   Unpack the extension and show how to load it",
        "o   Open chrome://extensions in the browser",
        "?   Show this help",
        "q, Esc   Quit",
        "",
        "This screen checks again every 2 seconds.",
    ]
    .map(String::from)
    .to_vec()
}

/// A bordered box in the middle of the screen.
fn popup(f: &mut Frame, area: Rect, title: &str, text: &[String]) {
    let w = area.width.saturating_sub(4).min(64);
    let inner = (w as usize).saturating_sub(4); // borders and one column of padding each side
    let lines: Vec<Line<'static>> = text
        .iter()
        .flat_map(|t| {
            let hanging = t.split_once(". ").filter(|(n, _)| n.len() == 1 && n.chars().all(|c| c.is_ascii_digit())).map(|_| 3);
            let wrapped = if len(t) <= inner { vec![t.clone()] } else { wrap(t, inner.saturating_sub(hanging.unwrap_or(0))) };
            wrapped.into_iter().enumerate().map(move |(i, l)| Line::raw(if i > 0 && hanging.is_some() { format!("   {l}") } else { l }))
        })
        .collect();
    let h = (lines.len() as u16 + 2).min(area.height);
    let r = Rect { x: area.x + (area.width - w) / 2, y: area.y + (area.height - h) / 2, width: w, height: h };
    f.render_widget(Clear, r);
    let block = Block::bordered().padding(Padding::horizontal(1)).border_style(dim()).title(Span::styled(format!(" {title} "), bold()));
    f.render_widget(Paragraph::new(lines).block(block), r);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::{self, Profile};
    use crate::setup::ProfileState;
    use ratatui::{Terminal, backend::TestBackend};

    fn profile(i: usize, name: &str, email: &str, ext: Ext, connected: bool) -> ProfileState {
        ProfileState {
            profile: Profile { dir: if i == 0 { "Default".into() } else { format!("Profile {i}") }, name: name.into(), email: email.into() },
            ext,
            connected,
            file_access: connected.then_some(true),
            outdated: false,
        }
    }

    fn browser(key: &str, manifest: Manifest, profiles: Vec<ProfileState>) -> BrowserState {
        let kind = identity::kind(key).unwrap();
        BrowserState {
            kind,
            command: Some(kind.commands[0].into()),
            user_data_dir: PathBuf::from("/home/me/.config").join(kind.linux_dir),
            manifest_path: PathBuf::from("/home/me/.config").join(kind.linux_dir).join("NativeMessagingHosts/dev.auren.abu.json"),
            manifest,
            custom: false,
            unsupported: None,
            profiles,
        }
    }

    fn app(browsers: Vec<BrowserState>) -> App {
        let mut a = App::new();
        a.scan = Some(Scan {
            browsers,
            ext_dir: PathBuf::from("/home/me/.local/share/abu/extension"),
            config_path: PathBuf::from("/home/me/.config/abu/config.toml"),
            uploads_on: false,
            config_error: None,
            binary_error: None,
        });
        a
    }

    fn render(a: &App, w: u16, h: u16) -> String {
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        t.draw(|f| draw(f, a)).unwrap();
        let buf = t.backend().buffer();
        (0..h).map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>().trim_end().to_owned()).collect::<Vec<_>>().join("\n")
    }

    fn sample() -> App {
        app(vec![
            browser(
                "brave",
                Manifest::Missing,
                vec![
                    profile(0, "Personal", "me@example.com", Ext::On { ours: true }, true),
                    profile(1, "Work", "", Ext::Missing, false),
                    profile(2, "Side", "", Ext::Missing, false),
                ],
            ),
            browser("chromium", Manifest::Ok, vec![profile(0, "Person 1", "", Ext::On { ours: true }, false)]),
        ])
    }

    #[test]
    fn readable_at_80x24_and_60x20() {
        let a = sample();
        let big = render(&a, 80, 24);
        for s in ["abu setup", "1 profile connected", "> Brave", "needs setup", "Chromium", "Not registered: Brave can't start abu yet",
                  "Profiles (3)", "Personal", "me@example.com", "Extension not loaded in 2 of 3 profiles", "abu setup brave", "q quit"] {
            assert!(big.contains(s), "{s} missing in\n{big}");
        }
        let small = render(&a, 60, 20);
        for s in ["Brave", "Not registered", "Personal", "q quit"] {
            assert!(small.contains(s), "{s} missing in\n{small}");
        }
        println!("{big}\n\n{small}");
    }

    #[test]
    fn tiny_terminals_do_not_panic() {
        let mut a = sample();
        a.note = Some((Tone::Warn, "x".repeat(300), Instant::now()));
        for (w, h) in [(20, 5), (1, 1), (0, 0), (5, 30), (200, 3), (71, 10), (72, 10)] {
            render(&a, w, h);
            a.overlay = Some(Overlay::Help);
            render(&a, w, h);
            a.overlay = Some(Overlay::Steps { browser: "Brave".into(), lines: setup::load_steps(Path::new("/x")), reload: Some("Reload it.".into()) });
            render(&a, w, h);
            a.overlay = None;
        }
        assert!(render(&a, 20, 5).contains("abu setup"));
    }

    use std::path::Path;

    #[test]
    fn worst_case_data() {
        let long = "Aleksandra-Wilhelmina Wolfeschlegelsteinhausenbergerdorff ".repeat(2);
        let email = format!("{}@a-really-long-domain-name-for-testing.example.com", "x".repeat(70));
        let mut profiles: Vec<ProfileState> = (0..12).map(|i| profile(i, &long, &email, Ext::Missing, false)).collect();
        profiles[3].connected = true;
        profiles[3].file_access = Some(false);
        let mut b = browser("edge", Manifest::Elsewhere(format!("/opt/{}/abu", "deep/".repeat(30))), profiles);
        b.user_data_dir = PathBuf::from(format!("/home/me/{}", "very-long-folder/".repeat(10)));
        let a = app(vec![b, browser("vivaldi", Manifest::Unreadable("permission denied".into()), vec![])]);
        for (w, h) in [(80, 24), (60, 20), (100, 40), (40, 12)] {
            let out = render(&a, w, h);
            assert!(out.lines().all(|l| l.chars().count() <= w as usize));
            assert!(out.contains("Microsoft Edge"));
            println!("{out}");
        }
        let out = render(&a, 80, 24);
        assert!(out.contains("--force"), "the fix for a foreign manifest stays visible\n{out}");
        // The 12 profiles are all there to scroll to.
        let mut a = a;
        for _ in 0..10 {
            a.key(KeyEvent::from(KeyCode::PageDown));
            render(&a, 80, 24);
        }
        assert!(a.max_scroll.get() > 0 && a.scroll == a.max_scroll.get());
        let end = render(&a, 80, 24);
        assert!(end.contains("Connected") && end.contains("Profiles (12)"), "{end}");
        assert_eq!(end.split("Profiles (12)").nth(1).unwrap().matches("Aleksandra").count(), 12, "{end}");
    }

    #[test]
    fn fixes_come_first_on_a_short_terminal() {
        let mut a = sample();
        let out = render(&a, 40, 12);
        assert!(out.contains("Not registered: Brave"), "{out}");
        assert!(!out.contains("Personal"), "profiles wait below the fixes\n{out}");
        // PgDn reaches them, and the keys line says so; a new selection starts at the top.
        let before = render(&a, 80, 8);
        assert!(before.contains("PgUp/PgDn scroll"), "{before}");
        for _ in 0..5 {
            a.key(KeyEvent::from(KeyCode::PageDown));
            render(&a, 40, 12);
        }
        assert!(render(&a, 40, 12).contains("Personal"));
        a.key(KeyEvent::from(KeyCode::Char('j')));
        assert_eq!(a.scroll, 0);
    }

    #[test]
    fn config_problems_are_shown_with_their_fix() {
        let mut a = sample();
        a.scan.as_mut().unwrap().config_error = Some("/home/me/.config/abu/config.toml: unknown field `blok`".into());
        let out = render(&a, 100, 40);
        assert!(out.contains("Config problem: /home/me/.config/abu/config.toml: unknown field") && out.contains("Fix that file"), "{out}");
        assert!(!out.contains("Uploads are off"), "{out}");
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("abu-tui-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn replacing_another_programs_entry_needs_the_same_entry_still_there() {
        let d = tmp("confirm");
        let (hosts, me) = (d.join("NativeMessagingHosts"), d.join("abu"));
        std::fs::create_dir(&hosts).unwrap();
        std::fs::set_permissions(&hosts, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let m = hosts.join("dev.auren.abu.json");
        let entry = |path: &str| serde_json::json!({"name": "dev.auren.abu", "path": path, "type": "stdio"}).to_string();
        let mut a = sample();
        a.me = Ok(me.clone());
        a.scan.as_mut().unwrap().browsers[0].manifest_path = m.clone();
        let press = |a: &mut App, c| a.key(KeyEvent::from(KeyCode::Char(c)));

        // Declined: untouched.
        std::fs::write(&m, entry("/opt/other/abu")).unwrap();
        press(&mut a, 'r');
        assert!(a.confirm.is_some() && render(&a, 80, 24).contains("Replace it with this abu? (y/n)"));
        press(&mut a, 'n');
        assert_eq!(std::fs::read_to_string(&m).unwrap(), entry("/opt/other/abu"));

        // Changed while the question was open: cancelled.
        press(&mut a, 'r');
        std::fs::write(&m, entry("/opt/third/abu")).unwrap();
        press(&mut a, 'y');
        assert_eq!(std::fs::read_to_string(&m).unwrap(), entry("/opt/third/abu"));
        assert!(a.note.as_ref().unwrap().1.contains("changed while you were deciding"));

        // Unchanged: replaced.
        press(&mut a, 'r');
        assert_eq!(press(&mut a, 'y'), Flow::Rescan);
        assert_eq!(setup::manifest_state(&m, &me), Manifest::Ok);
    }

    #[test]
    fn unpacking_again_tells_loaded_profiles_to_reload() {
        let d = tmp("reload").join("data/abu/extension");
        let mut a = sample();
        a.scan.as_mut().unwrap().ext_dir = d.clone();
        a.key(KeyEvent::from(KeyCode::Char('e')));
        let out = render(&a, 80, 24);
        assert!(out.contains("Load the extension in Brave") && out.contains("Reload on Auren Browser Use") && out.contains("Brave (Personal)"), "{out}");
        a.key(KeyEvent::from(KeyCode::Esc));
        // Nothing changed the second time: no reload advice.
        a.key(KeyEvent::from(KeyCode::Char('e')));
        assert!(!render(&a, 80, 24).contains("Reload on Auren"));
    }

    #[test]
    fn empty_and_loading_states() {
        let out = render(&app(vec![]), 80, 24);
        assert!(out.contains("No Chromium browser found") && out.contains("Install"), "{out}");
        render(&app(vec![]), 20, 5);
        let mut a = App::new();
        assert!(render(&a, 60, 20).contains("Looking for"));
        assert_eq!(a.key(KeyEvent::from(KeyCode::Char('r'))), Flow::Stay);
    }

    #[test]
    fn unsupported_and_all_good() {
        let mut b = browser("chrome", Manifest::Missing, vec![]);
        b.unsupported = setup::unsupported_reason(b.kind, Some(Path::new("/var/lib/flatpak/exports/bin/x")), Path::new("/home/me"), Path::new("/"));
        let out = render(&app(vec![b]), 80, 24);
        assert!(out.contains("Flatpak build") && out.contains("unsupported"), "{out}");
        let mut good = app(vec![browser("brave", Manifest::Ok, vec![profile(0, "Me", "", Ext::On { ours: true }, true)])]);
        good.scan.as_mut().unwrap().uploads_on = true;
        assert!(render(&good, 80, 24).contains("All set: nothing to fix."));
    }

    #[test]
    fn keys() {
        let mut a = sample();
        let press = |a: &mut App, c| a.key(KeyEvent::from(c));
        press(&mut a, KeyCode::Char('j'));
        assert!(render(&a, 80, 24).contains("> Chromium"));
        press(&mut a, KeyCode::Char('j'));
        assert_eq!(a.sel, 1);
        press(&mut a, KeyCode::Up);
        assert_eq!(a.sel, 0);
        press(&mut a, KeyCode::Char('?'));
        assert!(render(&a, 80, 24).contains("Quit"));
        assert!(press(&mut a, KeyCode::Char('q')) == Flow::Stay && a.overlay.is_none());
        assert!(press(&mut a, KeyCode::Char('q')) == Flow::Quit);
    }
}
