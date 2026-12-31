use crate::Session;
use std::ops::Range;
use vt100::Screen;
type Position = (usize, usize);

#[derive(Clone, Copy)]
pub enum Drag {
    Text(Position),
    Bar(f32),
}

#[derive(Default)]
pub struct Viewport {
    pub history: usize,
    pub drag: Option<Drag>,
    pub copied: bool,
    fraction: f32,
}

impl Viewport {
    fn accumulate(&mut self, delta: f32) -> isize {
        self.fraction += delta;
        let whole = self.fraction.trunc();
        self.fraction -= whole;
        whole as isize
    }
}

#[derive(Default)]
struct Find {
    query: String,
    matches: Vec<(Position, Position)>,
    index: usize,
}

// Keep incoming PTY data on the live screen while the user reviews a stable copy.
pub struct Selection {
    pub screen: Screen,
    history: usize,
    lines: Vec<(String, bool)>,
    starts: Vec<usize>,
    empty_prompt: Option<usize>,
    anchor: usize,
    head: usize,
    blocks: bool,
    bytes: Option<(usize, usize)>,
    find: Option<Find>,
}

// shortcut: custom prompts need shell integration for reliable block boundaries.
fn prompt(line: &str) -> Option<&str> {
    let path = line.strip_prefix("PS ").unwrap_or(line);
    if path.as_bytes().get(1..3) == Some(b":\\") || path.starts_with("\\\\") {
        return path.split_once('>').map(|(_, cmd)| cmd.trim());
    }
    line.strip_prefix("$ ")
        .or_else(|| line.strip_prefix("❯ "))
        .map(str::trim)
}

impl Selection {
    fn new(live: &Screen) -> Self {
        let mut screen = live.clone();
        let (rows, cols) = screen.size();
        screen.set_scrollback(5000);
        let history = screen.scrollback();
        let mut lines = Vec::new();
        let mut starts = Vec::new();
        let mut logical = String::new();
        let mut start = 0;
        let mut empty_prompt = None;
        loop {
            let left = screen.scrollback();
            let count = if left == 0 {
                rows as usize
            } else {
                left.min(rows as usize)
            };
            for (y, line) in screen.rows(0, cols).take(count).enumerate() {
                let wrapped = screen.row_wrapped(y as u16);
                logical.push_str(&line);
                if !wrapped {
                    if let Some(cmd) = prompt(&logical) {
                        starts.push(start);
                        empty_prompt = cmd.is_empty().then_some(start);
                    }
                    logical.clear();
                    start = lines.len() + 1;
                }
                lines.push((line, wrapped));
            }
            if left == 0 {
                break;
            }
            screen.set_scrollback(left - count);
        }
        while lines.len() > 1 && lines.last().unwrap().0.is_empty() {
            lines.pop();
        }
        let head = (history - live.scrollback() + rows as usize - 1).min(lines.len() - 1);
        screen.set_scrollback(live.scrollback());
        Self {
            screen,
            history,
            lines,
            starts,
            empty_prompt,
            anchor: head,
            head,
            blocks: false,
            bytes: None,
            find: None,
        }
    }
    fn top(&self) -> usize {
        self.history - self.screen.scrollback()
    }
    fn block(&self, row: usize) -> Range<usize> {
        let i = self.starts.partition_point(|&n| n <= row);
        if !self.blocks || i == 0 {
            return row..row + 1;
        }
        self.starts[i - 1]..self.starts.get(i).copied().unwrap_or(self.lines.len())
    }
    fn range(&self) -> Range<usize> {
        self.block(self.anchor.min(self.head)).start..self.block(self.anchor.max(self.head)).end
    }
    fn slice(&self, row: usize) -> Range<usize> {
        if !self.range().contains(&row) || self.find.as_ref().is_some_and(|f| f.matches.is_empty())
        {
            return 0..0;
        }
        let Some((a, b)) = self.bytes else {
            return 0..usize::MAX;
        };
        let (a, b) = ((self.anchor, a), (self.head, b));
        let (start, end) = (a.min(b), a.max(b));
        let lo = if row == start.0 { start.1 } else { 0 };
        let hi = if row == end.0 { end.1 } else { usize::MAX };
        lo..hi
    }
    pub fn highlight(&self, y: usize) -> Range<usize> {
        self.slice(self.top() + y)
    }
    pub fn fingerprint(&self) -> (usize, usize, bool, Option<(usize, usize)>, String) {
        (
            self.anchor,
            self.head,
            self.blocks,
            self.bytes,
            self.label(),
        )
    }
    pub fn searching(&self) -> bool {
        self.find.is_some()
    }
    pub fn label(&self) -> String {
        if let Some(f) = &self.find {
            let n = f.matches.len();
            let i = if n == 0 { 0 } else { f.index + 1 };
            format!("Ara   {}▏  ·  {i}/{n}   ↑ ↓   Esc", f.query)
        } else {
            format!("{} satır · Ctrl+C · Esc", self.range().len())
        }
    }
    pub fn command(&self) -> Option<String> {
        if !self.blocks || self.searching() {
            return None;
        }
        let mut joined = String::new();
        for (line, wrapped) in &self.lines[self.range()] {
            joined.push_str(line);
            if !wrapped {
                break;
            }
        }
        if !joined.starts_with("PS ") {
            return None;
        }
        prompt(&joined)
            .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
            .map(str::to_owned)
    }
    pub fn copy(&self) -> String {
        if self.find.as_ref().is_some_and(|f| f.matches.is_empty()) {
            return String::new();
        }
        let mut out = String::new();
        let r = self.range();
        for i in r.clone() {
            let (line, wrapped) = &self.lines[i];
            let bytes = self.slice(i);
            out.push_str(&line[bytes.start.min(line.len())..bytes.end.min(line.len())]);
            if !wrapped && i + 1 < r.end {
                out.push_str("\r\n");
            }
        }
        out
    }
    fn select_text(&mut self, a: Position, b: Position) {
        let clamp = |(r, c): Position| {
            let r = r.min(self.lines.len() - 1);
            let line = &self.lines[r].0;
            (r, line.floor_char_boundary(c.min(line.len())))
        };
        let (r, x) = clamp(a);
        let (s, y) = clamp(b);
        self.blocks = false;
        self.anchor = r;
        self.head = s;
        self.bytes = Some((x, y));
    }
    fn search(&mut self, delta: isize) {
        let f = self.find.get_or_insert_with(Find::default);
        if delta == 0 {
            f.matches.clear();
            f.index = 0;
            if !f.query.is_empty() {
                let query = f.query.to_ascii_lowercase();
                let mut logical = String::new();
                let mut starts = Vec::new();
                for (i, (line, wrap)) in self.lines.iter().enumerate() {
                    starts.push((logical.len(), i));
                    logical.push_str(line);
                    if *wrap && i + 1 < self.lines.len() {
                        continue;
                    }
                    logical.make_ascii_lowercase();
                    let locate = |offset| {
                        let (start, row) =
                            starts[starts.partition_point(|&(n, _)| n <= offset) - 1];
                        (row, offset - start)
                    };
                    for (byte, m) in logical.match_indices(&query) {
                        let (end, col) = locate(byte + m.len() - 1);
                        f.matches.push((locate(byte), (end, col + 1)));
                    }
                    logical.clear();
                    starts.clear();
                }
                f.index = f.matches.len().saturating_sub(1);
            }
        } else if !f.matches.is_empty() {
            f.index = (f.index as isize + delta).rem_euclid(f.matches.len() as isize) as usize;
        }
        if let Some(&(a, b)) = f.matches.get(f.index) {
            self.select_text(a, b);
            self.reveal(a.0);
        }
    }
    fn reveal(&mut self, row: usize) {
        let height = self.screen.size().0 as usize;
        let top = self.top().min(row).max((row + 1).saturating_sub(height));
        self.screen.set_scrollback(self.history.saturating_sub(top));
    }
    fn step(&mut self, up: bool, extend: bool, first: bool) {
        self.bytes = None;
        if first {
            if up
                && self.blocks
                && let Some(start) = self.empty_prompt
                && start > 0
                && self.head >= start
            {
                self.head = start - 1;
            }
        } else {
            let b = self.block(self.head);
            self.head = if up {
                b.start.saturating_sub(1)
            } else {
                b.end.min(self.lines.len() - 1)
            };
        }
        if !extend || first {
            self.anchor = self.head;
        }
        let b = self.block(self.head);
        self.reveal(if up { b.start } else { b.end - 1 });
    }
}

impl Session {
    pub fn transcript(&self) -> String {
        let mut s = Selection::new(self.screen.screen());
        s.anchor = 0;
        s.head = s.lines.len() - 1;
        s.copy()
    }
    pub fn update_history(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        let screen = self.screen.screen_mut();
        let pos = screen.scrollback();
        screen.set_scrollback(usize::MAX);
        self.viewport.history = screen.scrollback();
        screen.set_scrollback(pos);
    }
    pub fn history(&self) -> usize {
        self.selection
            .as_ref()
            .map_or(self.viewport.history, |s| s.history)
    }
    pub fn shown_mut(&mut self) -> &mut Screen {
        match &mut self.selection {
            Some(sel) => &mut sel.screen,
            None => self.screen.screen_mut(),
        }
    }
    pub fn scroll_rows(&mut self, delta: f32) {
        let amount = self.viewport.accumulate(delta);
        let screen = self.shown_mut();
        screen.set_scrollback(screen.scrollback().saturating_add_signed(amount));
    }
    pub fn wheel(&mut self, delta: f32, col: u16, row: u16, shift: bool) -> Option<String> {
        if self.selection.is_some() {
            self.scroll_rows(delta);
            return None;
        }
        let screen = self.screen.screen();
        let alt = screen.alternate_screen();
        let mouse = screen.mouse_protocol_mode() != vt100::MouseProtocolMode::None;
        let forward = !self.ended && (alt || (mouse && !shift));
        if forward {
            let amount = self.viewport.accumulate(delta);
            return wheel_input(self.screen.screen(), amount, col, row);
        }
        self.scroll_rows(delta);
        None
    }
    pub fn jump_bottom(&mut self) {
        self.selection = None;
        self.viewport.drag = None;
        self.viewport.fraction = 0.;
        self.screen.screen_mut().set_scrollback(0);
    }
    fn snapshot(&mut self) -> &mut Selection {
        self.selection
            .get_or_insert_with(|| Selection::new(self.screen.screen()))
    }
    pub fn start_text(&mut self, point: Position, block: bool, extend: bool) {
        self.viewport.copied = false;
        if block || extend {
            let first = self.selection.is_none();
            let s = self.snapshot();
            s.find = None;
            if !extend || first {
                s.anchor = point.0.min(s.lines.len() - 1);
                s.blocks = true;
                s.bytes = None;
            }
            if let Some((x, _)) = s.bytes {
                s.select_text((s.anchor, x), point);
            } else {
                s.head = point.0.min(s.lines.len() - 1);
            }
            self.viewport.drag = None;
        } else {
            if let Some(s) = self.selection.take() {
                self.screen
                    .screen_mut()
                    .set_scrollback(s.screen.scrollback());
            }
            self.viewport.drag = Some(Drag::Text(point));
        }
    }
    pub fn drag_text(&mut self, from: Position, to: Position) {
        if from != to || self.selection.is_some() {
            self.snapshot().select_text(from, to);
        }
    }
    pub fn review(&mut self, k: &gpui::Keystroke, cx: &mut gpui::App) -> bool {
        let key = k.key.as_str();
        let ctrl = k.modifiers.control;
        let shift = k.modifiers.shift;
        self.viewport.copied = false;
        let first = self.selection.is_none();
        if ctrl && key == "f" {
            let s = self.snapshot();
            s.find = Some(Find::default());
            s.blocks = false;
            return true;
        }
        if let Some(s) = self.selection.as_mut()
            && let Some(find) = s.find.as_mut()
            && key != "escape"
            && !(ctrl && key == "c")
        {
            match key {
                "up" | "down" | "enter" | "f3" => {
                    s.search(if key == "up" || shift { -1 } else { 1 });
                    return true;
                }
                "backspace" => {
                    find.query.pop();
                }
                "v" if ctrl => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        find.query.extend(
                            text.chars()
                                .filter(|c| !c.is_control())
                                .take(256usize.saturating_sub(find.query.chars().count())),
                        );
                    }
                }
                "a" if ctrl => find.query.clear(),
                _ if !ctrl && find.query.len() < 1024 => {
                    if key == "space" {
                        find.query.push(' ')
                    } else if let Some(c) = &k.key_char {
                        find.query.push_str(c)
                    }
                }
                _ => return true,
            }
            s.search(0);
            return true;
        }
        match key {
            "a" if ctrl && shift => {
                let sel = self.snapshot();
                sel.blocks = false;
                sel.bytes = None;
                sel.anchor = 0;
                sel.head = sel.lines.len() - 1;
            }
            "up" | "down" if !first || ctrl || shift => {
                let sel = self.snapshot();
                if !first && ctrl && shift {
                    let block = sel.block(sel.head);
                    sel.reveal(if key == "up" {
                        block.start
                    } else {
                        block.end - 1
                    });
                    return true;
                }
                if first || ctrl {
                    sel.blocks = ctrl;
                }
                sel.step(key == "up", shift, first);
            }
            "home" if !first || ctrl => self.shown_mut().set_scrollback(usize::MAX),
            "end" if !first || ctrl => self.jump_bottom(),
            "pageup" | "pagedown" if !first || !self.screen.screen().alternate_screen() => {
                let page = self.shown_mut().size().0.saturating_sub(1).max(1) as f32;
                self.scroll_rows(if key == "pageup" { page } else { -page });
            }
            "escape" if !first => self.jump_bottom(),
            _ => return !first,
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fractional_scroll_is_not_lost() {
        let mut v = Viewport::default();
        assert_eq!(v.accumulate(0.75), 0);
        assert_eq!(v.accumulate(0.5), 1);
        assert_eq!(v.accumulate(-1.25), -1);
    }
    #[test]
    fn reverse_multi_line_selection_and_utf8() {
        let mut p = vt100::Parser::new(3, 40, 50);
        p.process("test üş\r\nhello!".as_bytes());
        let mut s = Selection::new(p.screen());
        s.select_text((1, 4), (0, 5));
        assert_eq!(s.copy(), "üş\r\nhell");
        s.select_text((0, 7), (0, 5));
        assert_eq!(s.copy(), "ü");
        assert_eq!(s.highlight(0), 5..7);
    }
    #[test]
    fn find_matches_wrap_and_cycle() {
        let mut p = vt100::Parser::new(4, 5, 50);
        p.process("abHELLO\r\nHello".as_bytes());
        let mut s = Selection::new(p.screen());
        s.find = Some(Find {
            query: "hello".into(),
            ..Default::default()
        });
        s.search(0);
        assert_eq!(s.copy(), "Hello");
        s.search(-1);
        assert_eq!(s.copy(), "HELLO");
        s.search(-1);
        assert_eq!(s.copy(), "Hello");
        s.find.as_mut().unwrap().query = "z".into();
        s.search(0);
        assert!(s.copy().is_empty());
    }
    #[test]
    fn blocks_cross_pages_and_stay_stable() {
        let mut p = vt100::Parser::new(3, 40, 50);
        p.process(b"PS C:\\> one\r\nA\r\nPS C:\\> two\r\nB\r\nPS C:\\> ");
        let mut s = Selection::new(p.screen());
        s.blocks = true;
        s.step(true, false, true);
        assert_eq!(s.copy(), "PS C:\\> two\r\nB");
        p.process(b"new\r\noutput");
        s.step(true, true, false);
        assert_eq!(s.copy(), "PS C:\\> one\r\nA\r\nPS C:\\> two\r\nB");
        assert_eq!(s.range(), 0..4);
        s.step(false, true, false);
        assert_eq!(s.copy(), "PS C:\\> two\r\nB");
    }
    #[test]
    fn wrapped_prompt_in_split_pane() {
        let mut p = vt100::Parser::new(4, 10, 50);
        p.process(b"PS C:\\longpath> test\r\n42\r\nPS C:\\longpath> ");
        let mut s = Selection::new(p.screen());
        s.blocks = true;
        s.step(true, false, true);
        assert_eq!(s.copy(), "PS C:\\longpath> test\r\n42");
        assert_eq!(s.command().as_deref(), Some("test"));
    }
    #[test]
    fn plain_lines_and_soft_wrap() {
        let mut p = vt100::Parser::new(4, 5, 50);
        p.process("1234567\r\nüç".as_bytes());
        let mut s = Selection::new(p.screen());
        s.step(true, false, true);
        s.step(true, true, false);
        s.step(true, true, false);
        assert_eq!(s.copy(), "1234567\r\nüç");
    }
    #[test]
    fn scrollback_pins_position_during_live_output() {
        let mut p = vt100::Parser::new(3, 20, 50);
        for i in 0..10 {
            p.process(format!("line {i}\r\n").as_bytes());
        }
        let mut vp = Viewport::default();
        let sync_history = |p: &mut vt100::Parser, vp: &mut Viewport| {
            let screen = p.screen_mut();
            let pos = screen.scrollback();
            screen.set_scrollback(usize::MAX);
            vp.history = screen.scrollback();
            screen.set_scrollback(pos);
        };
        sync_history(&mut p, &mut vp);
        assert_eq!(p.screen().scrollback(), 0);
        // Scroll up 3 lines while output streams in.
        let step = vp.accumulate(3.0);
        let next = p.screen().scrollback().saturating_add_signed(step);
        p.screen_mut().set_scrollback(next);
        let pinned_view = p.screen().contents();
        assert_eq!(p.screen().scrollback(), 3);
        p.process(b"new 1\r\nnew 2\r\n");
        sync_history(&mut p, &mut vp);
        assert_eq!(p.screen().scrollback(), 5);
        assert_eq!(p.screen().contents(), pinned_view);
        // At bottom (scrollback == 0), stay pinned to live tail.
        p.screen_mut().set_scrollback(0);
        p.process(b"tail\r\n");
        sync_history(&mut p, &mut vp);
        assert_eq!(p.screen().scrollback(), 0);
    }
    #[test]
    fn wheel_input_encodes_sgr_mouse_and_alternate_scroll() {
        let mut p = vt100::Parser::new(10, 40, 50);
        assert_eq!(wheel_input(p.screen(), 3, 5, 4), None);
        // SGR mouse protocol enabled (e.g. Claude Code / Codex / htop)
        p.process(b"\x1b[?1049h\x1b[?1000h\x1b[?1006h");
        assert_eq!(
            wheel_input(p.screen(), 2, 5, 4).as_deref(),
            Some("\x1b[<64;5;4M\x1b[<64;5;4M")
        );
        assert_eq!(
            wheel_input(p.screen(), -1, 5, 4).as_deref(),
            Some("\x1b[<65;5;4M")
        );
        // Alternate screen without mouse protocol falls back to cursor arrows
        p.process(b"\x1b[?1000l\x1b[?1h");
        assert_eq!(
            wheel_input(p.screen(), 2, 5, 4).as_deref(),
            Some("\x1bOA\x1bOA")
        );
        p.process(b"\x1b[?1l");
        assert_eq!(wheel_input(p.screen(), -1, 5, 4).as_deref(), Some("\x1b[B"));
    }
}

pub fn wheel_input(screen: &Screen, amount: isize, col: u16, row: u16) -> Option<String> {
    if amount == 0 {
        return None;
    }
    let up = amount > 0;
    let steps = amount.unsigned_abs().min(12);
    let (rows, cols) = screen.size();
    let col = col.clamp(1, cols.max(1));
    let row = row.clamp(1, rows.max(1));
    if screen.mouse_protocol_mode() != vt100::MouseProtocolMode::None {
        let btn: u16 = if up { 64 } else { 65 };
        let mut out = String::new();
        match screen.mouse_protocol_encoding() {
            vt100::MouseProtocolEncoding::Sgr => {
                use std::fmt::Write;
                for _ in 0..steps {
                    let _ = write!(&mut out, "\x1b[<{btn};{col};{row}M");
                }
            }
            vt100::MouseProtocolEncoding::Utf8 => {
                let b = char::from_u32(32 + u32::from(btn))?;
                let c = char::from_u32(32 + u32::from(col.min(2015)))?;
                let r = char::from_u32(32 + u32::from(row.min(2015)))?;
                for _ in 0..steps {
                    out.push_str("\x1b[M");
                    out.push(b);
                    out.push(c);
                    out.push(r);
                }
            }
            vt100::MouseProtocolEncoding::Default => {
                let b = (32 + btn) as u8 as char;
                let c = (32 + col.min(95)) as u8 as char;
                let r = (32 + row.min(95)) as u8 as char;
                for _ in 0..steps {
                    out.push_str("\x1b[M");
                    out.push(b);
                    out.push(c);
                    out.push(r);
                }
            }
        }
        return Some(out);
    }
    if screen.alternate_screen() {
        let seq = match (screen.application_cursor(), up) {
            (true, true) => "\x1bOA",
            (true, false) => "\x1bOB",
            (false, true) => "\x1b[A",
            (false, false) => "\x1b[B",
        };
        return Some(seq.repeat(steps));
    }
    None
}
