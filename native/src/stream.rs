//! Per-PTY backpressure. Only producer threads may wait here. UI and dev host share the same policy.
use crate::{Sink, Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    future::{Future, poll_fn},
    sync::{Arc, Condvar, Mutex},
    task::{Poll, Waker},
};

const CAP: usize = 512 * 1024;
const CHUNK: usize = 8192;
const SHORT_REPLY: usize = 256;
#[derive(Default)]
struct Lane {
    chunks: VecDeque<String>,
    bytes: usize,
    eof: Option<Value>,
}
#[derive(Default)]
struct State {
    lanes: BTreeMap<u64, Lane>,
    ready: VecDeque<u64>,
    can_prioritize: bool,
    control: VecDeque<Value>,
    wake: Option<Waker>,
    closed: bool,
    peak: usize,
}
#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    room: Condvar,
}
pub struct Queue(Arc<Shared>);
impl Drop for Queue {
    fn drop(&mut self) {
        self.0.state.lock().unwrap().closed = true;
        self.0.room.notify_all();
    }
}
impl Queue {
    pub fn new(wake_host: impl Fn() + Send + Sync + 'static) -> (Self, Sink) {
        let shared = Arc::new(Shared::default());
        let q = Self(shared.clone());
        let sink: Sink = Arc::new(move |v| {
            let mut s = shared.state.lock().unwrap();
            let id = v[0].as_u64();
            let mut text = v[1].as_str();
            loop {
                let n = text.map_or(0, |t| t.floor_char_boundary(CHUNK.min(t.len())));
                while !s.closed
                    && id.is_some_and(|i| s.lanes.get(&i).is_some_and(|l| l.bytes + n > CAP))
                {
                    s = shared.room.wait(s).unwrap();
                }
                if s.closed {
                    return;
                }
                let empty = s.ready.is_empty() && s.control.is_empty();
                if let Some(i) = id {
                    if !s.lanes.contains_key(&i) {
                        s.ready.push_back(i);
                    }
                    let lane = s.lanes.entry(i).or_default();
                    if let Some(t) = text {
                        let (part, rest) = t.split_at(n);
                        if let Some(last) = lane.chunks.back_mut().filter(|l| l.len() + n <= CHUNK)
                        {
                            last.push_str(part)
                        } else {
                            lane.chunks.push_back(part.to_owned())
                        }
                        lane.bytes += n;
                        let used = lane.bytes;
                        s.peak = s.peak.max(used);
                        text = (!rest.is_empty()).then_some(rest);
                    } else {
                        lane.eof = Some(v[2].clone())
                    }
                } else {
                    s.control.push_back(v.clone());
                    text = None;
                }
                if empty {
                    let w = s.wake.take();
                    drop(s);
                    if let Some(w) = w {
                        w.wake()
                    }
                    wake_host();
                    if text.is_none() {
                        return;
                    }
                    s = shared.state.lock().unwrap();
                } else if text.is_none() {
                    return;
                }
            }
        });
        (q, sink)
    }
    pub async fn wait(&self, timer: impl Future<Output = ()>) {
        let mut timer = std::pin::pin!(timer);
        poll_fn(|cx| {
            let mut s = self.0.state.lock().unwrap();
            if !s.ready.is_empty() || !s.control.is_empty() || timer.as_mut().poll(cx).is_ready() {
                s.wake = None;
                Poll::Ready(())
            } else {
                s.wake = Some(cx.waker().clone());
                Poll::Pending
            }
        })
        .await
    }
    pub fn stats(&self) -> (usize, usize) {
        let s = self.0.state.lock().unwrap();
        (s.lanes.values().map(|l| l.bytes).sum(), s.peak)
    }
    pub fn pending(&self) -> bool {
        let s = self.0.state.lock().unwrap();
        !s.ready.is_empty() || !s.control.is_empty()
    }
    pub fn pop(&self) -> Option<Value> {
        let mut s = self.0.state.lock().unwrap();
        // A handoff is a fence. Process every earlier PTY byte before taking the snapshot.
        if s.ready.is_empty()
            || s.control
                .front()
                .is_some_and(|v| v[0] != "handoff" && v[0] != "reload")
        {
            return s.control.pop_front();
        }
        // Let a short echo or prompt pass bulk output at most once per FIFO turn.
        let next = if s.can_prioritize {
            s.ready
                .iter()
                .position(|id| s.lanes[id].bytes <= SHORT_REPLY)
                .unwrap_or(0)
        } else {
            0
        };
        let id = s.ready.remove(next)?;
        s.can_prioritize = next == 0;
        let lane = s.lanes.get_mut(&id).unwrap();
        let t = lane.chunks.pop_front();
        lane.bytes -= t.as_ref().map_or(0, String::len);
        let exit = lane.eof.clone();
        if !lane.chunks.is_empty() || t.is_some() && exit.is_some() {
            s.ready.push_back(id)
        } else {
            s.lanes.remove(&id);
        }
        drop(s);
        self.0.room.notify_all();
        Some(Value::Array(vec![
            json!(id),
            t.map_or(Value::Null, Value::String),
            exit.unwrap_or(Value::Null),
        ]))
    }
}
// Keep a partial cursor report request across arbitrary pipe boundaries.
pub fn process(
    parser: &mut vt100::Parser,
    tail: &mut String,
    part: &str,
    mut respond: impl FnMut(u16, u16),
) {
    const DSR: &str = "\x1b[6n";
    let mut joined;
    let text = if tail.is_empty() {
        part
    } else {
        joined = std::mem::take(tail);
        joined.push_str(part);
        &joined
    };
    let suffix = (1..DSR.len())
        .rev()
        .find(|n| text.ends_with(&DSR[..*n]))
        .unwrap_or(0);
    let (body, rest) = text.split_at(text.len() - suffix);
    tail.push_str(rest);
    for (i, p) in body.split(DSR).enumerate() {
        if i > 0 {
            let (r, c) = parser.screen().cursor_position();
            respond(r + 1, c + 1)
        }
        parser.process(p.as_bytes());
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn short_replies_skip_bulk_without_starving_it() {
        let (q, send) = Queue::new(|| {});
        for id in 1..=7 {
            send(json!([id, "x".repeat(2 * CHUNK)]));
        }
        for id in 1..=7 {
            send(json!([8, "ack"]));
            assert_eq!(q.pop().unwrap()[0], id);
            assert_eq!(q.pop().unwrap()[0], 8);
        }
        for id in 1..=7 {
            assert_eq!(q.pop().unwrap()[0], id);
        }
        assert!(!q.pending());
    }
    #[test]
    fn fair_and_ordered() {
        let (q, send) = Queue::new(|| {});
        let text = "ö🙂".repeat(80000);
        send(json!([1, text]));
        send(json!([1, null]));
        send(json!([2, "[y/n]"]));
        send(json!(["handoff"]));
        let mut got = q.pop().unwrap()[1].as_str().unwrap().to_owned();
        assert_eq!(q.pop().unwrap()[0], 2);
        while let Some(t) = q.pop().unwrap()[1].as_str() {
            got.push_str(t)
        }
        assert_eq!(got, text);
        assert_eq!(q.pop().unwrap()[0], "handoff");
        assert!(!q.pending());
    }
    #[test]
    fn blocked_writer_exits_on_drop() {
        let (q, send) = Queue::new(|| {});
        send(json!([1, "a".repeat(CAP)]));
        let t = std::thread::spawn(move || send(json!([1, "x"])));
        assert_eq!(q.stats(), (CAP, CAP));
        drop(q);
        t.join().unwrap();
    }
    #[test]
    fn split_dsr() {
        let mut p = vt100::Parser::new(12, 40, 0);
        let mut tail = String::new();
        let mut replies = vec![];
        for t in ["ab\x1b", "[", "6", "ncd\x1b[", "31m!"] {
            process(&mut p, &mut tail, t, |r, c| replies.push((r, c)))
        }
        assert_eq!(replies, [(1, 3)]);
        assert_eq!(p.screen().contents(), "abcd!");
    }
}
