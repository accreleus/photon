//! What the process costs right now, read from the kernel: the automation driver's `resources`
//! command (feature `automation`, debug builds only; README, "Resources"). Nothing here runs
//! unless the pilot asks.
//!
//! On Apple targets, one `proc_pid_rusage` (`RUSAGE_INFO_V6`, v4 when the kernel has no v6) gives
//! the physical footprint (the `TASK_VM_INFO` `phys_footprint` ledger, what Activity Monitor's
//! Memory column and jetsam count), resident size, CPU time and the package-idle and interrupt
//! wakeups; `TASK_POWER_INFO_V2` adds the timer wakeups and the GPU time the kernel charged to the
//! task; `task_threads` with `THREAD_EXTENDED_INFO` lists every thread's CPU time and name. Times
//! are converted from Mach ticks to nanoseconds. Every other target answers that it cannot.

/// One reading. Counters are cumulative since the process started: a rate is the difference
/// between two readings over the time between them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Reading {
    pub footprint_bytes: u64,
    pub lifetime_max_footprint_bytes: u64,
    pub resident_bytes: u64,
    pub cpu_user_ns: u64,
    pub cpu_system_ns: u64,
    /// Wakeups from package idle (the CPU left a deep idle state for this task).
    pub wakeups_idle: u64,
    /// Interrupt wakeups (timers, I/O and IPC arriving for this task's threads).
    pub wakeups_interrupt: u64,
    /// Timer wakeups the kernel binned by how soon they followed the last (`task_timer_wakeups_bin_1`
    /// and `_bin_2`); `None` when `TASK_POWER_INFO_V2` was refused.
    pub timer_wakeups: Option<(u64, u64)>,
    /// The GPU time charged to the task (`task_gpu_utilisation`, ns); `None` when not read.
    pub gpu_ns: Option<u64>,
    /// The kernel's energy estimate for the task (`ri_energy_nj`, v6 only).
    pub energy_nj: Option<u64>,
    pub threads: Vec<ThreadCpu>,
}

/// One thread: its kernel id (stable for its life), name, and CPU time so far.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ThreadCpu {
    pub id: u64,
    pub name: String,
    pub cpu_ns: u64,
    /// The thread [`read`] was called on.
    pub caller: bool,
}

/// Read the process's resources. `threads`: also list every thread (a few microseconds a thread).
pub fn read(threads: bool) -> Result<Reading, String> {
    imp::read(threads)
}

// libc marks its Mach calls deprecated in favour of the `mach2` crate; they are the same symbols,
// and this debug-only reader is not worth a new crate.
#[cfg(target_vendor = "apple")]
#[allow(deprecated)]
mod imp {
    use super::{Reading, ThreadCpu};

    extern "C" {
        // `<mach/mach_port.h>`; not in libc.
        fn mach_port_deallocate(
            task: libc::mach_port_t,
            name: libc::mach_port_t,
        ) -> libc::kern_return_t;
    }

    /// `RUSAGE_INFO_V6`: a UUID and 56 counters (`<sys/resource.h>`). Read by position, so a
    /// newer SDK's renamed reserved fields do not matter.
    #[repr(C)]
    struct RusageV6 {
        uuid: [u8; 16],
        counters: [u64; 56],
    }

    const RUSAGE_INFO_V6: libc::c_int = 6;
    const USER_TIME: usize = 0;
    const SYSTEM_TIME: usize = 1;
    const PKG_IDLE_WKUPS: usize = 2;
    const INTERRUPT_WKUPS: usize = 3;
    const RESIDENT_SIZE: usize = 6;
    const PHYS_FOOTPRINT: usize = 7;
    const LIFETIME_MAX_PHYS_FOOTPRINT: usize = 28;
    const ENERGY_NJ: usize = 40;

    /// `TASK_POWER_INFO_V2` (`<mach/task_info.h>`, arm64 layout: `task_energy` is present).
    #[repr(C)]
    #[derive(Default)]
    struct TaskPowerInfoV2 {
        total_user: u64,
        total_system: u64,
        task_interrupt_wakeups: u64,
        task_platform_idle_wakeups: u64,
        task_timer_wakeups_bin_1: u64,
        task_timer_wakeups_bin_2: u64,
        task_gpu_utilisation: u64,
        gpu_reserved: [u64; 3],
        #[cfg(target_arch = "aarch64")]
        task_energy: u64,
        task_ptime: u64,
        task_pset_switches: u64,
    }
    const TASK_POWER_INFO_V2: libc::task_flavor_t = 26;

    fn timebase() -> (u64, u64) {
        let mut info = libc::mach_timebase_info { numer: 0, denom: 0 };
        // SAFETY: `info` is a valid out-pointer for the call's duration.
        unsafe { libc::mach_timebase_info(&mut info) };
        if info.denom == 0 {
            (1, 1)
        } else {
            (u64::from(info.numer), u64::from(info.denom))
        }
    }

    pub fn read(threads: bool) -> Result<Reading, String> {
        let (numer, denom) = timebase();
        let ns = |ticks: u64| (u128::from(ticks) * u128::from(numer) / u128::from(denom)) as u64;
        // SAFETY: `getpid` has no preconditions.
        let pid = unsafe { libc::getpid() };
        let mut usage = RusageV6 {
            uuid: [0; 16],
            counters: [0; 56],
        };
        // SAFETY: the buffer is at least as large as the flavor asked for writes.
        let v6 = unsafe {
            libc::proc_pid_rusage(
                pid,
                RUSAGE_INFO_V6,
                (&mut usage as *mut RusageV6).cast::<libc::rusage_info_t>(),
            )
        } == 0;
        if !v6 {
            // SAFETY: as above; v4 is a prefix of v6.
            let ok = unsafe {
                libc::proc_pid_rusage(
                    pid,
                    libc::RUSAGE_INFO_V4,
                    (&mut usage as *mut RusageV6).cast::<libc::rusage_info_t>(),
                )
            } == 0;
            if !ok {
                return Err(format!(
                    "proc_pid_rusage: {}",
                    std::io::Error::last_os_error()
                ));
            }
        }
        let c = &usage.counters;
        let mut reading = Reading {
            footprint_bytes: c[PHYS_FOOTPRINT],
            lifetime_max_footprint_bytes: c[LIFETIME_MAX_PHYS_FOOTPRINT],
            resident_bytes: c[RESIDENT_SIZE],
            cpu_user_ns: ns(c[USER_TIME]),
            cpu_system_ns: ns(c[SYSTEM_TIME]),
            wakeups_idle: c[PKG_IDLE_WKUPS],
            wakeups_interrupt: c[INTERRUPT_WKUPS],
            energy_nj: v6.then_some(c[ENERGY_NJ]),
            ..Reading::default()
        };
        // SAFETY: `mach_task_self` reads a process-wide constant.
        let task = unsafe { libc::mach_task_self() };
        let mut power = TaskPowerInfoV2::default();
        let mut count = (std::mem::size_of::<TaskPowerInfoV2>()
            / std::mem::size_of::<libc::natural_t>())
            as libc::mach_msg_type_number_t;
        // SAFETY: `power` holds `count` naturals; the kernel writes at most that many.
        let kr = unsafe {
            libc::task_info(
                task,
                TASK_POWER_INFO_V2,
                (&mut power as *mut TaskPowerInfoV2).cast::<libc::integer_t>(),
                &mut count,
            )
        };
        if kr == libc::KERN_SUCCESS {
            reading.timer_wakeups = Some((
                power.task_timer_wakeups_bin_1,
                power.task_timer_wakeups_bin_2,
            ));
            reading.gpu_ns = Some(power.task_gpu_utilisation);
        }
        if threads {
            reading.threads = thread_list(task);
        }
        Ok(reading)
    }

    /// Every thread's id, name and CPU time. Ports are released as they are read.
    fn thread_list(task: libc::mach_port_t) -> Vec<ThreadCpu> {
        let mut list: libc::thread_act_array_t = std::ptr::null_mut();
        let mut count: libc::mach_msg_type_number_t = 0;
        // SAFETY: out-pointers valid for the call; on success the kernel hands us `count` ports in
        // memory we deallocate below.
        if unsafe { libc::task_threads(task, &mut list, &mut count) } != libc::KERN_SUCCESS {
            return Vec::new();
        }
        // SAFETY: `mach_thread_self` returns a send right we release below.
        let caller = unsafe { libc::mach_thread_self() };
        let mut threads = Vec::with_capacity(count as usize);
        for index in 0..count as usize {
            // SAFETY: `list` holds `count` ports.
            let port = unsafe { *list.add(index) };
            let mut info = libc::thread_extended_info::default();
            let mut info_count = libc::THREAD_EXTENDED_INFO_COUNT;
            // SAFETY: `info` holds `info_count` integers.
            let kr = unsafe {
                libc::thread_info(
                    port,
                    libc::THREAD_EXTENDED_INFO as libc::thread_flavor_t,
                    (&mut info as *mut libc::thread_extended_info).cast::<libc::integer_t>(),
                    &mut info_count,
                )
            };
            let mut ident = libc::thread_identifier_info {
                thread_id: 0,
                thread_handle: 0,
                dispatch_qaddr: 0,
            };
            let mut ident_count = libc::THREAD_IDENTIFIER_INFO_COUNT;
            // SAFETY: as above.
            let kr_ident = unsafe {
                libc::thread_info(
                    port,
                    libc::THREAD_IDENTIFIER_INFO as libc::thread_flavor_t,
                    (&mut ident as *mut libc::thread_identifier_info).cast::<libc::integer_t>(),
                    &mut ident_count,
                )
            };
            if kr == libc::KERN_SUCCESS {
                // SAFETY: `pth_name` is NUL-terminated within its array (the kernel copies
                // MAXTHREADNAMESIZE bytes, terminated).
                let name = unsafe { std::ffi::CStr::from_ptr(info.pth_name.as_ptr()) }
                    .to_string_lossy()
                    .into_owned();
                threads.push(ThreadCpu {
                    id: if kr_ident == libc::KERN_SUCCESS {
                        ident.thread_id
                    } else {
                        u64::from(port)
                    },
                    name,
                    cpu_ns: info.pth_user_time + info.pth_system_time,
                    caller: port == caller,
                });
            }
            // SAFETY: each port in the list is a send right the call gave us.
            unsafe { mach_port_deallocate(task, port) };
        }
        // SAFETY: the right `mach_thread_self` gave, and the list's own memory.
        unsafe {
            mach_port_deallocate(task, caller);
            libc::vm_deallocate(
                task,
                list as libc::vm_address_t,
                count as usize * std::mem::size_of::<libc::thread_act_t>(),
            );
        }
        threads
    }
}

#[cfg(not(target_vendor = "apple"))]
mod imp {
    use super::Reading;

    pub fn read(_threads: bool) -> Result<Reading, String> {
        Err("resource readings are implemented for Apple targets only".into())
    }
}

#[cfg(all(test, target_vendor = "apple"))]
mod tests {
    use super::*;

    #[test]
    fn a_reading_sees_this_process() {
        let first = read(true).unwrap();
        assert!(first.footprint_bytes > 1 << 20, "{first:?}");
        assert!(first.resident_bytes > 0);
        // Not `>= footprint_bytes`: `gather_rusage_info` reads the lifetime max before the
        // balance, and the kernel raises the max only after a credit is checked (deferred past
        // the PPL on Apple Silicon), so a reading taken while threads allocate can show the
        // footprint above the max. The max never falls, and this test binary passed 1 MiB long
        // ago, so it is at least that.
        assert!(first.lifetime_max_footprint_bytes > 1 << 20, "{first:?}");
        assert!(!first.threads.is_empty());
        assert_eq!(first.threads.iter().filter(|t| t.caller).count(), 1);
        // Burn a little CPU on this thread: its time and the process's move.
        let mut x = 0u64;
        for i in 0..20_000_000u64 {
            x = x.wrapping_mul(31).wrapping_add(i);
        }
        std::hint::black_box(x);
        let second = read(true).unwrap();
        let cpu = |r: &Reading| r.cpu_user_ns + r.cpu_system_ns;
        assert!(cpu(&second) > cpu(&first));
        let mine = |r: &Reading| r.threads.iter().find(|t| t.caller).map(|t| t.cpu_ns);
        assert!(mine(&second) > mine(&first));
    }
}
