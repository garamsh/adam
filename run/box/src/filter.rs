//! The seccomp filter that the kernel asks at each system call of a box, its supervisor included.

/// The kinds of sockets a box of its own network may make: `AF_UNIX`, `AF_INET`, `AF_INET6` and
/// `AF_NETLINK`. Those of the network lead only to its own loopback. Others, such as that of the
/// machine's virtual machines, are not all kept apart by a network namespace.
pub const FAMILIES: [u32; 4] = [
    libc::AF_UNIX.cast_unsigned(),
    libc::AF_INET.cast_unsigned(),
    libc::AF_INET6.cast_unsigned(),
    libc::AF_NETLINK.cast_unsigned(),
];

/// The audit name of the architecture that this is built for.
const ARCHITECTURE: Option<u32> = if cfg!(target_arch = "x86_64") {
    Some(0xc000_003e)
} else if cfg!(target_arch = "aarch64") {
    Some(0xc000_00b7)
} else {
    None
};

/// One instruction of the kernel's classic BPF: code, jump if true, jump if false and a number.
fn instruction(code: u32, jt: u8, jf: u8, k: u32) -> [u8; 8] {
    // Every code fits in its 16 bits.
    let [a, b] = u16::try_from(code).unwrap_or(u16::MAX).to_ne_bytes();
    let [c, d, e, f] = k.to_ne_bytes();
    [a, b, jt, jf, c, d, e, f]
}

fn number(value: libc::c_long) -> u32 {
    // The numbers of system calls are small.
    u32::try_from(value).unwrap_or(u32::MAX)
}

/// The program as bubblewrap reads it. `None` where no box is made on this architecture.
///
/// - No keyrings: the one of the user belongs to every process of that user, in whatever namespace.
/// - No io_uring: it makes sockets without the system call that is looked at here.
/// - No system calls of another architecture, such as those of 32-bit programs, which have numbers of
///   their own.
/// - No limits of another process: its supervisor would take them too, and could not tell the end.
/// - No sockets but those of `allowed`, and none of the calls in `also`.
pub fn filter(allowed: &[u32], also: &[u32]) -> Option<Vec<u8>> {
    let architecture = ARCHITECTURE?;
    let load = libc::BPF_LD | libc::BPF_W | libc::BPF_ABS;
    let equal = libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K;
    let at_least = libc::BPF_JMP | libc::BPF_JGE | libc::BPF_K;
    let decide = libc::BPF_RET | libc::BPF_K;
    // The places in the kernel's `struct seccomp_data`.
    let (call_number, platform) = (0, 4);
    // The lower half of the first argument, on machines with the lowest byte first.
    let first = 16;
    // x32 begins the numbers of a second set of system calls on amd64, and none on arm64 is so high.
    let x32 = 0x4000_0000;
    let refuse = |errno: i32| {
        instruction(
            decide,
            0,
            0,
            libc::SECCOMP_RET_ERRNO | errno.cast_unsigned(),
        )
    };
    let missing = refuse(libc::ENOSYS);
    let allow = instruction(decide, 0, 0, libc::SECCOMP_RET_ALLOW);

    let mut out = vec![
        instruction(load, 0, 0, platform),
        instruction(equal, 1, 0, architecture),
        missing,
        instruction(load, 0, 0, call_number),
        instruction(at_least, 0, 1, x32),
        missing,
    ];
    let refused = [
        libc::SYS_keyctl,
        libc::SYS_add_key,
        libc::SYS_request_key,
        libc::SYS_io_uring_setup,
        libc::SYS_io_uring_enter,
        libc::SYS_io_uring_register,
    ];
    for call in refused.map(number).iter().chain(also) {
        out.extend([instruction(equal, 0, 1, *call), missing]);
    }
    out.extend([
        instruction(equal, 0, 4, number(libc::SYS_prlimit64)),
        instruction(load, 0, 0, first),
        instruction(equal, 0, 1, 0),
        allow,
        refuse(libc::EPERM),
        instruction(equal, 2, 0, number(libc::SYS_socket)),
        instruction(equal, 1, 0, number(libc::SYS_socketpair)),
        allow,
        instruction(load, 0, 0, first),
    ]);
    for family in allowed {
        out.extend([instruction(equal, 0, 1, *family), allow]);
    }
    out.push(refuse(libc::EAFNOSUPPORT));
    Some(out.concat())
}
