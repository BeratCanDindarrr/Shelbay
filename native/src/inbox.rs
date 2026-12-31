use crate::{Native, button};
use gpui::{AnyElement, Context, div, prelude::*, rgb};
use std::time::Duration;

pub const CONFIRM: Duration = Duration::from_secs(4);

// Show only a known prompt fragment. Arguments and surrounding output can contain secrets.
const PROMPTS: &[&str] = &[
    "[y/n]",
    "(y/n)",
    "[yes/no]",
    "(yes/no)",
    "allow once",
    "do you want to",
    "would you like to run",
    "yes, proceed",
    "approve this",
    "permission required",
    "allow this",
    "izin ver",
    "onaylıyor musun",
    "[e/h]",
];

fn plain(text: &str) -> String {
    strip(text, true)
}
pub fn strip(text: &str, lower: bool) -> String {
    let mut plain = String::new();
    let mut state = '\0';
    for ch in text.chars() {
        state = match (state, ch) {
            ('\x1b', '[') => '[',
            ('\x1b', ']') => ']',
            (']', '\x07') | ('\\', '\\') => '\0',
            (']', '\x1b') => '\\',
            (']' | '\\', _) => ']',
            (_, '\x1b') => '\x1b',
            ('[', '@'..='~') | ('\x1b', _) => '\0',
            ('[', _) => '[',
            _ => {
                plain.push(if !lower {
                    ch
                } else if ch == 'İ' {
                    'i'
                } else {
                    ch.to_ascii_lowercase()
                });
                '\0'
            }
        };
    }
    plain
}

// This hint never authorizes execution. Only display fixed labels, not provider payloads.
pub fn classify(text: &str) -> &'static str {
    let text = plain(text);
    let mut write = text.contains(" >") || text.contains(">>");
    let mut read = false;
    let mut git = false;
    let mut push = false;
    let mut force = false;
    for word in text.split(|c: char| !c.is_alphanumeric() && !matches!(c, '-' | '_')) {
        match word {
            "remove-item" | "clear-content" | "delete" | "delete_file" | "remove" | "rm"
            | "rmdir" | "erase" | "del" | "unlink" | "truncate" | "format-volume"
            | "clear-disk" | "drop" | "sil" | "kaldır" => return "Yıkıcı",
            "git" => git = true,
            "push" => {
                push = true;
                write = true;
            }
            "--force" | "--force-with-lease" | "-f" => force = true,
            "restore" | "clean" | "reset" | "rebase" | "checkout" | "--hard" if git => {
                return "Yıkıcı";
            }
            "edit" | "write" | "apply_patch" | "multiedit" | "notebookedit" | "write_file"
            | "edit_file" | "write_text_file" | "replace" | "patch" | "create" | "save"
            | "update" | "rename" | "move" | "mv" | "cp" | "new-item" | "set-content"
            | "add-content" | "out-file" | "rename-item" | "move-item" | "copy-item"
            | "install" | "touch" | "mkdir" | "tee" | "yaz" | "düzenle" => write = true,
            "add" | "commit" | "merge" | "pull" | "switch" | "cherry-pick" | "stash" if git => {
                write = true
            }
            "read" | "search" | "fetch" | "read_file" | "read_text_file" | "list_directory"
            | "glob" | "grep" | "rg" | "ls" | "dir" | "cat" | "get-content" | "get-childitem"
            | "get-item" | "select-string" | "oku" => read = true,
            "status" | "diff" | "log" | "show" | "ls-files" if git => read = true,
            _ => {}
        }
    }
    if push && force {
        "Yıkıcı"
    } else if write {
        "Yazma"
    } else if read && !text.contains(['|', '&', ';']) {
        "Okuma"
    } else {
        "Bilinmiyor"
    }
}

fn marker(text: &str) -> Option<&'static str> {
    let plain = plain(text);
    PROMPTS
        .iter()
        .copied()
        .filter_map(|m| plain.rfind(m).map(|i| (i, m)))
        .max()
        .map(|(_, m)| m)
}

#[cfg(test)]
pub fn detect(text: &str) -> bool {
    marker(text).is_some()
}

pub fn observe(question: &mut String, part: &str) -> bool {
    if PROMPTS.contains(&question.as_str()) {
        return true;
    }
    question.push_str(part);
    if let Some(m) = marker(question) {
        *question = m.to_owned();
        return true;
    }
    // shortcut: keep only short split prompts, use provider events for richer permission requests.
    let start = question.ceil_char_boundary(question.len().saturating_sub(256));
    question.drain(..start);
    false
}

fn permission_label(request: &str, question: &str, seq: u64) -> String {
    if request.is_empty() {
        return format!(
            "Metin tahmini · {}",
            marker(question).unwrap_or("Olası izin isteği")
        );
    }
    let (source, kind) = if let Some(raw) = request.strip_prefix("ACP ") {
        ("ACP", raw.split_whitespace().next().unwrap_or(""))
    } else if let Some(tool) = request.strip_prefix("Claude · ") {
        ("Claude", tool)
    } else {
        return "Eski bildirim · Terminali kontrol et".into();
    };
    let tool = match kind {
        "read" | "search" | "fetch" | "think" | "edit" | "delete" | "move" | "execute" | "Read"
        | "Glob" | "Grep" | "Bash" | "PowerShell" | "Edit" | "Write" | "NotebookEdit" | "Agent" => {
            kind
        }
        _ if kind.starts_with("mcp__") => "MCP",
        _ => "Bilinmiyor",
    };
    format!("{source} · {tool} · İstek #{seq}")
}
pub fn panel(view: &Native, cx: &mut Context<Native>) -> AnyElement {
    let mut list = div()
        .id("permission-inbox")
        .size_full()
        .overflow_y_scroll()
        .bg(rgb(0x191c20))
        .p_3()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .text_color(rgb(0xe5bd82))
                        .child("Yanıt bekleyen oturumlar"),
                )
                .child(
                    button("inbox-close", "Kapat  Esc", false).on_click(cx.listener(
                        |s, _, _, cx| {
                            s.inbox = false;
                            cx.notify();
                        },
                    )),
                ),
        )
        .child(div().mt_2().text_xs().text_color(rgb(0xb2bcc6)).child(
            "İşlem türü tahminidir. Komutun tamamını ve hedefini terminalde kontrol edip yanıtla.",
        ));
    let mut empty = true;
    for session in view.sessions.iter().filter(|s| s.alert && !s.ended) {
        empty = false;
        let id = session.id;
        let action = if view.detached.contains_key(&id) {
            "Ana pencereye al"
        } else {
            "Terminale git"
        };
        let shell = &session.shell;
        let seq = shell.permission_seq;
        let preview = permission_label(&shell.request, &session.question, seq);
        let risk = match shell.risk.as_str() {
            "Yıkıcı" | "Yazma" | "Okuma" => shell.risk.as_str(),
            _ => classify(&shell.request),
        };
        let color = match risk {
            "Yıkıcı" => 0xff938f,
            "Yazma" => 0xe5bd82,
            "Okuma" => 0x8fc5eb,
            _ => 0xb2bcc6,
        };
        let path = if !session.job.tree.is_empty() {
            session.job.tree.as_str()
        } else {
            view.projects
                .get(session.project)
                .and_then(|p| p["id"].as_str())
                .unwrap_or("Proje yolu bulunamadı")
        };
        let armed = shell.armed.is_some_and(|t| t.elapsed() < CONFIRM);
        list = list.child(
            div()
                .id(("permission", id))
                .mt_2()
                .p_2()
                .rounded_sm()
                .cursor_pointer()
                .bg(rgb(0x21292c))
                .hover(|row| row.bg(rgb(0x29383b)))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_none()
                                .text_color(rgb(color))
                                .child(risk.to_owned()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(session.name.clone()),
                        )
                        .child(div().text_color(rgb(0x8fe1bf)).child(action)),
                )
                .child(
                    div()
                        .text_color(rgb(0xb2bcc6))
                        .text_xs()
                        .truncate()
                        .child(format!("Başlangıç dizini · {path}")),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(div().text_color(rgb(0xe5bd82)).child(preview))
                        .when(armed, |row| {
                            row.child(
                                div()
                                    .text_color(rgb(0xff938f))
                                    .child("İkinci onay bekleniyor"),
                            )
                        }),
                )
                .on_click(cx.listener(move |s, _, _, cx| {
                    if let Some(i) = s.sessions.iter().position(|t| {
                        t.id == id && t.shell.permission_seq == seq && t.alert && !t.ended
                    }) {
                        s.inbox = false;
                        s.select(i, cx);
                        cx.notify();
                    }
                })),
        );
    }
    if empty {
        list = list.child(div().mt_3().child("Bekleyen istek yok."));
    }
    list.into_any_element()
}

#[test]
fn permission_labels_never_echo_arguments() {
    assert_eq!(
        permission_label("ACP execute · secret", "", 3),
        "ACP · execute · İstek #3"
    );
    assert_eq!(
        permission_label("Claude · mcp__private_server__secret", "", 1),
        "Claude · MCP · İstek #1"
    );
    assert_eq!(
        permission_label("", "token=secret [y/n]", 0),
        "Metin tahmini · [y/n]"
    );
}
#[test]
fn permission_risk_prefers_destructive_actions() {
    for command in [
        "Remove-Item -Force subdir",
        "Read file && rm -rf test",
        "git reset --hard",
        "git push --force",
        "ACP: delete_file",
    ] {
        assert_eq!(classify(command), "Yıkıcı", "{command}");
    }
    assert_eq!(classify("Claude: Edit"), "Yazma");
    assert_eq!(classify("Get-Content a | Set-Content b"), "Yazma");
    assert_eq!(classify("ACP: read_file"), "Okuma");
    assert_eq!(classify("\x1b[31mgit diff\x1b[0m"), "Okuma");
    assert_eq!(
        classify("\x1b]0;rm -rf title\x07 Do you want to run secret.exe?"),
        "Bilinmiyor"
    );
    assert_eq!(classify("read data && unknown"), "Bilinmiyor");
}

#[test]
fn split_prompts_keep_only_known_text() {
    let mut q = String::new();
    assert!(!observe(&mut q, "private-data Do you \x1b[3"));
    assert!(observe(&mut q, "2mwant to run secret.exe?"));
    assert_eq!(q, "do you want to");
    assert!(observe(&mut q, "dynamic status"));
    assert_eq!(q, "do you want to");
    q.clear();
    assert!(!observe(&mut q, &"ğ".repeat(500)));
    assert!(q.len() <= 256);
    assert!(detect("İzin ver"));
    assert!(detect("Apply [Y/n]"));
    assert!(!detect("\x1b]0;allow once\x07complete"));
}
