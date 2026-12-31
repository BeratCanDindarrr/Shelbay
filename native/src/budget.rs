use crate::{meter, usage};
use serde::Deserialize;
use serde_json::Value;
use std::{path::Path, time::SystemTime};

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    cli: Option<Vec<String>>,
    models: Option<Vec<String>>,
    max_input_chars: Option<usize>,
    max_task_usd: Option<f64>,
    daily_tokens: Option<u64>,
    daily_usd: Option<f64>,
}

fn policy(name: &str, value: &Value) -> Result<Policy, String> {
    if !matches!(name, "main" | "review" | "build" | "art") {
        return Err(format!("Bilinmeyen görev rolü · {name}"));
    }
    let p: Policy = serde_json::from_value(value.clone()).map_err(|e| format!("{name} · {e}"))?;
    for list in [&p.cli, &p.models].into_iter().flatten() {
        if list.iter().any(|s| s.trim().is_empty() || s.trim() != s) {
            return Err(format!("{name} · Geçersiz CLI veya model adı"));
        }
    }
    for amount in [p.max_task_usd, p.daily_usd].into_iter().flatten() {
        money(amount)?;
    }
    Ok(p)
}

fn role_policy(profile: &Value, role: &str) -> Result<Policy, String> {
    match profile.get("roles") {
        None => Ok(Policy::default()),
        Some(roles) => policy(
            role,
            roles
                .get(role)
                .ok_or_else(|| format!("Rol kapalı · {role}"))?,
        ),
    }
}

pub fn validate(profile: &Value) -> Result<(), String> {
    if let Some(roles) = profile.get("roles") {
        for (role, value) in roles.as_object().ok_or("roles bir nesne olmalı")? {
            policy(role, value)?;
        }
    }
    Ok(())
}

// Same fixed point units as meter::price.
fn money(usd: f64) -> Result<u128, String> {
    let amount = (usd * 1e12).round();
    if !(0.0..=1e12).contains(&usd) || (usd > 0.0 && amount == 0.0) {
        return Err("Geçersiz USD tutarı".into());
    }
    Ok(amount as u128)
}

fn daily(
    p: &Policy,
    data: &Value,
    day: &str,
    prices: &Value,
    estimate: Option<u128>,
) -> Result<String, String> {
    if data["skipped"].as_u64() != Some(0) {
        return Err("Kullanım kayıtları eksik. Günlük bütçe doğrulanamadı.".into());
    }
    let mut tokens = 0u128;
    let mut cost = 0u128;
    let rows = data["rows"].as_array().ok_or("Kullanım okunamadı")?;
    for row in rows.iter().filter(|row| row["day"] == day) {
        for i in 0..4 {
            tokens += row["tokens"][i].as_u64().ok_or("Token bilgisi eksik")? as u128;
        }
        if p.daily_usd.is_some() {
            cost += meter::price(row, prices)
                .ok_or_else(|| format!("Fiyat eksik · {}", row["model"]))?;
        }
    }
    if p.daily_tokens.is_some_and(|n| tokens >= n as u128) {
        return Err(format!("Günlük proje sınırına ulaşıldı · {tokens} token"));
    }
    let mut label = format!("Bugün UTC · {tokens} token");
    if let Some(limit) = p.daily_usd {
        let spent = meter::usd(Some(cost));
        let cap = money(limit)?;
        let reserve = estimate.ok_or("Günlük bütçe için USD tahmini gerekli")?;
        if cost >= cap || reserve > cap - cost {
            return Err(format!(
                "Günlük proje bütçesi yetersiz · {spent} + {} tahmini / {limit} USD",
                meter::usd(Some(reserve))
            ));
        }
        label.push_str(&format!(" · {spent} / {limit} USD"));
    }
    Ok(label)
}

fn project_daily(p: &Policy, root: &Path, estimate: Option<u128>) -> Result<String, String> {
    let day = meter::utc_day(
        SystemTime::UNIX_EPOCH
            .elapsed()
            .map_err(|e| e.to_string())?
            .as_secs()
            / 86400,
    );
    let prices = if p.daily_usd.is_some() {
        meter::read_json(meter::PRICES)?
    } else {
        Value::Null
    };
    daily(p, &usage::usage(root)?, &day, &prices, estimate)
}

fn reservation(
    profile: &Value,
    batch: &[(String, String, Option<f64>)],
    active: &[(String, String, Option<f64>)],
) -> Result<Option<(Policy, u128)>, String> {
    // Every role sees the same project spend, so the smallest applicable limit wins.
    let mut limits = Policy::default();
    for (role, _, _) in batch.iter().chain(active) {
        let p = role_policy(profile, role)?;
        if let Some(limit) = p.daily_usd {
            limits.daily_usd = Some(limit.min(limits.daily_usd.unwrap_or(limit)));
        }
        if let Some(limit) = p.daily_tokens {
            limits.daily_tokens = Some(limit.min(limits.daily_tokens.unwrap_or(limit)));
        }
    }
    if limits.daily_usd.is_none() && limits.daily_tokens.is_none() {
        return Ok(None);
    }
    // Keep the full estimate until each job finishes, even if some usage has already arrived.
    let mut total = 0u128;
    for (_, cli, estimate) in active.iter().chain(batch) {
        if !matches!(cli.as_str(), "Codex" | "Claude") {
            return Err(format!("{cli} için günlük kullanım ölçülemiyor"));
        }
        if limits.daily_usd.is_none() {
            continue;
        }
        let value = estimate
            .ok_or_else(|| format!("{cli} · Günlük bütçe için her ajana USD tahmini gerekli"))?;
        total = total
            .checked_add(money(value)?)
            .ok_or("USD toplamı çok büyük")?;
    }
    Ok(Some((limits, total)))
}

pub fn admit_batch(
    profile: &Value,
    root: &Path,
    batch: &[(String, String, Option<f64>)],
    active: &[(String, String, Option<f64>)],
) -> Result<(), String> {
    if let Some((limits, total)) = reservation(profile, batch, active)? {
        project_daily(&limits, root, Some(total))?;
    }
    Ok(())
}

pub fn admit(
    profile: &Value,
    role: &str,
    cli: &str,
    model: &str,
    root: &Path,
    input: &str,
    estimate_usd: Option<f64>,
) -> Result<String, String> {
    let p = role_policy(profile, role)?;
    if p.cli
        .as_ref()
        .is_some_and(|list| !list.iter().any(|item| item == cli))
    {
        return Err(format!("{role} · {cli} izni yok"));
    }
    if p.models
        .as_ref()
        .is_some_and(|list| !list.iter().any(|item| item == model))
    {
        return Err(format!("{role} · İzinli bir model seç"));
    }
    let chars = input.chars().count();
    if let Some(max) = p.max_input_chars
        && chars > max
    {
        return Err(format!("Görev metni çok uzun · {chars} / {max} karakter"));
    }
    let estimate = estimate_usd.map(money).transpose()?;
    if let Some(limit) = p.max_task_usd
        && estimate.ok_or("Görev için USD tahmini gerekli")? > money(limit)?
    {
        return Err(format!("Görev bütçesi aşıldı · Sınır {limit} USD"));
    }
    let mut label = format!(
        "{chars} karakter · Tahmin {}",
        estimate
            .map(|n| meter::usd(Some(n)))
            .unwrap_or_else(|| "bilinmiyor".into())
    );
    if p.daily_tokens.is_some() || p.daily_usd.is_some() {
        if !matches!(cli, "Codex" | "Claude") {
            return Err(format!("{cli} için günlük kullanım ölçülemiyor"));
        }
        let usage = project_daily(&p, root, estimate)?;
        label.push_str(&format!(" · {usage}"));
    }
    Ok(label)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn roles_apply_before_launch() {
        let config = json!({"roles":{"review":{"cli":["Codex"], "models":["x"],"max_task_usd":1,"max_input_chars":2}}});
        validate(&config).unwrap();
        let check = |role, cli, model, input, estimate| {
            admit(&config, role, cli, model, Path::new("."), input, estimate)
        };
        assert!(check("review", "Codex", "x", "üç", Some(1.0)).is_ok());
        assert!(check("art", "Codex", "x", "üç", Some(1.0)).is_err());
        assert!(check("review", "Claude", "x", "üç", Some(1.0)).is_err());
        assert!(check("review", "Codex", "", "üç", Some(1.0)).is_err());
        assert!(check("review", "Codex", "x", "dört", Some(1.0)).is_err());
        for estimate in [None, Some(1.01), Some(f64::NAN), Some(-1.0)] {
            assert!(check("review", "Codex", "x", "üç", estimate).is_err());
        }
        assert!(validate(&json!({"roles":{"build":{"daily_us":1}}})).is_err());
    }

    #[test]
    fn parallel_budget_includes_active_sessions_and_strictest_role() {
        let config = json!({"roles":{"build":{"daily_usd":3},"review":{"daily_usd":2}}});
        let batch = [
            ("build".into(), "Claude".into(), Some(0.4)),
            ("review".into(), "Codex".into(), Some(0.3)),
        ];
        let data =
            json!({"skipped":0,"rows":[{"day":"today","model":"x","tokens":[1000000,0,0,0]}]});
        let prices = json!({"x":{"input":1}});
        let check = |active| {
            let (p, total) = reservation(
                &config,
                &batch,
                &[("review".into(), "Codex".into(), active)],
            )?
            .unwrap();
            daily(&p, &data, "today", &prices, Some(total))
        };
        assert!(check(Some(0.3)).is_ok());
        assert!(check(Some(0.31)).is_err());
        assert!(check(None).is_err());
        assert!(check(Some(f64::NAN)).is_err());
        let unknown = [("build".into(), "Claude".into(), None)];
        assert!(admit_batch(&config, Path::new("."), &unknown, &[]).is_err());
        assert!(admit_batch(&json!({}), Path::new("."), &unknown, &[]).is_ok());
    }
    #[test]
    fn prior_strict_role_limits_next_batch() {
        let config = json!({"roles":{"build":{},"review":{"daily_usd":1}}});
        let active = [("review".into(), "Codex".into(), Some(0.7))];
        let batch = [("build".into(), "Claude".into(), Some(0.4))];
        let (p, total) = reservation(&config, &batch, &active).unwrap().unwrap();
        assert!(
            daily(
                &p,
                &json!({"skipped":0,"rows":[]}),
                "today",
                &Value::Null,
                Some(total)
            )
            .is_err()
        );
        let unknown = [("build".into(), "Ollama".into(), Some(0.0))];
        assert!(reservation(&config, &unknown, &active).is_err());
        let tokens = json!({"roles":{"review":{"daily_tokens":100},"build":{}}});
        let no_price = [("build".into(), "Codex".into(), None)];
        let (limits, _) = reservation(&tokens, &no_price, &active).unwrap().unwrap();
        assert_eq!(limits.daily_tokens, Some(100));
        assert!(reservation(&tokens, &unknown, &active).is_err());
    }
    #[test]
    fn totals_only_today_and_fails_closed_for_unknown_prices() {
        let mut p = policy("main", &json!({"daily_tokens":1000001,"daily_usd":2})).unwrap();
        let data = json!({"skipped":0,"rows":[
            {"day":"today","model":"x","tokens":[900000,100000,0,0]},
            {"day":"yesterday","model":"y","tokens":[1000000,0,0,0]}
        ]});
        let prices = json!({"x":{"input":1,"cache_read":1}});
        assert!(daily(&p, &data, "today", &prices, Some(money(1.0).unwrap())).is_ok());
        assert!(daily(&p, &data, "today", &prices, Some(money(1.01).unwrap())).is_err());
        assert!(daily(&p, &data, "today", &Value::Null, None).is_err());
        p.daily_tokens = Some(1000000);
        assert!(daily(&p, &data, "today", &prices, None).is_err());
    }
}
