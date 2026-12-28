//! The memory that the reading of a project leaves empty.

/// Gives it back to the system. Reading a project takes many small pieces of memory, that several threads give back in any
/// order: for Linux, almost a third of the program is then only holes, that glibc keeps in case they are needed again.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub fn give_memory_back() {
    unsafe extern "C" {
        fn malloc_trim(pad: usize) -> i32;
    }
    // It can take some tenths of a second. Without a thread, the memory stays.
    let _ = std::thread::Builder::new().spawn(|| {
        // What was just used is not free yet.
        std::thread::sleep(std::time::Duration::from_secs(1));
        // SAFETY: glibc has it, any thread can call it at any time, and it only gives back what nobody uses.
        unsafe { malloc_trim(0) }
    });
}

/// The others do it alone, or can't.
#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
pub fn give_memory_back() {}
