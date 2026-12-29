//! Lightweight OS process memory snapshot behind a single `mod imp` split.

/// Resident (working set) and private committed byte counts for this process.
#[derive(Clone, Copy, Debug, Default)]
pub struct ProcessMemory {
    pub working_set_bytes: u64,
    pub private_bytes: u64,
}

/// Read the current process's memory usage, or `None` if unavailable on this platform.
pub fn current_process_memory() -> Option<ProcessMemory> {
    imp::current_process_memory()
}

#[cfg(windows)]
mod imp {
    use super::ProcessMemory;
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    pub(super) fn current_process_memory() -> Option<ProcessMemory> {
        let mut pmc: PROCESS_MEMORY_COUNTERS_EX = unsafe { std::mem::zeroed() };
        pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        let ok = unsafe {
            K32GetProcessMemoryInfo(
                GetCurrentProcess(),
                (&mut pmc as *mut PROCESS_MEMORY_COUNTERS_EX).cast::<PROCESS_MEMORY_COUNTERS>(),
                pmc.cb,
            )
        };
        if ok == 0 {
            return None;
        }
        Some(ProcessMemory {
            working_set_bytes: pmc.WorkingSetSize as u64,
            private_bytes: pmc.PrivateUsage as u64,
        })
    }
}

#[cfg(all(not(windows), not(target_family = "wasm")))]
mod imp {
    use super::ProcessMemory;

    pub(super) fn current_process_memory() -> Option<ProcessMemory> {
        let statm = std::fs::read_to_string("/proc/self/statm").ok()?;
        let mut parts = statm.split_whitespace();
        let _total_pages: u64 = parts.next()?.parse().ok()?;
        let rss_pages: u64 = parts.next()?.parse().ok()?;
        let page_size: u64 = 4096;
        let rss = rss_pages.saturating_mul(page_size);
        Some(ProcessMemory {
            working_set_bytes: rss,
            private_bytes: rss,
        })
    }
}

#[cfg(target_family = "wasm")]
mod imp {
    use super::ProcessMemory;

    pub(super) fn current_process_memory() -> Option<ProcessMemory> {
        None
    }
}
