//! WASM-обвязка над `sched_core::compute` — без внешних биндингов.
//!
//! Обмен через линейную память wasm:
//!
//! 1. хост вызывает `sched_alloc(len)` и кладёт в буфер JSON-запрос;
//! 2. вызывает `sched_call(ptr, len)` — получает указатель на ответ
//!    в формате `[длина: u32 little-endian][UTF-8 JSON]`;
//! 3. читает ответ и свободляет его `sched_free_result(ptr)`.
//!
//! Запрос — тот же, что у `schedd ipc` (`op`, `rule`, ...), плюс поле
//! `"now": "YYYY-MM-DDTHH:MM:SS"`: часов внутри wasm нет, время даёт хост.
//!
//! Операции: `validate`, `rule_next`, `between`, `prev`, `count`, `analyze`.

use serde_json::{Value, json};
use std::alloc::{Layout, alloc, dealloc};
use std::slice;

/// Выделяет `len` байт в линейной памяти wasm.
#[unsafe(no_mangle)]
pub extern "C" fn sched_alloc(len: usize) -> *mut u8 {
    if len == 0 {
        return std::ptr::null_mut();
    }
    unsafe { alloc(Layout::from_size_align_unchecked(len, 1)) }
}

/// Освобождает буфер запроса.
///
/// # Safety
///
/// `ptr` должен быть получен из `sched_alloc` с тем же `len` и ещё не освобождён.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sched_free(ptr: *mut u8, len: usize) {
    if ptr.is_null() || len == 0 {
        return;
    }
    unsafe { dealloc(ptr, Layout::from_size_align_unchecked(len, 1)) }
}

/// Выполняет запрос и возвращает указатель на буфер ответа.
///
/// # Safety
///
/// `ptr` должен указывать на `len` читаемых байт UTF-8 (буфер из `sched_alloc`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sched_call(ptr: *const u8, len: usize) -> *mut u8 {
    let input = if len == 0 || ptr.is_null() {
        &[][..]
    } else {
        unsafe { slice::from_raw_parts(ptr, len) }
    };

    let response = match std::str::from_utf8(input) {
        Ok(text) => match serde_json::from_str::<Value>(text) {
            Ok(request) => {
                let now = request
                    .get("now")
                    .and_then(Value::as_str)
                    .and_then(sched_core::compute::parse_naive);
                sched_core::compute::handle(&request, now)
            }
            Err(error) => error_response("invalid_syntax", error.to_string()),
        },
        Err(_) => error_response("invalid_syntax", "request is not valid UTF-8"),
    };

    let bytes = response.to_string().into_bytes();
    let mut buffer = Vec::with_capacity(4 + bytes.len());
    buffer.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    buffer.extend_from_slice(&bytes);

    let ptr = buffer.as_mut_ptr();
    std::mem::forget(buffer);
    ptr
}

/// Освобождает буфер ответа (`sched_call`).
///
/// # Safety
///
/// `ptr` должен быть указателем, который вернул `sched_call`, и освобождаться один раз.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sched_free_result(ptr: *mut u8) {
    if ptr.is_null() {
        return;
    }
    unsafe {
        let header = slice::from_raw_parts(ptr, 4);
        let len = u32::from_le_bytes([header[0], header[1], header[2], header[3]]) as usize;
        let total = 4 + len;
        drop(Vec::from_raw_parts(ptr, total, total));
    }
}

fn error_response(code: &str, message: impl Into<String>) -> Value {
    json!({ "ok": false, "error": { "code": code, "message": message.into() } })
}
