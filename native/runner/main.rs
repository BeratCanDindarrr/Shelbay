mod acp;
mod claude;
#[path = "../../src/loopback.rs"]
#[allow(dead_code)]
mod loopback;
mod ticket;
use std::{
    io::Write,
    process::{Command, Stdio},
};
fn run() -> Result<(), String> {
    let d = ticket::take(&std::env::args().nth(1).ok_or("Görev kimliği eksik")?)?;
    if d["acp"].is_array() {
        return acp::run(&d);
    }
    if d["cli"] == "Claude" {
        return claude::run(&d);
    }
    if d["cli"] == "ComfyUI" {
        let port = d["port"]
            .as_u64()
            .filter(|n| (1..=65535).contains(n))
            .ok_or("Port")?;
        let id = loopback::prompt(
            port as u16,
            d["body"].as_str().ok_or("ComfyUI içeriği eksik")?,
        )?;
        println!("NT_IMAGE {id}");
        return Ok(());
    }
    let mut c = Command::new(d["exe"].as_str().ok_or("CLI")?);
    c.current_dir(d["cwd"].as_str().ok_or("Dizin")?);
    for a in d["argv"].as_array().ok_or("Parametreler")? {
        c.arg(a.as_str().ok_or("Parametre")?);
    }
    let review = d["cross_review"] == true;
    if review {
        if d["cli"] != "Codex" {
            return Err("Desteklenmeyen inceleyici".into());
        }
        // Codex writes its transcript to stderr. Only stdout is the final answer.
        c.stdout(Stdio::piped());
    }
    let mut child = c.stdin(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
    let sent = child
        .stdin
        .take()
        .unwrap()
        .write_all(d["input"].as_str().ok_or("İçerik")?.as_bytes());
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    sent.map_err(|e| e.to_string())?;
    if review {
        let answer = String::from_utf8_lossy(&output.stdout);
        println!("{answer}");
        require_approval(&answer)?;
    }
    if !output.status.success() {
        return Err(format!("CLI · {}", output.status));
    }
    Ok(())
}

fn require_approval(answer: &str) -> Result<(), String> {
    if answer.trim() == "SHELBAY_APPROVE" {
        Ok(())
    } else {
        Err("Çapraz inceleme onaylanmadı".into())
    }
}

#[test]
fn exact_review_verdict_required() {
    assert!(require_approval("SHELBAY_APPROVE\n").is_ok());
    for text in [
        "",
        "reject SHELBAY_APPROVE",
        "SHELBAY_APPROVE\nfix bug",
        "SHELBAY_APPROVE?",
    ] {
        assert!(require_approval(text).is_err());
    }
}
fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(1)
    }
}
