use crate::{Native, button};
use gpui::{AnyElement, Context, Keystroke, div, prelude::*, px, rgb, rgba};
use regex::Regex;
use std::sync::LazyLock;

// Redact whole credentials before truncating any text shown in a preview.
pub fn mask(text: &str) -> String {
    static KEY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)-----BEGIN[^\r\n-]*PRIVATE KEY-----[\s\S]*?(?:-----END[^\r\n-]*PRIVATE KEY-----|\z)")
            .expect("private key pattern")
    });
    static SECRETS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
        r"(?ixm)",
        r"^[\t\x20]*[a-z0-9+/]{48,}={0,2}[\t\x20]*\r?$",
        r"|(?:https?|ssh|postgres(?:ql)?|mysql|redis|mongodb(?:\+srv)?)://[^\s/@]*:[^\s/@]*@",
        r"|\b(?:bearer|basic)[\t\x20]+[a-z0-9+._=/~\-]{4,}",
        r"|\b(?:sk-(?:ant-|proj-)?|rk_live_|sk_live_|github_pat_|gh[pousr]_|hf_|xox[baprs]-|AIza|AKIA|ASIA)[a-z0-9_=-]{10,}",
        r"|\beyJ[a-z0-9_-]{5,}\.[a-z0-9_-]+\.[a-z0-9_-]+",
        r#"|(?:\b(?:[a-z0-9]+[._-])*(?:api[_-]?key|private[_-]?key|access[_-]?key|access[_-]?token|refresh[_-]?token|id[_-]?token|auth[_-]?token|client[_-]?secret|password|passwd|pwd|secret|token|authorization|cookie|set-cookie|sig|signature)["']?[\t\x20]*[:=][\t\x20]*|--(?:token|password|secret|api-key)[\t\x20]+)(?:"(?:[^"\\\r\n]|\\.)*"|'[^'\r\n]*'|[^\r\n]+)"#,
        r#"|\b[a-z0-9._%+-]+@[a-z0-9.-]+\.[a-z]{2,}\b"#,
        r#"|(?:[a-z]:[\\/]users[\\/]|/(?:users|home)/)[^\\/\r\n"'<>]+"#,
    )).expect("secret pattern")
    });
    SECRETS
        .replace_all(&KEY.replace_all(text, "[gizli]"), "[gizli]")
        .into_owned()
}

pub fn summary(cmd: &str, code: Option<i32>, output: &str) -> String {
    let code = code.map_or_else(|| "bilinmiyor".to_owned(), |n| n.to_string());
    let first = output
        .lines()
        .find(|line| {
            let l = line.to_lowercase();
            [
                "error",
                "exception",
                "fatal",
                "failed",
                "panic",
                "hata",
                "başarısız",
                "denied",
                "traceback",
            ]
            .iter()
            .any(|w| l.contains(w))
                && !l.trim_start().starts_with("0 errors")
                && !l.trim_start().starts_with("0 hata")
        })
        .unwrap_or("Hata satırı bulunamadı");
    let mut tail = output.lines().rev().take(25).collect::<Vec<_>>();
    tail.reverse();
    format!(
        "Komut · {cmd}\nÇıkış kodu · {code}\nİlk hata · {first}\nSon {} satır\n{}",
        tail.len(),
        tail.join("\n")
    )
}

pub struct Pending {
    project: String,
    session: Option<u64>,
    parent: u64,
    agent: bool,
    raw: String,
    masked: String,
}

impl Native {
    pub fn copy_selection(&mut self, i: usize, cx: &mut Context<Self>) {
        if let Some(sel) = self.sessions.get(i).and_then(|s| s.selection.as_ref()) {
            self.share_terminal(i, sel.copy(), false, 0, cx);
        }
    }
    pub fn error_summary(&mut self, i: usize, cx: &mut Context<Self>) {
        if let Some((record, text)) = self.sessions.get(i).and_then(crate::blocks::current) {
            self.share_terminal(i, summary(&record.cmd, record.code, text), false, 0, cx);
        } else {
            self.status = "Özet için komut çıktısı bulunamadı".into();
            cx.notify();
        }
    }
    pub fn share(&mut self, text: String, to_agent: bool, cx: &mut Context<Self>) {
        self.begin_share(
            Pending {
                project: self.project(),
                session: None,
                parent: 0,
                agent: to_agent,
                masked: mask(&text),
                raw: text,
            },
            cx,
        )
    }
    pub(crate) fn share_terminal(
        &mut self,
        i: usize,
        text: String,
        to_agent: bool,
        parent: u64,
        cx: &mut Context<Self>,
    ) {
        let Some(s) = self.sessions.get(i) else {
            return;
        };
        let Some(project) = self.projects.get(s.project).and_then(|p| p["id"].as_str()) else {
            return;
        };
        self.begin_share(
            Pending {
                project: project.to_string(),
                session: Some(s.id),
                parent,
                agent: to_agent,
                masked: mask(&text),
                raw: text,
            },
            cx,
        );
    }
    fn begin_share(&mut self, pending: Pending, cx: &mut Context<Self>) {
        if self.sharing.is_some() || self.waiting || (!pending.agent && pending.raw.is_empty()) {
            return;
        }
        let sensitive = pending.raw != pending.masked;
        let detached = pending
            .session
            .is_some_and(|id| self.detached.contains_key(&id));
        self.sharing = Some(pending);
        if !sensitive {
            self.finish_share(Some(false), cx);
            return;
        }
        if detached {
            let main = self.main_window;
            cx.defer(move |cx| {
                let _ = main.update(cx, |_, w, _| w.activate_window());
            });
        }
        cx.notify();
    }
    fn finish_share(&mut self, masked: Option<bool>, cx: &mut Context<Self>) {
        let Some(p) = self.sharing.take() else { return };
        cx.notify();
        let Some(masked) = masked else {
            self.status = "Paylaşım iptal edildi".into();
            return;
        };
        let source = p.session.and_then(|id| {
            self.sessions.iter().position(|s| {
                s.id == id
                    && self
                        .projects
                        .get(s.project)
                        .is_some_and(|project| project["id"] == p.project)
            })
        });
        if self.waiting
            || self.jobs.busy
            || (p.session.is_some() && source.is_none())
            || (p.session.is_none() && self.project() != p.project)
        {
            self.status = "Kaynak değişti · İşlem iptal edildi".into();
            return;
        }
        let text = if masked { p.masked } else { p.raw };
        if p.agent {
            if let Some(i) = source {
                self.select(i, cx);
                if self.active != i || self.project() != p.project {
                    return;
                }
            }
            self.new_job(text, String::new(), cx);
            if let Some(draft) = self.jobs.drafts.last_mut() {
                draft.parent = p.parent;
            }
            self.status = "Taslak hazır · Göndermeden önce kontrol et".into();
        } else {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
            self.status = if masked {
                "Maskelenerek kopyalandı"
            } else {
                "Kopyalandı"
            }
            .into();
        }
        if let Some(i) = source {
            self.sessions[i].jump_bottom();
            self.sessions[i].viewport.copied = !p.agent;
        }
    }
    pub fn sharing_key(&mut self, k: &Keystroke, cx: &mut Context<Self>) -> bool {
        if self.sharing.is_none() {
            return false;
        }
        if k.key == "escape" {
            self.finish_share(None, cx)
        } else if k.modifiers.control && k.key == "m" {
            self.finish_share(Some(true), cx)
        }
        true
    }
}

pub fn panel(s: &Native, cx: &mut Context<Native>) -> AnyElement {
    let Some(p) = &s.sharing else {
        return div().into_any_element();
    };
    let target = if p.agent { "Ajan taslağı" } else { "Pano" };
    let label = if p.agent {
        "Olduğu gibi taslağa ekle"
    } else {
        "Olduğu gibi kopyala"
    };
    let preview = p
        .masked
        .lines()
        .filter(|l| l.contains("[gizli]"))
        .take(4)
        .map(|l| l.chars().take(110).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n");
    div()
        .absolute()
        .inset_0()
        .occlude()
        .flex()
        .items_center()
        .justify_center()
        .bg(rgba(0x060a10bb))
        .child(
            div()
                .w_full()
                .max_w(px(580.))
                .mx_3()
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .bg(rgb(0x1b2228))
                .border_1()
                .border_color(rgb(0x546168))
                .rounded_md()
                .child(
                    div()
                        .text_color(rgb(0xf4c88a))
                        .child(format!("{target} · Hassas bilgi olabilir")),
                )
                .child(div().text_color(rgb(0xb6c3ce)).child(
                    "Maskelenen satırları kontrol et. Otomatik tarama bazı bilgileri kaçırabilir.",
                ))
                .when(p.agent, |d| {
                    d.child("Yerel kayıt açıksa taslak diske yazılır.")
                })
                .child(
                    div()
                        .bg(rgb(0x10161a))
                        .p_2()
                        .text_size(px(12.))
                        .max_h(px(130.))
                        .overflow_hidden()
                        .font_family("Consolas")
                        .child(preview),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(
                            button("share-mask", "Maskele   Ctrl+M", true).on_click(
                                cx.listener(|s, _, _, cx| s.finish_share(Some(true), cx)),
                            ),
                        )
                        .child(
                            button("share-raw", label, false).on_click(
                                cx.listener(|s, _, _, cx| s.finish_share(Some(false), cx)),
                            ),
                        )
                        .child(
                            button("share-cancel", "İptal   Esc", false)
                                .on_click(cx.listener(|s, _, _, cx| s.finish_share(None, cx))),
                        ),
                ),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn masks_tokens_and_personal_paths() {
        for secret in [
            "Authorization: Bearer secret-value",
            "--api-key 'secret value'",
            r#"{"api_key": "secret value"}"#,
            "OPENAI_API_KEY=secret-value",
            "https://guest:secret@server.example/path",
            "ghp_secret1234567890",
            "-----BEGIN RSA PRIVATE KEY-----\nsecret\n-----END RSA PRIVATE KEY-----",
            "PRIVATE_KEY=-----BEGIN PRIVATE KEY-----\nsecret\n-----END PRIVATE KEY-----",
            "user.secret@domain.test",
            r"C:\Users\secret\AppData",
            "/home/secret/code",
        ] {
            let hidden = mask(secret);
            assert!(
                hidden.contains("[gizli]") && !hidden.contains("secret"),
                "{hidden}"
            );
        }
        let public = "Assets/Foo.cs(1,2) error CS0103\n0 warnings";
        assert_eq!(mask(public), public);
    }
    #[test]
    fn summary_keeps_first_failure_and_tail() {
        let output = format!(
            "first ERROR\nskip\n{}",
            (0..30)
                .map(|n| n.to_string())
                .collect::<Vec<_>>()
                .join("\n")
        );
        let text = summary("cargo check", Some(1), &output);
        assert!(text.contains("cargo check") && text.contains("İlk hata · first ERROR"));
        assert!(!text.contains("skip"));
        assert!(text.contains("Son 25 satır\n5\n6") && text.ends_with("29"));
    }
}
