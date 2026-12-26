use crate::{app::Task, host};
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::{
    io::{BufRead, BufReader, Read, Write},
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::Duration,
};

const MAX: usize = 8 << 20;
struct Worker(Child);
impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
type Frame = (u64, u64, u64, u64, (String, Vec<Value>));
pub fn run(task: &mut Task, source: &str, args: &Value) -> Result<Value> {
    task.calls = 0;
    task.memory = 0;
    task.fuel = 0;
    task.invocations = 0;
    invoke(task, source, args)
}

// Parent workers are paused while the shared task executes a child.
pub fn invoke(task: &mut Task, source: &str, input_args: &Value) -> Result<Value> {
    task.check()?;
    let fuel_limit = task.settings.config.limits.fuel;
    let ancestor_memory = task.memory;
    let memory_limit = task.settings.config.limits.memory_bytes() - ancestor_memory;
    ensure!(fuel_limit > 0 && memory_limit > 0, "解释器预算耗尽");
    let mut last_fuel = 0;
    let exe = std::env::current_exe()?
        .with_file_name(format!("intrunner_worker{}", std::env::consts::EXE_SUFFIX));
    #[cfg(test)]
    let exe = std::env::var_os("INTRUNNER_TEST_WORKER")
        .map(std::path::PathBuf::from)
        .unwrap_or(exe);
    let mut cmd = Command::new(exe);
    cmd.env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
        // SAFETY: only use async-signal-safe syscalls before exec. Keep the
        // spawn error pipe intact until exec by setting close-on-exec.
        #[cfg(target_os = "linux")]
        unsafe {
            cmd.pre_exec(|| {
                if libc::syscall(
                    libc::SYS_close_range,
                    3u32,
                    u32::MAX,
                    libc::CLOSE_RANGE_CLOEXEC,
                ) < 0
                {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        #[cfg(target_os = "macos")]
        {
            let limit = unsafe { libc::sysconf(libc::_SC_OPEN_MAX) };
            ensure!(limit > 0, "无法确认句柄范围");
            unsafe {
                cmd.pre_exec(move || {
                    for fd in 3..limit as i32 {
                        if libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) < 0 {
                            let e = std::io::Error::last_os_error();
                            if e.raw_os_error() != Some(libc::EBADF) {
                                return Err(e);
                            }
                        }
                    }
                    Ok(())
                });
            }
        }
    }
    let mut worker = Worker(
        cmd.spawn()
            .context("执行器启动失败，请先构建 intrunner_worker")?,
    );
    task.invocations += 1;
    let mut input = worker.0.stdin.take().unwrap();
    let mut output = BufReader::new(worker.0.stdout.take().unwrap());
    let (tx, rx) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        loop {
            let mut line = vec![];
            if (&mut output)
                .take(MAX as u64 + 1)
                .read_until(b'\n', &mut line)
                .is_err()
                || line.len() > MAX
                || line.last() != Some(&b'\n')
                || tx.send(line).is_err()
            {
                break;
            }
        }
    });
    let task_id = crate::random()?;
    writeln!(
        input,
        "{}",
        serde_json::to_string(&(task_id, fuel_limit, memory_limit, source))?
    )?;
    writeln!(input, "{input_args}")?;
    for expected in 1..=task.settings.config.limits.max_host_calls as u64 + 1 {
        let line = loop {
            task.check()?;
            match rx.recv_timeout(Duration::from_millis(30)) {
                Ok(line) => break line,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => {
                    if worker.0.try_wait()?.and_then(|s| s.code()) == Some(42) {
                        bail!("解释器预算耗尽")
                    }
                    bail!("执行器终止、JS 异常或消息超额")
                }
            }
        };
        let (id, seq, fuel, memory, (op, args)): Frame =
            serde_json::from_slice(&line).context("协议错误")?;
        ensure!(
            id == task_id
                && seq == expected
                && fuel >= last_fuel
                && fuel <= fuel_limit
                && memory <= memory_limit,
            "任务或预算无效"
        );
        let delta = fuel - last_fuel;
        // Each Realm enforces its own limit. Only the cumulative statistics cross calls.
        task.fuel = task.fuel.saturating_add(delta);
        last_fuel = fuel;
        task.memory = ancestor_memory + memory;
        task.check()?;
        if op == "done" {
            ensure!(args.len() == 1, "返回值错误");
            return Ok(args.into_iter().next().unwrap());
        }
        task.calls += 1;
        ensure!(
            task.calls <= task.settings.config.limits.max_host_calls,
            "共享请求次数超额"
        );
        let value = host::handle(task, &op, &args, fuel)?;
        let reply = serde_json::to_string(&(id, seq, value))?;
        ensure!(reply.len() < MAX, "消息超额");
        writeln!(input, "{reply}")?;
    }
    bail!("请求次数超额")
}
