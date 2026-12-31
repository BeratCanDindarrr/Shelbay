use portable_pty::{CommandBuilder, NativePtySystem, PtySize, PtySystem};
use serde_json::Value;
use std::io::{self, BufRead, Write};
use std::{env, thread};

#[cfg(windows)]
mod worker_job {
    use std::{
        io,
        os::windows::io::{FromRawHandle, OwnedHandle, RawHandle},
        ptr,
    };

    // WinNT.h JOBOBJECT_EXTENDED_LIMIT_INFORMATION, including the IO_COUNTERS block.
    #[repr(C)]
    #[derive(Default)]
    struct ExtendedLimits {
        time_limits: [i64; 2],
        flags: u32,
        working_sets: [usize; 2],
        process_limit: u32,
        affinity: usize,
        priority_and_scheduling: [u32; 2],
        io_counters: [u64; 6],
        memory_limits: [usize; 4],
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateJobObjectW(attributes: *const (), name: *const u16) -> RawHandle;
        fn SetInformationJobObject(
            job: RawHandle,
            class: i32,
            limits: *const ExtendedLimits,
            size: u32,
        ) -> i32;
        fn AssignProcessToJobObject(job: RawHandle, process: RawHandle) -> i32;
        fn GetCurrentProcess() -> RawHandle;
    }

    fn assign(process: RawHandle) -> io::Result<OwnedHandle> {
        const EXTENDED_LIMIT_INFORMATION: i32 = 9;
        const KILL_ON_JOB_CLOSE: u32 = 0x2000;
        let limits = ExtendedLimits {
            flags: KILL_ON_JOB_CLOSE,
            ..Default::default()
        };
        // SAFETY: the job is unnamed and non-inheritable, with one owned kernel handle.
        unsafe {
            let job = CreateJobObjectW(ptr::null(), ptr::null());
            if job.is_null() {
                return Err(io::Error::last_os_error());
            }
            let owner = OwnedHandle::from_raw_handle(job);
            if SetInformationJobObject(
                job,
                EXTENDED_LIMIT_INFORMATION,
                &limits,
                size_of::<ExtendedLimits>() as u32,
            ) == 0
                || AssignProcessToJobObject(job, process) == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(owner)
        }
    }

    pub fn attach_core() -> io::Result<()> {
        // Joining before spawn also covers grandchildren created during worker startup.
        let owner = assign(unsafe { GetCurrentProcess() })?;
        // The core itself is a member. Windows closes the handle on process exit.
        std::mem::forget(owner);
        Ok(())
    }

    #[test]
    fn job_close_stops_only_its_test_child() {
        use std::{os::windows::io::AsRawHandle, process::Command, time::Duration};
        if std::env::var_os("NT_JOB_TEST_CHILD").is_some() {
            std::thread::sleep(Duration::from_secs(5));
            return;
        }
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "worker_job::job_close_stops_only_its_test_child"])
            .env("NT_JOB_TEST_CHILD", "1")
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let handle = assign(child.as_raw_handle()).unwrap();
        assert!(child.try_wait().unwrap().is_none());
        let started = std::time::Instant::now();
        drop(handle);
        child.wait().unwrap();
        // Windows may report exit code 0 for a process terminated by job closure.
        assert!(started.elapsed() < Duration::from_secs(3));
    }
}

fn size(cols: u16, rows: u16) -> PtySize {
    PtySize {
        rows,
        cols,
        pixel_width: 0,
        pixel_height: 0,
    }
}

fn dimensions(v: &Value) -> Option<PtySize> {
    let cols = u16::try_from(v.get(0)?.as_u64()?).ok()?;
    let rows = u16::try_from(v.get(1)?.as_u64()?).ok()?;
    ((2..=1000).contains(&cols) && (1..=500).contains(&rows)).then(|| size(cols, rows))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args_os().skip(1);
    let mut exe = args.next().ok_or("missing executable")?;
    let opt_in = exe == "--managed-tree";
    if opt_in {
        exe = args.next().ok_or("missing managed executable")?;
    }
    let managed = opt_in
        || std::path::Path::new(&exe)
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("newterminal-worker.exe"));
    let mut command = CommandBuilder::new(exe);
    command.args(args);
    command.cwd(env::current_dir()?);
    let pair = NativePtySystem::default().openpty(size(100, 25))?;
    let mut reader = pair.master.try_clone_reader()?;
    let mut writer = pair.master.take_writer()?;
    #[cfg(windows)]
    if managed && let Err(e) = worker_job::attach_core() {
        println!("Görev başlatılamadı · Windows Job · {e}");
        return Err(e.into());
    }
    let mut child = pair.slave.spawn_command(command)?;
    drop(pair.slave);
    let (send, recv) = std::sync::mpsc::sync_channel(32);
    thread::spawn(move || {
        for line in io::stdin().lock().lines().map_while(Result::ok) {
            if send.send(line).is_err() {
                break;
            }
        }
    });
    let output = thread::spawn(move || -> io::Result<()> {
        use io::Read;
        let mut buf = [0; 16384];
        let mut out = io::stdout().lock();
        loop {
            let n = reader.read(&mut buf)?;
            if n == 0 {
                return Ok(());
            }
            out.write_all(&buf[..n])?;
            out.flush()?;
        }
    });
    let mut status = child.try_wait()?;
    while status.is_none() {
        match recv.recv_timeout(std::time::Duration::from_millis(80)) {
            Ok(line) => {
                let Ok(msg) = serde_json::from_str::<Value>(&line) else {
                    break;
                };
                if let Some(text) = msg.as_str() {
                    if writer.write_all(text.as_bytes()).is_err() {
                        break;
                    }
                } else if let Some(sz) = dimensions(&msg) {
                    if pair.master.resize(sz).is_err() {
                        break;
                    }
                } else {
                    break;
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        }
        status = child.try_wait()?;
    }
    if status.is_none() {
        #[cfg(windows)]
        if managed {
            // Let interactive tools handle Ctrl+C before the kernel closes the job.
            if writer.write_all(b"\x03").is_ok() {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
                while std::time::Instant::now() < deadline && child.try_wait()?.is_none() {
                    thread::sleep(std::time::Duration::from_millis(25));
                }
            }
            // Do not block ConPTY shutdown waiting for a descendant that owns its output.
            std::process::exit(1);
        }
        let _ = child.kill();
    }
    drop(writer);
    drop(pair.master);
    let _ = output.join();
    if let Some(s) = status {
        std::process::exit(s.exit_code() as i32)
    }
    Ok(())
}

#[test]
fn validates_size() {
    use serde_json::json;
    assert_eq!(dimensions(&json!([120, 32])).unwrap().cols, 120);
    for v in [
        json!([0, 0]),
        json!([-2, 30]),
        json!([65538, 30]),
        json!([80]),
    ] {
        assert!(dimensions(&v).is_none());
    }
}
