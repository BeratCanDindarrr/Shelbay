use crate::Native;
use gpui::{Context, div, prelude::*, rgb};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::Path,
    process::Command,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub(crate) const PRICES: &str = ".local/usage-prices.json";
const ACTIVE: &str = ".local/usage-active.json";
const CATEGORIES: [&str; 4] = ["input", "cache_read", "cache_write", "output"];

#[derive(Default)]
pub struct Meter {
    elapsed: Option<BTreeMap<String, u64>>,
    last: Option<(String, Instant)>,
    last_save: Option<Instant>,
    project: String,
    rows: Vec<Value>,
    prices: Value,
    notice: String,
}

pub(crate) fn read_json(path: &str) -> Result<Value, String> {
    match fs::read_to_string(path) {
        Ok(s) => serde_json::from_str(s.trim_start_matches('\u{feff}'))
            .map_err(|e| format!("{path} · {e}")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(json!({})),
        Err(e) => Err(e.to_string()),
    }
}
impl Meter {
    fn load(&mut self) -> Result<(), String> {
        if self.elapsed.is_none() {
            self.elapsed =
                Some(serde_json::from_value(read_json(ACTIVE)?).map_err(|e| e.to_string())?);
        }
        Ok(())
    }
    fn save(&mut self) -> io::Result<()> {
        if let Some(totals) = &self.elapsed {
            fs::create_dir_all(".local")?;
            let tmp = ".local/usage-active.json.tmp";
            fs::write(tmp, serde_json::to_vec(totals)?)?;
            fs::rename(tmp, ACTIVE)?;
            self.last_save = Some(Instant::now());
        }
        Ok(())
    }
    pub fn xp(&self, id: &str) -> u64 {
        self.elapsed
            .as_ref()
            .and_then(|t| t.get(id))
            .copied()
            .unwrap_or(0)
            / 60000
    }
    fn edit_prices(&self) -> io::Result<()> {
        fs::create_dir_all(".local")?;
        if !Path::new(PRICES).exists() {
            let mut config = json!({});
            for row in &self.rows {
                if let Some(model) = row["model"].as_str() {
                    config[model] =
                        json!({"input":null,"cache_read":null,"cache_write":null,"output":null});
                }
            }
            let mut file = fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(PRICES)?;
            file.write_all(serde_json::to_string_pretty(&config)?.as_bytes())?;
        }
        let system = std::env::var_os("SystemRoot").ok_or(io::ErrorKind::NotFound)?;
        Command::new(Path::new(&system).join("System32/notepad.exe"))
            .arg(std::env::current_dir()?.join(PRICES))
            .spawn()?;
        Ok(())
    }
}
impl Drop for Meter {
    fn drop(&mut self) {
        if self.last.is_some() {
            let _ = self.save();
        }
    }
}

impl Native {
    pub fn track(&mut self) {
        let project = self.project();
        if project.is_empty() {
            return;
        }
        let now = Instant::now();
        let meter = &mut self.meter;
        if let Err(e) = meter.load() {
            self.status = e;
            return;
        }
        let Some((previous, at)) = meter.last.replace((project.clone(), now)) else {
            return;
        };
        let delta = now.duration_since(at);
        if previous != project || delta > Duration::from_secs(45) {
            return;
        }
        if let Some(map) = meter.elapsed.as_mut() {
            let total = map.entry(project).or_default();
            *total = total.saturating_add(delta.as_millis() as u64);
        }
        if meter
            .last_save
            .is_none_or(|last| last.elapsed().as_secs() >= 15)
            && let Err(e) = meter.save()
        {
            self.status = e.to_string()
        }
    }
    pub fn show_usage(&mut self, cx: &mut Context<Self>) {
        let id = self.project();
        self.show_meter = true;
        self.meter.notice.clear();
        self.meter.project = id.clone();
        self.meter.rows.clear();
        self.meter.prices = Value::Null;
        self.background_call("usage", json!([id]), cx, move |v, result, _| {
            if v.project() != id || !v.show_meter {
                return;
            }
            match result {
                Ok(data) => {
                    let day = utc_day(
                        SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_secs()
                            / 86400,
                    );
                    v.meter.rows = data["rows"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|row| row["day"] == day)
                        .cloned()
                        .collect();
                    if data["skipped"].as_u64().unwrap_or(0) > 0 {
                        v.meter.notice = "Bazı kayıtlar okunamadı. Toplam eksik olabilir.".into();
                    }
                }
                Err(e) => v.meter.notice = e.to_string(),
            }
        });
        match read_json(PRICES) {
            Ok(value) => self.meter.prices = value,
            Err(e) => self.meter.notice = e,
        }
        if let Err(e) = self.meter.load() {
            self.meter.notice = e
        }
        cx.notify();
    }
}

pub(crate) fn utc_day(mut days: u64) -> String {
    let mut year = 1970;
    loop {
        let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
        let length = if leap { 366 } else { 365 };
        if days < length {
            for (i, n) in [
                31,
                if leap { 29 } else { 28 },
                31,
                30,
                31,
                30,
                31,
                31,
                30,
                31,
                30,
                31,
            ]
            .into_iter()
            .enumerate()
            {
                if days < n {
                    return format!("{year}-{:02}-{:02}", i + 1, days + 1);
                }
                days -= n;
            }
        }
        days -= length;
        year += 1;
    }
}

pub(crate) fn price(row: &Value, config: &Value) -> Option<u128> {
    let rates = &config[row["model"].as_str()?];
    let mut total = 0_u128;
    for (i, key) in CATEGORIES.iter().enumerate() {
        let count = row["tokens"][i].as_u64()?;
        if count == 0 {
            continue;
        }
        let unit = rates[*key].as_f64()?;
        if !(0.0..=1e9).contains(&unit) {
            return None;
        }
        let scaled = (unit * 1e6).round();
        if unit > 0.0 && scaled == 0.0 {
            return None;
        }
        total += count as u128 * scaled as u128;
    }
    Some(total)
}
pub(crate) fn usd(amount: Option<u128>) -> String {
    let Some(v) = amount else {
        return "Fiyat eksik".into();
    };
    if v > 0 && v < 100_000_000 {
        return "< $0,0001".into();
    }
    let units = (v + 50_000_000) / 100_000_000;
    format!("{},{:04} USD", units / 10000, units % 10000)
}

pub fn meter(view: &Native, cx: &mut Context<Native>) -> impl IntoElement + use<> {
    let state = &view.meter;
    let project = view.project();
    let xp = state.xp(&project);
    let action = |id: &'static str, text: &'static str| {
        div()
            .id(id)
            .cursor_pointer()
            .px_2()
            .py_1()
            .rounded_sm()
            .bg(rgb(0x293236))
            .hover(|s| s.bg(rgb(0x35494a)))
            .child(text)
    };
    let controls = div()
        .flex()
        .items_center()
        .gap_2()
        .child(
            action("usage-refresh", "Yenile")
                .on_click(cx.listener(|this, _, _, cx| this.show_usage(cx))),
        )
        .child(
            action("usage-prices", "Fiyatlar").on_click(cx.listener(|this, _, _, cx| {
                if let Err(e) = this.meter.edit_prices() {
                    this.meter.notice = e.to_string();
                    cx.notify()
                }
            })),
        )
        .child(
            action("usage-close", "Kapat").on_click(cx.listener(|this, _, _, cx| {
                this.show_meter = false;
                cx.notify()
            })),
        );
    let label = |s: String| div().text_xs().text_color(rgb(0xb2bcc6)).child(s);
    let mut panel = div()
        .id("usage-panel")
        .size_full()
        .overflow_y_scroll()
        .bg(rgb(0x191c20))
        .text_color(rgb(0xe3e6e9))
        .text_sm()
        .p_3()
        .child(controls)
        .child(
            div()
                .mt_3()
                .text_lg()
                .text_color(rgb(0x8fe1bf))
                .child(format!("Seviye {}   ·   {xp} XP", 1 + xp / 60)),
        )
        .child(label(format!(
            "Etkin süre  {} sa {} dk   ·   {} dk sonra seviye atla",
            xp / 60,
            xp % 60,
            60 - xp % 60
        )))
        .child(label(
            "Her dakika 1 XP. 45 sn üzeri tuş araları sayılmaz.".into(),
        ));
    if project != state.project {
        return panel.child("Proje değişti. Yenile ile yükle.");
    }
    if !state.notice.is_empty() {
        panel = panel.child(
            div()
                .mt_3()
                .text_color(rgb(0xffc580))
                .child(state.notice.clone()),
        )
    }
    if state.rows.is_empty() {
        return panel.child(div().mt_3().child("Bugün (UTC) bu proje için veri yok."));
    }
    let total: u128 = state
        .rows
        .iter()
        .flat_map(|row| row["tokens"].as_array().into_iter().flatten())
        .filter_map(Value::as_u64)
        .map(u128::from)
        .sum();
    let estimate = state
        .rows
        .iter()
        .map(|row| price(row, &state.prices))
        .sum::<Option<u128>>();
    panel = panel
        .child(div().mt_3().child(format!("Bugün (UTC)  ·  {total} token")))
        .child(label(format!("Tahmini API eşdeğeri  {}", usd(estimate))));
    for row in &state.rows {
        let t = &row["tokens"];
        panel = panel.child(
            div()
                .mt_3()
                .pt_2()
                .border_t_1()
                .border_color(rgb(0x34393e))
                .child(format!(
                    "{}   ·   {}",
                    row["model"].as_str().unwrap_or("?"),
                    usd(price(row, &state.prices))
                ))
                .child(label(format!("Giriş {}    Çıkış {}", t[0], t[3])))
                .child(label(format!("Önbellek   Okuma {}   Yazma {}", t[1], t[2]))),
        )
    }
    panel.child(div().mt_3().child(label("Yerel Codex ve Claude kayıtları. Fiyatlar bölümünde milyon token başına USD girip kaydet ve yenile. Tahmin gerçek faturadan farklı olabilir.".into())))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn usage_cost_and_day() {
        assert_eq!(utc_day(0), "1970-01-01");
        assert_eq!(utc_day(19782), "2024-02-29");
        let row = json!({"model":"M","tokens":[1000000,1000,2000,1000000]});
        assert_eq!(price(&row, &Value::Null), None);
        let rates = json!({"M":{"input":1.25,"cache_read":0.5,"cache_write":2,"output":5}});
        assert_eq!(usd(price(&row, &rates)), "6,2545 USD");
    }
}
