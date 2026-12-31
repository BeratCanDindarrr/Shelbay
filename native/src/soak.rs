//! CPU baseline only. No GPUI layout, GPU presentation, subprocesses or timer waits.
use super::*;
#[cfg(test)]
use std::sync::mpsc;
#[test]
#[ignore = "400k line terminal baseline"]
fn stream_baseline() {
    let mut sessions: Vec<_> = (0..8)
        .map(|_| {
            (
                vt100::Parser::new(25, 100, 5000),
                shell::Shell::default(),
                String::new(),
            )
        })
        .collect();
    let mut samples = Vec::new();
    let start = Instant::now();
    for batch in 0..1000 {
        let mut buf = String::with_capacity(3000);
        for n in batch * 50..batch * 50 + 50 {
            use std::fmt::Write;
            write!(&mut buf, "\x1b[32m{n} Türkçe ✅\x1b[0m\r\n").unwrap();
        }
        let t = Instant::now();
        for (screen, sh, q) in &mut sessions {
            screen.process(buf.as_bytes());
            sh.observe(&buf);
            assert!(!inbox::observe(q, &buf));
        }
        samples.push(t.elapsed());
    }
    samples.sort();
    for (screen, _, _) in &sessions {
        assert!(screen.screen().contents().contains("49999 Türkçe ✅"));
    }
    println!(
        "8 x 50000 ANSI, 50 lines/stream/round, CPU only {:?}, p50 {:?}, p95 {:?}, max {:?}",
        start.elapsed(),
        samples[499],
        samples[949],
        samples[999]
    );
    let mut q = String::new();
    assert!(inbox::observe(&mut q, "Do you want to proceed? [y/n]"));
    let (tx, rx) = mpsc::channel();
    for i in 0..1024 {
        tx.send(json!([i % 7, "log"])).unwrap()
    }
    tx.send(json!([7, "[y/n]"])).unwrap();
    let mut ticks = 0;
    loop {
        ticks += 1;
        if rx.try_iter().take(128).any(|d| d[0] == 7) {
            break;
        }
    }
    assert_eq!(ticks, 9);
    println!("FIFO simulation: prompt in round {ticks}, behind 1024 queued chunks");
}

// Synthetic UI input path only. Never starts a CLI or sends a permission response.
pub fn run() -> Value {
    let (q, send) = stream::Queue::new(|| {});
    let mut states: Vec<_> = (0..8)
        .map(|_| {
            (
                vt100::Parser::new(25, 100, 5000),
                shell::Shell::default(),
                String::new(),
                String::new(),
                0usize,
                0usize,
            )
        })
        .collect();
    let started = Instant::now();
    let barrier = Arc::new(std::sync::Barrier::new(8));
    let workers: Vec<_> = (0..8)
        .map(|id| {
            let tx = send.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                let mut bytes = 0;
                let mut sent = None;
                for batch in 0..500 {
                    let mut part = String::new();
                    if batch == 1 {
                        barrier.wait();
                        if id == 7 {
                            sent = Some(Instant::now());
                            part.push_str("Do you want to proceed? [y/n]\r\n");
                        }
                    }
                    for n in batch * 100..batch * 100 + 100 {
                        use std::fmt::Write;
                        write!(&mut part, "\x1b[32m{n} Türkçe ✅\x1b[0m\r\n").unwrap();
                    }
                    if batch % 50 == 0 {
                        part.push_str("\x1b[6n")
                    }
                    bytes += part.len();
                    tx(json!([id, part]));
                }
                tx(json!([id, null]));
                (bytes, sent)
            })
        })
        .collect();
    let mut done = 0;
    let mut prompt = None;
    let mut times = vec![];
    while done < 8 {
        let start = Instant::now();
        let mut any = false;
        for _ in 0..64 {
            let Some(v) = q.pop() else { break };
            any = true;
            let id = v[0].as_u64().unwrap() as usize;
            let Some(t) = v[1].as_str() else {
                done += 1;
                continue;
            };
            let (p, sh, question, tail, len, replies) = &mut states[id];
            *len += t.len();
            stream::process(p, tail, t, |_, _| *replies += 1);
            sh.observe(t);
            if inbox::observe(question, t) && prompt.is_none() {
                prompt = Some(Instant::now())
            }
            if start.elapsed() >= Duration::from_millis(5) {
                break;
            }
        }
        if any {
            times.push(start.elapsed().as_micros())
        }
        if done < 8 {
            std::thread::sleep(Duration::from_millis(if any { 2 } else { 1 }))
        }
    }
    let mut ok = true;
    let mut delay = None;
    for (i, w) in workers.into_iter().enumerate() {
        let (len, sent) = w.join().unwrap();
        let (p, _, _, tail, bytes, replies) = &states[i];
        ok &= len == *bytes
            && *replies == 10
            && tail.is_empty()
            && p.screen().contents().contains("49999 Türkçe ✅");
        if let Some(t) = sent {
            delay = prompt.map(|r| r.saturating_duration_since(t).as_micros())
        }
    }
    times.sort_unstable();
    let peak = q.stats().1;
    json!({"ok":ok&&delay.is_some()&&peak<=512*1024,"streams":8,"lines":400000,"max_queue_bytes":peak,"prompt_us":delay,"elapsed_ms":started.elapsed().as_millis(),"cpu_round_p95_us":times[times.len()*95/100],"rounds":times.len(),"gpu_measured":false})
}
#[test]
#[ignore = "full engine load"]
fn fair_soak() {
    let r = run();
    println!("{r}");
    assert_eq!(r["ok"], true);
}
