#![forbid(unsafe_code)]
use anyhow::{Result, ensure};
use rquickjs::{Context, Function, Persistent, Runtime};
use std::io::{self, BufRead, Read};

const MAX: usize = 8 << 20;

fn line() -> Result<String> {
    let mut buf = String::new();
    io::stdin()
        .lock()
        .take(MAX as u64 + 1)
        .read_line(&mut buf)?;
    ensure!(buf.len() <= MAX && buf.ends_with('\n'), "invalid IPC line");
    Ok(buf)
}

fn execute() -> Result<()> {
    let (task, limit, source): (u64, usize, String) = serde_json::from_str(&line()?)?;
    ensure!(limit > 0, "empty memory budget");
    let rt = Runtime::new()?;
    rt.set_memory_limit(limit);
    rt.set_max_stack_size(512 << 10);
    let context = Context::full(&rt)?;
    let args = line()?;
    let step = context.with(|ctx| -> Result<_> {
        let step: Function = ctx.eval(include_str!("bridge.js"))?;
        ctx.eval::<(), _>(source)?;
        step.call::<_, ()>((0, ctx.json_parse(args)?))?;
        Ok(Persistent::save(&ctx, step))
    })?;
    for id in 1..=u64::MAX {
        let msg = context.with(|ctx| -> Result<String> {
            ctx.drain_jobs()
                .map_err(|_| anyhow::anyhow!("job failed"))?;
            Ok(step.clone().restore(&ctx)?.call((2,))?)
        })?;
        ensure!(
            msg.len() <= MAX - 128 && !msg.contains(['\r', '\n']),
            "invalid frame"
        );
        let memory = rt.memory_usage().malloc_size;
        println!("[{task},{id},{memory},{msg}]");
        if msg.starts_with("[\"done\",") {
            return Ok(());
        }
        let response = line()?;
        let data = response
            .trim_end()
            .strip_prefix(&format!("[{task},{id},"))
            .and_then(|s| s.strip_suffix(']'))
            .ok_or_else(|| anyhow::anyhow!("invalid reply"))?;
        context.with(|ctx| -> rquickjs::Result<()> {
            step.clone().restore(&ctx)?.call((1, ctx.json_parse(data)?))
        })?;
    }
    anyhow::bail!("request overflow")
}

fn main() {
    if execute().is_err() {
        std::process::exit(1);
    }
}
