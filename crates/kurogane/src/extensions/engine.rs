//! Runs the WebAssembly of extensions. A module gets a new instance for every run, can import
//! nothing but the one function that asks the panel, and is limited in computing, memory, time,
//! calls and the size of what it says.

use std::{
    pin::Pin,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll},
    time::{Duration, Instant},
};

use serde_json::Value;
use wasmtime::{
    Caller, Config, Engine, ExternType, Linker, Memory, Module, ResourceLimiter, Store,
    UpdateDeadline, ValType,
};

use super::host::Host;

/// The computing that one run may do, host calls not counted.
const COMPUTING: Duration = Duration::from_secs(1);
/// The whole of one run.
pub(crate) const IN_ALL: Duration = Duration::from_secs(10);
/// How often a running module is interrupted to look at the time.
const TICK: Duration = Duration::from_millis(10);
pub(crate) const MEMORY: usize = 64 * 1024 * 1024;
const TABLE_ELEMENTS: usize = 20_000;
pub(crate) const HOST_CALLS: u32 = 100;
pub(crate) const ANSWER: usize = 1024 * 1024;
/// What one host call may hand to the panel: a stored value with its key and quoting.
const QUESTION: usize = 512 * 1024;
const MAX_FUNCTIONS: u32 = 20_000;
const MAX_FUNCTION: u32 = 256 * 1024;
const MAX_LOCALS: u64 = 10_000;
const MAX_ALL_LOCALS: u64 = 1_000_000;

/// Why a run failed, in the panel's own words: nothing of the module is in it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Failure {
    Computing,
    TooLong,
    Memory,
    Crashed,
    Answer,
    TooLarge,
    Calls,
}

impl Failure {
    pub(crate) fn why(self) -> &'static str {
        match self {
            Self::Computing => "It took more than 1 second of computing.",
            Self::TooLong => "It took more than 10 seconds.",
            Self::Memory => "It used more memory than it may.",
            Self::Crashed => "It crashed.",
            Self::Answer => "Its answer was not understood.",
            Self::TooLarge => "Its answer was too large.",
            Self::Calls => "It asked the panel for too much.",
        }
    }
}

/// An engine with a thread that moves its clock on. The thread ends with the engine.
pub(crate) fn new() -> wasmtime::Result<Engine> {
    let mut config = Config::new();
    config.epoch_interruption(true);
    config.wasm_multi_memory(false);
    config.wasm_memory64(false);
    let engine = Engine::new(&config)?;
    let weak = engine.weak();
    std::thread::Builder::new()
        .name("extension-clock".into())
        .spawn(move || {
            loop {
                std::thread::sleep(TICK);
                let Some(engine) = weak.upgrade() else { break };
                engine.increment_epoch();
            }
        })?;
    Ok(engine)
}

fn leb(bytes: &mut &[u8]) -> Option<u32> {
    let mut value = 0_u64;
    for shift in (0..35).step_by(7) {
        let (first, rest) = bytes.split_first()?;
        *bytes = rest;
        value |= u64::from(first & 0x7f) << shift;
        if first & 0x80 == 0 {
            return u32::try_from(value).ok();
        }
    }
    None
}

fn take<'a>(bytes: &mut &'a [u8], len: u32) -> Option<&'a [u8]> {
    let (taken, rest) = bytes.split_at_checked(usize::try_from(len).ok()?)?;
    *bytes = rest;
    Some(taken)
}

/// Whether the functions are small and few enough to be compiled in a reasonable time. A module
/// that cannot be read here is left to the validator, which refuses it before it compiles it.
fn compiles_quickly(wasm: &[u8]) -> Option<bool> {
    let mut rest = wasm.get(8..)?;
    while let Some((&id, after)) = rest.split_first() {
        rest = after;
        let len = leb(&mut rest)?;
        let mut section = take(&mut rest, len)?;
        // The code section.
        if id != 10 {
            continue;
        }
        let functions = leb(&mut section)?;
        if functions > MAX_FUNCTIONS {
            return Some(false);
        }
        let mut all = 0_u64;
        for _ in 0..functions {
            let size = leb(&mut section)?;
            if size > MAX_FUNCTION {
                return Some(false);
            }
            let mut body = take(&mut section, size)?;
            let mut locals = 0_u64;
            for _ in 0..leb(&mut body)? {
                locals += u64::from(leb(&mut body)?);
                let (&kind, after) = body.split_first()?;
                body = after;
                // A reference type with its heap type after it.
                if matches!(kind, 0x63 | 0x64) {
                    leb(&mut body)?;
                }
            }
            all += locals;
            if locals > MAX_LOCALS || all > MAX_ALL_LOCALS {
                return Some(false);
            }
        }
    }
    Some(true)
}

/// Compiles a module and checks that it is one the panel can run. Takes its time: not for the
/// threads that serve requests.
pub(crate) fn compile(engine: &Engine, wasm: &[u8]) -> Result<Module, String> {
    // Only the binary form: `Module::new` would refuse text anyway without the `wat` feature.
    if !wasm.starts_with(b"\0asm") {
        return Err("server.wasm is not a WebAssembly module.".into());
    }
    if compiles_quickly(wasm) == Some(false) {
        return Err("server.wasm has too many or too large functions.".into());
    }
    let module = Module::new(engine, wasm)
        .map_err(|_| "server.wasm is not a module that the panel can run.".to_owned())?;
    for import in module.imports() {
        let ours = import.module() == "kurogane_v1"
            && import.name() == "call"
            && is_func(&import.ty(), &[ValType::I32, ValType::I32], &[ValType::I64]);
        if !ours {
            let name = format!("{}.{}", import.module(), import.name());
            return Err(crate::supervisor::clean(&format!(
                "server.wasm imports {name}. It may import only kurogane_v1.call."
            )));
        }
    }
    let memory = match module.get_export("memory") {
        Some(ExternType::Memory(memory)) if !memory.is_shared() => memory,
        _ => return Err("server.wasm does not export its memory.".into()),
    };
    if memory.minimum().saturating_mul(64 * 1024) > MEMORY as u64 {
        return Err("server.wasm needs more than 64 MiB of memory.".into());
    }
    let exports = |name, takes: &[ValType], gives: &[ValType]| {
        module
            .get_export(name)
            .is_some_and(|found| is_func(&found, takes, gives))
    };
    if !exports("alloc", &[ValType::I32], &[ValType::I32])
        || !exports("handle", &[ValType::I32, ValType::I32], &[ValType::I64])
    {
        return Err("server.wasm does not export alloc and handle as they should be.".into());
    }
    Ok(module)
}

fn is_func(found: &ExternType, takes: &[ValType], gives: &[ValType]) -> bool {
    let ExternType::Func(func) = found else {
        return false;
    };
    let same = |a: &ValType, b: &ValType| {
        matches!(
            (a, b),
            (ValType::I32, ValType::I32) | (ValType::I64, ValType::I64)
        )
    };
    func.params().len() == takes.len()
        && func.results().len() == gives.len()
        && func.params().zip(takes).all(|(a, b)| same(&a, b))
        && func.results().zip(gives).all(|(a, b)| same(&a, b))
}

/// How long a run has been computing: the time its future has been at work, which leaves out
/// what it waits for.
struct Meter(Mutex<(Duration, Instant)>);

impl Meter {
    fn lock(&self) -> std::sync::MutexGuard<'_, (Duration, Instant)> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn spent(&self) -> Duration {
        let meter = self.lock();
        meter.0 + meter.1.elapsed()
    }
}

struct Metered<F> {
    run: Pin<Box<F>>,
    meter: Arc<Meter>,
}

impl<F: Future> Future for Metered<F> {
    type Output = F::Output;

    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<F::Output> {
        self.meter.lock().1 = Instant::now();
        let polled = self.run.as_mut().poll(context);
        let mut meter = self.meter.lock();
        let spent = meter.1.elapsed();
        meter.0 += spent;
        drop(meter);
        polled
    }
}

struct Limits(Arc<AtomicBool>);

impl Limits {
    fn check(&self, fits: bool) -> wasmtime::Result<bool> {
        if fits {
            return Ok(true);
        }
        self.0.store(true, Ordering::Relaxed);
        Err(wasmtime::Error::msg("too much memory"))
    }
}

impl ResourceLimiter for Limits {
    fn memory_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        self.check(desired <= MEMORY)
    }

    fn table_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        self.check(desired <= TABLE_ELEMENTS)
    }

    fn instances(&self) -> usize {
        1
    }

    fn memories(&self) -> usize {
        1
    }

    fn tables(&self) -> usize {
        4
    }
}

struct Data {
    host: Host,
    limits: Limits,
    calls: u32,
    /// Set while the panel answers, so that `alloc` cannot ask again from inside the answer.
    asking: bool,
    /// The limit that ended the run, if it was one of the panel's.
    ended: Option<Failure>,
}

fn stop(caller: &mut Caller<'_, Data>, failure: Failure) -> wasmtime::Error {
    caller.data_mut().ended = Some(failure);
    wasmtime::Error::msg(failure.why())
}

/// The bytes that a module points at, if they are within its memory.
fn slice(data: &[u8], ptr: u32, len: u32) -> Option<&[u8]> {
    let start = usize::try_from(ptr).ok()?;
    data.get(start..start.checked_add(usize::try_from(len).ok()?)?)
}

fn memory(caller: &mut Caller<'_, Data>) -> wasmtime::Result<Memory> {
    caller
        .get_export("memory")
        .and_then(wasmtime::Extern::into_memory)
        .ok_or_else(|| wasmtime::Error::msg("no memory"))
}

async fn ask(mut caller: Caller<'_, Data>, ptr: u32, len: u32) -> wasmtime::Result<i64> {
    let data = caller.data_mut();
    data.calls += 1;
    if data.calls > HOST_CALLS || data.asking {
        return Err(stop(&mut caller, Failure::Calls));
    }
    data.asking = true;
    if len as usize > QUESTION {
        return Err(stop(&mut caller, Failure::Calls));
    }
    let memory = memory(&mut caller)?;
    let question = slice(memory.data(&caller), ptr, len)
        .ok_or_else(|| wasmtime::Error::msg("the question is outside the memory"))?
        .to_vec();
    let answer = caller.data_mut().host.answer(&question).await;
    let answer = serde_json::to_vec(&answer)?;
    let size = i32::try_from(answer.len())?;
    let alloc = caller
        .get_export("alloc")
        .and_then(wasmtime::Extern::into_func)
        .ok_or_else(|| wasmtime::Error::msg("no alloc"))?
        .typed::<i32, i32>(&caller)?;
    let at = alloc.call_async(&mut caller, size).await?.cast_unsigned();
    memory.write(&mut caller, at as usize, &answer)?;
    caller.data_mut().asking = false;
    Ok(((u64::from(at) << 32) | u64::from(size.cast_unsigned())).cast_signed())
}

/// One run: a new instance is given `request` and answers it.
pub(crate) async fn run(
    engine: &Engine,
    module: &Module,
    host: Host,
    request: &[u8],
) -> Result<Value, Failure> {
    let too_much = Arc::new(AtomicBool::new(false));
    let meter = Arc::new(Meter(Mutex::new((Duration::ZERO, Instant::now()))));
    let mut store = Store::new(
        engine,
        Data {
            host,
            limits: Limits(too_much.clone()),
            calls: 0,
            asking: false,
            ended: None,
        },
    );
    store.limiter(|data| &mut data.limits);
    let computing = meter.clone();
    store.set_epoch_deadline(1);
    store.epoch_deadline_callback(move |mut context| {
        if computing.spent() < COMPUTING {
            // Yields, so that the other work of this thread goes on.
            return Ok(UpdateDeadline::Yield(1));
        }
        context.data_mut().ended = Some(Failure::Computing);
        Ok(UpdateDeadline::Interrupt)
    });

    let work = Metered {
        run: Box::pin(instance(engine, module, &mut store, request)),
        meter,
    };
    let answered = tokio::time::timeout(IN_ALL, work).await;
    let failed = |fallback| {
        if too_much.load(Ordering::Relaxed) {
            Failure::Memory
        } else {
            store.data().ended.unwrap_or(fallback)
        }
    };
    match answered {
        Err(_) => Err(Failure::TooLong),
        Ok(Err(Ended::Trap)) => Err(failed(Failure::Crashed)),
        Ok(Err(Ended::Bad(failure))) => Err(failed(failure)),
        Ok(Ok(bytes)) => serde_json::from_slice(&bytes).map_err(|_| Failure::Answer),
    }
}

enum Ended {
    Trap,
    Bad(Failure),
}

impl From<wasmtime::Error> for Ended {
    fn from(error: wasmtime::Error) -> Self {
        tracing::debug!(error = %format!("{error:#}"), "an extension's run ended");
        Self::Trap
    }
}

async fn instance(
    engine: &Engine,
    module: &Module,
    store: &mut Store<Data>,
    request: &[u8],
) -> Result<Vec<u8>, Ended> {
    let mut linker = Linker::<Data>::new(engine);
    linker.func_wrap_async(
        "kurogane_v1",
        "call",
        |caller: Caller<'_, Data>, (ptr, len): (i32, i32)| {
            Box::new(ask(caller, ptr.cast_unsigned(), len.cast_unsigned()))
        },
    )?;
    // Runs the start function, under the same limits.
    let instance = linker.instantiate_async(&mut *store, module).await?;
    let memory = instance
        .get_memory(&mut *store, "memory")
        .ok_or(Ended::Trap)?;
    let alloc = instance.get_typed_func::<i32, i32>(&mut *store, "alloc")?;
    let handle = instance.get_typed_func::<(i32, i32), i64>(&mut *store, "handle")?;
    let size = i32::try_from(request.len()).map_err(|_| Ended::Trap)?;
    let at = alloc.call_async(&mut *store, size).await?;
    memory
        .write(&mut *store, at.cast_unsigned() as usize, request)
        .map_err(|_| Ended::Trap)?;
    let packed = handle.call_async(&mut *store, (at, size)).await?;
    let packed = packed.cast_unsigned();
    #[expect(clippy::cast_possible_truncation, reason = "the two halves")]
    let (at, len) = ((packed >> 32) as u32, packed as u32);
    if len as usize > ANSWER {
        return Err(Ended::Bad(Failure::TooLarge));
    }
    slice(memory.data(&*store), at, len)
        .map(<[u8]>::to_vec)
        .ok_or(Ended::Bad(Failure::Answer))
}

#[cfg(test)]
mod tests {
    use super::compiles_quickly;

    #[test]
    fn modules_that_would_take_long_to_compile_are_seen() {
        let small = wat::parse_str("(module (func (local i32)))").expect("wat");
        assert_eq!(compiles_quickly(&small), Some(true));
        let locals = format!("(module (func {}))", "(local i64)".repeat(10_001));
        assert_eq!(
            compiles_quickly(&wat::parse_str(locals).expect("wat")),
            Some(false)
        );
        let long = format!("(module (func {}))", "nop ".repeat(256 * 1024));
        assert_eq!(
            compiles_quickly(&wat::parse_str(long).expect("wat")),
            Some(false)
        );
    }
}
