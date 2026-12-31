//! What the panel sees: `memory`, `alloc`, `handle`, and the one import.

use serde_json::Value;

#[link(wasm_import_module = "kurogane_v1")]
unsafe extern "C" {
    #[link_name = "call"]
    fn host_call(ptr: u32, len: u32) -> u64;
}

/// Space for the panel to write into. Each run has a new instance, so nothing is freed.
#[unsafe(no_mangle)]
pub extern "C" fn alloc(len: u32) -> u32 {
    Vec::<u8>::with_capacity(len as usize).leak().as_mut_ptr() as u32
}

/// The bytes at `ptr`. They have to be `len` initialised bytes that stay as they are.
unsafe fn bytes<'a>(ptr: u32, len: u32) -> &'a [u8] {
    if len == 0 {
        return &[];
    }
    // SAFETY: the caller's promise.
    unsafe { std::slice::from_raw_parts(ptr as *const u8, len as usize) }
}

/// `ptr << 32 | len` of bytes that stay until the instance is gone.
fn give(bytes: Vec<u8>) -> u64 {
    let bytes = bytes.leak();
    (bytes.as_ptr() as u64) << 32 | bytes.len() as u64
}

struct Panel;

impl crate::Host for Panel {
    fn call(&mut self, request: Value) -> Result<Value, String> {
        let request = request.to_string().into_bytes();
        // SAFETY: the panel reads `len` bytes at `ptr`, which live for the whole call.
        let answer = unsafe { host_call(request.as_ptr() as u32, request.len() as u32) };
        // SAFETY: the panel wrote its answer into space it took with `alloc`.
        let answer = unsafe { bytes((answer >> 32) as u32, answer as u32) };
        let mut answer: Value =
            serde_json::from_slice(answer).map_err(|_| "The panel's answer could not be read.")?;
        match answer.get("error") {
            Some(error) => Err(error["message"]
                .as_str()
                .unwrap_or("The panel refused.")
                .to_owned()),
            None => Ok(answer["ok"].take()),
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn handle(ptr: u32, len: u32) -> u64 {
    // SAFETY: the panel wrote the request into space it took with `alloc`.
    let request = unsafe { bytes(ptr, len) };
    give(crate::answer(request, &mut Panel))
}
