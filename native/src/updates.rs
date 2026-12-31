use super::*;
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};

const REPO: &str = "BeratCanDindarrr/Shelbay";
const KEY: Option<&str> = option_env!("SHELBAY_RELEASE_KEY");
const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Default)]
pub enum State {
    #[default]
    Idle,
    Checking,
    Available(String),
    Downloading,
    Ready(String),
}

impl State {
    pub fn label(&self) -> Option<String> {
        match self {
            Self::Available(tag) if KEY.is_none() => Some(format!("Sürümü aç {tag}")),
            Self::Available(tag) => Some(format!("Güncelle {tag}")),
            Self::Downloading => Some("İndiriliyor…".into()),
            Self::Ready(_) => Some("Kapatınca kur".into()),
            _ => None,
        }
    }
}

pub fn enabled() -> bool {
    !doctor::safe_mode()
        && std::env::args().len() == 1
        && std::env::current_exe().is_ok_and(|p| p.ends_with("Shelbay.exe"))
}

fn script(mode: &str, tag: &str) -> Command {
    let mut cmd = Command::new(
        Path::new(&std::env::var_os("SystemRoot").unwrap())
            .join(r"System32\WindowsPowerShell\v1.0\powershell.exe"),
    );
    cmd.args([
        "-NoLogo",
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        include_str!("updates.ps1"),
    ])
    .current_dir(std::env::current_exe().unwrap().parent().unwrap())
    .env("SB_MODE", mode)
    .env("SB_TAG", tag)
    .env("SB_VERSION", VERSION)
    .env("SB_REPO", REPO)
    .env("SB_KEY", KEY.unwrap_or_default())
    .env("SB_PID", std::process::id().to_string())
    .creation_flags(0x08000000)
    .stdin(Stdio::null());
    cmd
}

impl Native {
    pub fn update_button(&self, cx: &mut Context<Self>) -> Option<gpui::Stateful<gpui::Div>> {
        self.update.label().map(|label| {
            button("update", label, true)
                .flex_none()
                .on_click(cx.listener(|s, _, _, cx| s.download_release(cx)))
        })
    }

    pub fn check_release(&mut self, manual: bool, cx: &mut Context<Self>) {
        self.run_update("stable", manual, cx)
    }

    pub fn check_beta(&mut self, cx: &mut Context<Self>) {
        self.run_update("beta", true, cx)
    }

    pub fn download_release(&mut self, cx: &mut Context<Self>) {
        if KEY.is_none() {
            cx.open_url(&format!("https://github.com/{REPO}/releases"));
            return;
        }
        self.run_update("download", true, cx)
    }

    fn run_update(&mut self, mode: &'static str, manual: bool, cx: &mut Context<Self>) {
        cx.notify();
        if !enabled() {
            self.status = format!(
                "Shelbay {VERSION} · Güncelleme için imzalı dağıtım sürümünü normal modda aç."
            );
            return;
        }
        let tag = match &self.update {
            State::Ready(_) => {
                self.status = "Kurulum için Shelbay'i kapat. Uygulama yeniden açılacak.".into();
                return;
            }
            State::Checking | State::Downloading => return,
            State::Available(tag) if mode == "download" => tag.clone(),
            _ => String::new(),
        };
        if mode == "download" {
            self.update = State::Downloading;
            self.status = format!("{tag} indiriliyor · İmza doğrulanınca çıkışta kurulacak");
        } else {
            self.update = State::Checking;
            if manual {
                self.status = "GitHub sürümleri denetleniyor…".into();
            }
        }
        let mut command = script(mode, &tag);
        let task = cx
            .background_executor()
            .spawn(async move { command.output() });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |s, cx| {
                s.update = State::Idle;
                match result {
                    Ok(out) if out.status.success() => {
                        let version = String::from_utf8_lossy(&out.stdout).trim().to_owned();
                        if mode == "download" && version == "verified" {
                            s.update = State::Ready(tag);
                            s.status = "İmza doğrulandı · Kurup yeniden başlatmak için Shelbay'i kapat.".into();
                        } else if version.starts_with('v') {
                            s.status = if KEY.is_some() {
                                format!("Shelbay {version} hazır · Güncelle'ye tıklayınca indirilir, çıkışta kurulur.")
                            } else {
                                format!("Shelbay {version} hazır · İlk imzalı paketi GitHub'dan kur.")
                            };
                            s.update = State::Available(version);
                        } else if manual {
                            s.status = format!("Shelbay {VERSION} güncel");
                        }
                    }
                    _ if mode == "download" => {
                        s.update = State::Available(tag);
                        s.status = "İndirme veya imza doğrulaması başarısız · Kurulum iptal edildi.".into();
                    }
                    _ if manual => s.status = "GitHub sürümleri alınamadı · Bağlantıyı ve depoyu denetle.".into(),
                    _ => {}
                }
                cx.notify();
            });
        }).detach();
    }

    pub fn install_on_exit(&mut self, cx: &mut Context<Self>) -> bool {
        if let State::Ready(tag) = &self.update {
            if self.code != self.original || self.browser.dirty() || !self.jobs.queue.empty() {
                self.status = "Önce değişiklikleri kaydet ve görev sırasını tamamla.".into();
                cx.notify();
                return false;
            }
            if script("install", tag).spawn().is_err() {
                self.update = State::Idle;
                self.status = "Kurulum başlatılamadı · Güncellemeyi yeniden denetle.".into();
                cx.notify();
                return false;
            }
        }
        true
    }
}
