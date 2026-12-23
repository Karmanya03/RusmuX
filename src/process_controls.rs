use anyhow::Result;

#[cfg(windows)]
use anyhow::Context;

#[cfg(not(windows))]
use anyhow::bail;

#[cfg(windows)]
pub fn set_efficiency_mode(process_id: u32, enabled: bool) -> Result<()> {
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::Threading::{
            OpenProcess, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE,
            PROCESS_SET_INFORMATION, ProcessPowerThrottling, SetProcessInformation,
        },
    };

    // SAFETY: `OpenProcess` takes a plain access mask and process ID and returns
    // either a null value or an owned handle that is closed below.
    let process = unsafe { OpenProcess(PROCESS_SET_INFORMATION, 0, process_id) };
    if process.is_null() {
        return Err(std::io::Error::last_os_error())
            .with_context(|| format!("opening child process {process_id} for efficiency mode"));
    }

    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: if enabled {
            PROCESS_POWER_THROTTLING_EXECUTION_SPEED
        } else {
            0
        },
    };
    // SAFETY: the handle is valid, and the pointer and byte length describe the
    // stack-local `PROCESS_POWER_THROTTLING_STATE` value.
    let result = unsafe {
        SetProcessInformation(
            process,
            ProcessPowerThrottling,
            (&state as *const PROCESS_POWER_THROTTLING_STATE).cast(),
            std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        )
    };
    let update_error = (result == 0).then(std::io::Error::last_os_error);
    // SAFETY: `process` is the live handle returned by `OpenProcess` above and
    // is closed exactly once here.
    let close_result = unsafe { CloseHandle(process) };
    if let Some(error) = update_error {
        return Err(error).with_context(|| {
            format!("setting child process {process_id} efficiency mode to {enabled}")
        });
    }
    if close_result == 0 {
        return Err(std::io::Error::last_os_error())
            .with_context(|| format!("closing child process {process_id} handle"));
    }
    Ok(())
}

#[cfg(windows)]
pub fn trim_working_set(process_id: u32) -> Result<()> {
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::{
            ProcessStatus::K32EmptyWorkingSet,
            Threading::{OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_SET_QUOTA},
        },
    };

    // SAFETY: `OpenProcess` takes a plain access mask and process ID and returns
    // either a null value or an owned handle that is closed below.
    let process =
        unsafe { OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_SET_QUOTA, 0, process_id) };
    if process.is_null() {
        return Err(std::io::Error::last_os_error()).with_context(|| {
            format!("opening child process {process_id} to trim its working set")
        });
    }

    // SAFETY: `process` is a live handle opened with PROCESS_SET_QUOTA.
    let result = unsafe { K32EmptyWorkingSet(process) };
    let trim_error = (result == 0).then(std::io::Error::last_os_error);
    // SAFETY: `process` is the live handle returned by `OpenProcess` above and
    // is closed exactly once here.
    let close_result = unsafe { CloseHandle(process) };
    if let Some(error) = trim_error {
        return Err(error)
            .with_context(|| format!("trimming child process {process_id} working set"));
    }
    if close_result == 0 {
        return Err(std::io::Error::last_os_error())
            .with_context(|| format!("closing child process {process_id} handle"));
    }
    Ok(())
}

#[cfg(windows)]
pub fn working_set_bytes(process_id: u32) -> Result<u64> {
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::{
            ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
            Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
        },
    };

    // SAFETY: `OpenProcess` takes a plain access mask and process ID and returns
    // either a null value or an owned handle that is closed below.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process_id) };
    if process.is_null() {
        return Err(std::io::Error::last_os_error())
            .with_context(|| format!("opening child process {process_id} to read memory usage"));
    }

    let mut counters = PROCESS_MEMORY_COUNTERS_EX {
        cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        ..Default::default()
    };
    // SAFETY: the handle is valid, and the pointer and byte length describe the
    // live stack-local `PROCESS_MEMORY_COUNTERS_EX` value.
    let result = unsafe {
        K32GetProcessMemoryInfo(
            process,
            (&mut counters as *mut PROCESS_MEMORY_COUNTERS_EX).cast(),
            counters.cb,
        )
    };
    let query_error = (result == 0).then(std::io::Error::last_os_error);
    // SAFETY: `process` is the live handle returned by `OpenProcess` above and
    // is closed exactly once here.
    let close_result = unsafe { CloseHandle(process) };
    if let Some(error) = query_error {
        return Err(error)
            .with_context(|| format!("reading child process {process_id} working set"));
    }
    if close_result == 0 {
        return Err(std::io::Error::last_os_error())
            .with_context(|| format!("closing child process {process_id} handle"));
    }
    Ok(counters.WorkingSetSize as u64)
}

#[cfg(not(windows))]
pub fn set_efficiency_mode(_: u32, _: bool) -> Result<()> {
    bail!("Windows process efficiency mode is unavailable on this platform")
}

#[cfg(not(windows))]
pub fn trim_working_set(_: u32) -> Result<()> {
    bail!("Windows working-set trimming is unavailable on this platform")
}

#[cfg(not(windows))]
pub fn working_set_bytes(_: u32) -> Result<u64> {
    bail!("Windows process memory measurements are unavailable on this platform")
}
