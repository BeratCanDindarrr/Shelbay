use crate::{Native, Session, button, inbox};
use gpui::{Context, Keystroke, div, prelude::*, px, rgb};

const LIMIT: usize = 8192;
const CUSTOM: &str = "Kendi yanıtımı yaz";

#[derive(Clone, Debug, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Question {
    question: String,
    #[serde(default)]
    options: Vec<String>,
}

fn plain(s: &str) -> &str {
    s.trim()
        .trim_start_matches(['│', '┃', '›', '❯', '>', '●', '◯', '○', ' '])
        .trim_end_matches(['│', '┃'])
        .trim()
}

fn permission(s: &str) -> bool {
    let lower = inbox::strip(s, true);
    inbox::observe(&mut String::new(), &lower)
        || [
            "nt_permission",
            "permission",
            "approve",
            "allow ",
            "run this command",
            "execute command",
            "izin ",
            "onayla",
            "onaylıyor",
            "komutu çalıştır",
        ]
        .iter()
        .any(|phrase| lower.contains(phrase))
}

impl Question {
    fn valid(self) -> Option<Self> {
        let valid = |s: &str| {
            !s.trim().is_empty()
                && s.len() <= 1024
                && !s.chars().any(char::is_control)
                && !permission(s)
        };
        (valid(&self.question) && self.options.len() <= 12 && self.options.iter().all(|s| valid(s)))
            .then_some(self)
    }
    fn structured(line: &str) -> Option<Self> {
        let body = plain(line).strip_prefix("SHELBAY_ASK ")?;
        serde_json::from_str::<Self>(body).ok()?.valid()
    }
    fn menu(text: &str) -> Option<Self> {
        let mut question = None;
        let mut options = vec![];
        for line in text.lines().map(plain).filter(|s| !s.is_empty()) {
            let n = options.len() + 1;
            if question.is_some()
                && let Some(answer) = line
                    .strip_prefix(&format!("{n}. "))
                    .or_else(|| line.strip_prefix(&format!("{n}) ")))
                    .or_else(|| line.strip_prefix(&format!("[{n}] ")))
            {
                if n > 12 {
                    return None;
                }
                options.push(answer.trim().to_owned());
            } else if line.ends_with('?') && !line.starts_with("SHELBAY_ASK") {
                question = Some(line.to_owned());
                options.clear();
            } else if options.is_empty() {
                question = None;
            }
        }
        if options.len() < 2 {
            return None;
        }
        Self {
            question: question?,
            options,
        }
        .valid()
    }
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) revision: u64,
    line: String,
    watch: usize,
    current: Option<Question>,
    deferred: Option<Question>,
    dismissed: Option<Question>,
    selected: Option<usize>,
    custom: String,
    editing: bool,
}

impl State {
    pub(crate) fn blur(&mut self) {
        if self.editing {
            self.editing = false;
            self.revision += 1;
        }
    }
    pub(crate) fn visible(&self) -> bool {
        self.current.is_some()
    }
    #[cfg(test)]
    pub(crate) fn option_count(&self) -> usize {
        self.current.as_ref().map_or(0, |q| q.options.len())
    }

    fn show(&mut self, q: Question, explicit: bool) {
        if self.current.as_ref() == Some(&q) || !explicit && self.dismissed.as_ref() == Some(&q) {
            return;
        }
        if let Some(old) = &self.current
            && old.question == q.question
        {
            if self.selected == Some(old.options.len()) {
                self.selected = Some(q.options.len());
            } else if let Some(i) = self.selected
                && old.options.get(i) != q.options.get(i)
            {
                self.selected = None;
            }
        } else {
            if self.editing {
                self.deferred = Some(q);
                return;
            }
            self.selected = None;
            self.custom.clear();
            self.editing = false;
        }
        self.current = Some(q);
        self.dismissed = None;
        self.revision += 1;
    }
    fn close(&mut self) {
        if self.current.is_some() {
            self.dismissed = self.current.take();
            self.selected = None;
            self.custom.clear();
            self.editing = false;
            self.revision += 1;
            if let Some(q) = self.deferred.take() {
                self.show(q, true);
            }
        }
    }
    fn parse_line(&mut self, complete: bool) {
        if self.line.len() <= LIMIT
            && self.line.contains("SHELBAY_ASK")
            && let Some(q) = Question::structured(&inbox::strip(&self.line, false))
        {
            self.show(q, true);
            self.watch = 0;
            self.line.clear();
        } else if complete {
            self.line.clear();
        }
    }
    fn ingest(&mut self, text: &str, screen: &vt100::Screen) {
        if text.contains('?') {
            self.watch = LIMIT;
        }
        for chunk in text.split_inclusive('\n') {
            if self.line.len() <= LIMIT {
                let n = chunk.floor_char_boundary((LIMIT + 1 - self.line.len()).min(chunk.len()));
                self.line.push_str(&chunk[..n]);
            }
            if chunk.ends_with('\n') || chunk.contains('}') {
                self.parse_line(chunk.ends_with('\n'));
            }
        }
        if self.watch > 0 {
            self.watch = self.watch.saturating_sub(text.len());
            let shown = screen.contents();
            if let Some(q) = Question::menu(
                &shown[shown.ceil_char_boundary(shown.len().saturating_sub(LIMIT))..],
            ) {
                self.show(q, false);
            }
        }
    }
    fn answer(&self) -> Option<&str> {
        let q = self.current.as_ref()?;
        let choice = self.selected?;
        let value = if choice == q.options.len() {
            self.custom.trim()
        } else {
            q.options.get(choice)?.as_str()
        };
        (!value.is_empty()).then_some(value)
    }
    fn choose(&mut self, index: usize) {
        let Some(q) = &self.current else {
            return;
        };
        if index > q.options.len() {
            return;
        }
        self.selected = Some(index);
        self.editing = index == q.options.len();
        self.revision += 1;
    }
    fn insert(&mut self, text: &str) {
        for c in text.chars() {
            if self.custom.len() + c.len_utf8() > 2048 {
                break;
            }
            if !c.is_control() {
                self.custom.push(c);
            } else if matches!(c, '\n' | '\t') {
                self.custom.push(' ');
            }
        }
    }
}

fn blocked(s: &Session) -> bool {
    s.shell.integrated || s.alert || !s.shell.request.is_empty() || s.job.stopping
}

pub(crate) fn observe(s: &mut Session, text: &str) -> bool {
    let before = s.ask.revision;
    if blocked(s) {
        s.ask.line.clear();
        s.ask.watch = 0;
        s.ask.deferred = None;
        // A permission arriving mid-word must never redirect typing into the CLI.
        if !s.ask.editing {
            s.ask.close();
        }
    } else {
        s.ask.ingest(text, s.screen.screen());
    }
    before != s.ask.revision
}
pub(crate) fn finish(s: &mut Session) -> bool {
    let before = s.ask.revision;
    if blocked(s) {
        s.ask.close();
    } else {
        s.ask.parse_line(true);
    }
    before != s.ask.revision
}

#[derive(Clone, Copy)]
pub(crate) enum Action {
    Close,
    Choose(usize),
    Accept,
}

impl Native {
    pub(crate) fn question_key(&mut self, i: usize, k: &Keystroke, cx: &mut Context<Self>) -> bool {
        let Some(s) = self.sessions.get_mut(i) else {
            return false;
        };
        if !s.ask.editing {
            if s.ask.visible()
                && !s.job.managed()
                && !s.ended
                && matches!(k.key.as_str(), "enter" | "escape")
                && s.selection.is_none()
            {
                s.ask.close();
                self.resize(cx);
            }
            return false;
        }
        let ask = &mut s.ask;
        match k.key.as_str() {
            "escape" => ask.editing = false,
            "enter" => return true,
            "backspace" => {
                ask.custom.pop();
            }
            "v" if k.modifiers.control => {
                if let Some(t) = cx.read_from_clipboard().and_then(|c| c.text()) {
                    ask.insert(&t);
                }
            }
            "space" => ask.insert(" "),
            _ if !k.modifiers.control && !k.modifiers.alt => {
                if let Some(c) = &k.key_char {
                    ask.insert(c);
                }
            }
            _ => {}
        }
        ask.revision += 1;
        cx.notify();
        true
    }
    pub(crate) fn question_action(
        &mut self,
        id: u64,
        rev: u64,
        action: Action,
        cx: &mut Context<Self>,
    ) {
        let Some(i) = self
            .sessions
            .iter()
            .position(|s| s.id == id && s.ask.revision == rev && s.ask.visible())
        else {
            return;
        };
        if (blocked(&self.sessions[i]) && !matches!(action, Action::Close))
            || self.sharing.is_some()
            || self.jobs.busy
            || self.waiting
            || self.changes.busy
        {
            return;
        }
        match action {
            Action::Close => self.sessions[i].ask.close(),
            Action::Choose(index) => {
                if !self.detached.contains_key(&id) {
                    self.select(i, cx);
                    if self.active != i || self.sessions[i].project != self.index {
                        return;
                    }
                }
                self.sessions[i].ask.choose(index);
            }
            Action::Accept => {
                let s = &self.sessions[i];
                let Some(answer) = s.ask.answer().map(str::to_owned) else {
                    return;
                };
                if s.job.retry.is_some() {
                    if !s.ended {
                        return;
                    }
                    let question = s.ask.current.as_ref().unwrap().question.clone();
                    let before = self.jobs.drafts.len();
                    self.answer_draft(id, question, answer, cx);
                    if self.jobs.drafts.len() == before {
                        return;
                    }
                } else {
                    // A native CLI can submit a numbered shortcut without Enter.
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(answer));
                    self.status = format!("#{id} · Yanıt kopyalandı. Terminalde gözden geçir.");
                }
                self.sessions[i].ask.close();
            }
        }
        self.resize(cx);
    }
}

impl Question {
    fn inline_choices(&self, width: f32) -> bool {
        self.options.len() <= 3
            && self
                .options
                .iter()
                .map(|s| 48. + s.chars().count() as f32 * 9.)
                .sum::<f32>()
                + 180.
                <= width
    }
}

pub(crate) fn height(s: &Session, width: f32, h: f32) -> f32 {
    s.ask.current.as_ref().map_or(0., |q| {
        card_height(
            if q.inline_choices(width) {
                0
            } else {
                q.options.len()
            },
            h,
        )
    })
}

fn card_height(options: usize, h: f32) -> f32 {
    // Header, custom reply and action row plus one line per option. Long choices scroll.
    (96. + options as f32 * 27.).min(208.).min(h * 0.52)
}

pub(crate) fn panel(s: &Session, width: f32, cx: &mut Context<Native>) -> impl IntoElement + use<> {
    let id = s.id;
    let ask = &s.ask;
    let rev = ask.revision;
    let q = ask.current.as_ref().unwrap();
    let action = |a| {
        cx.listener(move |v, e: &gpui::ClickEvent, _, cx| {
            cx.stop_propagation();
            if e.click_count() == 1 {
                v.question_action(id, rev, a, cx);
            }
        })
    };
    let inline = q.inline_choices(width);
    let list = div()
        .id(("question-choices", id))
        .overflow_y_scroll()
        .flex_1()
        .min_h_0()
        .child(div().text_color(rgb(0xf1e4bb)).child(q.question.clone()));
    let mut choices = div().when(inline, |d| d.flex().flex_wrap().gap_1());
    for (index, label) in q
        .options
        .iter()
        .map(String::as_str)
        .chain([CUSTOM])
        .enumerate()
    {
        choices = choices.child(
            div()
                .id(("question-choice", id * 16 + index as u64))
                .px_2()
                .py_1()
                .cursor_pointer()
                .bg(rgb(if ask.selected == Some(index) {
                    0x234b43
                } else {
                    0x202a30
                }))
                .hover(|v| v.bg(rgb(0x33444b)))
                .child(format!(
                    "{}{}",
                    if ask.selected == Some(index) {
                        "✓  "
                    } else {
                        ""
                    },
                    if index == q.options.len() {
                        format!("✎  {CUSTOM}")
                    } else {
                        format!("{}  {label}", index + 1)
                    }
                ))
                .on_click(action(Action::Choose(index))),
        );
    }
    let draft = s.job.retry.is_some();
    div()
        .id(("question-card", id))
        .flex()
        .flex_col()
        .gap_1()
        .border_t_1()
        .border_color(rgb(0x477469))
        .bg(rgb(0x192329))
        .text_size(px(12.))
        .p_1()
        .size_full()
        .on_scroll(cx.listener(|_, _, _, cx| cx.stop_propagation()))
        .child(list.child(choices))
        .child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(rgb(0x9adfc9))
                        .child(if blocked(s) {
                            "Yanıt duraklatıldı · Kapatıp terminali kontrol et".into()
                        } else if ask.editing {
                            format!("{}│", ask.custom)
                        } else if draft && !s.ended {
                            "Yanıt için görev bitişi bekleniyor".into()
                        } else {
                            ask.answer().unwrap_or("Yanıt seç").to_owned()
                        }),
                )
                .when(
                    !blocked(s) && ask.answer().is_some() && (!draft || s.ended),
                    |row| {
                        row.child(
                            button(
                                ("ask-accept", id),
                                if draft { "Devam taslağı" } else { "Kopyala" },
                                true,
                            )
                            .on_click(action(Action::Accept)),
                        )
                    },
                )
                .child(button(("ask-close", id), "Kapat", false).on_click(action(Action::Close))),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compact_card_reserves_space_for_the_terminal() {
        let q = Question {
            question: "Test?".into(),
            options: vec!["Blue".into(), "Red".into()],
        };
        assert!(q.inline_choices(400.));
        assert!(!q.inline_choices(230.));
        assert_eq!(card_height(2, 600.), 150.);
        assert_eq!(card_height(8, 600.), 208.);
        assert!(card_height(2, 240.) <= 125.);
    }
    #[test]
    fn fragmented_questions_are_local_and_never_approvals() {
        let mut state = State::default();
        let p = vt100::Parser::new(10, 64, 100);
        state.ingest("│ SHELBAY_A", p.screen());
        state.ingest(
            "SK {\"question\":\"Renk?\",\"options\":[\"Mavi\",\"Yeşil\"]}\r\n",
            p.screen(),
        );
        assert_eq!(state.option_count(), 2);
        state.choose(1);
        assert_eq!(state.answer(), Some("Yeşil"));
        state.choose(2);
        state.insert("Açık\r\nmavi\x1b");
        assert_eq!(state.answer(), Some("Açık mavi"));
        for bad in [
            "SHELBAY_ASK {\"question\":\"İzin ver?\"}",
            "SHELBAY_ASK {\"question\":\"Foo?\",\"options\":[\"yes, proceed\"]}",
            "SHELBAY_ASK {\"question\":\"test?\",\"command\":\"run\"}",
            "SHELBAY_ASK {\"question\":\"test?\",\"options\":[\"a\\nb\"]}",
        ] {
            assert!(Question::structured(bad).is_none());
        }
    }
    #[test]
    fn numbered_choices_survive_ansi_and_ignore_plain_lists() {
        let mut state = State::default();
        let mut p = vt100::Parser::new(8, 60, 50);
        for t in [
            "Hangi sürüm?\r\n",
            "\u{1b}[32m› 1. İlk\u{1b}[0m\r\n",
            "  2. Son",
        ] {
            p.process(t.as_bytes());
            state.ingest(t, p.screen());
        }
        assert_eq!(state.option_count(), 2);
        state.close();
        state.ingest(" ", p.screen());
        assert!(!state.visible());
        assert!(Question::menu("List\n1. Foo\n2. Bar").is_none());
        assert!(Question::menu("Execute command?\n1. Yes\n2. No").is_none());
    }
    #[test]
    fn custom_choice_survives_streamed_options_and_prompt_without_newline() {
        let mut state = State::default();
        let p = vt100::Parser::new(10, 64, 100);
        state.ingest(
            r#"SHELBAY_ASK {"question":"Color?","options":["Blue"]}"#,
            p.screen(),
        );
        state.choose(1);
        state.insert("Green");
        state.ingest("\r\nColor?\r\n", p.screen());
        state.show(Question::menu("Color?\n1. Blue\n2. Red").unwrap(), false);
        assert_eq!(state.answer(), Some("Green"));
        state.ingest(r#"SHELBAY_ASK {"question":"Size?"}"#, p.screen());
        assert_eq!(state.answer(), Some("Green"));
        state.close();
        assert_eq!(state.current.unwrap().question, "Size?");
    }
}
