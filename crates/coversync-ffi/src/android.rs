//! What only exists on Android: setting up the certificate check, and the
//! log.

use std::ffi::{CString, c_char, c_int};
use std::io;

use jni::errors::ThrowRuntimeExAndDefault;
use jni::objects::{JClass, JObject};
use jni::{EnvUnowned, jni_mangle};
use tracing_subscriber::filter::LevelFilter;

/// `Native.init(context)` in Kotlin, before anything else here.
#[jni_mangle("io.github.brpjerry.coversync.Native")]
pub fn init<'local>(mut env: EnvUnowned<'local>, _: JClass<'local>, context: JObject<'local>) {
    let _ = tracing_subscriber::fmt()
        .with_max_level(LevelFilter::INFO)
        .with_ansi(false)
        .without_time()
        .with_writer(|| Logcat)
        .try_init();
    env.with_env(|env| rustls_platform_verifier::android::init_with_env(env, context))
        .resolve::<ThrowRuntimeExAndDefault>();
}

#[link(name = "log")]
unsafe extern "C" {
    fn __android_log_write(priority: c_int, tag: *const c_char, text: *const c_char) -> c_int;
}

/// Android's log. `fmt` writes a line at a time.
struct Logcat;

impl io::Write for Logcat {
    fn write(&mut self, line: &[u8]) -> io::Result<usize> {
        const INFO: c_int = 4;
        let text: Vec<u8> = line.iter().copied().filter(|&b| b != 0).collect();
        if let Ok(text) = CString::new(text) {
            // SAFETY: both strings end in a zero and outlive the call.
            unsafe { __android_log_write(INFO, c"coversync".as_ptr(), text.as_ptr()) };
        }
        Ok(line.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
