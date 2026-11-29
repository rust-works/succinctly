//! The memory the jq call machine's bound reads (#8064): what the process holds now, and the most
//! it may hold, which `jq_runner::call_machine` installs as the machine's probe
//! (`path_mode::set_call_machine_memory`).
//!
//! **What is read.** On Linux the resident set, the second field of `/proc/self/statm` times the
//! page size, read with `pread` on a descriptor opened once. On macOS the physical footprint
//! (`proc_pid_rusage`'s `ri_phys_footprint`), the figure the kernel's memory-pressure limits act
//! on, or the resident size where that is more: the footprint keeps pages the system has
//! compressed, so a run that has pushed its own memory into the compressor is not read as having
//! shrunk, and the resident size keeps reused pages the footprint does not count again
//! ([`apple::footprint`]). Elsewhere nothing is read, so no probe is installed and the machine
//! keeps the shipped output bound.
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

#![allow(unsafe_code)] // `sysconf`, `sysctlbyname` and `proc_pid_rusage`, each writing only into a local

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
                b"hw.memsize\0".as_ptr().cast(),
                core::ptr::addr_of_mut!(bytes).cast(),
                &mut len,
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
        use std::path::Path;
        let groups = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
        let mounts = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
        if let Some(path) = cgroup_v2_path(&groups) {
            let (mount, mut rest) = cgroup_mount(&mounts, path, true)
                .unwrap_or_else(|| (String::from("/sys/fs/cgroup"), String::from(path)));
            if !Path::new(&format!("{mount}{rest}")).is_dir() {
                rest.clear();
            }
            let least = cgroup_ancestors(&rest)
                .filter_map(|dir| std::fs::read_to_string(format!("{mount}{dir}/memory.max")).ok())
                .filter_map(|max| cgroup_bytes(&max))
                .min();
            if least.is_some() {
                return least;
            }
        }
        let path = cgroup_v1_memory_path(&groups).unwrap_or("/");
        let (mount, rest) = cgroup_mount(&mounts, path, false)
            .unwrap_or_else(|| (String::from("/sys/fs/cgroup/memory"), String::from(path)));
        let mut dir = format!("{mount}{rest}");
        if !Path::new(&dir).is_dir() {
            dir = mount;
        }
        std::fs::read_to_string(format!("{dir}/memory.stat"))
            .ok()
            .and_then(|stat| hierarchical_limit(&stat))
            .or_else(|| {
                std::fs::read_to_string(format!("{dir}/memory.limit_in_bytes"))
                    .ok()
                    .and_then(|max| cgroup_bytes(&max))
            })
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// A `/proc/self/mountinfo` path field as the path it names: the kernel writes a space, tab,
/// newline or backslash in one as a three-digit octal escape (`\040`). A trailing `\040(deleted)`
/// is also dropped, defensively: the ` (deleted)` suffix is `d_path`'s, which `/proc/mounts`
/// uses, and mountinfo's `seq_path_root` is not known to append it, while its root field marks an
/// unlinked dentry with `//deleted`, which this does not handle (#8064's fifth review).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn mountinfo_field(field: &str) -> String {
    let field = field.strip_suffix("\\040(deleted)").unwrap_or(field);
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
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn cgroup_mount(mountinfo: &str, path: &str, v2: bool) -> Option<(String, String)> {
    mountinfo.lines().find_map(|line| {
        let (fields, tail) = line.split_once(" - ")?;
        let mut fields = fields.split(' ');
        let root = mountinfo_field(fields.nth(3)?);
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
    /// The physical footprint (`proc_pid_rusage`'s `ri_phys_footprint`), or the resident size
    /// where that is more, one system call. The footprint keeps compressed pages; the resident
    /// size keeps the pages of blocks the allocator freed, marked reusable and then reused, which
    /// the footprint was seen not to count again: a document after one refused at the limit grew
    /// to 458 MiB resident while every footprint it read stayed under a 256 MiB limit (#8064's
    /// third review). It also counts the blocks a document freed and the allocator kept, so a
    /// document after one that came close to the limit can be refused at its start (#8064's
    /// fourth review, `docs/compliance/jq/limitations.md`).
    pub(super) fn footprint() -> Option<usize> {
        // SAFETY: `rusage_info_v2` is plain integers, for which all zeros is a value.
        let mut info: libc::rusage_info_v2 = unsafe { core::mem::zeroed() };
        // SAFETY: `RUSAGE_INFO_V2` writes a `rusage_info_v2` into the buffer it is given.
        let read = unsafe {
            libc::proc_pid_rusage(
                libc::getpid(),
                libc::RUSAGE_INFO_V2,
                core::ptr::addr_of_mut!(info).cast(),
            )
        };
        if read != 0 {
            return None;
        }
        usize::try_from(info.ri_phys_footprint.max(info.ri_resident_size)).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_limit_is_the_least_share_of_what_is_available_8064() {
        assert_eq!(limit_from(None, None, None), None);
        assert_eq!(limit_from(Some(128 << 30), None, None), Some(64 << 30));
        assert_eq!(limit_from(Some(2 << 30), None, None), Some(1 << 30));
        assert_eq!(
            limit_from(Some(64 << 30), Some(1 << 30), None),
            Some(512 << 20)
        );
        assert_eq!(
            limit_from(Some(64 << 30), None, Some(256 << 20)),
            Some(256 << 20)
        );
        assert_eq!(
            limit_from(None, Some(4 << 30), Some(256 << 20)),
            Some(256 << 20)
        );
    }

    #[test]
    fn the_files_the_limit_reads_parse_8064() {
        assert_eq!(statm_resident_pages(b"12345 678 90 1 0 2 0\n"), Some(678));
        assert_eq!(statm_resident_pages(b"12345"), None);
        assert_eq!(
            cgroup_v2_path("0::/user.slice/x.scope\n"),
            Some("/user.slice/x.scope")
        );
        assert_eq!(cgroup_v2_path("12:memory:/x\n"), None);
        assert_eq!(cgroup_bytes("max\n"), None);
        assert_eq!(cgroup_bytes("1073741824\n"), Some(1 << 30));
        assert_eq!(cgroup_bytes("9223372036854771712\n"), None);
        assert_eq!(
            cgroup_ancestors("/user.slice/u.slice/x.scope").collect::<Vec<_>>(),
            [
                "/user.slice/u.slice/x.scope",
                "/user.slice/u.slice",
                "/user.slice",
                ""
            ]
        );
        assert_eq!(cgroup_ancestors("/").collect::<Vec<_>>(), [""]);
        assert_eq!(cgroup_ancestors("/a/").collect::<Vec<_>>(), ["/a", ""]);
        let v1 = "12:pids:/x\n11:cpu,cpuacct:/y\n10:memory,blkio:/docker/abc\n0::/\n";
        assert_eq!(cgroup_v1_memory_path(v1), Some("/docker/abc"));
        assert_eq!(cgroup_v1_memory_path("0::/a\n"), None);
        let stat = "cache 0\nhierarchical_memory_limit 2147483648\nhierarchical_memsw_limit 1\n";
        assert_eq!(hierarchical_limit(stat), Some(2 << 30));
        assert_eq!(
            hierarchical_limit("hierarchical_memory_limit 9223372036854771712\n"),
            None
        );
        let status = "Name:\tsuccinctly\nVmSize:\t   12345 kB\nVmRSS:\t 100 kB\n";
        assert_eq!(vm_size(status), Some(12345 * 1024));
        assert_eq!(vm_size("Name:\tx\n"), None);
    }

    /// A cgroup's directory comes from `/proc/self/mountinfo`, so a container on v1 without a
    /// cgroup namespace (path `/docker/<id>`, its own cgroup mounted at the mount root) finds its
    /// limit instead of half the host's memory (#8064's third review).
    #[test]
    fn a_cgroup_is_found_where_it_is_mounted_8064() {
        let host = "\
25 1 0:22 / /sys/fs/cgroup rw,nosuid shared:9 - cgroup2 cgroup2 rw,nsdelegate
30 25 0:26 / /proc rw - proc proc rw
";
        assert_eq!(
            cgroup_mount(host, "/user.slice/x.scope", true),
            Some((
                String::from("/sys/fs/cgroup"),
                String::from("/user.slice/x.scope")
            ))
        );
        assert_eq!(
            cgroup_mount(host, "/", true),
            Some((String::from("/sys/fs/cgroup"), String::new()))
        );
        assert_eq!(cgroup_mount(host, "/x", false), None);
        // Docker on v1, no cgroup namespace: the memory mount's root is the container's cgroup.
        let docker_v1 = "\
700 690 0:30 / /sys/fs/cgroup ro,nosuid - tmpfs tmpfs ro,mode=755
712 700 0:35 /docker/abc /sys/fs/cgroup/memory ro,nosuid master:16 - cgroup cgroup rw,memory
713 700 0:36 /docker/abc /sys/fs/cgroup/cpu,cpuacct ro,nosuid - cgroup cgroup rw,cpu,cpuacct
";
        assert_eq!(
            cgroup_mount(docker_v1, "/docker/abc", false),
            Some((String::from("/sys/fs/cgroup/memory"), String::new()))
        );
        assert_eq!(
            cgroup_mount(docker_v1, "/docker/abc/inner", false),
            Some((
                String::from("/sys/fs/cgroup/memory"),
                String::from("/inner")
            ))
        );
        // A path the mount's root does not lead to: the mount is the cgroup.
        assert_eq!(
            cgroup_mount(docker_v1, "/kubepods/pod1/abc", false),
            Some((String::from("/sys/fs/cgroup/memory"), String::new()))
        );
        // A host on v1, the memory controller sharing a mount with another.
        let host_v1 = "\
40 25 0:40 / /sys/fs/cgroup/memory,blkio rw - cgroup cgroup rw,blkio,memory
";
        assert_eq!(
            cgroup_mount(host_v1, "/user.slice", false),
            Some((
                String::from("/sys/fs/cgroup/memory,blkio"),
                String::from("/user.slice")
            ))
        );
        // A v2 namespace whose root is the container's cgroup, mounted at the usual place.
        let ns_v2 = "\
800 790 0:40 /../../system.slice /sys/fs/cgroup ro - cgroup2 cgroup2 rw
801 790 0:41 / /sys/fs/cgroup2 rw - cgroup2 cgroup2 rw
";
        assert_eq!(
            cgroup_mount(ns_v2, "/", true),
            Some((String::from("/sys/fs/cgroup"), String::new()))
        );
        assert_eq!(cgroup_mount("", "/x", true), None);
    }

    /// A mountinfo path field is unescaped (`\040` is a space), and a trailing `\040(deleted)`
    /// is dropped, before it is matched (#8064's fourth review).
    #[test]
    fn mountinfo_fields_are_unescaped_8064() {
        assert_eq!(mountinfo_field("/sys/fs/cgroup"), "/sys/fs/cgroup");
        assert_eq!(mountinfo_field("/a\\040b"), "/a b");
        assert_eq!(mountinfo_field("/t\\011ab\\012nl\\134bs"), "/t\tab\nnl\\bs");
        assert_eq!(mountinfo_field("/x\\040(deleted)"), "/x");
        assert_eq!(mountinfo_field("/odd\\9"), "/odd\\9");
        assert_eq!(mountinfo_field("/end\\04"), "/end\\04");
        let spaced = "\
41 25 0:41 /docker/a\\040b /sys/fs/cgroup/my\\040memory rw - cgroup cgroup rw,memory
";
        assert_eq!(
            cgroup_mount(spaced, "/docker/a b/c", false),
            Some((String::from("/sys/fs/cgroup/my memory"), String::from("/c")))
        );
        let deleted = "\
42 25 0:42 / /sys/fs/cgroup\\040(deleted) rw - cgroup2 cgroup2 rw
";
        assert_eq!(
            cgroup_mount(deleted, "/x", true),
            Some((String::from("/sys/fs/cgroup"), String::from("/x")))
        );
    }

    /// Where a probe exists, it reads the process: some MiB at least, no more than the machine
    /// has, and a limit within half of it. Whether it follows what the process holds is
    /// `tests/jq_cli/i8064.rs`'s to show, in a process of its own: in this one other tests
    /// allocate and free concurrently, and freed pages the allocator keeps are reused unseen.
    #[test]
    fn the_probe_reads_the_process_8064() {
        let Some(now) = resident() else {
            assert_eq!(limit(), None, "no probe, so no limit");
            return;
        };
        assert!(now >= 1 << 20, "{now}");
        if let Some(physical) = physical() {
            assert!(now <= physical, "{now} of {physical}");
        }
        let limit = limit().expect("a probe, so a limit");
        assert!(limit > 0, "{limit}");
        if let Some(physical) = physical() {
            assert!(limit <= physical / 2, "{limit} of {physical}");
        }
    }
}
