#![forbid(unsafe_code)]
use std::collections::TryReserveError;
use std::io::{self, BufRead};
use std::task::{Context, Poll, Waker};

use jillclimb::{CompileOptions, Host, Limit, Policy, Realm, Resource, ValueHandle, compile};
use jillclimb_local_storage::implement_storage;

struct Local;
impl Host for Local {
    type Error = TryReserveError;
    fn cancelled(&self) -> bool {
        false
    }
}
impl jillclimb::ExtensionHost for Local {}
implement_storage!(Local);

const MAX: usize = 8 << 20;
type Result<T, E = &'static str> = std::result::Result<T, E>;
fn line() -> Result<String> {
    use std::io::Read;
    let mut buf = String::new();
    io::stdin()
        .lock()
        .take(MAX as u64 + 1)
        .read_line(&mut buf)
        .map_err(|_| "ipc")?;
    if buf.len() > MAX || !buf.ends_with('\n') {
        return Err("ipc");
    }
    Ok(buf)
}

// Local never waits for external services. All user waits occur outside a poll.
fn run<T, E>(f: impl Future<Output = std::result::Result<T, E>>) -> Result<T> {
    match std::pin::pin!(f).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(v) => v.map_err(|_| "javascript"),
        Poll::Pending => Err("budget"),
    }
}

fn execute() -> Result<()> {
    let init = line()?;
    let args = line()?;
    let mut parts = init
        .trim_end()
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .ok_or("ipc")?
        .splitn(4, ',');
    let mut number = || {
        parts
            .next()
            .and_then(|v| v.parse::<usize>().ok())
            .ok_or("ipc")
    };
    let task = number()?;
    let mut policy = Policy::default();
    policy.set(Resource::Fuel, Limit::Finite(number()?));
    policy.set(Resource::MemoryBytes, Limit::Finite(number()?));
    let realm = Realm::new(&Local, &policy);
    let string = |v| {
        let ValueHandle::String(s) = v else {
            return Err("invalid result or rejected promise");
        };
        realm
            .with_string(s, |units| {
                if units.len() > MAX {
                    return Err("size");
                }
                String::from_utf16(units).map_err(|_| "utf16")
            })
            .map_err(|_| "string")?
    };
    let source = string(run(realm.parse_json(parts.next().ok_or("ipc")?.as_bytes()))?)?;
    let eval = |s: &str| {
        let program = run(compile(&Local, s, CompileOptions::default(), &policy))?;
        run(realm.execute_value(&program))
    };
    let bridge = eval(include_str!("bridge.js"))?.object().ok_or("bridge")?;
    let step = realm.retain_object(bridge).map_err(|_| "bridge")?;
    eval(&source)?;
    let call = |action: f64, v| {
        run(realm.call(
            realm.object_handle(&step).map_err(|_| "bridge")?,
            ValueHandle::Undefined,
            &[ValueHandle::Number(action), v],
        ))
    };
    call(0., run(realm.parse_json(args.as_bytes()))?)?;
    for id in 1..=u64::MAX {
        while run(realm.run_next_job())? {}
        let msg = string(call(2., ValueHandle::Undefined)?)?;
        if msg.len() > MAX - 128 || msg.contains(['\r', '\n']) {
            return Err("size");
        }
        let used = |r| realm.used(r).map_err(|_| "meter");
        println!(
            "[{task},{id},{},{},{msg}]",
            used(Resource::Fuel)?,
            used(Resource::MemoryBytes)?
        );
        if msg.starts_with("[\"done\",") {
            return Ok(());
        }
        let response = line()?;
        let data = response
            .trim_end()
            .strip_prefix(&format!("[{task},{id},"))
            .and_then(|s| s.strip_suffix(']'))
            .ok_or("ipc")?;
        call(1., run(realm.parse_json(data.as_bytes()))?)?;
    }
    Err("requests")
}
fn main() {
    let status = std::thread::Builder::new()
        .stack_size(32 << 20)
        .spawn(execute)
        .unwrap()
        .join();
    if let Ok(Err("budget")) = status {
        std::process::exit(42)
    }
    if !matches!(status, Ok(Ok(()))) {
        std::process::exit(1)
    }
}
