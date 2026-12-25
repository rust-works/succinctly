//! The memory the jq call machine's bound reads (#8064): what the process holds now, and the most
//! it may hold, which `jq_runner::call_machine` installs as the machine's probe
//! (`path_mode::set_call_machine_memory`).
//!
//! **What is read.** On Linux the resident set, the second field of `/proc/self/statm` times the
//! page size, read with `pread` on a descriptor opened once. On macOS the physical footprint
//! (`TASK_VM_INFO`'s `phys_footprint`), the figure the kernel's memory-pressure limits act on,
//! plus the pages marked reusable (its `reusable`): the footprint keeps pages the system has
//! compressed, so a run that has pushed its own memory into the compressor is not read as having
//! shrunk, and the reusable pages are those it drops when an allocator marks them
//! `MADV_FREE_REUSABLE`, and does not count again if they are written without
//! `MADV_FREE_REUSE` ([`apple::footprint`], #8130). Elsewhere nothing is read, so no probe is
//! installed and the machine keeps the shipped output bound.
//!
//! **The limit**, computed once per process ([`limit`]), when a run of the machine first samples
//! (`jq_runner::call_machine` installs it lazily), so a run that ends sooner reads none of this:
//! the least of half the physical memory, half the cgroup's limit (v2: the least `memory.max` of
//! the process's cgroup and its ancestors, each of which the kernel enforces; v1: `memory.stat`'s
//! `hierarchical_memory_limit` of its memory cgroup), and, under a `ulimit -v` cap, what the
//! process holds then plus a quarter of the address space the cap leaves then. There is no fixed
//! term: ADR-0018 lets the machine refuse only to keep the host up, and a fixed ceiling would
//! refuse programs jq answers on a machine with the memory for them, counting the input document
//! too (the process's memory is what is read).
//! - Half, because the bound is sampled: a run can pass the limit between two samples, and a leaf
//!   can grow inside one evaluation, which no check point sees. What is left also holds the
//!   refusal and whatever else runs on the machine or in the cgroup.
//! - A quarter under an address-space cap, because the cap counts address space, not memory: a
//!   vector's reserved but untouched capacity, the evaluation thread's stack and the mapped input
//!   count against it and not against the resident set. The quarter is added to what the process
//!   holds when the limit is computed, since the limit is compared with what it holds in all; the
//!   stack the evaluation thread reserved (a quarter of the cap, `spawn_eval_thread`) is already
//!   out of the room by then, so under a cap of C with little else mapped the limit comes to about
//!   3/16 of C over the resident set then.

#![allow(unsafe_code)] // `sysconf`, `sysctlbyname` and `task_info`, each writing only into a local

/// The bytes the process holds now, or `None` where they cannot be read.
pub fn resident() -> Option<usize> {
    #[cfg(target_os = "linux")]
    {
        linux::resident()
    }
    #[cfg(target_vendor = "apple")]
    {
        apple::footprint()
    }
    #[cfg(not(any(target_os = "linux", target_vendor = "apple")))]
    {
        None
    }
}

/// The most the process may hold while the call machine runs, computed once per process, or
/// `None` where [`resident`] cannot be read.
pub fn limit() -> Option<usize> {
    static LIMIT: std::sync::OnceLock<Option<usize>> = std::sync::OnceLock::new();
    *LIMIT.get_or_init(|| {
        let start = resident()?;
        let capped = crate::cli::address_space::cap()
            .map(|cap| start.saturating_add(cap.saturating_sub(mapped().unwrap_or(0)) / 4));
        limit_from(physical(), cgroup(), capped)
    })
}

/// [`limit`] from the physical memory, the cgroup's limit and the term an address-space cap
/// sets (already the resident set when the limit is computed plus a quarter of the room): `None` when none of
/// them is known, and then no probe is installed.
fn limit_from(
    physical: Option<usize>,
    cgroup: Option<usize>,
    capped: Option<usize>,
) -> Option<usize> {
    [physical.map(|b| b / 2), cgroup.map(|b| b / 2), capped]
        .into_iter()
        .flatten()
        .min()
}

/// The physical memory of the machine.
fn physical() -> Option<usize> {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: `sysconf` takes no pointers.
        let pages = unsafe { libc::sysconf(libc::_SC_PHYS_PAGES) };
        usize::try_from(pages)
            .ok()?
            .checked_mul(linux::page_size()?)
    }
    #[cfg(target_vendor = "apple")]
    {
        let mut bytes: u64 = 0;
        let mut len = core::mem::size_of::<u64>();
        // SAFETY: `hw.memsize` is a `u64`, written into `bytes`, whose size `len` gives.
        let read = unsafe {
            libc::sysctlbyname(
                c"hw.memsize".as_ptr(),
                core::ptr::addr_of_mut!(bytes).cast(),
                &raw mut len,
                core::ptr::null_mut(),
                0,
            )
        };
        if read != 0 {
            return None;
        }
        usize::try_from(bytes).ok()
    }
    #[cfg(not(any(target_os = "linux", target_vendor = "apple")))]
    {
        None
    }
}

/// The memory limit of the process's cgroup, which the kernel enforces at each level: on v2 the
/// least `memory.max` of its cgroup and every ancestor the process can see; on v1 its memory
/// cgroup's `hierarchical_memory_limit` (`memory.stat`, which already folds its ancestors in),
/// else that cgroup's `memory.limit_in_bytes`. `None` when it has none or is not in one.
///
/// The cgroup's directory is found through `/proc/self/mountinfo` ([`cgroup_mount`]), not by
/// joining `/proc/self/cgroup`'s path to `/sys/fs/cgroup`: a Docker or Kubernetes container on v1
/// has no cgroup namespace, so its path reads `/docker/<id>` while the mount in the container is
/// that cgroup itself, and the joined directory does not exist there. A directory that still
/// does not exist falls back to the mount's root.
fn cgroup() -> Option<usize> {
    #[cfg(target_os = "linux")]
    {
        let groups = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
        let mounts = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
        cgroup_limit(
            &groups,
            &mounts,
            |file| std::fs::read_to_string(file).ok(),
            |dir| std::path::Path::new(dir).is_dir(),
        )
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// [`cgroup`] over the texts of `/proc/self/cgroup` (`groups`) and `/proc/self/mountinfo`
/// (`mounts`), reading a cgroup file through `read` and asking `is_dir` whether a directory
/// exists, so each layout can be checked on literal files (#8128).
///
/// `/proc/self/cgroup` is never marked deleted here: the kernel appends ` (deleted)` to a v2 path
/// only for a cgroup that is gone, and a running process's own cgroup cannot be removed (`rmdir`
/// of a populated cgroup fails), so only an exited task's `/proc/<pid>/cgroup` shows it.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn cgroup_limit(
    groups: &str,
    mounts: &str,
    read: impl Fn(&str) -> Option<String>,
    is_dir: impl Fn(&str) -> bool,
) -> Option<usize> {
    if let Some(path) = cgroup_v2_path(groups) {
        let (mount, mut rest) = cgroup_mount(mounts, path, true)
            .unwrap_or_else(|| (String::from("/sys/fs/cgroup"), String::from(path)));
        if !is_dir(&format!("{mount}{rest}")) {
            rest.clear();
        }
        let least = cgroup_ancestors(&rest)
            .filter_map(|dir| read(&format!("{mount}{dir}/memory.max")))
            .filter_map(|max| cgroup_bytes(&max))
            .min();
        if least.is_some() {
            return least;
        }
    }
    let path = cgroup_v1_memory_path(groups).unwrap_or("/");
    let (mount, rest) = cgroup_mount(mounts, path, false)
        .unwrap_or_else(|| (String::from("/sys/fs/cgroup/memory"), String::from(path)));
    let mut dir = format!("{mount}{rest}");
    if !is_dir(&dir) {
        dir = mount;
    }
    read(&format!("{dir}/memory.stat"))
        .and_then(|stat| hierarchical_limit(&stat))
        .or_else(|| {
            read(&format!("{dir}/memory.limit_in_bytes")).and_then(|max| cgroup_bytes(&max))
        })
}

/// A `/proc/self/mountinfo` path field as the path it names: the kernel writes a space, tab,
/// newline or backslash in one as a three-digit octal escape (`\040`).
///
/// No ` (deleted)` suffix is stripped (#8128): that is `d_path`'s, which `/proc/mounts` uses,
/// while mountinfo prints its mount point through `seq_path_root` (`__d_path`), which appends
/// nothing, so a mount point ending `\040(deleted)` is a directory with that name. The root field
/// is another matter: see [`cgroup_mount`].
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn mountinfo_field(field: &str) -> String {
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let octal = bytes
            .get(i + 1..i + 4)
            .filter(|digits| bytes[i] == b'\\' && digits.iter().all(|d| (b'0'..=b'7').contains(d)));
        match octal {
            Some(digits) => {
                let value = digits.iter().fold(0u32, |n, d| n * 8 + u32::from(d - b'0'));
                out.push(u8::try_from(value).unwrap_or(b'?'));
                i += 4;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Where a cgroup `path` (`/proc/self/cgroup`'s) lives, from a `/proc/self/mountinfo` text: the
/// mount point of the v2 hierarchy (`cgroup2`) when `v2`, else of the v1 hierarchy whose super
/// options name the `memory` controller, and the rest of `path` below that mount's root. A mount
/// whose root is not `path` or an ancestor of it (a container without a cgroup namespace, whose
/// mount is its own cgroup) leaves no rest: the mount point is the cgroup.
///
/// A mount whose root field ends `//deleted` is passed over (#8128): its root is a cgroup that
/// has been removed, which holds no process and has no children, so it is neither the process's
/// cgroup nor an ancestor of it. The marker is `dentry_path`'s, which printed a cgroup mount's
/// root before Linux 4.6; since then `cgroup_show_path` prints it, which never marks it.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn cgroup_mount(mountinfo: &str, path: &str, v2: bool) -> Option<(String, String)> {
    mountinfo.lines().find_map(|line| {
        let (fields, tail) = line.split_once(" - ")?;
        let mut fields = fields.split(' ');
        let root = fields.nth(3)?;
        if root.ends_with("//deleted") {
            return None;
        }
        let root = mountinfo_field(root);
        let mount = mountinfo_field(fields.next()?);
        let (root, mount) = (root.as_str(), mount.as_str());
        let mut tail = tail.split(' ');
        let fstype = tail.next()?;
        let options = tail.nth(1).unwrap_or("");
        let wanted = if v2 {
            fstype == "cgroup2"
        } else {
            fstype == "cgroup" && options.split(',').any(|option| option == "memory")
        };
        if !wanted {
            return None;
        }
        let path = path.trim_end_matches('/');
        let rest = if root == "/" {
            path
        } else {
            match path.strip_prefix(root.trim_end_matches('/')) {
                Some(rest) if rest.is_empty() || rest.starts_with('/') => rest,
                _ => "",
            }
        };
        Some((
            String::from(mount.trim_end_matches('/')),
            String::from(rest),
        ))
    })
}

/// `path`, a cgroup path such as `/a/b/c`, and each ancestor up to the root: `/a/b/c`, `/a/b`,
/// `/a`, and the root itself as the empty string.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn cgroup_ancestors(path: &str) -> impl Iterator<Item = &str> {
    let path = path.trim_end_matches('/');
    core::iter::successors(Some(path), |dir| dir.rfind('/').map(|at| &dir[..at]))
}

/// The v1 memory cgroup's path in a `/proc/self/cgroup` text: the `N:...:/path` line whose
/// controllers include `memory`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn cgroup_v1_memory_path(groups: &str) -> Option<&str> {
    groups.lines().find_map(|line| {
        let mut parts = line.splitn(3, ':');
        let (_, controllers, path) = (parts.next()?, parts.next()?, parts.next()?);
        controllers
            .split(',')
            .any(|c| c == "memory")
            .then_some(path.trim())
    })
}

/// `hierarchical_memory_limit` from a v1 `memory.stat` text, as [`cgroup_bytes`] reads a limit.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn hierarchical_limit(stat: &str) -> Option<usize> {
    stat.lines()
        .find_map(|line| line.strip_prefix("hierarchical_memory_limit "))
        .and_then(cgroup_bytes)
}

/// The v2 cgroup path in a `/proc/self/cgroup` text: its `0::` line.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn cgroup_v2_path(groups: &str) -> Option<&str> {
    groups
        .lines()
        .find_map(|line| line.strip_prefix("0::"))
        .map(str::trim)
}

/// A cgroup memory limit file's bytes: `None` for `max` and for v1's "no limit" (a page-rounded
/// `i64::MAX`, past any memory).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn cgroup_bytes(text: &str) -> Option<usize> {
    let bytes: u64 = text.trim().parse().ok()?;
    if bytes >= 1 << 60 {
        return None;
    }
    usize::try_from(bytes).ok()
}

/// The address space the process maps, from `/proc/self/status`'s `VmSize`, read once.
fn mapped() -> Option<usize> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    vm_size(&status)
}

/// The `VmSize` of a `/proc/<pid>/status` text, in bytes.
fn vm_size(status: &str) -> Option<usize> {
    let line = status.lines().find(|line| line.starts_with("VmSize:"))?;
    let kb: usize = line
        .trim_start_matches("VmSize:")
        .trim()
        .trim_end_matches("kB")
        .trim()
        .parse()
        .ok()?;
    kb.checked_mul(1024)
}

/// The resident pages of a `/proc/<pid>/statm` text, its second field.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn statm_resident_pages(statm: &[u8]) -> Option<usize> {
    let text = core::str::from_utf8(statm).ok()?;
    text.split_ascii_whitespace().nth(1)?.parse().ok()
}

#[cfg(target_os = "linux")]
mod linux {
    use std::fs::File;
    use std::os::unix::fs::FileExt;
    use std::sync::OnceLock;

    /// The page size, read once.
    pub(super) fn page_size() -> Option<usize> {
        static PAGE: OnceLock<Option<usize>> = OnceLock::new();
        // SAFETY: `sysconf` takes no pointers.
        *PAGE.get_or_init(|| usize::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).ok())
    }

    /// The resident set: `/proc/self/statm`'s second field, read with `pread` on a descriptor
    /// opened once, so a sample is one system call.
    pub(super) fn resident() -> Option<usize> {
        static STATM: OnceLock<Option<File>> = OnceLock::new();
        let file = STATM
            .get_or_init(|| File::open("/proc/self/statm").ok())
            .as_ref()?;
        let mut buf = [0u8; 128];
        let n = file.read_at(&mut buf, 0).ok()?;
        super::statm_resident_pages(&buf[..n])?.checked_mul(page_size()?)
    }
}

#[cfg(target_vendor = "apple")]
mod apple {
    /// `<mach/task_info.h>`'s `TASK_VM_INFO` flavor.
    const TASK_VM_INFO: libc::task_flavor_t = 22;

    extern "C" {
        /// The task's own port (`<mach/mach_init.h>`'s `mach_task_self()` reads this variable;
        /// `libc`'s function for it is deprecated in favour of the `mach2` crate).
        static mach_task_self_: libc::mach_port_t;
    }

    /// `<mach/task_info.h>`'s `task_vm_info` up to `phys_footprint`, its first revision
    /// (`TASK_VM_INFO_REV1_COUNT`, 38 words): the kernel fills as much of the structure as the
    /// count it is given asks for. Every field is a `mach_vm_size_t` but `region_count` and
    /// `page_size`, so the header's `#pragma pack(4)` places nothing differently from `repr(C)`.
    #[repr(C)]
    #[derive(Default)]
    #[allow(dead_code)] // the fields before `phys_footprint` are read only to place it
    pub(super) struct TaskVmInfo {
        virtual_size: u64,
        region_count: i32,
        page_size: i32,
        resident_size: u64,
        resident_size_peak: u64,
        device: u64,
        device_peak: u64,
        internal: u64,
        internal_peak: u64,
        external: u64,
        external_peak: u64,
        pub(super) reusable: u64,
        reusable_peak: u64,
        purgeable_volatile_pmap: u64,
        purgeable_volatile_resident: u64,
        purgeable_volatile_virtual: u64,
        compressed: u64,
        compressed_peak: u64,
        compressed_lifetime: u64,
        pub(super) phys_footprint: u64,
    }

    /// The words of a [`TaskVmInfo`], `TASK_VM_INFO_REV1_COUNT`: the count a kernel that fills
    /// `phys_footprint` answers.
    const REV1_COUNT: libc::mach_msg_type_number_t = (core::mem::size_of::<TaskVmInfo>()
        / core::mem::size_of::<libc::natural_t>())
        as libc::mach_msg_type_number_t;

    /// `task_info(TASK_VM_INFO)` of this task, one system call, or `None` when it fails or the
    /// kernel fills less than [`REV1_COUNT`] words, which leaves `phys_footprint` 0 (a kernel
    /// before the first revision).
    pub(super) fn vm_info() -> Option<TaskVmInfo> {
        let mut info = TaskVmInfo::default();
        let mut count = REV1_COUNT;
        // SAFETY: a variable libSystem sets before `main` and never changes.
        let task = unsafe { mach_task_self_ };
        // SAFETY: `TASK_VM_INFO` writes at most `count` words of a `task_vm_info` into `info`,
        // which is that long and laid out as the header's structure.
        let read = unsafe {
            libc::task_info(
                task,
                TASK_VM_INFO,
                core::ptr::addr_of_mut!(info).cast(),
                &raw mut count,
            )
        };
        (read == libc::KERN_SUCCESS && count >= REV1_COUNT).then_some(info)
    }

    /// The figure [`footprint`] reads from a `TASK_VM_INFO`: the physical footprint plus the
    /// pages marked reusable.
    pub(super) fn held(info: &TaskVmInfo) -> u64 {
        info.phys_footprint.saturating_add(info.reusable)
    }

    /// The physical footprint plus the pages marked reusable, from one `task_info(TASK_VM_INFO)`
    /// (#8130).
    ///
    /// The footprint is the figure the kernel's memory-pressure limits act on, and it keeps the
    /// pages the system has compressed. It drops a page an allocator marks `MADV_FREE_REUSABLE`
    /// (moving it to `reusable`), and a page written again without `MADV_FREE_REUSE` stays there:
    /// it holds data, but the footprint does not count it, `footprint(1)` lists it as
    /// "Reclaimable" and `vmmap` as resident but not dirty. On an Apple M5 Max (macOS 26.5.2), a
    /// 256 MiB mapping marked reusable and written again read a footprint of 1.1 MiB, a resident
    /// size of 257 MiB and 256 MiB reusable. Adding `reusable` counts those pages; it also counts
    /// pages an allocator marked reusable and has not handed out again, as the resident size did.
    ///
    /// Until #8130 the probe read the larger of `proc_pid_rusage`'s footprint and resident size,
    /// after a document that reused the blocks of one refused at a 256 MiB limit was seen at
    /// 458-488 MiB resident while every footprint it read stayed under the limit, in 2 of 4 runs
    /// (#8064's third review). That miss did not reproduce in 24 runs of the binary it was seen
    /// on nor in 8 of main with a footprint-only probe (macOS 26.5.2): the resident size stayed
    /// within 3.2 MiB of the footprint throughout, the clean shared pages (`__TEXT`, the dyld
    /// shared cache) the footprint leaves out and the resident size counts, which made the
    /// larger of the two refuse about 3 MiB early. macOS's allocator was not seen marking freed
    /// blocks reusable in any pattern tried (at most 2.4 MiB), so the pages that miss came from
    /// were most likely ones it marked under memory pressure. Neither figure tells apart a
    /// reusable page in use from one that is not; this one is also right when some pages are
    /// compressed and others reused at once, where the larger of the two counted one kind only.
    ///
    /// Two things this reading cannot see. Pages moved to a new address (`mach_vm_remap`) are in
    /// no page table until touched, and both the footprint and the resident size leave them out
    /// until then; the binary's allocator touches them again (`MADV_WILLNEED`, `large_alloc`).
    /// And inspecting the process with `vmmap` or `footprint` takes a corpse of it, which shares
    /// its memory, and `MADV_FREE_REUSABLE` does nothing to shared pages: a run inspected before
    /// a miss does not miss, so a capture taken to look for one has to be taken at it.
    ///
    /// It also counts the blocks a document freed and the allocator kept, so a document after
    /// one that came close to the limit can be refused at its start (#8064's fourth review,
    /// `docs/compliance/jq/limitations.md`).
    pub(super) fn footprint() -> Option<usize> {
        usize::try_from(held(&vm_info()?)).ok()
    }
}

#[cfg(test)]
mod tests;
