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

/// A mountinfo path field is unescaped (`\040` is a space) before it is matched (#8064's
/// fourth review). A trailing `\040(deleted)` is part of the name: mountinfo's mount point is
/// `__d_path`'s, which never appends ` (deleted)` (#8128).
#[test]
fn mountinfo_fields_are_unescaped_8064() {
    assert_eq!(mountinfo_field("/sys/fs/cgroup"), "/sys/fs/cgroup");
    assert_eq!(mountinfo_field("/a\\040b"), "/a b");
    assert_eq!(mountinfo_field("/t\\011ab\\012nl\\134bs"), "/t\tab\nnl\\bs");
    assert_eq!(mountinfo_field("/x\\040(deleted)"), "/x (deleted)");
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
        Some((String::from("/sys/fs/cgroup (deleted)"), String::from("/x")))
    );
}

/// A cgroup mount whose root field ends `//deleted` (`dentry_path`'s marker, which a cgroup
/// mount's root carried before Linux 4.6) is a removed cgroup, so the lookup passes over it to
/// the next mount of the hierarchy, on v2 and v1 alike (#8128).
#[test]
fn a_mount_of_a_removed_cgroup_is_passed_over_8128() {
    let v2 = "\
25 1 0:22 /old//deleted /sys/fs/cgroup/stale rw - cgroup2 cgroup2 rw
26 1 0:22 / /sys/fs/cgroup rw - cgroup2 cgroup2 rw
";
    assert_eq!(
        cgroup_mount(v2, "/old/x", true),
        Some((String::from("/sys/fs/cgroup"), String::from("/old/x")))
    );
    let v1 = "\
712 700 0:35 /docker/gone//deleted /sys/fs/cgroup/memory ro - cgroup cgroup rw,memory
713 700 0:35 /docker/abc /sys/fs/cgroup/memory2 ro - cgroup cgroup rw,memory
";
    assert_eq!(
        cgroup_mount(v1, "/docker/abc", false),
        Some((String::from("/sys/fs/cgroup/memory2"), String::new()))
    );
    // The only mount is a removed cgroup: none is found, and the default places apply.
    let only = "\
712 700 0:35 /docker/gone//deleted /sys/fs/cgroup/memory ro - cgroup cgroup rw,memory
";
    assert_eq!(cgroup_mount(only, "/docker/gone", false), None);
    // `//deleted` is a suffix of the root field only, escaped or not: a mount point or a
    // root that merely contains `deleted` is kept.
    let named = "\
41 25 0:41 /deleted /sys/fs/cgroup/deleted rw - cgroup2 cgroup2 rw
";
    assert_eq!(
        cgroup_mount(named, "/deleted/x", true),
        Some((String::from("/sys/fs/cgroup/deleted"), String::from("/x")))
    );
}

/// [`cgroup_limit`] over literal `/proc/self/cgroup` and `/proc/self/mountinfo` texts and a
/// map of cgroup files, for each layout a Linux host or container presents (#8128).
#[test]
fn the_cgroup_limit_is_read_in_each_layout_8128() {
    use std::collections::HashMap;
    let limit = |groups: &str, mounts: &str, files: &[(&str, &str)]| {
        let files: HashMap<&str, &str> = files.iter().copied().collect();
        cgroup_limit(
            groups,
            mounts,
            |file| files.get(file).map(|&text| String::from(text)),
            |dir| {
                files
                    .keys()
                    .any(|file| file.strip_prefix(dir).is_some_and(|f| f.starts_with('/')))
            },
        )
    };
    // v2 on a host: the least `memory.max` of the cgroup and its ancestors.
    let host_v2 = "25 1 0:22 / /sys/fs/cgroup rw - cgroup2 cgroup2 rw,nsdelegate\n";
    let groups = "0::/user.slice/u.slice/x.scope\n";
    assert_eq!(
        limit(
            groups,
            host_v2,
            &[
                (
                    "/sys/fs/cgroup/user.slice/u.slice/x.scope/memory.max",
                    "max\n"
                ),
                (
                    "/sys/fs/cgroup/user.slice/u.slice/memory.max",
                    "2147483648\n"
                ),
                ("/sys/fs/cgroup/user.slice/memory.max", "1073741824\n"),
            ]
        ),
        Some(1 << 30)
    );
    assert_eq!(
        limit(
            groups,
            host_v2,
            &[(
                "/sys/fs/cgroup/user.slice/u.slice/x.scope/memory.max",
                "max\n"
            )]
        ),
        None
    );
    // v2 in a container with its own cgroup namespace (Docker's default on v2): `0::/`, the
    // container's cgroup mounted at the root.
    let ns_v2 = "800 790 0:40 / /sys/fs/cgroup ro - cgroup2 cgroup2 rw\n";
    assert_eq!(
        limit(
            "0::/\n",
            ns_v2,
            &[("/sys/fs/cgroup/memory.max", "268435456\n")]
        ),
        Some(256 << 20)
    );
    // A path that is not a directory under the mount (a namespace the path does not match):
    // the mount's root is read.
    assert_eq!(
        limit(
            "0::/../../elsewhere\n",
            ns_v2,
            &[("/sys/fs/cgroup/memory.max", "268435456\n")]
        ),
        Some(256 << 20)
    );
    // v1 in Docker without a cgroup namespace: the memory mount is the container's cgroup,
    // whose `hierarchical_memory_limit` is read, else its `memory.limit_in_bytes`.
    let docker_v1 = "\
712 700 0:35 /docker/abc /sys/fs/cgroup/memory ro - cgroup cgroup rw,memory
713 700 0:36 /docker/abc /sys/fs/cgroup/cpu,cpuacct ro - cgroup cgroup rw,cpu,cpuacct
";
    let groups_v1 = "11:cpu,cpuacct:/docker/abc\n10:memory:/docker/abc\n";
    assert_eq!(
        limit(
            groups_v1,
            docker_v1,
            &[(
                "/sys/fs/cgroup/memory/memory.stat",
                "cache 0\nhierarchical_memory_limit 536870912\n"
            )]
        ),
        Some(512 << 20)
    );
    assert_eq!(
        limit(
            groups_v1,
            docker_v1,
            &[("/sys/fs/cgroup/memory/memory.limit_in_bytes", "268435456\n")]
        ),
        Some(256 << 20)
    );
    // Hybrid (systemd's v1 controllers beside a controller-less v2 at `unified`): v2 has no
    // `memory.max`, so the v1 memory cgroup decides.
    let hybrid = "\
30 25 0:26 / /sys/fs/cgroup/unified rw - cgroup2 cgroup2 rw,nsdelegate
31 25 0:27 / /sys/fs/cgroup/memory rw - cgroup cgroup rw,memory
";
    let groups_hybrid =
        "10:memory:/user.slice\n1:name=systemd:/user.slice/x.scope\n0::/user.slice/x.scope\n";
    assert_eq!(
        limit(
            groups_hybrid,
            hybrid,
            &[
                (
                    "/sys/fs/cgroup/unified/user.slice/x.scope/cgroup.procs",
                    "1\n"
                ),
                (
                    "/sys/fs/cgroup/memory/user.slice/memory.stat",
                    "hierarchical_memory_limit 3221225472\n"
                ),
            ]
        ),
        Some(3 << 30)
    );
    // A removed cgroup's mount listed first (`//deleted`, before Linux 4.6) is passed over;
    // read through it, the stale mount's file would have answered 64 MiB.
    let stale = "\
24 1 0:22 /old//deleted /sys/fs/cgroup rw - cgroup2 cgroup2 rw
25 1 0:22 / /sys/fs/cgroup/live rw - cgroup2 cgroup2 rw
";
    assert_eq!(
        limit(
            "0::/a\n",
            stale,
            &[
                ("/sys/fs/cgroup/memory.max", "67108864\n"),
                ("/sys/fs/cgroup/live/a/memory.max", "1073741824\n"),
            ]
        ),
        Some(1 << 30)
    );
    // Escaped spaces in a root and a mount point (`\040`); `/proc/self/cgroup` writes them
    // as they are.
    let spaced = "\
41 25 0:41 /docker/a\\040b /sys/fs/cgroup/my\\040memory rw - cgroup cgroup rw,memory
";
    assert_eq!(
        limit(
            "10:memory:/docker/a b/c\n",
            spaced,
            &[(
                "/sys/fs/cgroup/my memory/c/memory.stat",
                "hierarchical_memory_limit 1073741824\n"
            )]
        ),
        Some(1 << 30)
    );
    // A v2 path with no directory under the mount: only the mount's root is read, not the
    // ancestors of a path that is not there (`/a`'s 1 GiB belongs to another cgroup).
    let root_v2 = "25 1 0:22 / /sys/fs/cgroup rw - cgroup2 cgroup2 rw\n";
    assert_eq!(
        limit(
            "0::/a/b\n",
            root_v2,
            &[
                ("/sys/fs/cgroup/a/memory.max", "1073741824\n"),
                ("/sys/fs/cgroup/memory.max", "4294967296\n"),
            ]
        ),
        Some(4 << 30)
    );
    // A v1 path below the mount's root whose directory is not there: the mount itself is
    // read.
    let sub_v1 = "\
712 700 0:35 /docker/abc /sys/fs/cgroup/memory ro - cgroup cgroup rw,memory
";
    assert_eq!(
        limit(
            "10:memory:/docker/abc/sub\n",
            sub_v1,
            &[(
                "/sys/fs/cgroup/memory/memory.stat",
                "hierarchical_memory_limit 536870912\n"
            )]
        ),
        Some(512 << 20)
    );
    // No cgroup files at all (outside Linux, or no controller mounted): no limit.
    assert_eq!(limit("", "", &[]), None);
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

/// The macOS figure adds the reusable pages to the footprint, saturating.
#[cfg(target_vendor = "apple")]
#[test]
fn the_macos_figure_is_the_footprint_plus_the_reusable_pages_8130() {
    let mut info = apple::TaskVmInfo::default();
    assert_eq!(apple::held(&info), 0);
    info.phys_footprint = 300 << 20;
    info.reusable = 64 << 20;
    assert_eq!(apple::held(&info), 364 << 20);
    info.reusable = u64::MAX;
    assert_eq!(apple::held(&info), u64::MAX);
}

/// On macOS a page marked `MADV_FREE_REUSABLE` and written again without `MADV_FREE_REUSE`
/// leaves the footprint but holds data (#8130): the probe still counts a 64 MiB mapping
/// touched, marked reusable and touched again, and never reads less than the footprint.
/// Run in a process of its own (this test binary, re-run for this one test), where no other
/// test allocates or frees meanwhile. Under memory pressure the kernel may compress the
/// pages, which the footprint keeps, or reclaim the reusable ones, which the second touch
/// faults back as ordinary pages the footprint counts: the probe counts the mapping either
/// way, and that the footprint alone missed it is asserted only when the pages stayed
/// reusable.
#[cfg(target_vendor = "apple")]
#[test]
fn the_macos_probe_counts_reused_reusable_pages_8130() {
    const CHILD: &str = "PROCESS_MEMORY_REUSABLE_CHILD_8130";
    if std::env::var_os(CHILD).is_none() {
        // The test's path is taken from the module's, so it follows the module if that moves
        // (libtest's names leave the crate out); an `--exact` name that matches nothing runs
        // no test and exits 0, so the child has to say it ran one.
        let module = module_path!();
        let name = format!(
            "{}::the_macos_probe_counts_reused_reusable_pages_8130",
            module.split_once("::").map_or(module, |(_, rest)| rest)
        );
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &name, "--nocapture", "--test-threads=1"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success(),
            "{text}\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            text.contains("running 1 test\n") && text.contains("test result: ok. 1 passed;"),
            "the child did not run exactly one test under the name {name}:\n{text}"
        );
        return;
    }
    const LEN: usize = 64 << 20;
    // What else the process may allocate or free between two reads.
    const SLACK: u64 = 4 << 20;
    let read_info = || apple::vm_info().expect("task_info(TASK_VM_INFO)");
    let touch = |at: *mut u8| {
        for offset in (0..LEN).step_by(4096) {
            // SAFETY: within the mapping made below, which is `LEN` bytes, readable and
            // writable.
            unsafe { at.add(offset).write_volatile(1) };
        }
    };
    let before = read_info();
    // SAFETY: a fresh private anonymous mapping, used only here and unmapped below.
    let at = unsafe {
        libc::mmap(
            core::ptr::null_mut(),
            LEN,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANON,
            -1,
            0,
        )
    };
    assert_ne!(at, libc::MAP_FAILED);
    let at = at.cast::<u8>();
    touch(at);
    let touched = read_info();
    // SAFETY: advice on the whole mapping made above; it is written again before it is read.
    let advised = unsafe { libc::madvise(at.cast(), LEN, libc::MADV_FREE_REUSABLE) };
    assert_eq!(advised, 0);
    touch(at);
    let retouched = read_info();
    let probe = resident().expect("a probe on macOS") as u64;
    // SAFETY: the mapping made above, no longer used.
    unsafe { libc::munmap(at.cast(), LEN) };
    // The figure is the footprint and more: it read at least the footprint the kernel
    // reports by itself just before.
    // SAFETY: `rusage_info_v2` is plain integers, for which all zeros is a value.
    let mut rusage: libc::rusage_info_v2 = unsafe { core::mem::zeroed() };
    // SAFETY: `RUSAGE_INFO_V2` writes a `rusage_info_v2` into the buffer it is given.
    let read = unsafe {
        libc::proc_pid_rusage(
            libc::getpid(),
            libc::RUSAGE_INFO_V2,
            core::ptr::addr_of_mut!(rusage).cast(),
        )
    };
    assert_eq!(read, 0);
    let after = read_info();
    assert!(
        apple::held(&after) + SLACK >= rusage.ri_phys_footprint,
        "{} {}",
        apple::held(&after),
        rusage.ri_phys_footprint
    );
    let grown = |info: &apple::TaskVmInfo| apple::held(info).saturating_sub(apple::held(&before));
    assert!(
        grown(&touched) + SLACK >= LEN as u64,
        "touched: {}",
        grown(&touched)
    );
    assert!(
        grown(&retouched) + SLACK >= LEN as u64,
        "retouched: {}",
        grown(&retouched)
    );
    assert!(probe + SLACK >= apple::held(&retouched), "{probe}");
    if retouched.reusable >= before.reusable + LEN as u64 - SLACK {
        assert!(
            retouched.phys_footprint < before.phys_footprint + SLACK,
            "{} {}",
            retouched.phys_footprint,
            before.phys_footprint
        );
    }
}
